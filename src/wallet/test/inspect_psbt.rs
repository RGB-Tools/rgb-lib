use super::*;

#[test]
#[parallel]
fn success() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let psbt = psbt_with_amounts([100_000, 50_000], [120_000, 29_000]);

    let inspection = wallet.inspect_psbt(psbt.to_string()).unwrap();
    assert_eq!(inspection.txid, psbt.unsigned_tx.compute_txid().to_string());
    assert_eq!(inspection.inputs.len(), 2);
    assert_eq!(inspection.outputs.len(), 2);
    assert_eq!(inspection.total_input_sat, 150_000);
    assert_eq!(inspection.total_output_sat, 149_000);
    assert_eq!(inspection.fee_sat, Some(1_000));
    assert_eq!(inspection.signature_count, 0);
}

#[test]
#[parallel]
fn invalid_amounts() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let max = BdkAmount::MAX_MONEY.to_sat();

    for (inputs, outputs) in [
        ([max + 1, 0], [1, 1]),
        ([1, 1], [max + 1, 0]),
        ([max, 1], [1, 1]),
        ([1, 1], [max, 1]),
        ([u64::MAX, 1], [1, 1]),
        ([1, 1], [u64::MAX, 1]),
        ([u64::MAX - 1, 1], [u64::MAX - 2, 1]),
    ] {
        let psbt = psbt_with_amounts(inputs, outputs);
        let result = wallet.inspect_psbt(psbt.to_string());
        assert_matches!(result, Err(Error::InvalidPsbt { details }) if details.contains("MAX_MONEY"));
    }
}

#[test]
#[parallel]
fn maximum_total_amount() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let max = BdkAmount::MAX_MONEY.to_sat();
    let psbt = psbt_with_amounts([max - 1, 1], [max - 2, 1]);

    let inspection = wallet.inspect_psbt(psbt.to_string()).unwrap();
    assert_eq!(inspection.total_input_sat, max);
    assert_eq!(inspection.total_output_sat, max - 1);
    assert_eq!(inspection.fee_sat, Some(1));
}

#[test]
#[parallel]
fn zero_fee() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let psbt = psbt_with_amounts([100_000, 50_000], [120_000, 30_000]);

    let inspection = wallet.inspect_psbt(psbt.to_string()).unwrap();
    assert_eq!(inspection.fee_sat, Some(0));
}

#[test]
#[parallel]
fn outputs_exceed_inputs() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let psbt = psbt_with_amounts([100_000, 50_000], [120_000, 40_000]);

    let inspection = wallet.inspect_psbt(psbt.to_string()).unwrap();
    assert_eq!(inspection.total_input_sat, 150_000);
    assert_eq!(inspection.total_output_sat, 160_000);
    assert_eq!(inspection.fee_sat, None);
}

fn psbt_with_amounts(input_amounts: [u64; 2], output_amounts: [u64; 2]) -> Psbt {
    let txout = |amount| TxOut {
        value: BdkAmount::from_sat(amount),
        script_pubkey: ScriptBuf::new(),
    };
    let mut psbt = Psbt::from_unsigned_tx(BdkTransaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn::default(); input_amounts.len()],
        output: output_amounts.into_iter().map(txout).collect(),
    })
    .unwrap();
    for (input, amount) in psbt.inputs.iter_mut().zip(input_amounts) {
        input.witness_utxo = Some(txout(amount));
    }
    psbt
}
