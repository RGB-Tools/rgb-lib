#![deny(clippy::all)]
#![allow(clippy::too_many_arguments)]

#[cfg(not(feature = "camel_case"))]
compile_error!(
    "rgb-lib-napi requires the `camel_case` feature (enabled by default). \
     This crate's serde-JSON glue assumes rgb-lib serialises with camelCase field names."
);

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use napi::bindgen_prelude::*;
use napi_derive::napi;
use rgb_lib::{
    AssetSchema as RgbLibAssetSchema, BitcoinNetwork as RgbLibBitcoinNetwork,
    CloseMethod as RgbLibCloseMethod, Encryption as RgbLibEncryption,
    ReceiveAmountPolicy as RgbLibReceiveAmountPolicy, TransferStatus as RgbLibTransferStatus,
    TransportType as RgbLibTransportType, TypeOfAssignment as RgbLibTypeOfAssignment,
    TypeOfTransition as RgbLibTypeOfTransition,
    WalletTransactionType as RgbLibWalletTransactionType,
    keys::{Keys as RgbLibKeys, WitnessVersion as RgbLibWitnessVersion},
    no_wallet::{
        BundleFilter as RgbLibBundleFilter, ConsignmentInspection as RgbLibConsignmentInspection,
        Opout as RgbLibOpout, RgbGenesisInfo as RgbLibRgbGenesisInfo,
        RgbInputInfo as RgbLibRgbInputInfo, RgbInspection as RgbLibRgbInspection,
        RgbMediaInfo as RgbLibRgbMediaInfo, RgbOperationInfo as RgbLibRgbOperationInfo,
        RgbOutputInfo as RgbLibRgbOutputInfo, RgbTransitionInfo as RgbLibRgbTransitionInfo,
        SpvProofFill as RgbLibSpvProofFill, WitnessWithoutProof as RgbLibWitnessWithoutProof,
    },
    wallet::{
        Address as RgbLibAddress, AssetBFA as RgbLibAssetBFA, AssetCFA as RgbLibAssetCFA,
        AssetIFA as RgbLibAssetIFA, AssetNIA as RgbLibAssetNIA, AssetUDA as RgbLibAssetUDA,
        Assets as RgbLibAssets, Balance as RgbLibBalance, BitcoindAuth as RgbLibBitcoindAuth,
        BlockTime as RgbLibBlockTime, BtcBalance as RgbLibBtcBalance,
        BurnBeginResult as RgbLibBurnBeginResult, BurnDetails as RgbLibBurnDetails,
        ConsignmentValidation as RgbLibConsignmentValidation, Cosigner as RgbLibCosigner,
        DatabaseType as RgbLibDatabaseType, EmbeddedMedia as RgbLibEmbeddedMedia,
        EvmChain as RgbLibEvmChain, HubInfo as RgbLibHubInfo, IndexerConfig as RgbLibIndexerConfig,
        IndexerProtocol as RgbLibIndexerProtocol, InflateBeginResult as RgbLibInflateBeginResult,
        InflateDetails as RgbLibInflateDetails, InitOperationResult as RgbLibInitOperationResult,
        Invoice as RgbLibInvoice, InvoiceData as RgbLibInvoiceData,
        LinkBeginResult as RgbLibLinkBeginResult, LinkDetails as RgbLibLinkDetails,
        Media as RgbLibMedia, Metadata as RgbLibMetadata, MintBeginResult as RgbLibMintBeginResult,
        MintDetails as RgbLibMintDetails, MultisigKeys as RgbLibMultisigKeys,
        MultisigOnlineOptions as RgbLibMultisigOnlineOptions,
        MultisigWallet as RgbLibMultisigWallet, Online as RgbLibOnline,
        OnlineOptions as RgbLibOnlineOptions, OperationInfo as RgbLibOperationInfo,
        OperationResult as RgbLibOperationResult, Outpoint as RgbLibOutpoint,
        PendingVanillaTx as RgbLibPendingVanillaTx, ProofOfReserves as RgbLibProofOfReserves,
        PsbtInputInfo as RgbLibPsbtInputInfo, PsbtInspection as RgbLibPsbtInspection,
        PsbtOutputInfo as RgbLibPsbtOutputInfo, ReceiveData as RgbLibReceiveData,
        ReceivedMint as RgbLibReceivedMint, Recipient as RgbLibRecipient,
        RecipientInfo as RgbLibRecipientInfo, RecipientType as RgbLibRecipientType,
        RefreshFilter as RgbLibRefreshFilter, RefreshResult as RgbLibRefreshResult,
        RefreshTransferStatus as RgbLibRefreshTransferStatus,
        RefreshedTransfer as RgbLibRefreshedTransfer,
        RejectedAllocation as RgbLibRejectedAllocation, RgbAllocation as RgbLibRgbAllocation,
        RgbWalletOpsOffline, RgbWalletOpsOnline, SendBeginResult as RgbLibSendBeginResult,
        SendDetails as RgbLibSendDetails, SinglesigKeys as RgbLibSinglesigKeys,
        SyncOptions as RgbLibSyncOptions, SyncStrategy as RgbLibSyncStrategy, Token as RgbLibToken,
        TokenLight as RgbLibTokenLight, Transaction as RgbLibTransaction,
        TransactionType as RgbLibTransactionType, Transfer as RgbLibTransfer,
        TransferKind as RgbLibTransferKind, TransferScope as RgbLibTransferScope,
        TransferTransportEndpoint as RgbLibTransferTransportEndpoint,
        TransportEndpoint as RgbLibTransportEndpoint, Unspent as RgbLibUnspent,
        UserRole as RgbLibUserRole, Utxo as RgbLibUtxo, ValidatedWitness as RgbLibValidatedWitness,
        ValidationOptions as RgbLibValidationOptions, Wallet as RgbLibWallet,
        WalletData as RgbLibWalletData, WalletDescriptors as RgbLibWalletDescriptors,
        WitnessData as RgbLibWitnessData,
    },
};
use tokio::sync::oneshot;

// ---------------------------------------------------------------------------
// Error helpers
// ---------------------------------------------------------------------------

// All fallible methods return this `Result`. The error type is
// `napi::Error<String>` (rather than the default `napi::Error<Status>`) so we
// can put a meaningful identifier on the JS-side `error.code` property -
// callers can branch with `if (err.code === 'AssetNotFound') {...}` instead of
// parsing the message string.
type Result<T> = std::result::Result<T, napi::Error<String>>;

// Extract the leading variant identifier from an `rgb_lib::Error`.
fn rgb_lib_err_code(e: &rgb_lib::Error) -> String {
    let code: String = format!("{e:?}")
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if code.is_empty() {
        "RgbLibError".to_string()
    } else {
        code
    }
}

// Convert an `rgb_lib::Error` into a typed napi error.
//
// JS-visible shape:
// - `error.code`    - the rgb_lib variant name, e.g. `"AssetNotFound"`
// - `error.message` - the human-readable description from rgb_lib
fn map_rgb_lib_err(e: rgb_lib::Error) -> napi::Error<String> {
    napi::Error::new(rgb_lib_err_code(&e), e.to_string())
}

fn map_serde_err(e: serde_json::Error) -> napi::Error<String> {
    napi::Error::new("SerdeError".to_string(), e.to_string())
}

fn invalid_arg(reason: impl Into<String>) -> napi::Error<String> {
    napi::Error::new("InvalidArg".to_string(), reason.into())
}

// ---------------------------------------------------------------------------
// BigInt helpers
// ---------------------------------------------------------------------------

fn bigint_to_u64(b: BigInt) -> Result<u64> {
    let (negative, val, lossless) = b.get_u64();
    if negative {
        return Err(invalid_arg(
            "BigInt value is negative, cannot convert to u64",
        ));
    }
    if !lossless {
        return Err(invalid_arg("BigInt value exceeds u64 range"));
    }
    Ok(val)
}

fn bigint_to_u32(b: BigInt) -> Result<u32> {
    let v = bigint_to_u64(b)?;
    if v > u32::MAX as u64 {
        return Err(invalid_arg("BigInt value exceeds u32 range"));
    }
    Ok(v as u32)
}

fn bigint_to_u16(b: BigInt) -> Result<u16> {
    let v = bigint_to_u64(b)?;
    if v > u16::MAX as u64 {
        return Err(invalid_arg("BigInt value exceeds u16 range"));
    }
    Ok(v as u16)
}

fn bigint_to_u8(b: BigInt) -> Result<u8> {
    let v = bigint_to_u64(b)?;
    if v > u8::MAX as u64 {
        return Err(invalid_arg("BigInt value exceeds u8 range"));
    }
    Ok(v as u8)
}

fn bigint_to_i32(b: BigInt) -> Result<i32> {
    let (v, lossless) = b.get_i64();
    if !lossless {
        return Err(invalid_arg("BigInt value exceeds i64 range"));
    }
    if v < i32::MIN as i64 || v > i32::MAX as i64 {
        return Err(invalid_arg("BigInt value exceeds i32 range"));
    }
    Ok(v as i32)
}

fn str_to_u64(s: &str) -> Result<u64> {
    s.parse()
        .map_err(|_| invalid_arg(format!("'{s}' is not a valid u64")))
}

fn bigints_to_u64s(bs: Vec<BigInt>) -> Result<Vec<u64>> {
    bs.into_iter().map(bigint_to_u64).collect()
}

fn opt_bigint_to_u64(b: Option<BigInt>) -> Result<Option<u64>> {
    b.map(bigint_to_u64).transpose()
}

fn opt_bigint_to_u32(b: Option<BigInt>) -> Result<Option<u32>> {
    b.map(bigint_to_u32).transpose()
}

fn opt_bigint_to_u8(b: Option<BigInt>) -> Result<Option<u8>> {
    b.map(bigint_to_u8).transpose()
}

fn opt_bigint_to_i32(b: Option<BigInt>) -> Result<Option<i32>> {
    b.map(bigint_to_i32).transpose()
}

// ---------------------------------------------------------------------------
// Object conversion helpers
// ---------------------------------------------------------------------------

// Serialize an rgb-lib value (an enum with associated data) to JSON, for the
// fields typed via dts-header.d.ts.
fn to_value<T: serde::Serialize>(v: T) -> Result<JsonValue> {
    serde_json::to_value(v)
        .map(JsonValue)
        .map_err(map_serde_err)
}

// the JSON values are only deserialized from arguments, so a value of the
// wrong shape is an invalid argument, as for the other types
fn from_value<T: serde::de::DeserializeOwned>(v: JsonValue) -> Result<T> {
    serde_json::from_value(v.0).map_err(|e| invalid_arg(e.to_string()))
}

fn opt_to_value<T: serde::Serialize>(v: Option<T>) -> Result<Option<JsonValue>> {
    v.map(to_value).transpose()
}

fn refresh_result_to_js(r: RgbLibRefreshResult) -> HashMap<String, RefreshedTransfer> {
    r.into_iter()
        .map(|(k, v)| (k.to_string(), v.into()))
        .collect()
}

fn path_to_string(p: std::path::PathBuf) -> String {
    p.to_string_lossy().into_owned()
}

