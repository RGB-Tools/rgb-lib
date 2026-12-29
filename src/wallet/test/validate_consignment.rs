use super::*;

#[test]
#[parallel]
fn success() {
    initialize();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();
    let consignment = RgbTransfer::load_file(&consignment_path).unwrap();

    // the witness hasn't been broadcast yet, so it needs to be taken from the consignment
    let result = validate_test_consignment(&consignment_path, None, None);
    assert_matches!(result, Err(Error::ConsignmentValidationFailed { .. }));
    let validation = validate_test_consignment(&consignment_path, Some(&txid), None).unwrap();
    assert_eq!(
        validation.consignment_id,
        consignment.consignment_id().to_string()
    );
    assert!(validation.is_transfer);
    assert_eq!(validation.asset_id, asset.asset_id);
    assert_eq!(validation.asset_schema, AssetSchema::Nia);
    // without a confirmation policy the unconfirmed witness isn't reported
    assert_eq!(validation.safe_height, None);
    assert_eq!(
        validation.witnesses,
        vec![ValidatedWitness {
            txid: txid.clone(),
            status: WitnessValidationStatus::Tentative,
            from_consignment: true,
        }]
    );
    assert!(validation.warnings.is_empty());

    // the consignment is for the expected contract
    let validation = validate_consignment(
        &consignment_path,
        &electrum_indexer_config(),
        &HashMap::new(),
        None,
        &ValidationOptions {
            expected_asset_id: Some(asset.asset_id.clone()),
            ..validation_options(Some(&txid))
        },
    )
    .unwrap();
    assert_eq!(validation.asset_id, asset.asset_id);
    // the consignment is not inspected unless requested
    assert_eq!(validation.inspection, None);

    // the validated consignment is inspected when requested
    let validate_inspecting =
        |consignment_path: &str, bundle_filter: BundleFilter, offchain_txid: Option<&str>| {
            validate_consignment(
                consignment_path,
                &electrum_indexer_config(),
                &HashMap::new(),
                None,
                &ValidationOptions {
                    inspect: Some(bundle_filter),
                    ..validation_options(offchain_txid)
                },
            )
        };
    let inspection =
        inspect_consignment(consignment_path.clone(), BundleFilter::Terminals).unwrap();
    assert_eq!(inspection.witnesses.len(), 1);
    assert_eq!(inspection.witnesses[0].txid, txid);
    for bundle_filter in [
        BundleFilter::All,
        BundleFilter::Terminals,
        BundleFilter::Witness(txid.clone()),
    ] {
        let validation =
            validate_inspecting(&consignment_path, bundle_filter, Some(&txid)).unwrap();
        assert_eq!(validation.inspection.as_ref(), Some(&inspection));
        // the validation checked the transitions against the schema of the asset, the inspection
        // didn't, so it doesn't report them as checked, as the one of a fascia would
        let witness = &validation.inspection.unwrap().witnesses[0];
        assert_eq!(witness.operations[0].checked_schema, None);
        assert!(witness.has_unchecked_operations());
    }
    // an invalid consignment is reported as such, whatever the inspection would report
    let result = validate_inspecting(&consignment_path, BundleFilter::Terminals, None);
    assert_matches!(result, Err(Error::ConsignmentValidationFailed { .. }));
    // a witness to inspect that is invalid or that the consignment doesn't have is refused before
    // resolving any witness, so before the consignment is found to be invalid
    let bundle_filter = BundleFilter::Witness("invalid".to_string());
    let result = validate_inspecting(&consignment_path, bundle_filter, None);
    assert_matches!(result, Err(Error::InvalidTxid));
    let bundle_filter = BundleFilter::Witness("00".repeat(32));
    let result = validate_inspecting(&consignment_path, bundle_filter, None);
    assert_matches!(result, Err(Error::RgbInspection { details: d }) if d.contains("not found"));

    // an unconfirmed witness is reported when confirmations are requested
    let validation = validate_test_consignment(&consignment_path, Some(&txid), Some(1)).unwrap();
    assert!(validation.safe_height.is_some());
    assert_eq!(
        validation.warnings,
        vec![ValidationWarning::UnsafeHistory {
            txids: vec![txid.clone()]
        }]
    );

    // unconfirmed witnesses are reported whatever the requested confirmations
    let validation = validate_test_consignment(&consignment_path, Some(&txid), Some(0)).unwrap();
    assert_eq!(
        validation.warnings,
        vec![ValidationWarning::UnsafeHistory {
            txids: vec![txid.clone()]
        }]
    );

    // the contract consignment carries the genesis only
    let contract_file = tempfile::NamedTempFile::with_prefix("validate_consignment::").unwrap();
    consignment
        .clone()
        .into_contract()
        .save_file(contract_file.path())
        .unwrap();
    let validation =
        validate_test_consignment(&contract_file.path().to_string_lossy(), None, Some(1)).unwrap();
    assert!(!validation.is_transfer);
    assert_eq!(validation.asset_id, asset.asset_id);
    assert!(validation.witnesses.is_empty());
    assert!(validation.warnings.is_empty());
    // it has no witness, so no offchain TXID can match one
    let contract_path = contract_file.path().to_string_lossy().to_string();
    // and its inspection only reports the asset
    let validation = validate_inspecting(&contract_path, BundleFilter::All, None).unwrap();
    let contract_inspection = validation.inspection.unwrap();
    assert!(!contract_inspection.is_transfer);
    assert_eq!(contract_inspection.genesis, inspection.genesis);
    assert!(contract_inspection.witnesses.is_empty());
    let result = validate_test_consignment(&contract_path, Some(&txid), None);
    assert_matches!(result, Err(Error::OffchainTxidNotFound { txid: t }) if t == txid);

    // a contract consignment carrying bundles is invalid, so no offchain TXID can be of use
    let mut contract = consignment.clone().into_contract();
    contract.bundles = consignment.bundles.clone();
    contract.save_file(contract_file.path()).unwrap();
    let result = validate_test_consignment(&contract_path, None, None);
    assert_matches!(result, Err(Error::ConsignmentValidationFailed { .. }));

    // settle the transfer, the witness then being resolved by the indexer
    rcv_party.wait_for_refresh(None);

    // the validated consignment kept by the recipient is not a consignment to be validated
    let rcv_consignment_path = rcv_party.wallet.get_receive_consignment_path(
        &rcv_party.get_test_transfer_recipient(&receive_data.recipient_id),
    );
    let valid_consignment_path = rcv_party
        .wallet
        .get_receive_valid_consignment_path(&rcv_consignment_path);
    assert!(valid_consignment_path.exists());
    let result = validate_test_consignment(&valid_consignment_path.to_string_lossy(), None, None);
    assert_matches!(result, Err(Error::InvalidConsignment));

    party.wait_for_refresh(Some(&asset.asset_id));
    mine(false);
    let validation = validate_test_consignment(&consignment_path, None, Some(1)).unwrap();
    let safe_height = validation.safe_height.unwrap();
    assert_eq!(validation.witnesses.len(), 1);
    let witness = &validation.witnesses[0];
    assert_eq!(witness.txid, txid);
    assert!(!witness.from_consignment);
    // the witness carries no SPV proof, so the header of its block isn't fetched
    assert_matches!(
        witness.status,
        WitnessValidationStatus::Mined { height, block_hash: None, .. } if height <= safe_height
    );
    assert!(validation.warnings.is_empty());

    // a mined witness is safe with 0 confirmations requested
    let validation = validate_test_consignment(&consignment_path, None, Some(0)).unwrap();
    assert!(validation.warnings.is_empty());

    // the other indexers resolve the witness the same way
    let indexer_configs: Vec<IndexerConfig> = vec![
        #[cfg(feature = "esplora")]
        IndexerConfig::Esplora {
            url: ESPLORA_URL.to_string(),
        },
        #[cfg(feature = "bitcoind")]
        IndexerConfig::Bitcoind {
            url: BITCOIND_URL.to_string(),
            auth: bitcoind_pass_auth(),
        },
        #[cfg(feature = "waterfalls")]
        IndexerConfig::Waterfalls {
            url: WATERFALLS_URL.to_string(),
        },
    ];
    for indexer_config in indexer_configs {
        let other_validation = validate_consignment(
            &consignment_path,
            &indexer_config,
            &HashMap::new(),
            None,
            &validation_options(None),
        )
        .unwrap();
        assert_eq!(other_validation.witnesses, validation.witnesses);
        assert!(other_validation.warnings.is_empty());
    }
}

