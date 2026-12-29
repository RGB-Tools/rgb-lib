// the [Symbol.asyncDispose] declarations below need the disposable types,
// which consumers may not have (e.g. targeting ES2022 without the Node.js types)
/// <reference lib="esnext.disposable" />

/* eslint-disable */

// ---------------------------------------------------------------------------
// Hand-written types prepended to rgb-lib-napi's auto-generated index.d.ts
// (wired via the `napi.dtsHeaderFile` field in package.json).
//
// rgb-lib has enums-with-associated-data that `#[napi]` can't represent
// directly, so the corresponding fields and method parameters use
// `JsonValue` (a `serde_json::Value` wrapper) and `#[napi(ts_type = "...")]` /
// `#[napi(ts_args_type = "...")]` point at the names below. The runtime JSON
// shape matches rgb-lib's serde format (externally-tagged).
//
// Their integers are `bigint` values, both as input and as output, like all
// the other integers of the API: JS numbers are rejected, as they can't hold
// all the 64-bit values exactly.
// ---------------------------------------------------------------------------

// The async functions and methods resolve to an `Outcome<T>`, which is just the
// value they return: the Rust side wraps it to reject with the right error
// code, and the generated types take the type from the Rust syntax.
export type Outcome<T> = T;

export type Assignment =
  | "NonFungible"
  | "LinkRight"
  | "MintRight"
  | "Any"
  | { Fungible: bigint }
  | { InflationRight: bigint };

export type SyncKeychain =
  | "Colored"
  | { Vanilla: { lookback: bigint } };

export type BitcoindAuth =
  | { UserPass: { username: string; password: string } }
  | { CookieFile: { path: string } };

export type IndexerConfig =
  | { Bitcoind: { url: string; auth: BitcoindAuth } }
  | { Electrum: { url: string } }
  | { Esplora: { url: string } }
  | { Waterfalls: { url: string } };

export type AssetFilter = "AnyOrNone" | "None" | { Id: string };

export type TransferScope =
  | "All"
  | { Txid: string }
  | { BatchTransfer: bigint };

export type BundleFilter = "All" | "Terminals" | { Witness: string };

export type TransitionGlobal =
  | { IssuedSupply: bigint }
  | { BurnedAsset: bigint }
  | { BurnedInflation: bigint }
  | { BurnReason: string }
  | { LinkedToContract: string };

export type TransitionMetadata =
  | { AllowedInflation: bigint }
  | { BeforeBlock: bigint };

export type WitnessValidationStatus =
  | { mined: { height: bigint; timestamp: bigint; blockHash: string | null } }
  | "tentative"
  | "ignored"
  | "archived";

export type ValidationWarning =
  | { unsafeHistory: { txids: Array<string> } }
  | { invalidSpvProof: { bundleId: string; txid: string } }
  | { other: { details: string } };

export type RgbEvmContractInfo = { chainId: bigint; address: string };

export type RgbBridgeLocationInfo = { Evm: RgbEvmContractInfo };

export type RgbRejectListInfo = { Url: string } | { Evm: RgbEvmContractInfo };

export type RespondToOperation = { Ack: string } | "Nack";

export type MultisigVotingStatus = {
  ackedBy: Array<string>;
  nackedBy: Array<string>;
  threshold: bigint;
  myResponse: boolean | null;
};

export type OperationSendDetails = {
  fasciaPath: string | null;
  minConfirmations: bigint;
  entropy: bigint;
  isDonation: boolean;
};

export type OperationInflateDetails = {
  fasciaPath: string | null;
  minConfirmations: bigint;
  entropy: bigint;
};

export type OperationBurnDetails = {
  fasciaPath: string | null;
  minConfirmations: bigint;
  entropy: bigint;
  burnReason: string | null;
};

export type OperationReceiveData = {
  invoice: string;
  recipientId: string;
  expirationTimestamp: bigint;
  batchTransferIdx: bigint;
  publicKey: string;
  address: string | null;
};

export type Operation =
  | { CreateUtxosToReview: { psbt: string; status: MultisigVotingStatus } }
  | { CreateUtxosPending: { status: MultisigVotingStatus } }
  | { CreateUtxosCompleted: { txid: string; status: MultisigVotingStatus } }
  | { CreateUtxosDiscarded: { status: MultisigVotingStatus } }
  | { SendBtcToReview: { psbt: string; status: MultisigVotingStatus } }
  | { SendBtcPending: { status: MultisigVotingStatus } }
  | { SendBtcCompleted: { txid: string; status: MultisigVotingStatus } }
  | { SendBtcDiscarded: { status: MultisigVotingStatus } }
  | {
      SendToReview: {
        psbt: string;
        details: OperationSendDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      SendPending: {
        details: OperationSendDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      SendCompleted: {
        txid: string;
        details: OperationSendDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      SendDiscarded: {
        details: OperationSendDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      InflationToReview: {
        psbt: string;
        details: OperationInflateDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      InflationPending: {
        details: OperationInflateDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      InflationCompleted: {
        txid: string;
        details: OperationInflateDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      InflationDiscarded: {
        details: OperationInflateDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      BurnToReview: {
        psbt: string;
        details: OperationBurnDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      BurnPending: {
        details: OperationBurnDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      BurnCompleted: {
        txid: string;
        details: OperationBurnDetails;
        status: MultisigVotingStatus;
      };
    }
  | {
      BurnDiscarded: {
        details: OperationBurnDetails;
        status: MultisigVotingStatus;
      };
    }
  | { IssuanceCompleted: { asset_id: string } }
  | { BlindReceiveCompleted: { details: OperationReceiveData } }
  | { WitnessReceiveCompleted: { details: OperationReceiveData } };

// set by the package's index.js loader, as N-API classes can't define
// symbol-named methods: disposing of a wallet (e.g. via an `await using`
// declaration) closes it
export declare interface Wallet {
  [Symbol.asyncDispose](): Promise<void>;
}

export declare interface MultisigWallet {
  [Symbol.asyncDispose](): Promise<void>;
}