fn recipient_map_to_rgb(
    map: HashMap<String, Vec<Recipient>>,
) -> Result<HashMap<String, Vec<RgbLibRecipient>>> {
    map.into_iter()
        .map(|(k, v)| {
            v.into_iter()
                .map(Recipient::try_into)
                .collect::<Result<_>>()
                .map(|r| (k, r))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// JSON values
// ---------------------------------------------------------------------------

// The enums with associated data are exchanged with JS in their serde JSON
// representation, typed in dts-header.d.ts. napi-rs's own `serde_json::Value`
// conversion returns integers as JS numbers up to Number.MAX_SAFE_INTEGER and
// reads back as floats the JS numbers above u32::MAX, which serde then can't
// deserialize as integers: valid amounts returned by the binding couldn't be
// passed back to it. This wrapper exchanges the integers as BigInt values
// instead, as everywhere else in the API, and rejects JS numbers.
pub struct JsonValue(serde_json::Value);

fn check_napi(status: sys::napi_status, action: &str) -> napi::Result<()> {
    if status == sys::Status::napi_ok {
        Ok(())
    } else {
        Err(napi::Error::new(
            Status::GenericFailure,
            format!("Failed to {action}"),
        ))
    }
}

fn json_arg_err(reason: &str) -> napi::Error {
    napi::Error::new(Status::InvalidArg, reason.to_string())
}

// The deepest nesting accepted in a JSON argument, the same as serde_json's
// recursion limit (so deeper values couldn't be deserialized anyway). It also
// stops self-referencing values, which would otherwise recurse until the stack
// overflows and crash the process
const MAX_JSON_DEPTH: usize = 128;

// a JS value not converted yet, to convert the items of arrays and objects
// with the depth of their container
struct RawJsValue(sys::napi_value);

impl FromNapiValue for RawJsValue {
    unsafe fn from_napi_value(
        _env: sys::napi_env,
        napi_val: sys::napi_value,
    ) -> napi::Result<Self> {
        Ok(RawJsValue(napi_val))
    }
}

unsafe fn json_from_napi(
    env: sys::napi_env,
    napi_val: sys::napi_value,
    depth: usize,
) -> napi::Result<serde_json::Value> {
    let mut value_type = 0;
    check_napi(
        unsafe { sys::napi_typeof(env, napi_val, &mut value_type) },
        "get the type of a JS value",
    )?;
    let value = match value_type {
        sys::ValueType::napi_null => serde_json::Value::Null,
        sys::ValueType::napi_boolean => {
            serde_json::Value::Bool(unsafe { bool::from_napi_value(env, napi_val)? })
        }
        sys::ValueType::napi_string => {
            serde_json::Value::String(unsafe { String::from_napi_value(env, napi_val)? })
        }
        sys::ValueType::napi_bigint => {
            let n = unsafe { BigInt::from_napi_value(env, napi_val)? };
            let number: Option<serde_json::Number> = if n.sign_bit {
                let (v, lossless) = n.get_i64();
                lossless.then(|| v.into())
            } else {
                let (_, v, lossless) = n.get_u64();
                lossless.then(|| v.into())
            };
            serde_json::Value::Number(
                number.ok_or_else(|| json_arg_err("BigInt value exceeds the 64-bit range"))?,
            )
        }
        sys::ValueType::napi_number => {
            return Err(json_arg_err(
                "Integers must be BigInt values (e.g. 100n), not numbers",
            ));
        }
        sys::ValueType::napi_object => {
            if depth >= MAX_JSON_DEPTH {
                return Err(json_arg_err(&format!(
                    "Value nested deeper than {MAX_JSON_DEPTH} levels (or self-referencing)"
                )));
            }
            let mut is_array = false;
            check_napi(
                unsafe { sys::napi_is_array(env, napi_val, &mut is_array) },
                "check whether a JS value is an array",
            )?;
            if is_array {
                let array = unsafe { Array::from_napi_value(env, napi_val)? };
                let mut items = Vec::with_capacity(array.len() as usize);
                for i in 0..array.len() {
                    if let Some(item) = array.get::<RawJsValue>(i)? {
                        items.push(unsafe { json_from_napi(env, item.0, depth + 1)? });
                    }
                }
                serde_json::Value::Array(items)
            } else {
                // same as napi-rs's HashMap conversion: the enumerable string
                // keys, skipping the undefined values
                let object = unsafe { Object::from_napi_value(env, napi_val)? };
                let mut entries = serde_json::Map::new();
                for key in Object::keys(&object)? {
                    if let Some(item) = object.get::<RawJsValue>(&key)? {
                        let item = unsafe { json_from_napi(env, item.0, depth + 1)? };
                        entries.insert(key, item);
                    }
                }
                serde_json::Value::Object(entries)
            }
        }
        _ => {
            return Err(json_arg_err(
                "Unsupported JS value (e.g. undefined or a function)",
            ));
        }
    };
    Ok(value)
}

impl FromNapiValue for JsonValue {
    unsafe fn from_napi_value(env: sys::napi_env, napi_val: sys::napi_value) -> napi::Result<Self> {
        Ok(JsonValue(unsafe { json_from_napi(env, napi_val, 0)? }))
    }
}

impl ToNapiValue for JsonValue {
    unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
        match val.0 {
            serde_json::Value::Null => unsafe { Null::to_napi_value(env, Null) },
            serde_json::Value::Bool(b) => unsafe { bool::to_napi_value(env, b) },
            serde_json::Value::Number(n) => {
                if let Some(v) = n.as_u64() {
                    unsafe { BigInt::to_napi_value(env, BigInt::from(v)) }
                } else if let Some(v) = n.as_i64() {
                    unsafe { BigInt::to_napi_value(env, BigInt::from(v)) }
                } else {
                    // rgb-lib's payloads have no floats, keep them as numbers
                    let v = n
                        .as_f64()
                        .ok_or_else(|| json_arg_err("Unrepresentable JSON number"))?;
                    unsafe { f64::to_napi_value(env, v) }
                }
            }
            serde_json::Value::String(s) => unsafe { String::to_napi_value(env, s) },
            serde_json::Value::Array(items) => unsafe {
                Vec::<JsonValue>::to_napi_value(env, items.into_iter().map(JsonValue).collect())
            },
            serde_json::Value::Object(entries) => {
                let mut object = std::ptr::null_mut();
                check_napi(
                    unsafe { sys::napi_create_object(env, &mut object) },
                    "create a JS object",
                )?;
                for (key, value) in entries {
                    let key = unsafe { String::to_napi_value(env, key)? };
                    let value = unsafe { JsonValue::to_napi_value(env, JsonValue(value))? };
                    check_napi(
                        unsafe { sys::napi_set_property(env, object, key, value) },
                        "set a JS object property",
                    )?;
                }
                Ok(object)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Napi object types
// ---------------------------------------------------------------------------

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum AssetSchema {
    Nia,
    Uda,
    Cfa,
    Ifa,
    Bfa,
}

impl From<AssetSchema> for RgbLibAssetSchema {
    fn from(s: AssetSchema) -> Self {
        match s {
            AssetSchema::Nia => RgbLibAssetSchema::Nia,
            AssetSchema::Uda => RgbLibAssetSchema::Uda,
            AssetSchema::Cfa => RgbLibAssetSchema::Cfa,
            AssetSchema::Ifa => RgbLibAssetSchema::Ifa,
            AssetSchema::Bfa => RgbLibAssetSchema::Bfa,
        }
    }
}

impl From<RgbLibAssetSchema> for AssetSchema {
    fn from(s: RgbLibAssetSchema) -> Self {
        match s {
            RgbLibAssetSchema::Nia => AssetSchema::Nia,
            RgbLibAssetSchema::Uda => AssetSchema::Uda,
            RgbLibAssetSchema::Cfa => AssetSchema::Cfa,
            RgbLibAssetSchema::Ifa => AssetSchema::Ifa,
            RgbLibAssetSchema::Bfa => AssetSchema::Bfa,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `precision` BigInt corresponds to a u8
/// - `known_circulating_supply` BigInt corresponds to a u64
/// - `timestamp` BigInt corresponds to an i64
/// - `added_at` BigInt corresponds to an i64
/// - `bridge_location` matches the `RgbBridgeLocationInfo` TS type (see dts-header.d.ts)
/// - `reject_list` matches the `RgbRejectListInfo` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct AssetBFA {
    pub asset_id: String,
    pub ticker: Option<String>,
    pub name: String,
    pub details: Option<String>,
    pub precision: BigInt,
    pub known_circulating_supply: BigInt,
    pub timestamp: BigInt,
    pub added_at: BigInt,
    pub balance: Balance,
    pub media: Option<Media>,
    #[napi(ts_type = "RgbBridgeLocationInfo")]
    pub bridge_location: JsonValue,
    #[napi(ts_type = "RgbRejectListInfo | null")]
    pub reject_list: Option<JsonValue>,
}

impl TryFrom<RgbLibAssetBFA> for AssetBFA {
    type Error = napi::Error<String>;
    fn try_from(a: RgbLibAssetBFA) -> Result<Self> {
        Ok(AssetBFA {
            asset_id: a.asset_id,
            ticker: a.ticker,
            name: a.name,
            details: a.details,
            precision: BigInt::from(a.precision as u64),
            known_circulating_supply: BigInt::from(a.known_circulating_supply),
            timestamp: BigInt::from(a.timestamp),
            added_at: BigInt::from(a.added_at),
            balance: a.balance.into(),
            media: a.media.map(Into::into),
            bridge_location: to_value(a.bridge_location)?,
            reject_list: opt_to_value(a.reject_list)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `precision` BigInt corresponds to a u8
/// - `issued_supply` BigInt corresponds to a u64
/// - `timestamp` BigInt corresponds to an i64
/// - `added_at` BigInt corresponds to an i64
#[napi(object, use_nullable = true)]
pub struct AssetCFA {
    pub asset_id: String,
    pub name: String,
    pub details: Option<String>,
    pub precision: BigInt,
    pub issued_supply: BigInt,
    pub timestamp: BigInt,
    pub added_at: BigInt,
    pub balance: Balance,
    pub media: Option<Media>,
}

impl From<RgbLibAssetCFA> for AssetCFA {
    fn from(a: RgbLibAssetCFA) -> Self {
        AssetCFA {
            asset_id: a.asset_id,
            name: a.name,
            details: a.details,
            precision: BigInt::from(a.precision as u64),
            issued_supply: BigInt::from(a.issued_supply),
            timestamp: BigInt::from(a.timestamp),
            added_at: BigInt::from(a.added_at),
            balance: a.balance.into(),
            media: a.media.map(Into::into),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `precision` BigInt corresponds to a u8
/// - `initial_supply` BigInt corresponds to a u64
/// - `max_supply` BigInt corresponds to a u64
/// - `known_circulating_supply` BigInt corresponds to a u64
/// - `timestamp` BigInt corresponds to an i64
/// - `added_at` BigInt corresponds to an i64
/// - `reject_list` matches the `RgbRejectListInfo` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct AssetIFA {
    pub asset_id: String,
    pub ticker: Option<String>,
    pub name: String,
    pub details: Option<String>,
    pub precision: BigInt,
    pub initial_supply: BigInt,
    pub max_supply: BigInt,
    pub known_circulating_supply: BigInt,
    pub timestamp: BigInt,
    pub added_at: BigInt,
    pub balance: Balance,
    pub media: Option<Media>,
    #[napi(ts_type = "RgbRejectListInfo | null")]
    pub reject_list: Option<JsonValue>,
}

impl TryFrom<RgbLibAssetIFA> for AssetIFA {
    type Error = napi::Error<String>;
    fn try_from(a: RgbLibAssetIFA) -> Result<Self> {
        Ok(AssetIFA {
            asset_id: a.asset_id,
            ticker: a.ticker,
            name: a.name,
            details: a.details,
            precision: BigInt::from(a.precision as u64),
            initial_supply: BigInt::from(a.initial_supply),
            max_supply: BigInt::from(a.max_supply),
            known_circulating_supply: BigInt::from(a.known_circulating_supply),
            timestamp: BigInt::from(a.timestamp),
            added_at: BigInt::from(a.added_at),
            balance: a.balance.into(),
            media: a.media.map(Into::into),
            reject_list: opt_to_value(a.reject_list)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `precision` BigInt corresponds to a u8
/// - `issued_supply` BigInt corresponds to a u64
/// - `timestamp` BigInt corresponds to an i64
/// - `added_at` BigInt corresponds to an i64
#[napi(object, use_nullable = true)]
pub struct AssetNIA {
    pub asset_id: String,
    pub ticker: String,
    pub name: String,
    pub details: Option<String>,
    pub precision: BigInt,
    pub issued_supply: BigInt,
    pub timestamp: BigInt,
    pub added_at: BigInt,
    pub balance: Balance,
    pub media: Option<Media>,
}

impl From<RgbLibAssetNIA> for AssetNIA {
    fn from(a: RgbLibAssetNIA) -> Self {
        AssetNIA {
            asset_id: a.asset_id,
            ticker: a.ticker,
            name: a.name,
            details: a.details,
            precision: BigInt::from(a.precision as u64),
            issued_supply: BigInt::from(a.issued_supply),
            timestamp: BigInt::from(a.timestamp),
            added_at: BigInt::from(a.added_at),
            balance: a.balance.into(),
            media: a.media.map(Into::into),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `precision` BigInt corresponds to a u8
/// - `timestamp` BigInt corresponds to an i64
/// - `added_at` BigInt corresponds to an i64
#[napi(object, use_nullable = true)]
pub struct AssetUDA {
    pub asset_id: String,
    pub ticker: String,
    pub name: String,
    pub details: Option<String>,
    pub precision: BigInt,
    pub timestamp: BigInt,
    pub added_at: BigInt,
    pub balance: Balance,
    pub media: Option<Media>,
    pub token: Option<TokenLight>,
}

impl From<RgbLibAssetUDA> for AssetUDA {
    fn from(a: RgbLibAssetUDA) -> Self {
        AssetUDA {
            asset_id: a.asset_id,
            ticker: a.ticker,
            name: a.name,
            details: a.details,
            precision: BigInt::from(a.precision as u64),
            timestamp: BigInt::from(a.timestamp),
            added_at: BigInt::from(a.added_at),
            balance: a.balance.into(),
            media: a.media.map(Into::into),
            token: a.token.map(Into::into),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct Assets {
    pub nia: Option<Vec<AssetNIA>>,
    pub uda: Option<Vec<AssetUDA>>,
    pub cfa: Option<Vec<AssetCFA>>,
    pub ifa: Option<Vec<AssetIFA>>,
    pub bfa: Option<Vec<AssetBFA>>,
}

impl TryFrom<RgbLibAssets> for Assets {
    type Error = napi::Error<String>;
    fn try_from(a: RgbLibAssets) -> Result<Self> {
        Ok(Assets {
            nia: a.nia.map(|v| v.into_iter().map(Into::into).collect()),
            uda: a.uda.map(|v| v.into_iter().map(Into::into).collect()),
            cfa: a.cfa.map(|v| v.into_iter().map(Into::into).collect()),
            ifa: a
                .ifa
                .map(|v| v.into_iter().map(TryInto::try_into).collect())
                .transpose()?,
            bfa: a
                .bfa
                .map(|v| v.into_iter().map(TryInto::try_into).collect())
                .transpose()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `settled` BigInt corresponds to a u64
/// - `future` BigInt corresponds to a u64
/// - `spendable` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct Balance {
    pub settled: BigInt,
    pub future: BigInt,
    pub spendable: BigInt,
}

impl From<RgbLibBalance> for Balance {
    fn from(b: RgbLibBalance) -> Self {
        Balance {
            settled: BigInt::from(b.settled),
            future: BigInt::from(b.future),
            spendable: BigInt::from(b.spendable),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum BitcoinNetwork {
    Mainnet,
    Testnet,
    Testnet4,
    Signet,
    Regtest,
    SignetCustom,
}

impl From<BitcoinNetwork> for RgbLibBitcoinNetwork {
    fn from(n: BitcoinNetwork) -> Self {
        match n {
            BitcoinNetwork::Mainnet => RgbLibBitcoinNetwork::Mainnet,
            BitcoinNetwork::Testnet => RgbLibBitcoinNetwork::Testnet,
            BitcoinNetwork::Testnet4 => RgbLibBitcoinNetwork::Testnet4,
            BitcoinNetwork::Signet => RgbLibBitcoinNetwork::Signet,
            BitcoinNetwork::SignetCustom => RgbLibBitcoinNetwork::SignetCustom,
            BitcoinNetwork::Regtest => RgbLibBitcoinNetwork::Regtest,
        }
    }
}

impl From<RgbLibBitcoinNetwork> for BitcoinNetwork {
    fn from(n: RgbLibBitcoinNetwork) -> Self {
        match n {
            RgbLibBitcoinNetwork::Mainnet => BitcoinNetwork::Mainnet,
            RgbLibBitcoinNetwork::Testnet => BitcoinNetwork::Testnet,
            RgbLibBitcoinNetwork::Testnet4 => BitcoinNetwork::Testnet4,
            RgbLibBitcoinNetwork::Signet => BitcoinNetwork::Signet,
            RgbLibBitcoinNetwork::SignetCustom => BitcoinNetwork::SignetCustom,
            RgbLibBitcoinNetwork::Regtest => BitcoinNetwork::Regtest,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `height` BigInt corresponds to a u32
/// - `timestamp` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct BlockTime {
    pub height: BigInt,
    pub timestamp: BigInt,
}

impl From<RgbLibBlockTime> for BlockTime {
    fn from(b: RgbLibBlockTime) -> Self {
        BlockTime {
            height: BigInt::from(b.height as u64),
            timestamp: BigInt::from(b.timestamp),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct BtcBalance {
    pub vanilla: Balance,
    pub colored: Balance,
}

impl From<RgbLibBtcBalance> for BtcBalance {
    fn from(b: RgbLibBtcBalance) -> Self {
        BtcBalance {
            vanilla: b.vanilla.into(),
            colored: b.colored.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `batch_transfer_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct BurnBeginResult {
    pub psbt: String,
    pub batch_transfer_idx: Option<BigInt>,
    pub details: BurnDetails,
}

impl From<RgbLibBurnBeginResult> for BurnBeginResult {
    fn from(r: RgbLibBurnBeginResult) -> Self {
        BurnBeginResult {
            psbt: r.psbt,
            batch_transfer_idx: r.batch_transfer_idx.map(|v| BigInt::from(v as i64)),
            details: r.details.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `min_confirmations` BigInt corresponds to a u8
/// - `entropy` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct BurnDetails {
    pub fascia_path: Option<String>,
    pub min_confirmations: BigInt,
    pub entropy: BigInt,
    pub burn_reason: Option<String>,
}

impl From<RgbLibBurnDetails> for BurnDetails {
    fn from(d: RgbLibBurnDetails) -> Self {
        BurnDetails {
            fascia_path: d.fascia_path,
            min_confirmations: BigInt::from(d.min_confirmations as u64),
            entropy: BigInt::from(d.entropy),
            burn_reason: d.burn_reason,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum CloseMethod {
    OpretFirst,
    TapretFirst,
}

impl From<RgbLibCloseMethod> for CloseMethod {
    fn from(m: RgbLibCloseMethod) -> Self {
        match m {
            RgbLibCloseMethod::OpretFirst => CloseMethod::OpretFirst,
            RgbLibCloseMethod::TapretFirst => CloseMethod::TapretFirst,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `version` BigInt corresponds to a u8
#[napi(object, use_nullable = true)]
pub struct ConsignmentInspection {
    pub consignment_id: String,
    pub version: BigInt,
    pub is_transfer: bool,
    pub asset_id: String,
    pub asset_schema: AssetSchema,
    pub genesis: RgbGenesisInfo,
    pub witnesses: Vec<RgbInspection>,
}

impl TryFrom<RgbLibConsignmentInspection> for ConsignmentInspection {
    type Error = napi::Error<String>;
    fn try_from(c: RgbLibConsignmentInspection) -> Result<Self> {
        Ok(ConsignmentInspection {
            consignment_id: c.consignment_id,
            version: BigInt::from(c.version as u64),
            is_transfer: c.is_transfer,
            asset_id: c.asset_id,
            asset_schema: c.asset_schema.into(),
            genesis: c.genesis.try_into()?,
            witnesses: c
                .witnesses
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `safe_height` BigInt corresponds to a u32
/// - `warnings` items match the `ValidationWarning` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct ConsignmentValidation {
    pub consignment_id: String,
    pub is_transfer: bool,
    pub asset_id: String,
    pub asset_schema: AssetSchema,
    pub safe_height: Option<BigInt>,
    pub witnesses: Vec<ValidatedWitness>,
    #[napi(ts_type = "Array<ValidationWarning>")]
    pub warnings: Vec<JsonValue>,
    pub inspection: Option<ConsignmentInspection>,
}

impl TryFrom<RgbLibConsignmentValidation> for ConsignmentValidation {
    type Error = napi::Error<String>;
    fn try_from(c: RgbLibConsignmentValidation) -> Result<Self> {
        Ok(ConsignmentValidation {
            consignment_id: c.consignment_id,
            is_transfer: c.is_transfer,
            asset_id: c.asset_id,
            asset_schema: c.asset_schema.into(),
            safe_height: c.safe_height.map(|h| BigInt::from(h as u64)),
            witnesses: c
                .witnesses
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
            warnings: c
                .warnings
                .into_iter()
                .map(to_value)
                .collect::<Result<_>>()?,
            inspection: c.inspection.map(TryInto::try_into).transpose()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version (the
/// `Cosigner` struct).
///
/// N-API specific details:
/// - `vanilla_keychain` BigInt corresponds to a u8
#[napi(object, use_nullable = true)]
pub struct CosignerData {
    pub account_xpub_vanilla: String,
    pub account_xpub_colored: String,
    pub vanilla_keychain: Option<BigInt>,
    pub master_fingerprint: String,
}

impl From<RgbLibCosigner> for CosignerData {
    fn from(c: RgbLibCosigner) -> Self {
        CosignerData {
            account_xpub_vanilla: c.account_xpub_vanilla,
            account_xpub_colored: c.account_xpub_colored,
            vanilla_keychain: c.vanilla_keychain.map(|k| BigInt::from(k as u64)),
            master_fingerprint: c.master_fingerprint,
        }
    }
}

impl TryFrom<CosignerData> for RgbLibCosigner {
    type Error = napi::Error<String>;
    fn try_from(c: CosignerData) -> Result<Self> {
        Ok(RgbLibCosigner {
            account_xpub_vanilla: c.account_xpub_vanilla,
            account_xpub_colored: c.account_xpub_colored,
            vanilla_keychain: opt_bigint_to_u8(c.vanilla_keychain)?,
            master_fingerprint: c.master_fingerprint,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum DatabaseType {
    Sqlite,
}

impl From<DatabaseType> for RgbLibDatabaseType {
    fn from(t: DatabaseType) -> Self {
        match t {
            DatabaseType::Sqlite => RgbLibDatabaseType::Sqlite,
        }
    }
}

impl From<RgbLibDatabaseType> for DatabaseType {
    fn from(t: RgbLibDatabaseType) -> Self {
        match t {
            RgbLibDatabaseType::Sqlite => DatabaseType::Sqlite,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct EmbeddedMedia {
    pub mime: String,
    pub data: Uint8Array,
}

impl From<RgbLibEmbeddedMedia> for EmbeddedMedia {
    fn from(m: RgbLibEmbeddedMedia) -> Self {
        EmbeddedMedia {
            mime: m.mime,
            data: Uint8Array::from(m.data),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum Encryption {
    Required,
    Unsupported,
    Optional,
}

impl From<Encryption> for RgbLibEncryption {
    fn from(e: Encryption) -> Self {
        match e {
            Encryption::Required => RgbLibEncryption::Required,
            Encryption::Unsupported => RgbLibEncryption::Unsupported,
            Encryption::Optional => RgbLibEncryption::Optional,
        }
    }
}

impl From<RgbLibEncryption> for Encryption {
    fn from(e: RgbLibEncryption) -> Self {
        match e {
            RgbLibEncryption::Required => Encryption::Required,
            RgbLibEncryption::Unsupported => Encryption::Unsupported,
            RgbLibEncryption::Optional => Encryption::Optional,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `min_mint_lock_blocks` BigInt corresponds to a u64
/// - `max_mint_lock_blocks` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct EvmChain {
    pub rpc_url: String,
    pub min_mint_lock_blocks: BigInt,
    pub max_mint_lock_blocks: BigInt,
}

impl TryFrom<EvmChain> for RgbLibEvmChain {
    type Error = napi::Error<String>;
    fn try_from(c: EvmChain) -> Result<Self> {
        Ok(RgbLibEvmChain {
            rpc_url: c.rpc_url,
            min_mint_lock_blocks: bigint_to_u64(c.min_mint_lock_blocks)?,
            max_mint_lock_blocks: bigint_to_u64(c.max_mint_lock_blocks)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `last_operation_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct HubInfo {
    pub min_rgb_lib_version: String,
    pub max_rgb_lib_version: String,
    pub rgb_lib_version: String,
    pub last_operation_idx: Option<BigInt>,
    pub user_role: UserRole,
}

impl From<RgbLibHubInfo> for HubInfo {
    fn from(h: RgbLibHubInfo) -> Self {
        HubInfo {
            min_rgb_lib_version: h.min_rgb_lib_version,
            max_rgb_lib_version: h.max_rgb_lib_version,
            rgb_lib_version: h.rgb_lib_version,
            last_operation_idx: h.last_operation_idx.map(|i| BigInt::from(i as i64)),
            user_role: h.user_role.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum IndexerProtocol {
    Bitcoind,
    Electrum,
    Esplora,
}

impl From<RgbLibIndexerProtocol> for IndexerProtocol {
    fn from(p: RgbLibIndexerProtocol) -> Self {
        match p {
            RgbLibIndexerProtocol::Bitcoind => IndexerProtocol::Bitcoind,
            RgbLibIndexerProtocol::Electrum => IndexerProtocol::Electrum,
            RgbLibIndexerProtocol::Esplora => IndexerProtocol::Esplora,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `batch_transfer_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct InflateBeginResult {
    pub psbt: String,
    pub batch_transfer_idx: Option<BigInt>,
    pub details: InflateDetails,
}

impl From<RgbLibInflateBeginResult> for InflateBeginResult {
    fn from(r: RgbLibInflateBeginResult) -> Self {
        InflateBeginResult {
            psbt: r.psbt,
            batch_transfer_idx: r.batch_transfer_idx.map(|v| BigInt::from(v as i64)),
            details: r.details.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `min_confirmations` BigInt corresponds to a u8
/// - `entropy` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct InflateDetails {
    pub fascia_path: Option<String>,
    pub min_confirmations: BigInt,
    pub entropy: BigInt,
}

impl From<RgbLibInflateDetails> for InflateDetails {
    fn from(d: RgbLibInflateDetails) -> Self {
        InflateDetails {
            fascia_path: d.fascia_path,
            min_confirmations: BigInt::from(d.min_confirmations as u64),
            entropy: BigInt::from(d.entropy),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `operation_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct InitOperationResult {
    pub psbt: String,
    pub operation_idx: BigInt,
}

impl From<RgbLibInitOperationResult> for InitOperationResult {
    fn from(r: RgbLibInitOperationResult) -> Self {
        InitOperationResult {
            psbt: r.psbt,
            operation_idx: BigInt::from(r.operation_idx as i64),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
/// - `expiration_timestamp` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct InvoiceData {
    pub recipient_id: String,
    pub asset_schema: Option<AssetSchema>,
    pub asset_id: Option<String>,
    #[napi(ts_type = "Assignment")]
    pub assignment: JsonValue,
    pub assignment_name: Option<String>,
    pub network: BitcoinNetwork,
    pub expiration_timestamp: Option<BigInt>,
    pub transport_endpoints: Vec<String>,
    pub public_key: Option<String>,
    pub encryption: Encryption,
    pub unknown_query_params: HashMap<String, String>,
}

impl TryFrom<RgbLibInvoiceData> for InvoiceData {
    type Error = napi::Error<String>;
    fn try_from(d: RgbLibInvoiceData) -> Result<Self> {
        Ok(InvoiceData {
            recipient_id: d.recipient_id,
            asset_schema: d.asset_schema.map(Into::into),
            asset_id: d.asset_id,
            assignment: to_value(d.assignment)?,
            assignment_name: d.assignment_name,
            network: d.network.into(),
            expiration_timestamp: d.expiration_timestamp.map(BigInt::from),
            transport_endpoints: d.transport_endpoints,
            public_key: d.public_key,
            encryption: d.encryption.into(),
            unknown_query_params: d.unknown_query_params,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct Keys {
    pub mnemonic: String,
    pub xpub: String,
    pub account_xpub_vanilla: String,
    pub account_xpub_colored: String,
    pub master_fingerprint: String,
    pub witness_version: WitnessVersion,
}

impl From<RgbLibKeys> for Keys {
    fn from(k: RgbLibKeys) -> Self {
        Keys {
            mnemonic: k.mnemonic,
            xpub: k.xpub,
            account_xpub_vanilla: k.account_xpub_vanilla,
            account_xpub_colored: k.account_xpub_colored,
            master_fingerprint: k.master_fingerprint,
            witness_version: k.witness_version.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `batch_transfer_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct LinkBeginResult {
    pub psbt: String,
    pub batch_transfer_idx: Option<BigInt>,
    pub details: LinkDetails,
}

impl From<RgbLibLinkBeginResult> for LinkBeginResult {
    fn from(r: RgbLibLinkBeginResult) -> Self {
        LinkBeginResult {
            psbt: r.psbt,
            batch_transfer_idx: r.batch_transfer_idx.map(|v| BigInt::from(v as i64)),
            details: r.details.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `min_confirmations` BigInt corresponds to a u8
/// - `entropy` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct LinkDetails {
    pub fascia_path: Option<String>,
    pub min_confirmations: BigInt,
    pub entropy: BigInt,
}

impl From<RgbLibLinkDetails> for LinkDetails {
    fn from(d: RgbLibLinkDetails) -> Self {
        LinkDetails {
            fascia_path: d.fascia_path,
            min_confirmations: BigInt::from(d.min_confirmations as u64),
            entropy: BigInt::from(d.entropy),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct Media {
    pub file_path: String,
    pub digest: String,
    pub mime: String,
}

impl From<RgbLibMedia> for Media {
    fn from(m: RgbLibMedia) -> Self {
        Media {
            file_path: m.file_path,
            digest: m.digest,
            mime: m.mime,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `initial_supply` BigInt corresponds to a u64
/// - `max_supply` BigInt corresponds to a u64
/// - `known_circulating_supply` BigInt corresponds to a u64
/// - `timestamp` BigInt corresponds to an i64
/// - `precision` BigInt corresponds to a u8
/// - `bridge_location` matches the `RgbBridgeLocationInfo` TS type (see dts-header.d.ts)
/// - `reject_list` matches the `RgbRejectListInfo` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct Metadata {
    pub asset_schema: AssetSchema,
    pub initial_supply: BigInt,
    pub max_supply: BigInt,
    pub known_circulating_supply: BigInt,
    pub timestamp: BigInt,
    pub name: String,
    pub precision: BigInt,
    pub ticker: Option<String>,
    pub details: Option<String>,
    pub token: Option<Token>,
    #[napi(ts_type = "RgbBridgeLocationInfo | null")]
    pub bridge_location: Option<JsonValue>,
    #[napi(ts_type = "RgbRejectListInfo | null")]
    pub reject_list: Option<JsonValue>,
    pub linked_from_contract: Option<String>,
    pub linked_to_contract: Option<String>,
}

impl TryFrom<RgbLibMetadata> for Metadata {
    type Error = napi::Error<String>;
    fn try_from(m: RgbLibMetadata) -> Result<Self> {
        Ok(Metadata {
            asset_schema: m.asset_schema.into(),
            initial_supply: BigInt::from(m.initial_supply),
            max_supply: BigInt::from(m.max_supply),
            known_circulating_supply: BigInt::from(m.known_circulating_supply),
            timestamp: BigInt::from(m.timestamp),
            name: m.name,
            precision: BigInt::from(m.precision as u64),
            ticker: m.ticker,
            details: m.details,
            token: m.token.map(Into::into),
            bridge_location: opt_to_value(m.bridge_location)?,
            reject_list: opt_to_value(m.reject_list)?,
            linked_from_contract: m.linked_from_contract,
            linked_to_contract: m.linked_to_contract,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `batch_transfer_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct MintBeginResult {
    pub psbt: String,
    pub batch_transfer_idx: BigInt,
    pub details: MintDetails,
}

impl From<RgbLibMintBeginResult> for MintBeginResult {
    fn from(r: RgbLibMintBeginResult) -> Self {
        MintBeginResult {
            psbt: r.psbt,
            batch_transfer_idx: BigInt::from(r.batch_transfer_idx as i64),
            details: r.details.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `min_confirmations` BigInt corresponds to a u8
/// - `entropy` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct MintDetails {
    pub fascia_path: String,
    pub min_confirmations: BigInt,
    pub entropy: BigInt,
    pub opid: String,
}

impl From<RgbLibMintDetails> for MintDetails {
    fn from(d: RgbLibMintDetails) -> Self {
        MintDetails {
            fascia_path: d.fascia_path,
            min_confirmations: BigInt::from(d.min_confirmations as u64),
            entropy: BigInt::from(d.entropy),
            opid: d.opid,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `threshold_colored` BigInt corresponds to a u8
/// - `threshold_vanilla` BigInt corresponds to a u8
#[napi(object, use_nullable = true)]
pub struct MultisigKeys {
    pub cosigners: Vec<CosignerData>,
    pub threshold_colored: BigInt,
    pub threshold_vanilla: BigInt,
}

impl From<RgbLibMultisigKeys> for MultisigKeys {
    fn from(k: RgbLibMultisigKeys) -> Self {
        MultisigKeys {
            cosigners: k.cosigners.into_iter().map(Into::into).collect(),
            threshold_colored: BigInt::from(k.threshold_colored as u64),
            threshold_vanilla: BigInt::from(k.threshold_vanilla as u64),
        }
    }
}

impl TryFrom<MultisigKeys> for RgbLibMultisigKeys {
    type Error = napi::Error<String>;
    fn try_from(k: MultisigKeys) -> Result<Self> {
        Ok(RgbLibMultisigKeys {
            cosigners: k
                .cosigners
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
            threshold_colored: bigint_to_u8(k.threshold_colored)?,
            threshold_vanilla: bigint_to_u8(k.threshold_vanilla)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct MultisigOnlineOptions {
    pub hub_url: String,
    pub hub_token: String,
}

impl From<MultisigOnlineOptions> for RgbLibMultisigOnlineOptions {
    fn from(o: MultisigOnlineOptions) -> Self {
        RgbLibMultisigOnlineOptions {
            hub_url: o.hub_url,
            hub_token: o.hub_token,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `id` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct Online {
    pub id: BigInt,
}

impl From<RgbLibOnline> for Online {
    fn from(o: RgbLibOnline) -> Self {
        Online {
            id: BigInt::from(o.id),
        }
    }
}

impl TryFrom<Online> for RgbLibOnline {
    type Error = napi::Error<String>;
    fn try_from(o: Online) -> Result<Self> {
        Ok(RgbLibOnline {
            id: bigint_to_u64(o.id)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `indexer_config` matches the `IndexerConfig` TS type (see dts-header.d.ts)
/// - `vanilla_sync_lookback` BigInt corresponds to a u32
/// - `failed_witness_receive_grace_secs` BigInt corresponds to a u32
/// - `evm_chains` keys are stringified u64 EIP-155 chain IDs
#[napi(object, use_nullable = true)]
pub struct OnlineOptions {
    #[napi(ts_type = "IndexerConfig")]
    pub indexer_config: JsonValue,
    pub skip_consistency_check: bool,
    pub vanilla_sync_lookback: BigInt,
    pub failed_witness_receive_grace_secs: BigInt,
    pub proxy_auth_keys: HashMap<String, String>,
    pub evm_chains: HashMap<String, EvmChain>,
}

impl TryFrom<OnlineOptions> for RgbLibOnlineOptions {
    type Error = napi::Error<String>;
    fn try_from(o: OnlineOptions) -> Result<Self> {
        Ok(RgbLibOnlineOptions {
            indexer_config: from_value(o.indexer_config)?,
            skip_consistency_check: o.skip_consistency_check,
            vanilla_sync_lookback: bigint_to_u32(o.vanilla_sync_lookback)?,
            failed_witness_receive_grace_secs: bigint_to_u32(o.failed_witness_receive_grace_secs)?,
            proxy_auth_keys: o.proxy_auth_keys,
            evm_chains: o
                .evm_chains
                .into_iter()
                .map(|(k, v)| Ok((str_to_u64(&k)?, v.try_into()?)))
                .collect::<Result<_>>()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `operation_idx` BigInt corresponds to an i32
/// - `operation` matches the `Operation` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct OperationInfo {
    pub operation_idx: BigInt,
    pub initiator_xpub: String,
    #[napi(ts_type = "Operation")]
    pub operation: JsonValue,
}

impl TryFrom<RgbLibOperationInfo> for OperationInfo {
    type Error = napi::Error<String>;
    fn try_from(o: RgbLibOperationInfo) -> Result<Self> {
        Ok(OperationInfo {
            operation_idx: BigInt::from(o.operation_idx as i64),
            initiator_xpub: o.initiator_xpub,
            operation: to_value(o.operation)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `batch_transfer_idx` BigInt corresponds to an i32
/// - `entropy` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct OperationResult {
    pub txid: String,
    pub batch_transfer_idx: BigInt,
    pub entropy: BigInt,
}

impl From<RgbLibOperationResult> for OperationResult {
    fn from(r: RgbLibOperationResult) -> Self {
        OperationResult {
            txid: r.txid,
            batch_transfer_idx: BigInt::from(r.batch_transfer_idx as i64),
            entropy: BigInt::from(r.entropy),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `index` BigInt corresponds to a u16
#[napi(object, use_nullable = true)]
pub struct Opout {
    pub opid: String,
    pub assignment_type: TypeOfAssignment,
    pub index: BigInt,
}

impl From<RgbLibOpout> for Opout {
    fn from(o: RgbLibOpout) -> Self {
        Opout {
            opid: o.opid,
            assignment_type: o.assignment_type.into(),
            index: BigInt::from(o.index as u64),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `vout` BigInt corresponds to a u32
#[napi(object, use_nullable = true)]
pub struct Outpoint {
    pub txid: String,
    pub vout: BigInt,
}

impl From<RgbLibOutpoint> for Outpoint {
    fn from(o: RgbLibOutpoint) -> Self {
        Outpoint {
            txid: o.txid,
            vout: BigInt::from(o.vout as u64),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct ProofOfReserves {
    pub utxo: Outpoint,
    pub proof: Uint8Array,
}

impl From<RgbLibProofOfReserves> for ProofOfReserves {
    fn from(p: RgbLibProofOfReserves) -> Self {
        ProofOfReserves {
            utxo: p.utxo.into(),
            proof: Uint8Array::from(p.proof),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `type` is the `r#type` field
#[napi(object, use_nullable = true)]
pub struct PendingVanillaTx {
    pub txid: String,
    #[napi(js_name = "type")]
    pub transaction_type: WalletTransactionType,
}

impl From<RgbLibPendingVanillaTx> for PendingVanillaTx {
    fn from(t: RgbLibPendingVanillaTx) -> Self {
        PendingVanillaTx {
            txid: t.txid,
            transaction_type: t.r#type.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `amount_sat` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct PsbtInputInfo {
    pub outpoint: Outpoint,
    pub amount_sat: BigInt,
    pub is_mine: bool,
}

impl From<RgbLibPsbtInputInfo> for PsbtInputInfo {
    fn from(i: RgbLibPsbtInputInfo) -> Self {
        PsbtInputInfo {
            outpoint: i.outpoint.into(),
            amount_sat: BigInt::from(i.amount_sat),
            is_mine: i.is_mine,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `total_input_sat` BigInt corresponds to a u64
/// - `total_output_sat` BigInt corresponds to a u64
/// - `fee_sat` BigInt corresponds to a u64
/// - `signature_count` BigInt corresponds to a u16
/// - `size_vbytes` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct PsbtInspection {
    pub txid: String,
    pub inputs: Vec<PsbtInputInfo>,
    pub outputs: Vec<PsbtOutputInfo>,
    pub total_input_sat: BigInt,
    pub total_output_sat: BigInt,
    pub fee_sat: Option<BigInt>,
    pub signature_count: BigInt,
    pub size_vbytes: BigInt,
}

impl From<RgbLibPsbtInspection> for PsbtInspection {
    fn from(i: RgbLibPsbtInspection) -> Self {
        PsbtInspection {
            txid: i.txid,
            inputs: i.inputs.into_iter().map(Into::into).collect(),
            outputs: i.outputs.into_iter().map(Into::into).collect(),
            total_input_sat: BigInt::from(i.total_input_sat),
            total_output_sat: BigInt::from(i.total_output_sat),
            fee_sat: i.fee_sat.map(BigInt::from),
            signature_count: BigInt::from(i.signature_count as u64),
            size_vbytes: BigInt::from(i.size_vbytes),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `amount_sat` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct PsbtOutputInfo {
    pub address: Option<String>,
    pub script_pubkey_hex: String,
    pub amount_sat: BigInt,
    pub is_op_return: bool,
    pub is_mine: bool,
}

impl From<RgbLibPsbtOutputInfo> for PsbtOutputInfo {
    fn from(o: RgbLibPsbtOutputInfo) -> Self {
        PsbtOutputInfo {
            address: o.address,
            script_pubkey_hex: o.script_pubkey_hex,
            amount_sat: BigInt::from(o.amount_sat),
            is_op_return: o.is_op_return,
            is_mine: o.is_mine,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum ReceiveAmountPolicy {
    Whatever,
    Exact,
    AtLeast,
}

impl From<ReceiveAmountPolicy> for RgbLibReceiveAmountPolicy {
    fn from(p: ReceiveAmountPolicy) -> Self {
        match p {
            ReceiveAmountPolicy::Whatever => RgbLibReceiveAmountPolicy::Whatever,
            ReceiveAmountPolicy::Exact => RgbLibReceiveAmountPolicy::Exact,
            ReceiveAmountPolicy::AtLeast => RgbLibReceiveAmountPolicy::AtLeast,
        }
    }
}

impl From<RgbLibReceiveAmountPolicy> for ReceiveAmountPolicy {
    fn from(p: RgbLibReceiveAmountPolicy) -> Self {
        match p {
            RgbLibReceiveAmountPolicy::Whatever => ReceiveAmountPolicy::Whatever,
            RgbLibReceiveAmountPolicy::Exact => ReceiveAmountPolicy::Exact,
            RgbLibReceiveAmountPolicy::AtLeast => ReceiveAmountPolicy::AtLeast,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `expiration_timestamp` BigInt corresponds to a u64
/// - `batch_transfer_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct ReceiveData {
    pub invoice: String,
    pub recipient_id: String,
    pub expiration_timestamp: BigInt,
    pub batch_transfer_idx: BigInt,
    pub public_key: String,
    pub address: Option<String>,
}

impl From<RgbLibReceiveData> for ReceiveData {
    fn from(d: RgbLibReceiveData) -> Self {
        ReceiveData {
            invoice: d.invoice,
            recipient_id: d.recipient_id,
            expiration_timestamp: BigInt::from(d.expiration_timestamp),
            batch_transfer_idx: BigInt::from(d.batch_transfer_idx as i64),
            public_key: d.public_key,
            address: d.address,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `amount` BigInt corresponds to a u64
/// - `before_block` BigInt corresponds to a u64
/// - `evm_chain_id` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct ReceivedMint {
    pub opid: String,
    pub lock_id: String,
    pub amount: BigInt,
    pub before_block: BigInt,
    pub evm_chain_id: BigInt,
    pub bridge_contract: String,
}

impl From<RgbLibReceivedMint> for ReceivedMint {
    fn from(m: RgbLibReceivedMint) -> Self {
        ReceivedMint {
            opid: m.opid,
            lock_id: m.lock_id,
            amount: BigInt::from(m.amount),
            before_block: BigInt::from(m.before_block),
            evm_chain_id: BigInt::from(m.evm_chain_id),
            bridge_contract: m.bridge_contract,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
/// - `expiration_timestamp` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct Recipient {
    pub recipient_id: String,
    pub witness_data: Option<WitnessData>,
    #[napi(ts_type = "Assignment")]
    pub assignment: JsonValue,
    pub transport_endpoints: Vec<String>,
    pub public_key: Option<String>,
    pub encryption: Encryption,
    pub expiration_timestamp: Option<BigInt>,
}

impl TryFrom<Recipient> for RgbLibRecipient {
    type Error = napi::Error<String>;
    fn try_from(r: Recipient) -> Result<Self> {
        Ok(RgbLibRecipient {
            recipient_id: r.recipient_id,
            witness_data: r.witness_data.map(TryInto::try_into).transpose()?,
            assignment: from_value(r.assignment)?,
            transport_endpoints: r.transport_endpoints,
            public_key: r.public_key,
            encryption: r.encryption.into(),
            expiration_timestamp: opt_bigint_to_u64(r.expiration_timestamp)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum RecipientType {
    Blind,
    Witness,
}

impl From<RgbLibRecipientType> for RecipientType {
    fn from(t: RgbLibRecipientType) -> Self {
        match t {
            RgbLibRecipientType::Blind => RecipientType::Blind,
            RgbLibRecipientType::Witness => RecipientType::Witness,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct RefreshedTransfer {
    pub updated_status: Option<TransferStatus>,
    pub failure: Option<RefreshFailure>,
}

impl From<RgbLibRefreshedTransfer> for RefreshedTransfer {
    fn from(r: RgbLibRefreshedTransfer) -> Self {
        RefreshedTransfer {
            updated_status: r.updated_status.map(Into::into),
            failure: r.failure.map(Into::into),
        }
    }
}

/// A refresh failure.
///
/// Mirrors the shape of a thrown rgb-lib error: `code` is the rgb_lib
/// `Error` variant name (e.g. `"AssetNotFound"`), `message` is the
/// human-readable description.
#[napi(object, use_nullable = true)]
pub struct RefreshFailure {
    pub code: String,
    pub message: String,
}

impl From<rgb_lib::Error> for RefreshFailure {
    fn from(e: rgb_lib::Error) -> Self {
        RefreshFailure {
            code: rgb_lib_err_code(&e),
            message: e.to_string(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct RefreshFilter {
    pub status: RefreshTransferStatus,
    pub incoming: bool,
}

impl From<RefreshFilter> for RgbLibRefreshFilter {
    fn from(f: RefreshFilter) -> Self {
        RgbLibRefreshFilter {
            status: f.status.into(),
            incoming: f.incoming,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum RefreshTransferStatus {
    WaitingCounterparty,
    WaitingSafeHeight,
    WaitingBroadcast,
    WaitingConfirmations,
}

impl From<RefreshTransferStatus> for RgbLibRefreshTransferStatus {
    fn from(s: RefreshTransferStatus) -> Self {
        match s {
            RefreshTransferStatus::WaitingCounterparty => {
                RgbLibRefreshTransferStatus::WaitingCounterparty
            }
            RefreshTransferStatus::WaitingSafeHeight => {
                RgbLibRefreshTransferStatus::WaitingSafeHeight
            }
            RefreshTransferStatus::WaitingBroadcast => {
                RgbLibRefreshTransferStatus::WaitingBroadcast
            }
            RefreshTransferStatus::WaitingConfirmations => {
                RgbLibRefreshTransferStatus::WaitingConfirmations
            }
        }
    }
}

impl From<RgbLibRefreshTransferStatus> for RefreshTransferStatus {
    fn from(s: RgbLibRefreshTransferStatus) -> Self {
        match s {
            RgbLibRefreshTransferStatus::WaitingCounterparty => {
                RefreshTransferStatus::WaitingCounterparty
            }
            RgbLibRefreshTransferStatus::WaitingSafeHeight => {
                RefreshTransferStatus::WaitingSafeHeight
            }
            RgbLibRefreshTransferStatus::WaitingBroadcast => {
                RefreshTransferStatus::WaitingBroadcast
            }
            RgbLibRefreshTransferStatus::WaitingConfirmations => {
                RefreshTransferStatus::WaitingConfirmations
            }
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct RgbAllocation {
    pub asset_id: Option<String>,
    #[napi(ts_type = "Assignment")]
    pub assignment: JsonValue,
    pub settled: bool,
}

impl TryFrom<RgbLibRgbAllocation> for RgbAllocation {
    type Error = napi::Error<String>;
    fn try_from(a: RgbLibRgbAllocation) -> Result<Self> {
        Ok(RgbAllocation {
            asset_id: a.asset_id,
            assignment: to_value(a.assignment)?,
            settled: a.settled,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct RejectedAllocation {
    pub outpoint: Outpoint,
    #[napi(ts_type = "Assignment")]
    pub assignment: JsonValue,
}

impl TryFrom<RgbLibRejectedAllocation> for RejectedAllocation {
    type Error = napi::Error<String>;
    fn try_from(a: RgbLibRejectedAllocation) -> Result<Self> {
        Ok(RejectedAllocation {
            outpoint: a.outpoint.into(),
            assignment: to_value(a.assignment)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `timestamp` BigInt corresponds to an i64
/// - `precision` BigInt corresponds to a u8
/// - `issued_supply` BigInt corresponds to a u64
/// - `max_supply` BigInt corresponds to a u64
/// - `bridge_location` matches the `RgbBridgeLocationInfo` TS type (see dts-header.d.ts)
/// - `reject_list` matches the `RgbRejectListInfo` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct RgbGenesisInfo {
    pub chain_net: String,
    pub timestamp: BigInt,
    pub issuer: String,
    pub name: String,
    pub ticker: Option<String>,
    pub details: Option<String>,
    pub precision: BigInt,
    pub issued_supply: Option<BigInt>,
    pub max_supply: Option<BigInt>,
    pub linked_from_contract: Option<String>,
    #[napi(ts_type = "RgbBridgeLocationInfo | null")]
    pub bridge_location: Option<JsonValue>,
    #[napi(ts_type = "RgbRejectListInfo | null")]
    pub reject_list: Option<JsonValue>,
    pub media: Vec<RgbMediaInfo>,
    pub outputs: Vec<RgbOutputInfo>,
}

impl TryFrom<RgbLibRgbGenesisInfo> for RgbGenesisInfo {
    type Error = napi::Error<String>;
    fn try_from(g: RgbLibRgbGenesisInfo) -> Result<Self> {
        Ok(RgbGenesisInfo {
            chain_net: g.chain_net,
            timestamp: BigInt::from(g.timestamp),
            issuer: g.issuer,
            name: g.name,
            ticker: g.ticker,
            details: g.details,
            precision: BigInt::from(g.precision as u64),
            issued_supply: g.issued_supply.map(BigInt::from),
            max_supply: g.max_supply.map(BigInt::from),
            linked_from_contract: g.linked_from_contract,
            bridge_location: opt_to_value(g.bridge_location)?,
            reject_list: opt_to_value(g.reject_list)?,
            media: g.media.into_iter().map(Into::into).collect(),
            outputs: g
                .outputs
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `vin` BigInt corresponds to a u32
/// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct RgbInputInfo {
    pub opout: Opout,
    pub vin: Option<BigInt>,
    #[napi(ts_type = "Assignment | null")]
    pub assignment: Option<JsonValue>,
}

impl TryFrom<RgbLibRgbInputInfo> for RgbInputInfo {
    type Error = napi::Error<String>;
    fn try_from(i: RgbLibRgbInputInfo) -> Result<Self> {
        Ok(RgbInputInfo {
            opout: i.opout.into(),
            vin: i.vin.map(|v| BigInt::from(v as u64)),
            assignment: opt_to_value(i.assignment)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct RgbInspection {
    pub txid: String,
    pub close_method: CloseMethod,
    pub commitment_hex: String,
    pub operations: Vec<RgbOperationInfo>,
}

impl TryFrom<RgbLibRgbInspection> for RgbInspection {
    type Error = napi::Error<String>;
    fn try_from(i: RgbLibRgbInspection) -> Result<Self> {
        Ok(RgbInspection {
            txid: i.txid,
            close_method: i.close_method.into(),
            commitment_hex: i.commitment_hex,
            operations: i
                .operations
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct RgbMediaInfo {
    pub digest: String,
    pub mime: String,
}

impl From<RgbLibRgbMediaInfo> for RgbMediaInfo {
    fn from(m: RgbLibRgbMediaInfo) -> Self {
        RgbMediaInfo {
            digest: m.digest,
            mime: m.mime,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `committed_transition_count` BigInt corresponds to a u32
/// - `committed_input_count` BigInt corresponds to a u32
#[napi(object, use_nullable = true)]
pub struct RgbOperationInfo {
    pub asset_id: String,
    pub committed_transition_count: BigInt,
    pub committed_input_count: BigInt,
    pub transitions: Vec<RgbTransitionInfo>,
    pub checked_schema: Option<AssetSchema>,
}

impl TryFrom<RgbLibRgbOperationInfo> for RgbOperationInfo {
    type Error = napi::Error<String>;
    fn try_from(o: RgbLibRgbOperationInfo) -> Result<Self> {
        Ok(RgbOperationInfo {
            asset_id: o.asset_id,
            committed_transition_count: BigInt::from(o.committed_transition_count as u64),
            committed_input_count: BigInt::from(o.committed_input_count as u64),
            transitions: o
                .transitions
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
            checked_schema: o.checked_schema.map(Into::into),
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `vout` BigInt corresponds to a u32
/// - `blinding` BigInt corresponds to a u64
/// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct RgbOutputInfo {
    pub txid: Option<String>,
    pub vout: Option<BigInt>,
    pub blinding: Option<BigInt>,
    #[napi(ts_type = "Assignment")]
    pub assignment: JsonValue,
    pub is_concealed: bool,
    pub recipient_id: Option<String>,
    pub is_ours: Option<bool>,
    pub is_terminal: Option<bool>,
}

impl TryFrom<RgbLibRgbOutputInfo> for RgbOutputInfo {
    type Error = napi::Error<String>;
    fn try_from(o: RgbLibRgbOutputInfo) -> Result<Self> {
        Ok(RgbOutputInfo {
            txid: o.txid,
            vout: o.vout.map(|v| BigInt::from(v as u64)),
            blinding: o.blinding.map(BigInt::from),
            assignment: to_value(o.assignment)?,
            is_concealed: o.is_concealed,
            recipient_id: o.recipient_id,
            is_ours: o.is_ours,
            is_terminal: o.is_terminal,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `transition_type` is exposed as `type`
/// - `globals` items match the `TransitionGlobal` TS type (see dts-header.d.ts)
/// - `metadata` items match the `TransitionMetadata` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct RgbTransitionInfo {
    #[napi(js_name = "type")]
    pub transition_type: TypeOfTransition,
    pub opid: String,
    pub inputs: Vec<RgbInputInfo>,
    pub outputs: Vec<RgbOutputInfo>,
    #[napi(ts_type = "Array<TransitionGlobal>")]
    pub globals: Vec<JsonValue>,
    #[napi(ts_type = "Array<TransitionMetadata>")]
    pub metadata: Vec<JsonValue>,
}

impl TryFrom<RgbLibRgbTransitionInfo> for RgbTransitionInfo {
    type Error = napi::Error<String>;
    fn try_from(t: RgbLibRgbTransitionInfo) -> Result<Self> {
        Ok(RgbTransitionInfo {
            transition_type: t.r#type.into(),
            opid: t.opid,
            inputs: t
                .inputs
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
            outputs: t
                .outputs
                .into_iter()
                .map(TryInto::try_into)
                .collect::<Result<_>>()?,
            globals: t.globals.into_iter().map(to_value).collect::<Result<_>>()?,
            metadata: t
                .metadata
                .into_iter()
                .map(to_value)
                .collect::<Result<_>>()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `batch_transfer_idx` BigInt corresponds to an i32
#[napi(object, use_nullable = true)]
pub struct SendBeginResult {
    pub psbt: String,
    pub batch_transfer_idx: Option<BigInt>,
    pub details: SendDetails,
}

impl From<RgbLibSendBeginResult> for SendBeginResult {
    fn from(r: RgbLibSendBeginResult) -> Self {
        SendBeginResult {
            psbt: r.psbt,
            batch_transfer_idx: r.batch_transfer_idx.map(|v| BigInt::from(v as i64)),
            details: r.details.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `min_confirmations` BigInt corresponds to a u8
/// - `entropy` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct SendDetails {
    pub fascia_path: Option<String>,
    pub min_confirmations: BigInt,
    pub entropy: BigInt,
    pub is_donation: bool,
}

impl From<RgbLibSendDetails> for SendDetails {
    fn from(d: RgbLibSendDetails) -> Self {
        SendDetails {
            fascia_path: d.fascia_path,
            min_confirmations: BigInt::from(d.min_confirmations as u64),
            entropy: BigInt::from(d.entropy),
            is_donation: d.is_donation,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `vanilla_keychain` BigInt corresponds to a u8
#[napi(object, use_nullable = true)]
pub struct SinglesigKeys {
    pub account_xpub_vanilla: String,
    pub account_xpub_colored: String,
    pub vanilla_keychain: Option<BigInt>,
    pub master_fingerprint: String,
    pub mnemonic: Option<String>,
    pub witness_version: WitnessVersion,
}

impl TryFrom<SinglesigKeys> for RgbLibSinglesigKeys {
    type Error = napi::Error<String>;
    fn try_from(k: SinglesigKeys) -> Result<Self> {
        Ok(RgbLibSinglesigKeys {
            account_xpub_vanilla: k.account_xpub_vanilla,
            account_xpub_colored: k.account_xpub_colored,
            vanilla_keychain: opt_bigint_to_u8(k.vanilla_keychain)?,
            master_fingerprint: k.master_fingerprint,
            mnemonic: k.mnemonic,
            witness_version: k.witness_version.into(),
        })
    }
}

impl From<RgbLibSinglesigKeys> for SinglesigKeys {
    fn from(k: RgbLibSinglesigKeys) -> Self {
        SinglesigKeys {
            account_xpub_vanilla: k.account_xpub_vanilla,
            account_xpub_colored: k.account_xpub_colored,
            vanilla_keychain: k.vanilla_keychain.map(|v| BigInt::from(v as u64)),
            master_fingerprint: k.master_fingerprint,
            mnemonic: k.mnemonic,
            witness_version: k.witness_version.into(),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct SpvProofFill {
    pub without_proof: Vec<WitnessWithoutProof>,
    pub rewritten: bool,
}

impl From<RgbLibSpvProofFill> for SpvProofFill {
    fn from(f: RgbLibSpvProofFill) -> Self {
        SpvProofFill {
            without_proof: f.without_proof.into_iter().map(Into::into).collect(),
            rewritten: f.rewritten,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `keychain` matches the `SyncKeychain` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct SyncOptions {
    #[napi(ts_type = "SyncKeychain")]
    pub keychain: JsonValue,
    pub strategy: SyncStrategy,
}

impl TryFrom<SyncOptions> for RgbLibSyncOptions {
    type Error = napi::Error<String>;
    fn try_from(o: SyncOptions) -> Result<Self> {
        Ok(RgbLibSyncOptions {
            keychain: from_value(o.keychain)?,
            strategy: o.strategy.into(),
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum SyncStrategy {
    FullScan,
    FullSync,
    FastSync,
}

impl From<SyncStrategy> for RgbLibSyncStrategy {
    fn from(s: SyncStrategy) -> Self {
        match s {
            SyncStrategy::FullScan => RgbLibSyncStrategy::FullScan,
            SyncStrategy::FullSync => RgbLibSyncStrategy::FullSync,
            SyncStrategy::FastSync => RgbLibSyncStrategy::FastSync,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `index` BigInt corresponds to a u32
/// - `attachments` keys are stringified u8 indices
#[napi(object, use_nullable = true)]
pub struct Token {
    pub index: BigInt,
    pub ticker: Option<String>,
    pub name: Option<String>,
    pub details: Option<String>,
    pub embedded_media: Option<EmbeddedMedia>,
    pub media: Option<Media>,
    pub attachments: HashMap<String, Media>,
    pub reserves: Option<ProofOfReserves>,
}

impl From<RgbLibToken> for Token {
    fn from(t: RgbLibToken) -> Self {
        Token {
            index: BigInt::from(t.index as u64),
            ticker: t.ticker,
            name: t.name,
            details: t.details,
            embedded_media: t.embedded_media.map(Into::into),
            media: t.media.map(Into::into),
            attachments: t
                .attachments
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.into()))
                .collect(),
            reserves: t.reserves.map(Into::into),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `index` BigInt corresponds to a u32
/// - `attachments` keys are stringified u8 indices
#[napi(object, use_nullable = true)]
pub struct TokenLight {
    pub index: BigInt,
    pub ticker: Option<String>,
    pub name: Option<String>,
    pub details: Option<String>,
    pub embedded_media: bool,
    pub media: Option<Media>,
    pub attachments: HashMap<String, Media>,
    pub reserves: bool,
}

impl From<RgbLibTokenLight> for TokenLight {
    fn from(t: RgbLibTokenLight) -> Self {
        TokenLight {
            index: BigInt::from(t.index as u64),
            ticker: t.ticker,
            name: t.name,
            details: t.details,
            embedded_media: t.embedded_media,
            media: t.media.map(Into::into),
            attachments: t
                .attachments
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.into()))
                .collect(),
            reserves: t.reserves,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `received` BigInt corresponds to a u64
/// - `sent` BigInt corresponds to a u64
/// - `fee` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct Transaction {
    pub transaction_type: TransactionType,
    pub txid: String,
    pub received: BigInt,
    pub sent: BigInt,
    pub fee: BigInt,
    pub confirmation_time: Option<BlockTime>,
}

impl From<RgbLibTransaction> for Transaction {
    fn from(t: RgbLibTransaction) -> Self {
        Transaction {
            transaction_type: t.transaction_type.into(),
            txid: t.txid,
            received: BigInt::from(t.received),
            sent: BigInt::from(t.sent),
            fee: BigInt::from(t.fee),
            confirmation_time: t.confirmation_time.map(Into::into),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum TransactionType {
    RgbSend,
    Drain,
    CreateUtxos,
    SendBtc,
    Incoming,
}

impl From<RgbLibTransactionType> for TransactionType {
    fn from(t: RgbLibTransactionType) -> Self {
        match t {
            RgbLibTransactionType::RgbSend => TransactionType::RgbSend,
            RgbLibTransactionType::Drain => TransactionType::Drain,
            RgbLibTransactionType::CreateUtxos => TransactionType::CreateUtxos,
            RgbLibTransactionType::SendBtc => TransactionType::SendBtc,
            RgbLibTransactionType::Incoming => TransactionType::Incoming,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `idx` BigInt corresponds to an i32
/// - `batch_transfer_idx` BigInt corresponds to an i32
/// - `created_at` BigInt corresponds to an i64
/// - `updated_at` BigInt corresponds to an i64
/// - `expiration_timestamp` BigInt corresponds to a u64
/// - `requested_assignment` matches the `Assignment` TS type (see dts-header.d.ts)
/// - `assignments` items match the `Assignment` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct Transfer {
    pub idx: BigInt,
    pub batch_transfer_idx: BigInt,
    pub created_at: BigInt,
    pub updated_at: BigInt,
    pub status: TransferStatus,
    #[napi(ts_type = "Assignment | null")]
    pub requested_assignment: Option<JsonValue>,
    pub receive_amount_policy: Option<ReceiveAmountPolicy>,
    #[napi(ts_type = "Array<Assignment>")]
    pub assignments: Vec<JsonValue>,
    pub kind: TransferKind,
    pub txid: Option<String>,
    pub recipient_id: Option<String>,
    pub receive_utxo: Option<Outpoint>,
    pub change_utxos: Vec<Outpoint>,
    pub expiration_timestamp: Option<BigInt>,
    pub transport_endpoints: Vec<TransferTransportEndpoint>,
    pub sender_transport_endpoint: Option<String>,
    pub invoice_string: Option<String>,
    pub consignment_path: Option<String>,
    pub psbt_path: Option<String>,
}

impl TryFrom<RgbLibTransfer> for Transfer {
    type Error = napi::Error<String>;
    fn try_from(t: RgbLibTransfer) -> Result<Self> {
        Ok(Transfer {
            idx: BigInt::from(t.idx as i64),
            batch_transfer_idx: BigInt::from(t.batch_transfer_idx as i64),
            created_at: BigInt::from(t.created_at),
            updated_at: BigInt::from(t.updated_at),
            status: t.status.into(),
            requested_assignment: t.requested_assignment.map(to_value).transpose()?,
            receive_amount_policy: t.receive_amount_policy.map(Into::into),
            assignments: t
                .assignments
                .into_iter()
                .map(to_value)
                .collect::<Result<Vec<_>>>()?,
            kind: t.kind.into(),
            txid: t.txid,
            recipient_id: t.recipient_id,
            receive_utxo: t.receive_utxo.map(Into::into),
            change_utxos: t.change_utxos.into_iter().map(Into::into).collect(),
            expiration_timestamp: t.expiration_timestamp.map(BigInt::from),
            transport_endpoints: t.transport_endpoints.into_iter().map(Into::into).collect(),
            sender_transport_endpoint: t.sender_transport_endpoint,
            invoice_string: t.invoice_string,
            consignment_path: t.consignment_path,
            psbt_path: t.psbt_path,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum TransferKind {
    Issuance,
    ReceiveBlind,
    ReceiveWitness,
    Send,
    Inflation,
    Burn,
    Link,
    Mint,
}

impl From<RgbLibTransferKind> for TransferKind {
    fn from(k: RgbLibTransferKind) -> Self {
        match k {
            RgbLibTransferKind::Issuance => TransferKind::Issuance,
            RgbLibTransferKind::ReceiveBlind => TransferKind::ReceiveBlind,
            RgbLibTransferKind::ReceiveWitness => TransferKind::ReceiveWitness,
            RgbLibTransferKind::Send => TransferKind::Send,
            RgbLibTransferKind::Inflation => TransferKind::Inflation,
            RgbLibTransferKind::Burn => TransferKind::Burn,
            RgbLibTransferKind::Link => TransferKind::Link,
            RgbLibTransferKind::Mint => TransferKind::Mint,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum TransferStatus {
    WaitingCounterparty,
    WaitingSafeHeight,
    WaitingBroadcast,
    WaitingConfirmations,
    Settled,
    Failed,
    Initiated,
}

impl From<RgbLibTransferStatus> for TransferStatus {
    fn from(s: RgbLibTransferStatus) -> Self {
        match s {
            RgbLibTransferStatus::WaitingCounterparty => TransferStatus::WaitingCounterparty,
            RgbLibTransferStatus::WaitingSafeHeight => TransferStatus::WaitingSafeHeight,
            RgbLibTransferStatus::WaitingBroadcast => TransferStatus::WaitingBroadcast,
            RgbLibTransferStatus::WaitingConfirmations => TransferStatus::WaitingConfirmations,
            RgbLibTransferStatus::Settled => TransferStatus::Settled,
            RgbLibTransferStatus::Failed => TransferStatus::Failed,
            RgbLibTransferStatus::Initiated => TransferStatus::Initiated,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct TransferTransportEndpoint {
    pub endpoint: String,
    pub transport_type: TransportType,
    pub used: bool,
}

impl From<RgbLibTransferTransportEndpoint> for TransferTransportEndpoint {
    fn from(t: RgbLibTransferTransportEndpoint) -> Self {
        TransferTransportEndpoint {
            endpoint: t.endpoint,
            transport_type: t.transport_type.into(),
            used: t.used,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum TransportType {
    JsonRpc,
}

impl From<RgbLibTransportType> for TransportType {
    fn from(t: RgbLibTransportType) -> Self {
        match t {
            RgbLibTransportType::JsonRpc => TransportType::JsonRpc,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum TypeOfAssignment {
    Asset,
    InflationRight,
    LinkRight,
    MintRight,
}

impl From<RgbLibTypeOfAssignment> for TypeOfAssignment {
    fn from(t: RgbLibTypeOfAssignment) -> Self {
        match t {
            RgbLibTypeOfAssignment::Asset => TypeOfAssignment::Asset,
            RgbLibTypeOfAssignment::InflationRight => TypeOfAssignment::InflationRight,
            RgbLibTypeOfAssignment::LinkRight => TypeOfAssignment::LinkRight,
            RgbLibTypeOfAssignment::MintRight => TypeOfAssignment::MintRight,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum TypeOfTransition {
    Inflate,
    Transfer,
    Burn,
    Link,
    Mint,
    TransferInflation,
    TransferLink,
    Propagate,
}

impl From<RgbLibTypeOfTransition> for TypeOfTransition {
    fn from(t: RgbLibTypeOfTransition) -> Self {
        match t {
            RgbLibTypeOfTransition::Inflate => TypeOfTransition::Inflate,
            RgbLibTypeOfTransition::Transfer => TypeOfTransition::Transfer,
            RgbLibTypeOfTransition::Burn => TypeOfTransition::Burn,
            RgbLibTypeOfTransition::Link => TypeOfTransition::Link,
            RgbLibTypeOfTransition::Mint => TypeOfTransition::Mint,
            RgbLibTypeOfTransition::TransferInflation => TypeOfTransition::TransferInflation,
            RgbLibTypeOfTransition::TransferLink => TypeOfTransition::TransferLink,
            RgbLibTypeOfTransition::Propagate => TypeOfTransition::Propagate,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `pending_blinded` BigInt corresponds to a u32
#[napi(object, use_nullable = true)]
pub struct Unspent {
    pub utxo: Utxo,
    pub rgb_allocations: Vec<RgbAllocation>,
    pub pending_blinded: BigInt,
}

impl TryFrom<RgbLibUnspent> for Unspent {
    type Error = napi::Error<String>;
    fn try_from(u: RgbLibUnspent) -> Result<Self> {
        Ok(Unspent {
            utxo: u.utxo.into(),
            rgb_allocations: u
                .rgb_allocations
                .into_iter()
                .map(RgbAllocation::try_from)
                .collect::<Result<Vec<_>>>()?,
            pending_blinded: BigInt::from(u.pending_blinded as u64),
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum UserRole {
    Cosigner,
    WatchOnly,
}

impl From<RgbLibUserRole> for UserRole {
    fn from(r: RgbLibUserRole) -> Self {
        match r {
            RgbLibUserRole::Cosigner => UserRole::Cosigner,
            RgbLibUserRole::WatchOnly => UserRole::WatchOnly,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `btc_amount` BigInt corresponds to a u64
/// - `derivation_index` BigInt corresponds to a u32
#[napi(object, use_nullable = true)]
pub struct Utxo {
    pub outpoint: Outpoint,
    pub btc_amount: BigInt,
    pub colorable: bool,
    pub exists: bool,
    pub derivation_index: Option<BigInt>,
}

impl From<RgbLibUtxo> for Utxo {
    fn from(u: RgbLibUtxo) -> Self {
        Utxo {
            outpoint: u.outpoint.into(),
            btc_amount: BigInt::from(u.btc_amount),
            colorable: u.colorable,
            exists: u.exists,
            derivation_index: u.derivation_index.map(|i| BigInt::from(i as u64)),
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `status` matches the `WitnessValidationStatus` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct ValidatedWitness {
    pub txid: String,
    #[napi(ts_type = "WitnessValidationStatus")]
    pub status: JsonValue,
    pub from_consignment: bool,
}

impl TryFrom<RgbLibValidatedWitness> for ValidatedWitness {
    type Error = napi::Error<String>;
    fn try_from(w: RgbLibValidatedWitness) -> Result<Self> {
        Ok(ValidatedWitness {
            txid: w.txid,
            status: to_value(w.status)?,
            from_consignment: w.from_consignment,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `inspect` matches the `BundleFilter` TS type (see dts-header.d.ts)
#[napi(object, use_nullable = true)]
pub struct ValidationOptions {
    pub bitcoin_network: BitcoinNetwork,
    pub offchain_txid: Option<String>,
    pub expected_asset_id: Option<String>,
    #[napi(ts_type = "BundleFilter | null")]
    pub inspect: Option<JsonValue>,
}

impl TryFrom<ValidationOptions> for RgbLibValidationOptions {
    type Error = napi::Error<String>;
    fn try_from(o: ValidationOptions) -> Result<Self> {
        Ok(RgbLibValidationOptions {
            bitcoin_network: o.bitcoin_network.into(),
            offchain_txid: o.offchain_txid,
            expected_asset_id: o.expected_asset_id,
            inspect: o.inspect.map(from_value).transpose()?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct WalletDescriptors {
    pub colored: String,
    pub vanilla: String,
}

impl From<RgbLibWalletDescriptors> for WalletDescriptors {
    fn from(d: RgbLibWalletDescriptors) -> Self {
        WalletDescriptors {
            colored: d.colored,
            vanilla: d.vanilla,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `max_allocations_per_utxo` BigInt corresponds to a u32
#[napi(object, use_nullable = true)]
pub struct WalletData {
    pub data_dir: String,
    pub bitcoin_network: BitcoinNetwork,
    pub database_type: DatabaseType,
    pub max_allocations_per_utxo: BigInt,
    pub supported_schemas: Vec<AssetSchema>,
    pub allow_reckless_schemas: bool,
    pub address_reuse_vanilla: bool,
    pub address_reuse_colored_auto: bool,
}

impl TryFrom<WalletData> for RgbLibWalletData {
    type Error = napi::Error<String>;
    fn try_from(d: WalletData) -> Result<Self> {
        Ok(RgbLibWalletData {
            data_dir: d.data_dir,
            bitcoin_network: d.bitcoin_network.into(),
            database_type: d.database_type.into(),
            max_allocations_per_utxo: bigint_to_u32(d.max_allocations_per_utxo)?,
            supported_schemas: d.supported_schemas.into_iter().map(Into::into).collect(),
            allow_reckless_schemas: d.allow_reckless_schemas,
            address_reuse_vanilla: d.address_reuse_vanilla,
            address_reuse_colored_auto: d.address_reuse_colored_auto,
        })
    }
}

impl From<RgbLibWalletData> for WalletData {
    fn from(d: RgbLibWalletData) -> Self {
        WalletData {
            data_dir: d.data_dir,
            bitcoin_network: d.bitcoin_network.into(),
            database_type: d.database_type.into(),
            max_allocations_per_utxo: BigInt::from(d.max_allocations_per_utxo as u64),
            supported_schemas: d.supported_schemas.into_iter().map(Into::into).collect(),
            allow_reckless_schemas: d.allow_reckless_schemas,
            address_reuse_vanilla: d.address_reuse_vanilla,
            address_reuse_colored_auto: d.address_reuse_colored_auto,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum WalletTransactionType {
    CreateUtxos,
    Drain,
    SendBtc,
}

impl From<RgbLibWalletTransactionType> for WalletTransactionType {
    fn from(t: RgbLibWalletTransactionType) -> Self {
        match t {
            RgbLibWalletTransactionType::CreateUtxos => WalletTransactionType::CreateUtxos,
            RgbLibWalletTransactionType::Drain => WalletTransactionType::Drain,
            RgbLibWalletTransactionType::SendBtc => WalletTransactionType::SendBtc,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `amount_sat` BigInt corresponds to a u64
/// - `blinding` BigInt corresponds to a u64
#[napi(object, use_nullable = true)]
pub struct WitnessData {
    pub amount_sat: BigInt,
    pub blinding: Option<BigInt>,
}

impl TryFrom<WitnessData> for RgbLibWitnessData {
    type Error = napi::Error<String>;
    fn try_from(w: WitnessData) -> Result<Self> {
        Ok(RgbLibWitnessData {
            amount_sat: bigint_to_u64(w.amount_sat)?,
            blinding: opt_bigint_to_u64(w.blinding)?,
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(object, use_nullable = true)]
pub struct WitnessWithoutProof {
    pub txid: String,
    pub details: String,
}

impl From<RgbLibWitnessWithoutProof> for WitnessWithoutProof {
    fn from(w: RgbLibWitnessWithoutProof) -> Self {
        WitnessWithoutProof {
            txid: w.txid,
            details: w.details,
        }
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi(string_enum)]
pub enum WitnessVersion {
    SegWitV0,
    Taproot,
}

impl From<WitnessVersion> for RgbLibWitnessVersion {
    fn from(wv: WitnessVersion) -> Self {
        match wv {
            WitnessVersion::SegWitV0 => RgbLibWitnessVersion::SegWitV0,
            WitnessVersion::Taproot => RgbLibWitnessVersion::Taproot,
        }
    }
}

impl From<RgbLibWitnessVersion> for WitnessVersion {
    fn from(wv: RgbLibWitnessVersion) -> Self {
        match wv {
            RgbLibWitnessVersion::SegWitV0 => WitnessVersion::SegWitV0,
            RgbLibWitnessVersion::Taproot => WitnessVersion::Taproot,
        }
    }
}

// ---------------------------------------------------------------------------
// Classes
// ---------------------------------------------------------------------------

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - it has no methods: constructing it validates the address
#[napi]
pub struct Address {
    _inner: RgbLibAddress,
}

#[napi]
impl Address {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi(constructor)]
    pub fn new(address_string: String, bitcoin_network: BitcoinNetwork) -> Result<Self> {
        guard(|| {
            RgbLibAddress::new(address_string, bitcoin_network.into())
                .map_err(map_rgb_lib_err)
                .map(|inner| Address { _inner: inner })
        })
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - the constructor parses a cosigner string, `fromData` builds a cosigner
///   from its data
#[napi]
pub struct Cosigner {
    inner: RgbLibCosigner,
}

#[napi]
impl Cosigner {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi(constructor)]
    pub fn new(cosigner_string: String) -> Result<Self> {
        guard(|| {
            cosigner_string
                .parse::<RgbLibCosigner>()
                .map_err(map_rgb_lib_err)
                .map(|inner| Cosigner { inner })
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi(factory)]
    pub fn from_data(data: CosignerData) -> Result<Self> {
        guard(|| {
            Ok(Cosigner {
                inner: data.try_into()?,
            })
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn cosigner_data(&self) -> Result<CosignerData> {
        guard(|| Ok(self.inner.clone().into()))
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn cosigner_string(&self) -> Result<String> {
        guard(|| Ok(self.inner.to_string()))
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub struct Invoice {
    inner: RgbLibInvoice,
}

#[napi]
impl Invoice {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi(constructor)]
    pub fn new(invoice_string: String) -> Result<Self> {
        guard(|| {
            RgbLibInvoice::new(invoice_string)
                .map_err(map_rgb_lib_err)
                .map(|inner| Invoice { inner })
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn invoice_data(&self) -> Result<InvoiceData> {
        guard(|| self.inner.invoice_data().try_into())
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn invoice_string(&self) -> Result<String> {
        guard(|| Ok(self.inner.invoice_string()))
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub struct RecipientInfo {
    inner: RgbLibRecipientInfo,
}

#[napi]
impl RecipientInfo {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi(constructor)]
    pub fn new(recipient_id: String) -> Result<Self> {
        guard(|| {
            RgbLibRecipientInfo::new(recipient_id)
                .map_err(map_rgb_lib_err)
                .map(|inner| RecipientInfo { inner })
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn network(&self) -> Result<BitcoinNetwork> {
        guard(|| Ok(self.inner.network.into()))
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn recipient_type(&self) -> Result<RecipientType> {
        guard(|| Ok(self.inner.recipient_type.into()))
    }
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub struct TransportEndpoint {
    inner: RgbLibTransportEndpoint,
}

#[napi]
impl TransportEndpoint {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi(constructor)]
    pub fn new(transport_endpoint: String) -> Result<Self> {
        guard(|| {
            RgbLibTransportEndpoint::new(transport_endpoint)
                .map_err(map_rgb_lib_err)
                .map(|inner| TransportEndpoint { inner })
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn transport_type(&self) -> Result<TransportType> {
        guard(|| Ok(self.inner.transport_type().into()))
    }
}

// ---------------------------------------------------------------------------
// Wallet helpers
// ---------------------------------------------------------------------------

// The functions and the methods of the wallet classes are async: they return a
// Promise and run rgb-lib on another thread, so that they don't block the event
// loop. napi-rs converts the JS arguments on the main thread, before the call
// starts, and runs the call's future on its tokio runtime, which only awaits:
// rgb-lib itself runs on a thread of its own, out of the tokio runtime, as
// rgb-lib's `block_on` would otherwise spawn a thread for each database query.
// The calls on the same wallet run one at a time, in the order they were made,
// without occupying a thread while waiting, while the calls on different
// wallets run in parallel.

// The rgb-lib wallet of a wallet class and the queue of the calls made on it.
// Each call takes its place in the queue as it's made, on the main thread, and
// runs once the call before it is done. The wallet methods are sync exports
// returning a Promise (an `AsyncBlock`), instead of `async fn`s, because
// napi-rs spawns the future of an `async fn` on its multi-threaded runtime
// before running any of it, so two calls made back to back could start (and
// queue) in either order.
struct WalletCell<W> {
    // `None` once the wallet has been closed. Only the running call locks it
    wallet: Arc<Mutex<Option<W>>>,
    // completes when the last call made is done, which drops its sender
    last_call: Mutex<oneshot::Receiver<()>>,
}

// a panic while a mutex is locked is already handled (see `run_wallet`)
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<W: Send + 'static> WalletCell<W> {
    fn new(wallet: W) -> Self {
        // no call made yet: the sender is dropped right away
        let (_, last_call) = oneshot::channel();
        Self {
            wallet: Arc::new(Mutex::new(Some(wallet))),
            last_call: Mutex::new(last_call),
        }
    }

    // queue `f`, which runs on another thread with the wallet (`None` if it has
    // been closed) once the calls made before are done
    fn queue<T: ToNapiValue + Send + 'static>(
        &self,
        env: &Env,
        f: impl FnOnce(&mut Option<W>) -> Result<T> + Send + 'static,
    ) -> napi::Result<AsyncBlock<Outcome<T>>> {
        // the sender is never used: it is dropped once this call is done, also
        // if it fails to start
        let (done, this_call) = oneshot::channel::<()>();
        let previous_call = std::mem::replace(&mut *lock(&self.last_call), this_call);
        let wallet = self.wallet.clone();
        AsyncBlockBuilder::new(async move {
            let _ = previous_call.await;
            run_blocking(move || {
                let result = f(&mut lock(&wallet));
                drop(done);
                result
            })
            .await
        })
        .build(env)
    }
}

fn wallet_closed_err() -> napi::Error<String> {
    napi::Error::new(
        "WalletClosed".to_string(),
        "The wallet has been closed".to_string(),
    )
}

// The value an async export resolves to. napi-rs rejects the Promise of an
// `async fn` with a `napi::Error<Status>`, whose code can only be one of the
// Node-API statuses, so the async exports always resolve (on the tokio
// runtime) to an `Outcome`, and its conversion to JS (on the main thread)
// turns an error into the JS error with its own code (e.g. `WalletClosed` or
// the rgb-lib error variant name), which napi-rs rejects the Promise with
pub struct Outcome<T>(Result<T>);

impl<T: ToNapiValue> ToNapiValue for Outcome<T> {
    unsafe fn to_napi_value(env: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
        match val.0 {
            Ok(value) => unsafe { T::to_napi_value(env, value) },
            Err(e) => {
                let js_error = unsafe { JsError::from(e).into_value(env) };
                Err(napi::Error::from(unsafe {
                    Unknown::from_raw_unchecked(env, js_error)
                }))
            }
        }
    }
}

// the return type of the `async fn` exports, `promise::Result<Outcome<T>>`:
// napi-rs recognizes a `Result` by its name (so this one is in a module) and
// converts the type in it to JS, while its TypeScript types generation takes
// it from the Rust syntax, so `Outcome<T>` is declared as `T` in
// dts-header.d.ts
mod promise {
    pub type Result<T> = std::result::Result<T, napi::Error>;
}

// The stack size of the threads running rgb-lib. Rust gives new threads 2 MiB,
// while the SWIG bindings ran rgb-lib on the main thread, with 8 MiB on linux
// and macOS: deep recursion (e.g. validating a large consignment) could
// overflow a smaller stack, which aborts the whole process, as a stack overflow
// can't be caught. The memory is only reserved, and used as the stack grows
const RGB_LIB_STACK_SIZE: usize = 8 * 1024 * 1024;

// run `f` on a new thread, catching its panics
async fn run_blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> promise::Result<Outcome<T>> {
    let (sender, receiver) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("rgb-lib".to_string())
        .stack_size(RGB_LIB_STACK_SIZE)
        .spawn(move || {
            let result = std::panic::catch_unwind(AssertUnwindSafe(f))
                .unwrap_or_else(|p| Err(panic_err(p, false)));
            // the receiver is gone only if the call has been dropped
            let _ = sender.send(result);
        });
    let result = match spawned {
        Ok(_) => receiver.await.unwrap_or_else(|_| {
            Err(napi::Error::new(
                Status::GenericFailure.to_string(),
                "The rgb-lib thread exited without a result".to_string(),
            ))
        }),
        Err(e) => Err(napi::Error::new(
            Status::GenericFailure.to_string(),
            format!("Failed to spawn a thread: {e}"),
        )),
    };
    Ok(Outcome(result))
}

// run `f` on the wallet in `cell`, once the previous calls on it are done. A
// panic also closes the wallet, as its state could be inconsistent: it has to
// be created or loaded again (from its data, which rgb-lib writes in
// transactions), like after a restart
fn run_wallet<W: Send + 'static, T: ToNapiValue + Send + 'static>(
    env: &Env,
    cell: &WalletCell<W>,
    f: impl FnOnce(&mut W) -> Result<T> + Send + 'static,
) -> napi::Result<AsyncBlock<Outcome<T>>> {
    cell.queue(env, move |slot| {
        let wallet = slot.as_mut().ok_or_else(wallet_closed_err)?;
        match std::panic::catch_unwind(AssertUnwindSafe(|| f(wallet))) {
            Ok(result) => result,
            Err(p) => {
                // dropping the wallet could panic again, so catch that too
                let closed = std::panic::catch_unwind(AssertUnwindSafe(|| *slot = None)).is_ok();
                Err(panic_err(p, closed))
            }
        }
    })
}

// drop the wallet in `cell`, once the previous calls on it are done, if not
// already closed. Dropping the wallet does I/O, so it runs on another thread
// too
fn close_wallet<W: Send + 'static>(
    env: &Env,
    cell: &WalletCell<W>,
) -> napi::Result<AsyncBlock<Outcome<()>>> {
    cell.queue(env, |slot| {
        slot.take();
        Ok(())
    })
}

// A panic in rgb-lib (or in the bindings) signals a bug. Rust would unwind it
// up to the caller, as the uniffi bindings do (they throw it as an exception),
// but napi-rs can't unwind into Node.js, which aborts the whole process,
// together with whatever else it is doing. So every export catches it and
// throws it as an error with the `Panic` code: the panic message is still
// printed to stderr by the panic hook. The async exports catch it on the thread
// running rgb-lib, the sync ones with `guard`
fn panic_err(payload: Box<dyn std::any::Any + Send>, wallet_closed: bool) -> napi::Error<String> {
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("unknown panic payload");
    let closed = if wallet_closed {
        ", the wallet has been closed"
    } else {
        ""
    };
    napi::Error::new(
        "Panic".to_string(),
        format!("rgb-lib panicked, this is a bug{closed}: {message}"),
    )
}

fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| Err(panic_err(p, false)))
}

// ---------------------------------------------------------------------------
// Wallet
// ---------------------------------------------------------------------------

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - the wallet keeps its data directory locked while it's open: call `close`
///   to release it (e.g. to load the wallet again) instead of waiting for the
///   garbage collector to reclaim the object
#[napi]
pub struct Wallet {
    inner: WalletCell<RgbLibWallet>,
}

// Compile-time assertion that `RgbLibWallet` is `Send`, as the thread running
// each call uses it
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<RgbLibWallet>();
};

#[napi]
impl Wallet {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub async fn create(
        wallet_data: WalletData,
        singlesig_keys: SinglesigKeys,
    ) -> promise::Result<Outcome<Wallet>> {
        run_blocking(move || {
            RgbLibWallet::new(wallet_data.try_into()?, singlesig_keys.try_into()?)
                .map_err(map_rgb_lib_err)
                .map(|inner| Wallet {
                    inner: WalletCell::new(inner),
                })
        })
        .await
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn abort_pending_vanilla_tx(
        &self,
        env: &Env,
        txid: String,
    ) -> napi::Result<AsyncBlock<Outcome<()>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .abort_pending_vanilla_tx(txid)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn backup(
        &self,
        env: &Env,
        backup_path: String,
        password: String,
    ) -> napi::Result<AsyncBlock<Outcome<()>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .backup(&backup_path, &password)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn backup_info(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<bool>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet.backup_info().map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
    /// - `expiration_timestamp` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    /// - `quota` BigInt corresponds to a u32
    #[napi(
        ts_args_type = "online: Online | null, assetId: string | null, assignment: Assignment, receiveAmountPolicy: ReceiveAmountPolicy, expirationTimestamp: bigint, transportEndpoints: Array<string>, minConfirmations: bigint, encryption: Encryption | null, quota: bigint | null"
    )]
    pub fn blind_receive(
        &self,
        env: &Env,
        online: Option<Online>,
        asset_id: Option<String>,
        assignment: JsonValue,
        receive_amount_policy: ReceiveAmountPolicy,
        expiration_timestamp: BigInt,
        transport_endpoints: Vec<String>,
        min_confirmations: BigInt,
        encryption: Option<Encryption>,
        quota: Option<BigInt>,
    ) -> napi::Result<AsyncBlock<Outcome<ReceiveData>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .blind_receive(
                    online.map(RgbLibOnline::try_from).transpose()?,
                    asset_id,
                    from_value(assignment)?,
                    receive_amount_policy.into(),
                    bigint_to_u64(expiration_timestamp)?,
                    transport_endpoints,
                    bigint_to_u8(min_confirmations)?,
                    encryption.map(Into::into),
                    opt_bigint_to_u32(quota)?,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `amount` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn burn(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        amount: BigInt,
        burn_reason: Option<String>,
        fee_rate: BigInt,
        min_confirmations: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .burn(
                    online.try_into()?,
                    asset_id,
                    bigint_to_u64(amount)?,
                    burn_reason,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `amount` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn burn_begin(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        amount: BigInt,
        burn_reason: Option<String>,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<BurnBeginResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .burn_begin(
                    online.try_into()?,
                    asset_id,
                    bigint_to_u64(amount)?,
                    burn_reason,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn burn_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .burn_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// Close the wallet, once the calls already made on it are done, releasing
    /// its resources and the lock on its data directory, so the wallet can be
    /// created or loaded again.
    ///
    /// Any later call on this object rejects with an error with the
    /// `WalletClosed` code. Closing an already closed wallet does nothing.
    #[napi]
    pub fn close(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<()>>> {
        close_wallet(env, &self.inner)
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `num` BigInt corresponds to a u8
    /// - `size` BigInt corresponds to a u32
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn create_utxos(
        &self,
        env: &Env,
        online: Online,
        up_to: bool,
        num: Option<BigInt>,
        size: Option<BigInt>,
        fee_rate: BigInt,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<BigInt>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .create_utxos(
                    online.try_into()?,
                    up_to,
                    opt_bigint_to_u8(num)?,
                    opt_bigint_to_u32(size)?,
                    bigint_to_u64(fee_rate)?,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .map(|n| BigInt::from(n as u64))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `num` BigInt corresponds to a u8
    /// - `size` BigInt corresponds to a u32
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn create_utxos_begin(
        &self,
        env: &Env,
        online: Online,
        up_to: bool,
        num: Option<BigInt>,
        size: Option<BigInt>,
        fee_rate: BigInt,
        skip_sync: bool,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .create_utxos_begin(
                    online.try_into()?,
                    up_to,
                    opt_bigint_to_u8(num)?,
                    opt_bigint_to_u32(size)?,
                    bigint_to_u64(fee_rate)?,
                    skip_sync,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn create_utxos_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<BigInt>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .create_utxos_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
                .map(|n| BigInt::from(n as u64))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `batch_transfer_idx` BigInt corresponds to an i32
    #[napi]
    pub fn delete_transfers(
        &self,
        env: &Env,
        batch_transfer_idx: Option<BigInt>,
        no_asset_only: bool,
    ) -> napi::Result<AsyncBlock<Outcome<bool>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .delete_transfers(opt_bigint_to_i32(batch_transfer_idx)?, no_asset_only)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn drain_to(
        &self,
        env: &Env,
        online: Online,
        address: String,
        fee_rate: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .drain_to(online.try_into()?, address, bigint_to_u64(fee_rate)?)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn drain_to_begin(
        &self,
        env: &Env,
        online: Online,
        address: String,
        fee_rate: BigInt,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .drain_to_begin(
                    online.try_into()?,
                    address,
                    bigint_to_u64(fee_rate)?,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn drain_to_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .drain_to_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn export_contract(
        &self,
        env: &Env,
        asset_id: String,
        destination_dir: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .export_contract(asset_id, destination_dir)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `batch_transfer_idx` BigInt corresponds to an i32
    #[napi]
    pub fn fail_transfers(
        &self,
        env: &Env,
        online: Online,
        batch_transfer_idx: Option<BigInt>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<bool>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .fail_transfers(
                    online.try_into()?,
                    opt_bigint_to_i32(batch_transfer_idx)?,
                    no_asset_only,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn finalize_psbt(
        &self,
        env: &Env,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .finalize_psbt(signed_psbt, None)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_address(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet.get_address().map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_asset_balance(
        &self,
        env: &Env,
        asset_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Balance>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_asset_balance(asset_id)
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_asset_metadata(
        &self,
        env: &Env,
        asset_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Metadata>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_asset_metadata(asset_id)
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_btc_balance(
        &self,
        env: &Env,
        online: Option<Online>,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<BtcBalance>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_btc_balance(online.map(RgbLibOnline::try_from).transpose()?, skip_sync)
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_descriptors(
        &self,
        env: &Env,
    ) -> napi::Result<AsyncBlock<Outcome<WalletDescriptors>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(wallet.get_descriptors().into())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `blocks` BigInt corresponds to a u16
    #[napi]
    pub fn get_fee_estimation(
        &self,
        env: &Env,
        online: Online,
        blocks: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<f64>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_fee_estimation(online.try_into()?, bigint_to_u16(blocks)?)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_keys(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<SinglesigKeys>>> {
        run_wallet(env, &self.inner, move |wallet| Ok(wallet.get_keys().into()))
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_media_dir(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(path_to_string(wallet.get_media_dir()))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_received_mint(
        &self,
        env: &Env,
        recipient_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<ReceivedMint>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_received_mint(recipient_id)
                .map(|m| m.into_iter().map(Into::into).collect())
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_wallet_data(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<WalletData>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(wallet.get_wallet_data().into())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_wallet_dir(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(path_to_string(wallet.get_wallet_dir()))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn go_online(
        &self,
        env: &Env,
        online_options: OnlineOptions,
    ) -> napi::Result<AsyncBlock<Outcome<Online>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .go_online(online_options.try_into()?)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn import_contract(
        &self,
        env: &Env,
        contract_path: String,
        media_file_paths: Vec<String>,
    ) -> napi::Result<AsyncBlock<Outcome<()>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .import_contract(contract_path, media_file_paths)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `inflation_amounts` BigInts correspond to u64s
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn inflate(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<BigInt>,
        fee_rate: BigInt,
        min_confirmations: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inflate(
                    online.try_into()?,
                    asset_id,
                    bigints_to_u64s(inflation_amounts)?,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `inflation_amounts` BigInts correspond to u64s
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn inflate_begin(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<BigInt>,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<InflateBeginResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inflate_begin(
                    online.try_into()?,
                    asset_id,
                    bigints_to_u64s(inflation_amounts)?,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn inflate_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inflate_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `entropy` BigInt corresponds to a u64
    /// - `max_fascia_size` BigInt corresponds to a u64
    /// - `max_bundles` BigInt corresponds to a u32
    #[napi]
    pub fn inspect_fascia(
        &self,
        env: &Env,
        psbt: String,
        fascia_path: String,
        entropy: Option<BigInt>,
        max_fascia_size: BigInt,
        max_bundles: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<RgbInspection>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inspect_fascia(
                    psbt,
                    fascia_path,
                    opt_bigint_to_u64(entropy)?,
                    bigint_to_u64(max_fascia_size)?,
                    bigint_to_u32(max_bundles)?,
                )
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn inspect_psbt(
        &self,
        env: &Env,
        psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<PsbtInspection>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inspect_psbt(psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `mint_rights` BigInt corresponds to a u8
    /// - `chain_id` BigInt corresponds to a u64
    #[napi]
    pub fn issue_asset_bfa(
        &self,
        env: &Env,
        ticker: Option<String>,
        name: String,
        precision: BigInt,
        mint_rights: BigInt,
        chain_id: BigInt,
        contract_address: String,
        reject_list_address: Option<String>,
        link_right: bool,
        linked_from_contract: Option<String>,
        skip_contract_checks: bool,
    ) -> napi::Result<AsyncBlock<Outcome<AssetBFA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_bfa(
                    ticker,
                    name,
                    bigint_to_u8(precision)?,
                    bigint_to_u8(mint_rights)?,
                    bigint_to_u64(chain_id)?,
                    contract_address,
                    reject_list_address,
                    link_right,
                    linked_from_contract,
                    skip_contract_checks,
                )
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `amounts` BigInts correspond to u64s
    #[napi]
    pub fn issue_asset_cfa(
        &self,
        env: &Env,
        name: String,
        details: Option<String>,
        precision: BigInt,
        amounts: Vec<BigInt>,
        file_path: Option<String>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetCFA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_cfa(
                    name,
                    details,
                    bigint_to_u8(precision)?,
                    bigints_to_u64s(amounts)?,
                    file_path,
                )
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `amounts` BigInts correspond to u64s
    /// - `inflation_amounts` BigInts correspond to u64s
    #[napi]
    pub fn issue_asset_ifa(
        &self,
        env: &Env,
        ticker: Option<String>,
        name: String,
        precision: BigInt,
        amounts: Vec<BigInt>,
        inflation_amounts: Vec<BigInt>,
        reject_list_url: Option<String>,
        link_right: bool,
        linked_from_contract: Option<String>,
        skip_contract_checks: bool,
    ) -> napi::Result<AsyncBlock<Outcome<AssetIFA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_ifa(
                    ticker,
                    name,
                    bigint_to_u8(precision)?,
                    bigints_to_u64s(amounts)?,
                    bigints_to_u64s(inflation_amounts)?,
                    reject_list_url,
                    link_right,
                    linked_from_contract,
                    skip_contract_checks,
                )
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `amounts` BigInts correspond to u64s
    #[napi]
    pub fn issue_asset_nia(
        &self,
        env: &Env,
        ticker: String,
        name: String,
        precision: BigInt,
        amounts: Vec<BigInt>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetNIA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_nia(
                    ticker,
                    name,
                    bigint_to_u8(precision)?,
                    bigints_to_u64s(amounts)?,
                )
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    #[napi]
    pub fn issue_asset_uda(
        &self,
        env: &Env,
        ticker: String,
        name: String,
        details: Option<String>,
        precision: BigInt,
        media_file_path: Option<String>,
        attachments_file_paths: Vec<String>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetUDA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_uda(
                    ticker,
                    name,
                    details,
                    bigint_to_u8(precision)?,
                    media_file_path,
                    attachments_file_paths,
                )
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn link(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        skip_contract_checks: bool,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .link(
                    online.try_into()?,
                    asset_id,
                    linked_to_contract,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    skip_contract_checks,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn link_begin(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        linked_to_contract: String,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        skip_contract_checks: bool,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<LinkBeginResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .link_begin(
                    online.try_into()?,
                    asset_id,
                    linked_to_contract,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    skip_contract_checks,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn link_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .link_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_assets(
        &self,
        env: &Env,
        filter_asset_schemas: Vec<AssetSchema>,
    ) -> napi::Result<AsyncBlock<Outcome<Assets>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_assets(filter_asset_schemas.into_iter().map(Into::into).collect())
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_pending_vanilla_txs(
        &self,
        env: &Env,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<PendingVanillaTx>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_pending_vanilla_txs()
                .map_err(map_rgb_lib_err)
                .map(|t| t.into_iter().map(Into::into).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_rejected_allocations(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<RejectedAllocation>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_rejected_allocations(online.try_into()?, asset_id)
                .map_err(map_rgb_lib_err)
                .and_then(|r| r.into_iter().map(RejectedAllocation::try_from).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_transactions(
        &self,
        env: &Env,
        online: Option<Online>,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<Transaction>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_transactions(online.map(RgbLibOnline::try_from).transpose()?, skip_sync)
                .map_err(map_rgb_lib_err)
                .map(|res| res.into_iter().map(Into::into).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `asset_filter` matches the `AssetFilter` TS type (see dts-header.d.ts)
    /// - `scope` matches the `TransferScope` TS type (see dts-header.d.ts), `null` meaning `"All"`
    #[napi(ts_args_type = "assetFilter: AssetFilter, scope: TransferScope | null")]
    pub fn list_transfers(
        &self,
        env: &Env,
        asset_filter: JsonValue,
        scope: Option<JsonValue>,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<Transfer>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            let scope = match scope {
                Some(s) => from_value(s)?,
                None => RgbLibTransferScope::All,
            };
            wallet
                .list_transfers(from_value(asset_filter)?, scope)
                .map_err(map_rgb_lib_err)
                .and_then(|r| r.into_iter().map(Transfer::try_from).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_unspents(
        &self,
        env: &Env,
        online: Option<Online>,
        settled_only: bool,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<Unspent>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_unspents(
                    online.map(RgbLibOnline::try_from).transpose()?,
                    settled_only,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .and_then(|r| r.into_iter().map(Unspent::try_from).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub async fn load(
        data_dir: String,
        master_fingerprint: String,
        mnemonic: Option<String>,
    ) -> promise::Result<Outcome<Wallet>> {
        run_blocking(move || {
            RgbLibWallet::load(&data_dir, &master_fingerprint, mnemonic)
                .map_err(map_rgb_lib_err)
                .map(|inner| Wallet {
                    inner: WalletCell::new(inner),
                })
        })
        .await
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `before_block` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn mint_begin(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        recipient: Recipient,
        before_block: BigInt,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        sender_transport_endpoint: String,
    ) -> napi::Result<AsyncBlock<Outcome<MintBeginResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .mint_begin(
                    online.try_into()?,
                    asset_id,
                    recipient.try_into()?,
                    bigint_to_u64(before_block)?,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    sender_transport_endpoint,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn mint_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .mint_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn provide_out_of_band_ack(
        &self,
        env: &Env,
        online: Online,
        recipient_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Option<OperationResult>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .provide_out_of_band_ack(online.try_into()?, recipient_id)
                .map_err(map_rgb_lib_err)
                .map(|r| r.map(Into::into))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - returns a record keyed by stringified i32 indices
    #[napi]
    pub fn provide_out_of_band_consignment(
        &self,
        env: &Env,
        online: Online,
        consignment_path: String,
        media_file_paths: Vec<String>,
    ) -> napi::Result<AsyncBlock<Outcome<HashMap<String, RefreshedTransfer>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .provide_out_of_band_consignment(
                    online.try_into()?,
                    consignment_path,
                    media_file_paths,
                )
                .map_err(map_rgb_lib_err)
                .map(refresh_result_to_js)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - returns a record keyed by stringified i32 indices
    #[napi]
    pub fn refresh(
        &self,
        env: &Env,
        online: Online,
        asset_id: Option<String>,
        filter: Vec<RefreshFilter>,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<HashMap<String, RefreshedTransfer>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .refresh(
                    online.try_into()?,
                    asset_id,
                    filter.into_iter().map(Into::into).collect(),
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .map(refresh_result_to_js)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    /// - `expiration_timestamp` BigInt corresponds to a u64
    #[napi]
    pub fn send(
        &self,
        env: &Env,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        expiration_timestamp: BigInt,
        sender_transport_endpoint: Option<String>,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send(
                    online.try_into()?,
                    recipient_map_to_rgb(recipient_map)?,
                    donation,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    bigint_to_u64(expiration_timestamp)?,
                    sender_transport_endpoint,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    /// - `expiration_timestamp` BigInt corresponds to a u64
    #[napi]
    pub fn send_begin(
        &self,
        env: &Env,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        expiration_timestamp: BigInt,
        sender_transport_endpoint: Option<String>,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<SendBeginResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_begin(
                    online.try_into()?,
                    recipient_map_to_rgb(recipient_map)?,
                    donation,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    bigint_to_u64(expiration_timestamp)?,
                    sender_transport_endpoint,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn send_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<OperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `amount` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn send_btc(
        &self,
        env: &Env,
        online: Online,
        address: String,
        amount: BigInt,
        fee_rate: BigInt,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_btc(
                    online.try_into()?,
                    address,
                    bigint_to_u64(amount)?,
                    bigint_to_u64(fee_rate)?,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `amount` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn send_btc_begin(
        &self,
        env: &Env,
        online: Online,
        address: String,
        amount: BigInt,
        fee_rate: BigInt,
        skip_sync: bool,
        dry_run: bool,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_btc_begin(
                    online.try_into()?,
                    address,
                    bigint_to_u64(amount)?,
                    bigint_to_u64(fee_rate)?,
                    skip_sync,
                    dry_run,
                )
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn send_btc_end(
        &self,
        env: &Env,
        online: Online,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_btc_end(online.try_into()?, signed_psbt)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn sign_psbt(
        &self,
        env: &Env,
        unsigned_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .sign_psbt(unsigned_psbt, None)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn sync(
        &self,
        env: &Env,
        online: Online,
        options: SyncOptions,
    ) -> napi::Result<AsyncBlock<Outcome<()>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .sync(online.try_into()?, options.try_into()?)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
    /// - `expiration_timestamp` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    /// - `quota` BigInt corresponds to a u32
    #[napi(
        ts_args_type = "online: Online | null, assetId: string | null, assignment: Assignment, receiveAmountPolicy: ReceiveAmountPolicy, expirationTimestamp: bigint, transportEndpoints: Array<string>, minConfirmations: bigint, encryption: Encryption | null, quota: bigint | null, address: string | null"
    )]
    pub fn witness_receive(
        &self,
        env: &Env,
        online: Option<Online>,
        asset_id: Option<String>,
        assignment: JsonValue,
        receive_amount_policy: ReceiveAmountPolicy,
        expiration_timestamp: BigInt,
        transport_endpoints: Vec<String>,
        min_confirmations: BigInt,
        encryption: Option<Encryption>,
        quota: Option<BigInt>,
        address: Option<String>,
    ) -> napi::Result<AsyncBlock<Outcome<ReceiveData>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .witness_receive(
                    online.map(RgbLibOnline::try_from).transpose()?,
                    asset_id,
                    from_value(assignment)?,
                    receive_amount_policy.into(),
                    bigint_to_u64(expiration_timestamp)?,
                    transport_endpoints,
                    bigint_to_u8(min_confirmations)?,
                    encryption.map(Into::into),
                    opt_bigint_to_u32(quota)?,
                    address,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }
}

// ---------------------------------------------------------------------------
// MultisigWallet
// ---------------------------------------------------------------------------

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - the wallet keeps its data directory locked while it's open: call `close`
///   to release it instead of waiting for the garbage collector to reclaim the
///   object
#[napi]
pub struct MultisigWallet {
    inner: WalletCell<RgbLibMultisigWallet>,
}

// see the equivalent assertion for `Wallet`
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<RgbLibMultisigWallet>();
};

#[napi]
impl MultisigWallet {
    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub async fn create(
        wallet_data: WalletData,
        keys: MultisigKeys,
    ) -> promise::Result<Outcome<MultisigWallet>> {
        run_blocking(move || {
            RgbLibMultisigWallet::new(wallet_data.try_into()?, keys.try_into()?)
                .map_err(map_rgb_lib_err)
                .map(|inner| MultisigWallet {
                    inner: WalletCell::new(inner),
                })
        })
        .await
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn backup(
        &self,
        env: &Env,
        backup_path: String,
        password: String,
    ) -> napi::Result<AsyncBlock<Outcome<()>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .backup(&backup_path, &password)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn backup_info(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<bool>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet.backup_info().map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
    /// - `expiration_timestamp` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi(
        ts_args_type = "online: Online, assetId: string | null, assignment: Assignment, receiveAmountPolicy: ReceiveAmountPolicy, expirationTimestamp: bigint, transportEndpoints: Array<string>, minConfirmations: bigint, encryption: Encryption | null"
    )]
    pub fn blind_receive(
        &self,
        env: &Env,
        online: Online,
        asset_id: Option<String>,
        assignment: JsonValue,
        receive_amount_policy: ReceiveAmountPolicy,
        expiration_timestamp: BigInt,
        transport_endpoints: Vec<String>,
        min_confirmations: BigInt,
        encryption: Option<Encryption>,
    ) -> napi::Result<AsyncBlock<Outcome<ReceiveData>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .blind_receive(
                    online.try_into()?,
                    asset_id,
                    from_value(assignment)?,
                    receive_amount_policy.into(),
                    bigint_to_u64(expiration_timestamp)?,
                    transport_endpoints,
                    bigint_to_u8(min_confirmations)?,
                    encryption.map(Into::into),
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `amount` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn burn_init(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        amount: BigInt,
        burn_reason: Option<String>,
        fee_rate: BigInt,
        min_confirmations: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<InitOperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .burn_init(
                    online.try_into()?,
                    asset_id,
                    bigint_to_u64(amount)?,
                    burn_reason,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// Close the wallet, once the calls already made on it are done, releasing
    /// its resources and the lock on its data directory, so the wallet can be
    /// created or loaded again.
    ///
    /// Any later call on this object rejects with an error with the
    /// `WalletClosed` code. Closing an already closed wallet does nothing.
    #[napi]
    pub fn close(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<()>>> {
        close_wallet(env, &self.inner)
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `num` BigInt corresponds to a u8
    /// - `size` BigInt corresponds to a u32
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn create_utxos_init(
        &self,
        env: &Env,
        online: Online,
        up_to: bool,
        num: Option<BigInt>,
        size: Option<BigInt>,
        fee_rate: BigInt,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<InitOperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .create_utxos_init(
                    online.try_into()?,
                    up_to,
                    opt_bigint_to_u8(num)?,
                    opt_bigint_to_u32(size)?,
                    bigint_to_u64(fee_rate)?,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `batch_transfer_idx` BigInt corresponds to an i32
    #[napi]
    pub fn delete_transfers(
        &self,
        env: &Env,
        batch_transfer_idx: Option<BigInt>,
        no_asset_only: bool,
    ) -> napi::Result<AsyncBlock<Outcome<bool>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .delete_transfers(opt_bigint_to_i32(batch_transfer_idx)?, no_asset_only)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn export_contract(
        &self,
        env: &Env,
        asset_id: String,
        destination_dir: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .export_contract(asset_id, destination_dir)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `batch_transfer_idx` BigInt corresponds to an i32
    #[napi]
    pub fn fail_transfers(
        &self,
        env: &Env,
        online: Online,
        batch_transfer_idx: Option<BigInt>,
        no_asset_only: bool,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<bool>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .fail_transfers(
                    online.try_into()?,
                    opt_bigint_to_i32(batch_transfer_idx)?,
                    no_asset_only,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn finalize_psbt(
        &self,
        env: &Env,
        signed_psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .finalize_psbt(signed_psbt, None)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_address(
        &self,
        env: &Env,
        online: Online,
    ) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_address(online.try_into()?)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_asset_balance(
        &self,
        env: &Env,
        asset_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Balance>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_asset_balance(asset_id)
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_asset_metadata(
        &self,
        env: &Env,
        asset_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Metadata>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_asset_metadata(asset_id)
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_btc_balance(
        &self,
        env: &Env,
        online: Option<Online>,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<BtcBalance>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_btc_balance(online.map(RgbLibOnline::try_from).transpose()?, skip_sync)
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_descriptors(
        &self,
        env: &Env,
    ) -> napi::Result<AsyncBlock<Outcome<WalletDescriptors>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(wallet.get_descriptors().into())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `blocks` BigInt corresponds to a u16
    #[napi]
    pub fn get_fee_estimation(
        &self,
        env: &Env,
        online: Online,
        blocks: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<f64>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_fee_estimation(online.try_into()?, bigint_to_u16(blocks)?)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_keys(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<MultisigKeys>>> {
        run_wallet(env, &self.inner, move |wallet| Ok(wallet.get_keys().into()))
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - returns a BigInt corresponding to an i32
    #[napi]
    pub fn get_local_last_processed_operation_idx(
        &self,
        env: &Env,
    ) -> napi::Result<AsyncBlock<Outcome<BigInt>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_local_last_processed_operation_idx()
                .map_err(map_rgb_lib_err)
                .map(|i| BigInt::from(i as i64))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_media_dir(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(path_to_string(wallet.get_media_dir()))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_received_mint(
        &self,
        env: &Env,
        recipient_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<ReceivedMint>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .get_received_mint(recipient_id)
                .map(|m| m.into_iter().map(Into::into).collect())
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_wallet_data(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<WalletData>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(wallet.get_wallet_data().into())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn get_wallet_dir(&self, env: &Env) -> napi::Result<AsyncBlock<Outcome<String>>> {
        run_wallet(env, &self.inner, move |wallet| {
            Ok(path_to_string(wallet.get_wallet_dir()))
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn go_online(
        &self,
        env: &Env,
        online_options: OnlineOptions,
        multisig_online_options: MultisigOnlineOptions,
    ) -> napi::Result<AsyncBlock<Outcome<Online>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .go_online(online_options.try_into()?, multisig_online_options.into())
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn hub_info(
        &self,
        env: &Env,
        online: Online,
    ) -> napi::Result<AsyncBlock<Outcome<HubInfo>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .hub_info(online.try_into()?)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `inflation_amounts` BigInts correspond to u64s
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi]
    pub fn inflate_init(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
        inflation_amounts: Vec<BigInt>,
        fee_rate: BigInt,
        min_confirmations: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<InitOperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inflate_init(
                    online.try_into()?,
                    asset_id,
                    bigints_to_u64s(inflation_amounts)?,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `entropy` BigInt corresponds to a u64
    /// - `max_fascia_size` BigInt corresponds to a u64
    /// - `max_bundles` BigInt corresponds to a u32
    #[napi]
    pub fn inspect_fascia(
        &self,
        env: &Env,
        psbt: String,
        fascia_path: String,
        entropy: Option<BigInt>,
        max_fascia_size: BigInt,
        max_bundles: BigInt,
    ) -> napi::Result<AsyncBlock<Outcome<RgbInspection>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inspect_fascia(
                    psbt,
                    fascia_path,
                    opt_bigint_to_u64(entropy)?,
                    bigint_to_u64(max_fascia_size)?,
                    bigint_to_u32(max_bundles)?,
                )
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn inspect_psbt(
        &self,
        env: &Env,
        psbt: String,
    ) -> napi::Result<AsyncBlock<Outcome<PsbtInspection>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .inspect_psbt(psbt)
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `amounts` BigInts correspond to u64s
    #[napi]
    pub fn issue_asset_cfa(
        &self,
        env: &Env,
        online: Online,
        name: String,
        details: Option<String>,
        precision: BigInt,
        amounts: Vec<BigInt>,
        file_path: Option<String>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetCFA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_cfa(
                    online.try_into()?,
                    name,
                    details,
                    bigint_to_u8(precision)?,
                    bigints_to_u64s(amounts)?,
                    file_path,
                )
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `amounts` BigInts correspond to u64s
    /// - `inflation_amounts` BigInts correspond to u64s
    #[napi]
    pub fn issue_asset_ifa(
        &self,
        env: &Env,
        online: Online,
        ticker: Option<String>,
        name: String,
        precision: BigInt,
        amounts: Vec<BigInt>,
        inflation_amounts: Vec<BigInt>,
        reject_list_url: Option<String>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetIFA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_ifa(
                    online.try_into()?,
                    ticker,
                    name,
                    bigint_to_u8(precision)?,
                    bigints_to_u64s(amounts)?,
                    bigints_to_u64s(inflation_amounts)?,
                    reject_list_url,
                )
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    /// - `amounts` BigInts correspond to u64s
    #[napi]
    pub fn issue_asset_nia(
        &self,
        env: &Env,
        online: Online,
        ticker: String,
        name: String,
        precision: BigInt,
        amounts: Vec<BigInt>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetNIA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_nia(
                    online.try_into()?,
                    ticker,
                    name,
                    bigint_to_u8(precision)?,
                    bigints_to_u64s(amounts)?,
                )
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `precision` BigInt corresponds to a u8
    #[napi]
    pub fn issue_asset_uda(
        &self,
        env: &Env,
        online: Online,
        ticker: String,
        name: String,
        details: Option<String>,
        precision: BigInt,
        media_file_path: Option<String>,
        attachments_file_paths: Vec<String>,
    ) -> napi::Result<AsyncBlock<Outcome<AssetUDA>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .issue_asset_uda(
                    online.try_into()?,
                    ticker,
                    name,
                    details,
                    bigint_to_u8(precision)?,
                    media_file_path,
                    attachments_file_paths,
                )
                .map(Into::into)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_assets(
        &self,
        env: &Env,
        filter_asset_schemas: Vec<AssetSchema>,
    ) -> napi::Result<AsyncBlock<Outcome<Assets>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_assets(filter_asset_schemas.into_iter().map(Into::into).collect())
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_rejected_allocations(
        &self,
        env: &Env,
        online: Online,
        asset_id: String,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<RejectedAllocation>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_rejected_allocations(online.try_into()?, asset_id)
                .map_err(map_rgb_lib_err)
                .and_then(|r| r.into_iter().map(RejectedAllocation::try_from).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_transactions(
        &self,
        env: &Env,
        online: Option<Online>,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<Transaction>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_transactions(online.map(RgbLibOnline::try_from).transpose()?, skip_sync)
                .map_err(map_rgb_lib_err)
                .map(|res| res.into_iter().map(Into::into).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `asset_filter` matches the `AssetFilter` TS type (see dts-header.d.ts)
    /// - `scope` matches the `TransferScope` TS type (see dts-header.d.ts), `null` meaning `"All"`
    #[napi(ts_args_type = "assetFilter: AssetFilter, scope: TransferScope | null")]
    pub fn list_transfers(
        &self,
        env: &Env,
        asset_filter: JsonValue,
        scope: Option<JsonValue>,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<Transfer>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            let scope = match scope {
                Some(s) => from_value(s)?,
                None => RgbLibTransferScope::All,
            };
            wallet
                .list_transfers(from_value(asset_filter)?, scope)
                .map_err(map_rgb_lib_err)
                .and_then(|r| r.into_iter().map(Transfer::try_from).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn list_unspents(
        &self,
        env: &Env,
        online: Option<Online>,
        settled_only: bool,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<Vec<Unspent>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .list_unspents(
                    online.map(RgbLibOnline::try_from).transpose()?,
                    settled_only,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .and_then(|r| r.into_iter().map(Unspent::try_from).collect())
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - returns a record keyed by stringified i32 indices
    #[napi]
    pub fn refresh(
        &self,
        env: &Env,
        online: Online,
        asset_id: Option<String>,
        filter: Vec<RefreshFilter>,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<HashMap<String, RefreshedTransfer>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .refresh(
                    online.try_into()?,
                    asset_id,
                    filter.into_iter().map(Into::into).collect(),
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .map(refresh_result_to_js)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `operation_idx` BigInt corresponds to an i32
    /// - `respond_to_operation` matches the `RespondToOperation` TS type (see
    ///   dts-header.d.ts)
    #[napi(
        ts_args_type = "online: Online, operationIdx: bigint, respondToOperation: RespondToOperation"
    )]
    pub fn respond_to_operation(
        &self,
        env: &Env,
        online: Online,
        operation_idx: BigInt,
        respond_to_operation: JsonValue,
    ) -> napi::Result<AsyncBlock<Outcome<OperationInfo>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .respond_to_operation(
                    online.try_into()?,
                    bigint_to_i32(operation_idx)?,
                    from_value(respond_to_operation)?,
                )
                .map_err(map_rgb_lib_err)?
                .try_into()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `amount` BigInt corresponds to a u64
    /// - `fee_rate` BigInt corresponds to a u64
    #[napi]
    pub fn send_btc_init(
        &self,
        env: &Env,
        online: Online,
        address: String,
        amount: BigInt,
        fee_rate: BigInt,
        skip_sync: bool,
    ) -> napi::Result<AsyncBlock<Outcome<InitOperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_btc_init(
                    online.try_into()?,
                    address,
                    bigint_to_u64(amount)?,
                    bigint_to_u64(fee_rate)?,
                    skip_sync,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `fee_rate` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    /// - `expiration_timestamp` BigInt corresponds to a u64
    #[napi]
    pub fn send_init(
        &self,
        env: &Env,
        online: Online,
        recipient_map: HashMap<String, Vec<Recipient>>,
        donation: bool,
        fee_rate: BigInt,
        min_confirmations: BigInt,
        expiration_timestamp: BigInt,
        sender_transport_endpoint: String,
    ) -> napi::Result<AsyncBlock<Outcome<InitOperationResult>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .send_init(
                    online.try_into()?,
                    recipient_map_to_rgb(recipient_map)?,
                    donation,
                    bigint_to_u64(fee_rate)?,
                    bigint_to_u8(min_confirmations)?,
                    bigint_to_u64(expiration_timestamp)?,
                    sender_transport_endpoint,
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn sync(
        &self,
        env: &Env,
        online: Online,
        options: SyncOptions,
    ) -> napi::Result<AsyncBlock<Outcome<()>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .sync(online.try_into()?, options.try_into()?)
                .map_err(map_rgb_lib_err)
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    #[napi]
    pub fn sync_with_hub(
        &self,
        env: &Env,
        online: Online,
    ) -> napi::Result<AsyncBlock<Outcome<Option<OperationInfo>>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .sync_with_hub(online.try_into()?)
                .map_err(map_rgb_lib_err)?
                .map(TryInto::try_into)
                .transpose()
        })
    }

    /// See docs at https://docs.rs/rgb-lib and select the correct version.
    ///
    /// N-API specific details:
    /// - `assignment` matches the `Assignment` TS type (see dts-header.d.ts)
    /// - `expiration_timestamp` BigInt corresponds to a u64
    /// - `min_confirmations` BigInt corresponds to a u8
    #[napi(
        ts_args_type = "online: Online, assetId: string | null, assignment: Assignment, receiveAmountPolicy: ReceiveAmountPolicy, expirationTimestamp: bigint, transportEndpoints: Array<string>, minConfirmations: bigint, encryption: Encryption | null"
    )]
    pub fn witness_receive(
        &self,
        env: &Env,
        online: Online,
        asset_id: Option<String>,
        assignment: JsonValue,
        receive_amount_policy: ReceiveAmountPolicy,
        expiration_timestamp: BigInt,
        transport_endpoints: Vec<String>,
        min_confirmations: BigInt,
        encryption: Option<Encryption>,
    ) -> napi::Result<AsyncBlock<Outcome<ReceiveData>>> {
        run_wallet(env, &self.inner, move |wallet| {
            wallet
                .witness_receive(
                    online.try_into()?,
                    asset_id,
                    from_value(assignment)?,
                    receive_amount_policy.into(),
                    bigint_to_u64(expiration_timestamp)?,
                    transport_endpoints,
                    bigint_to_u8(min_confirmations)?,
                    encryption.map(Into::into),
                )
                .map_err(map_rgb_lib_err)
                .map(Into::into)
        })
    }
}

// ---------------------------------------------------------------------------
// Free functions
// ---------------------------------------------------------------------------

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `bitcoind_auth` matches the `BitcoindAuth` TS type (see dts-header.d.ts)
#[napi(
    ts_args_type = "indexerUrl: string, bitcoindAuth: BitcoindAuth | null, bitcoinNetwork: BitcoinNetwork"
)]
pub async fn check_indexer_url(
    indexer_url: String,
    bitcoind_auth: Option<JsonValue>,
    bitcoin_network: BitcoinNetwork,
) -> promise::Result<Outcome<IndexerProtocol>> {
    run_blocking(move || {
        let bitcoind_auth: Option<RgbLibBitcoindAuth> =
            bitcoind_auth.map(from_value).transpose()?;
        rgb_lib::wallet::check_indexer_url(
            &indexer_url,
            bitcoind_auth.as_ref(),
            bitcoin_network.into(),
        )
        .map_err(map_rgb_lib_err)
        .map(Into::into)
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `indexer_config` matches the `IndexerConfig` TS type (see dts-header.d.ts)
#[napi(ts_args_type = "consignmentPath: string, indexerConfig: IndexerConfig")]
pub async fn fill_spv_proofs(
    consignment_path: String,
    indexer_config: JsonValue,
) -> promise::Result<Outcome<SpvProofFill>> {
    run_blocking(move || {
        let indexer_config: RgbLibIndexerConfig = from_value(indexer_config)?;
        rgb_lib::no_wallet::fill_spv_proofs(&consignment_path, &indexer_config)
            .map_err(map_rgb_lib_err)
            .map(Into::into)
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub async fn generate_keys(
    bitcoin_network: BitcoinNetwork,
    witness_version: WitnessVersion,
) -> promise::Result<Outcome<Keys>> {
    run_blocking(move || {
        Ok(rgb_lib::keys::generate_keys(bitcoin_network.into(), witness_version.into()).into())
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `bundle_filter` matches the `BundleFilter` TS type (see dts-header.d.ts)
#[napi(ts_args_type = "consignmentPath: string, bundleFilter: BundleFilter")]
pub async fn inspect_consignment(
    consignment_path: String,
    bundle_filter: JsonValue,
) -> promise::Result<Outcome<ConsignmentInspection>> {
    run_blocking(move || {
        let bundle_filter: RgbLibBundleFilter = from_value(bundle_filter)?;
        rgb_lib::no_wallet::inspect_consignment(consignment_path, bundle_filter)
            .map_err(map_rgb_lib_err)?
            .try_into()
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `entropy` BigInt corresponds to a u64
/// - `max_fascia_size` BigInt corresponds to a u64
/// - `max_bundles` BigInt corresponds to a u32
#[napi(
    ts_args_type = "psbt: string, fasciaPath: string, entropy: bigint | null, maxFasciaSize: bigint, maxBundles: bigint, bitcoinNetwork: BitcoinNetwork, assetSchemas: Record<string, AssetSchema> | null"
)]
pub async fn inspect_fascia(
    psbt: String,
    fascia_path: String,
    entropy: Option<BigInt>,
    max_fascia_size: BigInt,
    max_bundles: BigInt,
    bitcoin_network: BitcoinNetwork,
    asset_schemas: Option<HashMap<String, AssetSchema>>,
) -> promise::Result<Outcome<RgbInspection>> {
    run_blocking(move || {
        rgb_lib::no_wallet::inspect_fascia(
            psbt,
            fascia_path,
            opt_bigint_to_u64(entropy)?,
            bigint_to_u64(max_fascia_size)?,
            bigint_to_u32(max_bundles)?,
            bitcoin_network.into(),
            asset_schemas.map(|m| m.into_iter().map(|(k, v)| (k, v.into())).collect()),
        )
        .map_err(map_rgb_lib_err)?
        .try_into()
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub async fn invoice_data(invoice_string: String) -> promise::Result<Outcome<InvoiceData>> {
    run_blocking(move || {
        RgbLibInvoice::new(invoice_string)
            .map_err(map_rgb_lib_err)?
            .invoice_data()
            .try_into()
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub async fn restore_backup(
    backup_path: String,
    password: String,
    target_dir: String,
) -> promise::Result<Outcome<()>> {
    run_blocking(move || {
        rgb_lib::wallet::restore_backup(&backup_path, &password, &target_dir)
            .map_err(map_rgb_lib_err)
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
#[napi]
pub async fn restore_keys(
    bitcoin_network: BitcoinNetwork,
    mnemonic: String,
    witness_version: WitnessVersion,
) -> promise::Result<Outcome<Keys>> {
    run_blocking(move || {
        rgb_lib::keys::restore_keys(bitcoin_network.into(), mnemonic, witness_version.into())
            .map_err(map_rgb_lib_err)
            .map(Into::into)
    })
    .await
}

/// See docs at https://docs.rs/rgb-lib and select the correct version.
///
/// N-API specific details:
/// - `indexer_config` matches the `IndexerConfig` TS type (see dts-header.d.ts)
/// - `evm_rpc_urls` keys are stringified u64 EIP-155 chain IDs
/// - `min_confirmations` BigInt corresponds to a u8
#[napi(
    ts_args_type = "consignmentPath: string, indexerConfig: IndexerConfig, evmRpcUrls: Record<string, string>, minConfirmations: bigint | null, options: ValidationOptions"
)]
pub async fn validate_consignment(
    consignment_path: String,
    indexer_config: JsonValue,
    evm_rpc_urls: HashMap<String, String>,
    min_confirmations: Option<BigInt>,
    options: ValidationOptions,
) -> promise::Result<Outcome<ConsignmentValidation>> {
    run_blocking(move || {
        let indexer_config: RgbLibIndexerConfig = from_value(indexer_config)?;
        let evm_rpc_urls = evm_rpc_urls
            .into_iter()
            .map(|(k, v)| Ok((str_to_u64(&k)?, v)))
            .collect::<Result<HashMap<_, _>>>()?;
        rgb_lib::no_wallet::validate_consignment(
            &consignment_path,
            &indexer_config,
            &evm_rpc_urls,
            opt_bigint_to_u8(min_confirmations)?,
            &options.try_into()?,
        )
        .map_err(map_rgb_lib_err)?
        .try_into()
    })
    .await
}