#[test]
#[parallel]
fn fail() {
    initialize();

    // inexistent file
    let result = validate_test_consignment("inexistent", None, None);
    assert_matches!(result, Err(Error::InvalidFilePath { file_path: f }) if f == "inexistent");

    // not a consignment
    let invalid_file = tempfile::NamedTempFile::with_prefix("validate_consignment::").unwrap();
    let invalid_path = invalid_file.path().to_string_lossy().to_string();
    fs::write(&invalid_file, b"not a consignment").unwrap();
    let result = validate_test_consignment(&invalid_path, None, None);
    assert_matches!(result, Err(Error::InvalidConsignment));

    // a schema definition
    AssetSchema::Nia
        .schema_definition()
        .save_file(invalid_file.path())
        .unwrap();
    let result = validate_test_consignment(&invalid_path, None, None);
    assert_matches!(result, Err(Error::InvalidConsignment));

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();

    // invalid TXID
    let result = validate_test_consignment(&consignment_path, Some("invalid"), None);
    assert_matches!(result, Err(Error::InvalidTxid));

    // TXID not of a witness in the consignment
    let unknown_txid = "0".repeat(64);
    let result = validate_test_consignment(&consignment_path, Some(&unknown_txid), None);
    assert_matches!(result, Err(Error::OffchainTxidNotFound { txid: t }) if t == unknown_txid);

    // invalid expected contract ID
    let result = validate_consignment(
        &consignment_path,
        &electrum_indexer_config(),
        &HashMap::new(),
        None,
        &ValidationOptions {
            expected_asset_id: Some(s!("invalid")),
            ..validation_options(Some(&txid))
        },
    );
    assert_matches!(result, Err(Error::InvalidContractId { contract_id }) if contract_id == "invalid");

    // consignment not for the expected contract
    let other_asset = party.issue_asset_nia(None);
    let result = validate_consignment(
        &consignment_path,
        &electrum_indexer_config(),
        &HashMap::new(),
        None,
        &ValidationOptions {
            expected_asset_id: Some(other_asset.asset_id.clone()),
            ..validation_options(Some(&txid))
        },
    );
    assert_matches!(result, Err(Error::AssetIdMismatch { expected, actual }) if expected == other_asset.asset_id && actual == asset.asset_id);

    // indexer for another network
    let result = validate_consignment(
        &consignment_path,
        &IndexerConfig::Electrum {
            url: ELECTRUM_URL.to_string(),
        },
        &HashMap::new(),
        None,
        &ValidationOptions {
            bitcoin_network: BitcoinNetwork::Testnet,
            ..validation_options(Some(&txid))
        },
    );
    assert_matches!(result, Err(Error::InvalidIndexer { .. }));

    // a transition not committed by its bundle
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let witness_id = consignment.bundled_witnesses().next().unwrap().witness_id();
    assert!(consignment.modify_bundle(witness_id, |witness_bundle| {
        let bundle = witness_bundle.bundle_mut();
        let mut known_transitions = bundle.known_transitions.to_unconfined();
        known_transitions[0].transition.nonce =
            known_transitions[0].transition.nonce.wrapping_add(1);
        bundle.known_transitions = Confined::from_iter_checked(known_transitions);
    }));
    consignment.save_file(invalid_file.path()).unwrap();
    let result = validate_test_consignment(&invalid_path, Some(&txid), None);
    assert_matches!(result, Err(Error::ConsignmentValidationFailed { .. }));
}

