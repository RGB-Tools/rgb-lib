use super::*;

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

#[test]
#[parallel]
fn amount_overflow() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);

    for (inputs, outputs, expected) in [
        ([u64::MAX, 1], [1, 1], "total input amount exceeds u64::MAX"),
        (
            [1, 1],
            [u64::MAX, 1],
            "total output amount exceeds u64::MAX",
        ),
    ] {
        let psbt = psbt_with_amounts(inputs, outputs);
        let result = wallet.inspect_psbt(psbt.to_string());
        assert_matches!(result, Err(Error::PsbtInspection { details }) if details == expected);
    }
}

#[test]
#[parallel]
fn maximum_total_amount() {
    let data_dir = PrivateDataDir::new();
    let wallet = data_dir.wallet(true, None);
    let psbt = psbt_with_amounts([u64::MAX - 1, 1], [u64::MAX - 2, 1]);

    let inspection = wallet.inspect_psbt(psbt.to_string()).unwrap();
    assert_eq!(inspection.inputs.len(), 2);
    assert_eq!(inspection.outputs.len(), 2);
    assert_eq!(inspection.total_input_sat, u64::MAX);
    assert_eq!(inspection.total_output_sat, u64::MAX - 1);
    assert_eq!(inspection.fee_sat, 1);
}