#[test]
#[parallel]
fn with_resolver() {
    initialize();

    struct MockResolver {
        witness: Option<(BdkTransaction, WitnessOrd)>,
        header: Option<BlockHeader>,
        chain_net_ok: bool,
    }
    impl ResolveWitness for MockResolver {
        fn resolve_witness(&self, _: RgbTxid) -> Result<WitnessStatus, WitnessResolverError> {
            Ok(match &self.witness {
                Some((tx, ord)) => WitnessStatus::Resolved(tx.clone(), *ord),
                None => WitnessStatus::Unresolved,
            })
        }
        fn get_block_header(&self, _: NonZeroU32) -> Result<BlockHeader, WitnessResolverError> {
            self.header.ok_or(WitnessResolverError::NotSupported)
        }
        fn check_chain_net(&self, _: ChainNet) -> Result<(), WitnessResolverError> {
            if self.chain_net_ok {
                Ok(())
            } else {
                Err(WitnessResolverError::WrongChainNet)
            }
        }
    }

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_nia(None);
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();
    let consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let witness_tx = consignment.bundled_witnesses().next().unwrap().tx.clone();
    let validate_with =
        |resolver: &MockResolver, offchain_txid: Option<&str>, safe_height: Option<u32>| {
            validate_consignment_with_resolver(
                &consignment_path,
                resolver,
                None,
                None,
                safe_height.and_then(NonZeroU32::new),
                &validation_options(offchain_txid),
            )
        };

    // a witness unknown to the resolver needs to be taken from the consignment
    let resolver = MockResolver {
        witness: None,
        header: None,
        chain_net_ok: true,
    };
    let result = validate_with(&resolver, None, None);
    assert_matches!(result, Err(Error::ConsignmentValidationFailed { .. }));
    let validation = validate_with(&resolver, Some(&txid), None).unwrap();
    assert!(validation.is_transfer);
    assert_eq!(validation.asset_id, asset.asset_id);
    assert_eq!(validation.safe_height, None);
    assert_eq!(
        validation.witnesses,
        vec![ValidatedWitness {
            txid: txid.clone(),
            status: WitnessValidationStatus::Tentative,
            from_consignment: true,
        }]
    );
    assert!(validation.warnings.is_empty());

    // a witness mined above the safe height is reported
    let pos = WitnessPos::bitcoin(NonZeroU32::new(100).unwrap(), now().unix_timestamp()).unwrap();
    let resolver = MockResolver {
        witness: Some((witness_tx.clone(), WitnessOrd::Mined(pos))),
        header: None,
        chain_net_ok: true,
    };
    let validation = validate_with(&resolver, None, Some(200)).unwrap();
    assert_eq!(validation.safe_height, Some(200));
    assert_eq!(
        validation.witnesses,
        vec![ValidatedWitness {
            txid: txid.clone(),
            status: WitnessValidationStatus::Mined {
                height: 100,
                timestamp: pos.timestamp(),
                block_hash: None,
            },
            from_consignment: false,
        }]
    );
    assert!(validation.warnings.is_empty());
    let validation = validate_with(&resolver, None, Some(100)).unwrap();
    assert!(validation.warnings.is_empty());
    let validation = validate_with(&resolver, None, Some(99)).unwrap();
    assert_eq!(
        validation.warnings,
        vec![ValidationWarning::UnsafeHistory {
            txids: vec![txid.clone()]
        }]
    );

    // a witness with an SPV proof is checked against the header of its block, whose hash is then
    // reported: a block with the witness as its only TX proves it with an empty merkle path
    let witness_id = RgbTxid::from_str(&txid).unwrap();
    let mut proven_consignment = consignment.clone();
    assert!(
        proven_consignment.modify_bundle(witness_id, |witness_bundle| {
            witness_bundle.spv_proof = Some(SpvProof {
                block_height: pos.height(),
                pos: 0,
                merkle: Confined::try_from(vec![]).unwrap(),
            })
        })
    );
    let proven_file = tempfile::NamedTempFile::with_prefix("validate_consignment::").unwrap();
    proven_consignment.save_file(proven_file.path()).unwrap();
    let validate_proven_with = |resolver: &MockResolver| {
        validate_consignment_with_resolver(
            &proven_file.path().to_string_lossy(),
            resolver,
            None,
            None,
            None,
            &validation_options(None),
        )
        .unwrap()
    };
    // the header of a block with other transactions, which the proof doesn't verify against
    let mut other_header =
        BlockHeader::consensus_decode(&mut hex::decode(GENESIS_HEADER_HEX).unwrap().as_slice())
            .unwrap();
    let mut header = other_header;
    header.merkle_root = witness_id.into();
    let resolver = MockResolver {
        witness: None,
        header: Some(header),
        chain_net_ok: true,
    };
    let validation = validate_proven_with(&resolver);
    assert_eq!(
        validation.witnesses,
        vec![ValidatedWitness {
            txid: txid.clone(),
            status: WitnessValidationStatus::Mined {
                height: 100,
                timestamp: i64::from(header.time),
                block_hash: Some(header.block_hash().to_string()),
            },
            from_consignment: false,
        }]
    );
    assert!(validation.warnings.is_empty());

    // a witness whose proof doesn't verify against the header at its height is looked up, so the
    // hash of that block isn't reported, not even if the witness is found at its height and time
    let invalid_spv_proof = |validation: &ConsignmentValidation| {
        matches!(
            &validation.warnings[..],
            [ValidationWarning::InvalidSpvProof { txid: warned, .. }] if *warned == txid
        )
    };
    let resolver = MockResolver {
        witness: Some((witness_tx.clone(), WitnessOrd::Mined(pos))),
        header: Some(other_header),
        chain_net_ok: true,
    };
    let validation = validate_proven_with(&resolver);
    assert_eq!(
        validation.witnesses[0].status,
        WitnessValidationStatus::Mined {
            height: 100,
            timestamp: pos.timestamp(),
            block_hash: None,
        }
    );
    assert!(invalid_spv_proof(&validation));
    other_header.time = u32::try_from(pos.timestamp()).unwrap();
    let resolver = MockResolver {
        header: Some(other_header),
        ..resolver
    };
    let validation = validate_proven_with(&resolver);
    assert_eq!(
        validation.witnesses[0].status,
        WitnessValidationStatus::Mined {
            height: 100,
            timestamp: pos.timestamp(),
            block_hash: None,
        }
    );
    assert!(invalid_spv_proof(&validation));

    // a resolver providing no block headers has the witness looked up, with no hash to report
    let resolver = MockResolver {
        header: None,
        ..resolver
    };
    let validation = validate_proven_with(&resolver);
    assert_eq!(
        validation.witnesses[0].status,
        WitnessValidationStatus::Mined {
            height: 100,
            timestamp: pos.timestamp(),
            block_hash: None,
        }
    );
    assert!(validation.warnings.is_empty());

    // a consignment for another network than the provided one, even with a resolver for it
    let resolver = MockResolver {
        witness: None,
        header: None,
        chain_net_ok: true,
    };
    let result = validate_consignment_with_resolver(
        &consignment_path,
        &resolver,
        None,
        None,
        None,
        &ValidationOptions {
            bitcoin_network: BitcoinNetwork::Testnet,
            ..validation_options(Some(&txid))
        },
    );
    assert_matches!(result, Err(Error::ConsignmentValidationFailed { .. }));

    // a resolver for another network
    let resolver = MockResolver {
        witness: None,
        header: None,
        chain_net_ok: false,
    };
    let result = validate_with(&resolver, Some(&txid), None);
    assert_matches!(result, Err(Error::Network { .. }));
}

#[test]
#[parallel]
fn competing_headers() {
    initialize();

    // resolver providing the given headers, one per request (then the last one), and only
    // knowing the given witness
    struct MockResolver {
        witness: (BdkTransaction, WitnessOrd),
        headers: [BlockHeader; 2],
        header_requests: Cell<usize>,
    }
    impl ResolveWitness for MockResolver {
        fn resolve_witness(&self, txid: RgbTxid) -> Result<WitnessStatus, WitnessResolverError> {
            let (tx, ord) = &self.witness;
            Ok(if tx.compute_txid() == txid {
                WitnessStatus::Resolved(tx.clone(), *ord)
            } else {
                WitnessStatus::Unresolved
            })
        }
        fn get_block_header(&self, _: NonZeroU32) -> Result<BlockHeader, WitnessResolverError> {
            let request = self.header_requests.replace(self.header_requests.get() + 1);
            Ok(self.headers[request.min(1)])
        }
        fn check_chain_net(&self, _: ChainNet) -> Result<(), WitnessResolverError> {
            Ok(())
        }
    }

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    // a consignment with two witnesses: the one of a first transfer and the one of the transfer
    // spending what the first one sent
    let asset = party.issue_asset_nia(None);
    let receive_data_1 = rcv_party.blind_receive();
    let txid_1 = send_to_blind_and_settle(
        &mut party,
        &mut rcv_party,
        &asset.asset_id,
        &receive_data_1,
        Assignment::Fungible(AMOUNT_SMALL),
    );
    let receive_data_2 = party.blind_receive();
    let recipient_map = blind_recipient_map(
        &asset.asset_id,
        &receive_data_2,
        Assignment::Fungible(AMOUNT_SMALL / 2),
    );
    let txid_2 = rcv_party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = rcv_party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid_2)
        .to_string_lossy()
        .to_string();

    // both witnesses carry the proof of being the only TX of the block at the same height, so its
    // header is requested twice: the first one is proven by any header having it as merkle root,
    // which never proves the second one, looked up instead
    let pos = WitnessPos::bitcoin(NonZeroU32::new(100).unwrap(), now().unix_timestamp()).unwrap();
    let witness_id_1 = RgbTxid::from_str(&txid_1).unwrap();
    let witness_id_2 = RgbTxid::from_str(&txid_2).unwrap();
    let mut consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let witness_tx_2 = consignment
        .bundled_witnesses()
        .find(|witness_bundle| witness_bundle.witness_id() == witness_id_2)
        .unwrap()
        .tx
        .clone();
    for witness_id in [witness_id_1, witness_id_2] {
        assert!(consignment.modify_bundle(witness_id, |witness_bundle| {
            witness_bundle.spv_proof = Some(SpvProof {
                block_height: pos.height(),
                pos: 0,
                merkle: Confined::try_from(vec![]).unwrap(),
            })
        }));
    }
    let consignment_file = tempfile::NamedTempFile::with_prefix("validate_consignment::").unwrap();
    consignment.save_file(consignment_file.path()).unwrap();
    let mut header =
        BlockHeader::consensus_decode(&mut hex::decode(GENESIS_HEADER_HEX).unwrap().as_slice())
            .unwrap();
    header.merkle_root = witness_id_1.into();
    let proven_status = |header: &BlockHeader| WitnessValidationStatus::Mined {
        height: 100,
        timestamp: i64::from(header.time),
        block_hash: Some(header.block_hash().to_string()),
    };
    // the status of the first witness, once the consignment is validated having the resolver
    // provide the given headers
    let status_with = |headers: [BlockHeader; 2]| {
        let resolver = MockResolver {
            witness: (witness_tx_2.clone(), WitnessOrd::Mined(pos)),
            headers,
            header_requests: Cell::new(0),
        };
        let validation = validate_consignment_with_resolver(
            &consignment_file.path().to_string_lossy(),
            &resolver,
            None,
            None,
            None,
            &validation_options(None),
        )
        .unwrap();
        assert_eq!(resolver.header_requests.get(), 2);
        assert_matches!(
            &validation.warnings[..],
            [ValidationWarning::InvalidSpvProof { txid, .. }] if *txid == txid_2
        );
        let status = |txid: &str| {
            let witness = validation.witnesses.iter().find(|w| w.txid == txid);
            witness.unwrap().status.clone()
        };
        assert_eq!(
            status(&txid_2),
            WitnessValidationStatus::Mined {
                height: 100,
                timestamp: pos.timestamp(),
                block_hash: None,
            }
        );
        status(&txid_1)
    };

    // the same header provided twice is the one of the block the witness is proven mined in
    assert_eq!(status_with([header, header]), proven_status(&header));

    // competing blocks with different timestamps: the witness is proven mined in the one whose
    // header was provided when verifying its proof, which its timestamp tells. Which one that is
    // depends on the order the witnesses are resolved in, so either is fine, as long as the hash
    // and the timestamp are the ones of the same header
    let mut later_header = header;
    later_header.time += 1;
    let status = status_with([header, later_header]);
    assert!([proven_status(&header), proven_status(&later_header)].contains(&status));

    // competing blocks with the same timestamp: there's no telling which one the witness is
    // proven mined in, so no hash is reported
    let mut competing_header = header;
    competing_header.nonce += 1;
    assert_eq!(
        status_with([header, competing_header]),
        WitnessValidationStatus::Mined {
            height: 100,
            timestamp: i64::from(header.time),
            block_hash: None,
        }
    );
}

/// A consignment may list a witness with more than one bundle, each disclosing some of the
/// transitions the witness commits to and carrying an SPV proof of its own, or none. The
/// validation goes by the first bundle listing the witness, so the reported block is the one its
/// proof verifies against, whatever the other bundles carry.
#[cfg(feature = "electrum")]
#[test]
#[parallel]
fn witness_listed_twice() {
    initialize();

    // resolver providing the given header for any height and resolving any witness as the given
    // one, if any
    struct MockResolver {
        witness: Option<(BdkTransaction, WitnessOrd)>,
        header: BlockHeader,
    }
    impl ResolveWitness for MockResolver {
        fn resolve_witness(&self, _: RgbTxid) -> Result<WitnessStatus, WitnessResolverError> {
            Ok(match &self.witness {
                Some((tx, ord)) => WitnessStatus::Resolved(tx.clone(), *ord),
                None => WitnessStatus::Unresolved,
            })
        }
        fn get_block_header(&self, _: NonZeroU32) -> Result<BlockHeader, WitnessResolverError> {
            Ok(self.header)
        }
        fn check_chain_net(&self, _: ChainNet) -> Result<(), WitnessResolverError> {
            Ok(())
        }
    }

    // a burn, whose bundle has two transitions (the split and the burn spending its output), both
    // disclosed by its consignment
    let mut party = get_funded_party!();
    let asset = party.issue_asset_ifa(None, None, None);
    party.create_utxos_default();
    let txid = party.burn(&asset.asset_id, AMOUNT_SMALL, None).txid;
    let transfers = party.list_transfers(Some(&asset.asset_id));
    let transfer = transfers
        .iter()
        .find(|t| t.kind == TransferKind::Burn)
        .unwrap();
    let consignment = RgbTransfer::load_file(transfer.consignment_path.as_ref().unwrap()).unwrap();
    let witness_id = RgbTxid::from_str(&txid).unwrap();
    let [witness_bundle] = &consignment.bundles[..] else {
        panic!("expected the bundle of the burn only");
    };
    assert_eq!(witness_bundle.witness_id(), witness_id);
    let witness_tx = witness_bundle.tx.clone();
    // the split comes first, as the burn spends it
    let mut opids: Vec<(bool, OpId)> = witness_bundle
        .bundle
        .known_transitions
        .iter()
        .map(|kt| (kt.transition.transition_type == TS_BURN, kt.opid))
        .collect();
    opids.sort();
    assert_matches!(&opids[..], [(false, _), (true, _)]);

    // the proof of being the only TX of the block at the height of the given position, and one
    // for a position such a block doesn't have
    let pos = WitnessPos::bitcoin(NonZeroU32::new(100).unwrap(), now().unix_timestamp()).unwrap();
    let spv_proof = |tx_pos: u32| {
        Some(SpvProof {
            block_height: pos.height(),
            pos: tx_pos,
            merkle: Confined::try_from(vec![]).unwrap(),
        })
    };
    let (valid_proof, invalid_proof) = (spv_proof(0), spv_proof(1));
    let mut header =
        BlockHeader::consensus_decode(&mut hex::decode(GENESIS_HEADER_HEX).unwrap().as_slice())
            .unwrap();
    header.merkle_root = witness_id.into();

    // the validation of the consignment listing the witness with two bundles, each disclosing one
    // of the two transitions and carrying the given SPV proof
    let validate_with = |spv_proofs: [&Option<SpvProof>; 2], resolver: &MockResolver| {
        let bundles: Vec<_> = opids
            .iter()
            .zip(spv_proofs)
            .map(|((_, opid), spv_proof)| {
                let mut witness_bundle = witness_bundle.clone();
                witness_bundle.bundle = witness_bundle.bundle.to_concealed_except(*opid).unwrap();
                witness_bundle.spv_proof = spv_proof.clone();
                witness_bundle
            })
            .collect();
        let mut consignment = consignment.clone();
        consignment.bundles = Confined::try_from(bundles).unwrap();
        let file = tempfile::NamedTempFile::with_prefix("validate_consignment::").unwrap();
        consignment.save_file(file.path()).unwrap();
        let validation = validate_consignment_with_resolver(
            &file.path().to_string_lossy(),
            resolver,
            None,
            None,
            None,
            &validation_options(None),
        )
        .unwrap();
        let [witness] = &validation.witnesses[..] else {
            panic!("expected the witness of the burn only");
        };
        assert_eq!(witness.txid, txid);
        (witness.status.clone(), validation.warnings)
    };

    // the witness is unknown to the resolver, so it's only resolved by the proof of the first
    // bundle: its block is reported whether the second bundle carries a valid proof, one that
    // doesn't verify or none
    let resolver = MockResolver {
        witness: None,
        header,
    };
    for second_proof in [&valid_proof, &invalid_proof, &None] {
        let (status, warnings) = validate_with([&valid_proof, second_proof], &resolver);
        assert_eq!(
            status,
            WitnessValidationStatus::Mined {
                height: 100,
                timestamp: i64::from(header.time),
                block_hash: Some(header.block_hash().to_string()),
            }
        );
        assert!(warnings.is_empty());
    }

    // a first bundle with no proof, or with one that doesn't verify, has the witness looked up:
    // no block is reported, as the valid proof of the second bundle is not the one gone by
    let resolver = MockResolver {
        witness: Some((witness_tx, WitnessOrd::Mined(pos))),
        header,
    };
    let looked_up = WitnessValidationStatus::Mined {
        height: 100,
        timestamp: pos.timestamp(),
        block_hash: None,
    };
    let (status, warnings) = validate_with([&None, &valid_proof], &resolver);
    assert_eq!(status, looked_up);
    assert!(warnings.is_empty());
    let (status, warnings) = validate_with([&invalid_proof, &valid_proof], &resolver);
    assert_eq!(status, looked_up);
    assert_matches!(
        &warnings[..],
        [ValidationWarning::InvalidSpvProof { txid: warned, .. }] if *warned == txid
    );
}

#[test]
#[parallel]
#[serial(evm)]
fn mint() {
    initialize();

    let token_contract = deploy_test_erc20("Bridged Token", "BRG", 18, 1_000_000);
    let bridge_contract = deploy_bridge(&token_contract.address);
    let reject_list_contract = deploy_reject_list();

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_bfa(
        2,
        bridge_contract.address.clone(),
        Some(reject_list_contract.address.clone()),
    );
    let receive_data = rcv_party.blind_receive();
    let recipient = Recipient {
        assignment: Assignment::Fungible(AMOUNT),
        recipient_id: receive_data.recipient_id.clone(),
        witness_data: None,
        transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
        public_key: Some(receive_data.public_key.clone()),
        expiration_timestamp: None,
        encryption: Encryption::Optional,
    };
    let res = party.mint_begin(party.online, &asset.asset_id, recipient);
    let txid = Psbt::from_str(&res.psbt)
        .unwrap()
        .unsigned_tx
        .compute_txid()
        .to_string();
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();
    let validate_mint = |evm_rpc_urls: HashMap<u64, String>| {
        validate_consignment(
            &consignment_path,
            &IndexerConfig::Electrum {
                url: ELECTRUM_URL.to_string(),
            },
            &evm_rpc_urls,
            None,
            &validation_options(Some(&txid)),
        )
    };
    let evm_rpc_urls = HashMap::from([(ANVIL_CHAIN_ID, EVM_RPC_URL.to_string())]);

    // no EVM RPC URL for the bridge's chain
    let result = validate_mint(HashMap::new());
    assert_matches!(result, Err(Error::NoEvmRpcUrl { chain_id }) if chain_id == ANVIL_CHAIN_ID);

    // the funds haven't been locked yet
    let result = validate_mint(evm_rpc_urls.clone());
    assert_matches!(result, Err(Error::MintLockNotFound { opid }) if opid == res.details.opid);

    // a custom claim resolver is trusted in place of the EVM RPC endpoint
    struct MockClaimResolver {
        chain_id: u64,
        confirmed: bool,
    }
    impl ResolveClaim for MockClaimResolver {
        fn evm_chain_id(&self) -> Result<u64, ClaimResolverError> {
            Ok(self.chain_id)
        }
        fn is_confirmed(&self, _: &BridgeLocation, _: &Claim) -> Result<bool, ClaimResolverError> {
            Ok(self.confirmed)
        }
    }
    let indexer_resolver = get_resolver(
        &IndexerConfig::Electrum {
            url: ELECTRUM_URL.to_string(),
        },
        BitcoinNetwork::Regtest,
    )
    .unwrap();
    let reject_list_resolver = RemoteRejectListResolver {
        evm_rpc_urls: &evm_rpc_urls,
        evm_chains_checked: false,
    };
    let validate_with_resolvers =
        |claim_resolver: Option<&MockClaimResolver>,
         reject_list_resolver: Option<&RemoteRejectListResolver>| {
            validate_consignment_with_resolver(
                &consignment_path,
                &ChainResolver {
                    inner: indexer_resolver.as_ref(),
                },
                claim_resolver.map(|r| r as &dyn ResolveClaim),
                reject_list_resolver.map(|r| r as &dyn ResolveRejectList),
                None,
                &validation_options(Some(&txid)),
            )
        };
    let validate_with_claim_resolver = |claim_resolver: &MockClaimResolver| {
        validate_with_resolvers(Some(claim_resolver), Some(&reject_list_resolver))
    };
    let validation = validate_with_claim_resolver(&MockClaimResolver {
        chain_id: ANVIL_CHAIN_ID,
        confirmed: true,
    })
    .unwrap();
    assert_eq!(validation.asset_schema, AssetSchema::Bfa);
    let result = validate_with_claim_resolver(&MockClaimResolver {
        chain_id: ANVIL_CHAIN_ID,
        confirmed: false,
    });
    assert_matches!(result, Err(Error::MintLockNotFound { opid }) if opid == res.details.opid);
    let result = validate_with_claim_resolver(&MockClaimResolver {
        chain_id: ANVIL_CHAIN_ID + 1,
        confirmed: true,
    });
    assert_matches!(result, Err(Error::EvmChainIdMismatch { expected, actual }) if expected == ANVIL_CHAIN_ID && actual == ANVIL_CHAIN_ID + 1);
    // the resolvers are needed for a consignment with claims and a reject list
    let result = validate_with_resolvers(None, Some(&reject_list_resolver));
    assert_matches!(result, Err(Error::NoClaimResolver));
    let confirming_resolver = MockClaimResolver {
        chain_id: ANVIL_CHAIN_ID,
        confirmed: true,
    };
    let result = validate_with_resolvers(Some(&confirming_resolver), None);
    assert_matches!(result, Err(Error::NoRejectListResolver));

    // the lock isn't finalized yet
    erc20_approve(&token_contract.address, &bridge_contract.address, AMOUNT);
    bridge_funds_in(&bridge_contract.address, AMOUNT, &mint_lock_id(&res));
    let result = validate_mint(evm_rpc_urls.clone());
    assert_matches!(result, Err(Error::MintLockNotFound { .. }));

    // the lock is finalized
    evm_mine(EVM_FINALITY_DEPTH);
    let validation = validate_mint(evm_rpc_urls.clone()).unwrap();
    assert!(validation.is_transfer);
    assert_eq!(validation.asset_id, asset.asset_id);
    assert_eq!(validation.asset_schema, AssetSchema::Bfa);
    assert_eq!(
        validation.witnesses,
        vec![ValidatedWitness {
            txid: txid.clone(),
            status: WitnessValidationStatus::Tentative,
            from_consignment: true,
        }]
    );
    assert!(validation.warnings.is_empty());

    // the minted allocation rejected by the reject list contract, once finalized
    let consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    let terminal_ops = consignment.terminal_ops();
    assert_eq!(terminal_ops.len(), 1);
    let terminal = Opout::new(*terminal_ops.iter().next().unwrap(), OS_ASSET, 0);
    reject_list_append(&reject_list_contract.address, &[(terminal, true)]);
    evm_mine(EVM_FINALITY_DEPTH);
    let result = validate_mint(evm_rpc_urls);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![terminal.to_string()]);
}

#[test]
#[parallel]
fn reject_list() {
    initialize();

    let list_name = "validate_consignment.list";
    write_opouts_to_reject_list(list_name, &[]);

    // wallets
    let mut party = get_funded_party!();
    let mut rcv_party = get_funded_party!();

    let asset = party.issue_asset_ifa(
        Some(&[AMOUNT]),
        None,
        Some(format!("http://localhost:8140/lists/{list_name}")),
    );
    let receive_data = rcv_party.blind_receive();
    let recipient_map = HashMap::from([(
        asset.asset_id.clone(),
        vec![Recipient {
            assignment: Assignment::Fungible(AMOUNT_SMALL),
            recipient_id: receive_data.recipient_id.clone(),
            witness_data: None,
            transport_endpoints: TRANSPORT_ENDPOINTS.clone(),
            public_key: Some(receive_data.public_key.clone()),
            expiration_timestamp: Some(receive_data.expiration_timestamp),
            encryption: Encryption::Optional,
        }],
    )]);
    let txid = party.send(recipient_map, FEE_RATE, None).txid;
    let consignment_path = party
        .wallet
        .get_send_consignment_path(&asset.asset_id, &txid)
        .to_string_lossy()
        .to_string();
    let consignment = RgbTransfer::load_file(&consignment_path).unwrap();
    // the transfer is the terminal operation: its inputs (the issuance) and its outputs (the
    // blinded terminal and the revealed change) are checked against the reject list
    let transfer = consignment
        .bundles
        .iter()
        .next()
        .unwrap()
        .bundle
        .known_transitions
        .iter()
        .next()
        .unwrap();
    assert_eq!(consignment.terminal_ops(), BTreeSet::from([transfer.opid]));
    let issuance = transfer
        .transition
        .inputs()
        .into_iter()
        .next()
        .unwrap()
        .to_string();
    let asset_assigns = transfer.transition.assignments.get(&OS_ASSET).unwrap();
    assert_eq!(asset_assigns.len_u16(), 2);
    let (concealed, revealed): (Vec<u16>, Vec<u16>) = (0..2)
        .partition(|no| matches!(asset_assigns.seal_at(*no), Some(BuilderSeal::Concealed(_))));
    let terminal = Opout::new(transfer.opid, OS_ASSET, concealed[0]).to_string();
    let change = Opout::new(transfer.opid, OS_ASSET, revealed[0]).to_string();
    let mut all_checked = vec![terminal.clone(), change.clone(), issuance.clone()];
    all_checked.sort();
    let mut inputs_and_change = vec![change.clone(), issuance.clone()];
    inputs_and_change.sort();

    // nothing rejected
    validate_test_consignment(&consignment_path, Some(&txid), None).unwrap();

    // a rejected terminal
    write_opouts_to_reject_list(list_name, std::slice::from_ref(&terminal));
    let result = validate_test_consignment(&consignment_path, Some(&txid), None);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == vec![terminal.clone()]);

    // a terminal rejected then allowed
    write_opouts_to_reject_list(list_name, &[terminal.clone(), format!("!{terminal}")]);
    validate_test_consignment(&consignment_path, Some(&txid), None).unwrap();

    // a rejected ancestor: the issuance itself, the terminal and the change are all tainted
    write_opouts_to_reject_list(list_name, std::slice::from_ref(&issuance));
    let result = validate_test_consignment(&consignment_path, Some(&txid), None);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == all_checked);

    // an allowed terminal shields itself only: the operation's input and change stay tainted, so
    // the consignment is refused (a wallet receiving the terminal would accept it, as it checks
    // the assignments it receives)
    write_opouts_to_reject_list(list_name, &[issuance.clone(), format!("!{terminal}")]);
    let result = validate_test_consignment(&consignment_path, Some(&txid), None);
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == inputs_and_change);

    // a custom reject list resolver is trusted in place of the reject list server, rgb-lib reading
    // the list it fetches
    struct MockRejectListResolver(Vec<String>);
    impl ResolveRejectList for MockRejectListResolver {
        fn get_url_reject_list(&self, url: &str) -> Result<String, Error> {
            assert!(url.ends_with("validate_consignment.list"));
            Ok(self.0.join("\n"))
        }
        fn get_evm_reject_list(&self, _contract: &EvmContract) -> Result<EvmRejectList, Error> {
            unreachable!("the asset's reject list is served at a URL")
        }
    }
    let indexer_resolver = get_resolver(
        &IndexerConfig::Electrum {
            url: ELECTRUM_URL.to_string(),
        },
        BitcoinNetwork::Regtest,
    )
    .unwrap();
    let validate_with_resolver = |reject_list_resolver: Option<&MockRejectListResolver>| {
        validate_consignment_with_resolver(
            &consignment_path,
            &ChainResolver {
                inner: indexer_resolver.as_ref(),
            },
            None,
            reject_list_resolver.map(|r| r as &dyn ResolveRejectList),
            None,
            &validation_options(Some(&txid)),
        )
    };
    validate_with_resolver(Some(&MockRejectListResolver(vec![]))).unwrap();
    let result = validate_with_resolver(Some(&MockRejectListResolver(vec![issuance.clone()])));
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == all_checked);
    let result = validate_with_resolver(Some(&MockRejectListResolver(vec![
        issuance.clone(),
        format!("!{terminal}"),
    ])));
    assert_matches!(result, Err(Error::ConsignmentRejected { opouts }) if opouts == inputs_and_change);
    let result = validate_with_resolver(Some(&MockRejectListResolver(vec![
        format!("!{terminal}"),
        terminal.clone(),
    ])));
    assert_matches!(result, Err(Error::ConsignmentRejected { .. }));
    // the reject list resolver is needed for an asset with a reject list
    let result = validate_with_resolver(None);
    assert_matches!(result, Err(Error::NoRejectListResolver));
}
