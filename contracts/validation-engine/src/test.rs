#![cfg(test)]
extern crate std;

// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
use super::*;
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, Ledger, MockAuth, MockAuthInvoke},
    Address, Bytes, BytesN, Env, IntoVal, String,
};
use trustline_registry::TrustlineRegistry;
use trustline_sdk::{
    encode_intent, intent_id, require_trustline_addrs, set_validation_engine, ValidationMode,
};

fn setup() -> (
    Env,
    Address,
    Address,
    Address,
    ValidationEngineClient<'static>,
) {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    let protocol = Address::generate(&env);

    let no_guardians = Vec::<Address>::new(&env);
    let registry_id = env.register(
        TrustlineRegistry,
        (&admin, Vec::from_array(&env, [oracle.clone()]), no_guardians),
    );

    let ve_id = env.register(
        ValidationEngine,
        (&admin, &registry_id, 1800_u64, 432000_u64, 60_u64),
    );
    let client = ValidationEngineClient::new(&env, &ve_id);
    (env, admin, oracle, protocol, client)
}

fn upload_validation_engine_wasm(env: &Env) -> BytesN<32> {
    let wasm = Bytes::from_slice(
        env,
        include_bytes!("../../../target/wasm32v1-none/release/validation_engine.wasm"),
    );
    env.deployer().upload_contract_wasm(wasm)
}

#[test]
fn upgrade_requires_admin_auth() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let wasm_hash = upload_validation_engine_wasm(&env);
    let contract_id = client.address.clone();

    env.set_auths(&[]);
    assert!(client.try_upgrade(&wasm_hash).is_err());

    client
        .mock_auths(&[MockAuth {
            address: &admin,
            invoke: &MockAuthInvoke {
                contract: &contract_id,
                fn_name: "upgrade",
                args: (wasm_hash.clone(),).into_val(&env),
                sub_invokes: &[],
            },
        }])
        .upgrade(&wasm_hash);
}

#[test]
fn upgrade_preserves_storage_and_add_consume_cycle() {
    let (env, admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 77;
    let data = Bytes::from_slice(&env, b"post-upgrade");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[11u8; 32]);
    let ts = env.ledger().timestamp();
    let registry_id = client.registry();

    client.add_tx(&oracle, &id, &policy, &ts, &false);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Approved
    );

    let wasm_hash = upload_validation_engine_wasm(&env);
    client.upgrade(&wasm_hash);

    assert_eq!(client.admin(), admin);
    assert_eq!(client.registry(), registry_id);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Approved
    );

    client.require_trustline(&protocol, &sender, &value, &data);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Unknown
    );
    assert!(client
        .try_require_trustline(&protocol, &sender, &value, &data)
        .is_err());
}

#[test]
fn add_tx_then_require_trustline_consumes_once() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 100;
    let data = Bytes::from_slice(&env, b"pay");

    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[0u8; 32]);
    let ts = env.ledger().timestamp();

    client.add_tx(&oracle, &id, &policy, &ts, &false);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Approved
    );

    client.require_trustline(&protocol, &sender, &value, &data);

    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Unknown
    );

    let second = client.try_require_trustline(&protocol, &sender, &value, &data);
    assert!(second.is_err());
}

#[test]
fn add_tx_rejects_non_oracle() {
    let (env, _admin, _oracle, protocol, client) = setup();
    let impostor = Address::generate(&env);
    let sender = Address::generate(&env);
    let value: i128 = 1;
    let data = Bytes::from_slice(&env, b"x");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[7u8; 32]);
    assert!(client
        .try_add_tx(&impostor, &id, &policy, &env.ledger().timestamp(), &false)
        .is_err());
}

#[test]
fn expired_proof_is_rejected() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 0;
    let data = Bytes::from_slice(&env, b"x");

    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[1u8; 32]);
    let ts = env.ledger().timestamp();
    client.add_tx(&oracle, &id, &policy, &ts, &false);

    env.ledger().with_mut(|l| {
        l.timestamp = ts + 1801;
    });

    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Expired
    );
    assert!(!client.check_trustline_status(&protocol, &sender, &value, &data));
    assert!(client
        .try_require_trustline(&protocol, &sender, &value, &data)
        .is_err());
}

#[test]
fn require_trustline_fails_without_prevalidation() {
    let (env, _admin, _oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 10;
    let data = Bytes::from_slice(&env, b"unvalidated");

    assert!(client
        .try_require_trustline(&protocol, &sender, &value, &data)
        .is_err());
    assert!(!client.check_trustline_status(&protocol, &sender, &value, &data));
}

#[test]
fn require_trustline_succeeds_without_proof_when_oracle_disabled() {
    let (env, _admin, _oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 10;
    let data = Bytes::from_slice(&env, b"sanctions-only");

    assert!(client.trustline_oracle_enabled());
    assert!(!client.sanctions_oracle_enabled());

    client.set_validation_configuration(&false, &false, &None);

    assert!(!client.trustline_oracle_enabled());
    assert!(!client.sanctions_oracle_enabled());
    assert!(client.check_trustline_status(&protocol, &sender, &value, &data));
    client.require_trustline(&protocol, &sender, &value, &data);
}

#[test]
fn sanctions_still_reject_when_oracle_disabled() {
    let (env, admin, _oracle, protocol, client) = setup();
    let sender = Address::generate(&env);

    let sanctions_id = env.register(sanctions_list::SanctionsList, (&admin,));
    let sanctions = sanctions_list::SanctionsListClient::new(&env, &sanctions_id);
    sanctions.set_sanction(&sender, &true);

    let registry_id = client.registry();
    let registry = trustline_registry::TrustlineRegistryClient::new(&env, &registry_id);
    let sanctions_key = String::from_str(&env, "SANCTIONS_ONLY");
    registry.set_record(&sanctions_key, &sanctions_id);
    client.set_validation_configuration(&false, &true, &Some(sanctions_key));

    assert!(!client.trustline_oracle_enabled());
    assert!(client.sanctions_oracle_enabled());
    let data = Bytes::from_slice(&env, b"sanctions-only");
    assert!(!client.check_trustline_status(&protocol, &sender, &0, &data));
    assert!(client
        .try_require_trustline(&protocol, &sender, &0, &data)
        .is_err());
}

#[test]
fn wrong_intent_cannot_consume_proof() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 50;
    let data = Bytes::from_slice(&env, b"pay");
    let other_data = Bytes::from_slice(&env, b"other");
    let other_protocol = Address::generate(&env);

    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[4u8; 32]);
    client.add_tx(&oracle, &id, &policy, &env.ledger().timestamp(), &false);

    assert!(client
        .try_require_trustline(&protocol, &sender, &value, &other_data)
        .is_err());
    assert!(client
        .try_require_trustline(&protocol, &sender, &(value + 1), &data)
        .is_err());
    assert!(client
        .try_require_trustline(&other_protocol, &sender, &value, &data)
        .is_err());

    client.require_trustline(&protocol, &sender, &value, &data);
}

#[test]
fn add_tx_rejects_exact_replay() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 1;
    let data = Bytes::from_slice(&env, b"replay");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[5u8; 32]);
    let ts = env.ledger().timestamp();

    client.add_tx(&oracle, &id, &policy, &ts, &false);
    assert!(client
        .try_add_tx(&oracle, &id, &policy, &ts, &false)
        .is_err());
}

#[test]
fn sanctions_reject_when_enabled() {
    let (env, admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let bad = Address::generate(&env);

    let sanctions_id = env.register(sanctions_list::SanctionsList, (&admin,));
    let sanctions = sanctions_list::SanctionsListClient::new(&env, &sanctions_id);
    sanctions.set_sanction(&bad, &true);

    let registry_id = client.registry();
    let registry = trustline_registry::TrustlineRegistryClient::new(&env, &registry_id);
    let key = String::from_str(&env, "TRUSTLINE_TEST_ORACLE");
    registry.set_record(&key, &sanctions_id);

    client.set_validation_configuration(&true, &true, &Some(key));

    let value: i128 = 1;
    let data = Bytes::from_slice(&env, b"pay");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[2u8; 32]);
    client.add_tx(&oracle, &id, &policy, &env.ledger().timestamp(), &false);

    let addresses = soroban_sdk::vec![&env, bad.clone()];
    assert_eq!(
        client.get_tx_state(&sender, &id, &addresses),
        TxState::Rejected
    );

    let rejected =
        client.try_require_trustline_addrs(&protocol, &sender, &value, &data, &addresses);
    assert!(rejected.is_err());
}

#[test]
fn pending_then_approve() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 0;
    let data = Bytes::from_slice(&env, b"manual");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[3u8; 32]);
    let ts = env.ledger().timestamp();

    client.add_tx(&oracle, &id, &policy, &ts, &true);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Pending
    );

    client.approve_or_reject_tx(&id, &true);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Approved
    );

    client.require_trustline(&protocol, &sender, &value, &data);
}

#[test]
fn pending_then_reject() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 0;
    let data = Bytes::from_slice(&env, b"manual-reject");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[8u8; 32]);
    let ts = env.ledger().timestamp();

    client.add_tx(&oracle, &id, &policy, &ts, &true);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Pending
    );

    client.approve_or_reject_tx(&id, &false);
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Unknown
    );
    assert!(!client.check_trustline_status(&protocol, &sender, &value, &data));
    assert!(client
        .try_require_trustline(&protocol, &sender, &value, &data)
        .is_err());
}

#[test]
fn add_tx_rejects_timestamp_too_early() {
    let (env, _admin, oracle, protocol, client) = setup();
    let sender = Address::generate(&env);
    let value: i128 = 1;
    let data = Bytes::from_slice(&env, b"early");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[9u8; 32]);
    let now = env.ledger().timestamp();
    // max_skew_secs = 60 in setup()
    let too_early = now + 61;

    assert!(client
        .try_add_tx(&oracle, &id, &policy, &too_early, &false)
        .is_err());
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Unknown
    );
}

#[test]
fn add_tx_rejects_expired_at_registration() {
    let (env, _admin, oracle, protocol, client) = setup();
    env.ledger().with_mut(|l| {
        l.timestamp = 2000;
    });

    let sender = Address::generate(&env);
    let value: i128 = 1;
    let data = Bytes::from_slice(&env, b"late");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[10u8; 32]);
    let now = env.ledger().timestamp();
    // auto_validity_secs = 1800; reject when timestamp + auto_validity <= now
    let expired_at_submit = now.saturating_sub(1800);

    assert!(client
        .try_add_tx(&oracle, &id, &policy, &expired_at_submit, &false)
        .is_err());
    assert_eq!(
        client.get_tx_state(&sender, &id, &Vec::new(&env)),
        TxState::Unknown
    );
}

#[test]
fn intent_id_is_deterministic() {
    let env = Env::default();
    let sender = Address::generate(&env);
    let protocol = Address::generate(&env);
    let data = Bytes::from_slice(&env, b"abc");
    let a = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 42, &data);
    let b = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 42, &data);
    assert_eq!(a, b);
    let c = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 43, &data);
    assert_ne!(a, c);
}

/// Topics of the last event, as symbols, after checking it came from `contract`.
fn last_event_topics(env: &Env, contract: &Address) -> std::vec::Vec<std::string::String> {
    use soroban_sdk::testutils::Events as _;
    use soroban_sdk::xdr::{ContractEventBody, ScVal};
    let all = env.events().all().filter_by_contract(contract);
    let event = all.events().last().expect("no event from contract").clone();
    let ContractEventBody::V0(body) = event.body;
    body.topics
        .iter()
        .map(|t| match t {
            ScVal::Symbol(sym) => sym.to_utf8_string_lossy(),
            other => panic!("non-symbol topic {other:?}"),
        })
        .collect()
}

fn last_event_data(env: &Env, contract: &Address) -> Vec<Address> {
    use soroban_sdk::testutils::Events as _;
    use soroban_sdk::xdr::ContractEventBody;
    use soroban_sdk::{TryFromVal, Val};
    let all = env.events().all().filter_by_contract(contract);
    let event = all.events().last().expect("no event from contract").clone();
    let ContractEventBody::V0(body) = event.body;
    let data = Val::try_from_val(env, &body.data).unwrap();
    Vec::<Address>::try_from_val(env, &data).unwrap()
}

fn topics(_env: &Env, a: &str, b: &str) -> std::vec::Vec<std::string::String> {
    std::vec![a.into(), b.into()]
}

#[test]
fn admin_changes_and_upgrades_emit_events() {
    let (env, _admin, _oracle, _protocol, client) = setup();
    let new_admin = Address::generate(&env);
    let new_auditor = Address::generate(&env);

    client.set_auditor(&new_auditor);
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "auditor"));

    client.begin_admin_transfer(&new_admin);
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "adm_start"));
    client.cancel_admin_transfer();
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "adm_cancel"));
    client.begin_admin_transfer(&new_admin);
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS);
    client.accept_admin_transfer();
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "admin"));
    assert_eq!(client.admin(), new_admin);

    let wasm_hash = upload_validation_engine_wasm(&env);
    client.upgrade(&wasm_hash);
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "upgrade"));
}

#[test]
fn constructor_rejects_unusable_validity_settings() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let registry = Address::generate(&env);
    let max = ve_core::MAX_VALIDITY_SECS;
    // (auto, manual, skew)
    let bad: [(u64, u64, u64); 5] = [
        (0, 432000, 0),
        (1800, 0, 60),
        (max + 1, 432000, 60),
        (1800, max + 1, 60),
        (1800, 432000, 1801),
    ];
    for (auto, manual, skew) in bad {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            env.register(ValidationEngine, (&admin, &registry, auto, manual, skew));
        }));
        assert!(r.is_err(), "accepted auto={auto} manual={manual} skew={skew}");
    }
    // Boundaries are accepted.
    env.register(ValidationEngine, (&admin, &registry, max, max, max));
}

#[test]
fn pauser_stops_every_check_and_only_the_admin_resumes() {
    let (env, admin, oracle, protocol, client) = setup();
    let pauser = Address::generate(&env);
    let sender = Address::generate(&env);
    let value: i128 = 5;
    let data = Bytes::from_slice(&env, b"pay");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, value, &data);
    let policy = BytesN::from_array(&env, &[3u8; 32]);
    let ts = env.ledger().timestamp();
    client.add_tx(&oracle, &id, &policy, &ts, &false);

    // The admin is the first pauser, as with the auditor.
    assert_eq!(client.pausers(), Vec::from_array(&env, [admin.clone()]));
    client.grant_pauser(&pauser);
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "pauser"));
    assert!(client.is_pauser(&pauser));

    client.pause(&pauser);
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "pause"));
    assert!(client.paused());
    let paused_at = client.paused_at();
    assert_eq!(paused_at, ts);

    // Fail closed: the approved proof can neither be read as approved nor be spent.
    let none = Vec::new(&env);
    assert_eq!(client.get_tx_state(&sender, &id, &none), TxState::Rejected);
    assert!(!client.check_trustline_status(&protocol, &sender, &value, &data));
    assert_eq!(
        client.try_require_trustline(&protocol, &sender, &value, &data),
        Err(Ok(Error::Paused))
    );
    assert_eq!(client.try_pause(&pauser), Err(Ok(Error::Paused)));

    // Resuming needs the admin's signature, not the pauser's.
    let contract_id = client.address.clone();
    let unpause = MockAuthInvoke {
        contract: &contract_id,
        fn_name: "unpause",
        args: (paused_at,).into_val(&env),
        sub_invokes: &[],
    };
    assert!(client
        .mock_auths(&[MockAuth { address: &pauser, invoke: &unpause }])
        .try_unpause(&paused_at)
        .is_err());
    client
        .mock_auths(&[MockAuth { address: &admin, invoke: &unpause }])
        .unpause(&paused_at);
    assert_eq!(last_event_topics(&env, &client.address), topics(&env, "cfg", "unpause"));
    assert!(!client.paused());
    assert_eq!(client.paused_at(), 0);

    env.mock_all_auths();
    client.require_trustline(&protocol, &sender, &value, &data);
}

#[test]
fn unpause_only_lifts_the_pause_it_names() {
    let (env, admin, _oracle, _protocol, client) = setup();
    env.ledger().with_mut(|l| l.timestamp = 1_000_000);
    assert_eq!(client.try_unpause(&0), Err(Ok(Error::NotPaused)));

    client.pause(&admin);
    let first = client.paused_at();
    assert_eq!(client.try_unpause(&0), Err(Ok(Error::NotCurrentPause)));
    client.unpause(&first);

    // Used a second time, it neither runs on a running engine nor lifts the next pause.
    assert_eq!(client.try_unpause(&first), Err(Ok(Error::NotPaused)));
    env.ledger().with_mut(|l| l.timestamp += 3_600);
    client.pause(&admin);
    assert_eq!(client.try_unpause(&first), Err(Ok(Error::NotCurrentPause)));
    assert!(client.paused());

    client.unpause(&client.paused_at());
    assert!(!client.paused());
}

/// An engine paused before it was upgraded to this version has no recorded timestamp.
#[test]
fn an_engine_paused_before_paused_at_existed_resumes_with_zero() {
    let (env, admin, _oracle, _protocol, client) = setup();
    env.ledger().with_mut(|l| l.timestamp = 1_000_000);
    client.pause(&admin);
    env.as_contract(&client.address, || {
        env.storage().instance().remove(&ve_core::DataKey::PausedAt)
    });
    assert_eq!(client.paused_at(), 0);
    client.unpause(&0);
    assert!(!client.paused());
}

#[test]
fn only_a_pauser_can_pause() {
    let (env, _admin, _oracle, _protocol, client) = setup();
    let pauser = Address::generate(&env);
    let other = Address::generate(&env);

    assert_eq!(client.try_pause(&other), Err(Ok(Error::Unauthorized)));

    client.grant_pauser(&pauser);
    client.revoke_pauser(&pauser);
    assert!(!client.is_pauser(&pauser));
    assert_eq!(client.try_pause(&pauser), Err(Ok(Error::Unauthorized)));
    assert!(!client.paused());
}

#[test]
fn pause_needs_the_pauser_signature() {
    let (env, admin, _oracle, _protocol, client) = setup();
    env.set_auths(&[]);
    assert!(client.try_pause(&admin).is_err());
    assert!(!client.paused());
}

#[test]
fn pause_refuses_new_proofs() {
    let (env, admin, oracle, protocol, client) = setup();
    client.pause(&admin);

    let sender = Address::generate(&env);
    let data = Bytes::from_slice(&env, b"pay");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 0, &data);
    let policy = BytesN::from_array(&env, &[4u8; 32]);
    let ts = env.ledger().timestamp();
    assert_eq!(
        client.try_add_tx(&oracle, &id, &policy, &ts, &false),
        Err(Ok(Error::Paused))
    );
}

#[test]
fn pause_fails_closed_even_with_the_oracle_disabled() {
    let (env, admin, _oracle, protocol, client) = setup();
    client.set_validation_configuration(&false, &false, &None);
    let sender = Address::generate(&env);
    let data = Bytes::from_slice(&env, b"pay");

    client.require_trustline(&protocol, &sender, &0, &data);

    client.pause(&admin);
    assert!(!client.check_trustline_status(&protocol, &sender, &0, &data));
    assert_eq!(
        client.try_require_trustline(&protocol, &sender, &0, &data),
        Err(Ok(Error::Paused))
    );
}

#[test]
fn upgrade_keeps_the_pause() {
    let (env, admin, _oracle, _protocol, client) = setup();
    client.pause(&admin);
    let paused_at = client.paused_at();
    let wasm_hash = upload_validation_engine_wasm(&env);
    client.upgrade(&wasm_hash);
    assert!(client.paused());
    assert_eq!(client.paused_at(), paused_at);
    assert_eq!(client.pausers(), Vec::from_array(&env, [admin]));
}

#[test]
fn admin_transfer_takes_two_steps_and_three_days() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let new_admin = Address::generate(&env);
    assert_eq!(client.admin_transfer_delay(), 3 * 86_400);
    assert_eq!(client.pending_admin(), None);
    assert_eq!(client.try_accept_admin_transfer(), Err(Ok(Error::NoPendingAdmin)));

    let start = env.ledger().timestamp();
    client.begin_admin_transfer(&new_admin);
    assert_eq!(
        client.pending_admin(),
        Some(PendingAdmin {
            new_admin: new_admin.clone(),
            accept_after: start + 3 * 86_400,
        })
    );
    // Nothing changes until the new admin accepts, after the delay.
    assert_eq!(client.admin(), admin);
    env.ledger().with_mut(|l| l.timestamp = start + 3 * 86_400 - 1);
    assert_eq!(
        client.try_accept_admin_transfer(),
        Err(Ok(Error::AdminTransferNotReady))
    );
    assert_eq!(client.admin(), admin);

    env.ledger().with_mut(|l| l.timestamp = start + 3 * 86_400);
    client.accept_admin_transfer();
    assert_eq!(client.admin(), new_admin);
    assert_eq!(client.pending_admin(), None);

    // The former admin has no right left.
    let contract_id = client.address.clone();
    let configure = MockAuthInvoke {
        contract: &contract_id,
        fn_name: "set_validation_configuration",
        args: (false, false, None::<String>).into_val(&env),
        sub_invokes: &[],
    };
    assert!(client
        .mock_auths(&[MockAuth { address: &admin, invoke: &configure }])
        .try_set_validation_configuration(&false, &false, &None)
        .is_err());
}

#[test]
fn admin_transfer_needs_the_new_admin_signature() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let new_admin = Address::generate(&env);
    client.begin_admin_transfer(&new_admin);
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS);

    let contract_id = client.address.clone();
    let accept = MockAuthInvoke {
        contract: &contract_id,
        fn_name: "accept_admin_transfer",
        args: ().into_val(&env),
        sub_invokes: &[],
    };
    assert!(client
        .mock_auths(&[MockAuth { address: &admin, invoke: &accept }])
        .try_accept_admin_transfer()
        .is_err());
    assert_eq!(client.admin(), admin);

    client
        .mock_auths(&[MockAuth { address: &new_admin, invoke: &accept }])
        .accept_admin_transfer();
    assert_eq!(client.admin(), new_admin);
}

#[test]
fn begin_admin_transfer_needs_the_admin_signature() {
    let (env, _admin, _oracle, _protocol, client) = setup();
    let attacker = Address::generate(&env);
    env.set_auths(&[]);
    assert!(client.try_begin_admin_transfer(&attacker).is_err());
    assert!(client.try_cancel_admin_transfer().is_err());
    env.mock_all_auths();
    assert_eq!(client.pending_admin(), None);
}

#[test]
fn a_cancelled_or_replaced_transfer_cannot_be_accepted() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let first = Address::generate(&env);
    let second = Address::generate(&env);

    assert_eq!(client.try_cancel_admin_transfer(), Err(Ok(Error::NoPendingAdmin)));
    client.begin_admin_transfer(&first);
    client.cancel_admin_transfer();
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS);
    assert_eq!(client.try_accept_admin_transfer(), Err(Ok(Error::NoPendingAdmin)));
    assert_eq!(client.admin(), admin);

    // A new transfer replaces the pending one and restarts the delay.
    client.begin_admin_transfer(&first);
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS - 10);
    client.begin_admin_transfer(&second);
    env.ledger().with_mut(|l| l.timestamp += 10);
    assert_eq!(
        client.try_accept_admin_transfer(),
        Err(Ok(Error::AdminTransferNotReady))
    );
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS);
    client.accept_admin_transfer();
    assert_eq!(client.admin(), second);
}

#[test]
fn admin_transfer_delay_changes_after_a_wait() {
    let (env, _admin, _oracle, _protocol, client) = setup();
    let day = 86_400u64;
    let start = env.ledger().timestamp();

    // An increase applies after min(new delay, 5 days)
    client.change_admin_transfer_delay(&(10 * day));
    assert_eq!(
        client.pending_admin_transfer_delay(),
        Some(PendingAdminDelay {
            new_delay: 10 * day,
            effect_after: start + 5 * day,
        })
    );
    assert_eq!(client.admin_transfer_delay(), 3 * day);
    env.ledger().with_mut(|l| l.timestamp = start + 5 * day);
    assert_eq!(client.admin_transfer_delay(), 10 * day);
    assert_eq!(client.pending_admin_transfer_delay(), None);

    // A decrease applies after the difference, so it is never faster than the current delay
    let now = env.ledger().timestamp();
    client.change_admin_transfer_delay(&day);
    assert_eq!(
        client.pending_admin_transfer_delay().unwrap().effect_after,
        now + 9 * day
    );
    // ... and a transfer begun meanwhile still waits for the current delay
    let new_admin = Address::generate(&env);
    client.begin_admin_transfer(&new_admin);
    assert_eq!(client.pending_admin().unwrap().accept_after, now + 10 * day);

    // A change that has not taken effect yet can be rolled back
    client.rollback_admin_transfer_delay();
    assert_eq!(client.pending_admin_transfer_delay(), None);
    env.ledger().with_mut(|l| l.timestamp = now + 9 * day);
    assert_eq!(client.admin_transfer_delay(), 10 * day);
}

#[test]
fn only_the_admin_changes_the_admin_transfer_delay() {
    let (env, _admin, _oracle, _protocol, client) = setup();
    env.set_auths(&[]);
    assert!(client.try_change_admin_transfer_delay(&0).is_err());
    assert!(client.try_rollback_admin_transfer_delay().is_err());
}

#[test]
fn admin_moves_the_engine_to_another_registry() {
    let (env, admin, oracle, protocol, client) = setup();
    let old_registry = client.registry();
    let new_oracle = Address::generate(&env);
    let new_registry = env.register(
        TrustlineRegistry,
        (
            &admin,
            Vec::from_array(&env, [new_oracle.clone()]),
            Vec::<Address>::new(&env),
        ),
    );
    let policy = BytesN::from_array(&env, &[3u8; 32]);
    let sender = Address::generate(&env);
    let id_for = |data: &[u8]| {
        intent_id(
            &env,
            ValidationMode::Dapp,
            &sender,
            &protocol,
            1,
            &Bytes::from_slice(&env, data),
        )
    };

    client.update_validation_registry(&new_registry);
    assert_eq!(
        last_event_topics(&env, &client.address),
        topics(&env, "cfg", "registry")
    );
    assert_eq!(
        last_event_data(&env, &client.address),
        Vec::from_array(&env, [old_registry.clone(), new_registry.clone()])
    );
    assert_eq!(client.registry(), new_registry);

    // Proofs are now checked against the new registry's oracles only
    let ts = env.ledger().timestamp();
    assert!(client
        .try_add_tx(&oracle, &id_for(b"old"), &policy, &ts, &false)
        .is_err());
    client.add_tx(&new_oracle, &id_for(b"new"), &policy, &ts, &false);

    // And back
    client.update_validation_registry(&old_registry);
    assert_eq!(client.registry(), old_registry);
    client.add_tx(&oracle, &id_for(b"back"), &policy, &ts, &false);
}

#[test]
fn only_the_admin_changes_the_registry() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let none = Vec::<Address>::new(&env);
    let other = env.register(TrustlineRegistry, (&admin, none.clone(), none));
    let before = client.registry();
    env.set_auths(&[]);
    assert!(client.try_update_validation_registry(&other).is_err());
    env.mock_all_auths();
    assert_eq!(client.registry(), before);
}

#[test]
fn admin_transfer_moves_neither_the_auditor_nor_the_pausers() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let timelock = Address::generate(&env);
    // `init` makes the first admin the auditor and the only pauser
    assert_eq!(client.auditor(), admin);
    assert_eq!(client.pausers(), Vec::from_array(&env, [admin.clone()]));

    client.begin_admin_transfer(&timelock);
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS);
    client.accept_admin_transfer();
    assert_eq!(client.admin(), timelock);
    assert_eq!(client.auditor(), admin);
    assert!(client.is_pauser(&admin));
}

#[test]
fn hand_over_reassigns_the_pausers_and_the_auditor_first() {
    let (env, admin, _oracle, _protocol, client) = setup();
    let (timelock, pauser, auditor) = (
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    );
    // The README's hand-over: while the deployer is still admin, no proof and no delay
    client.grant_pauser(&pauser);
    client.revoke_pauser(&admin);
    client.set_auditor(&auditor);
    client.begin_admin_transfer(&timelock);
    env.ledger().with_mut(|l| l.timestamp += ve_core::ADMIN_TRANSFER_DELAY_SECS);
    client.accept_admin_transfer();

    assert_eq!(client.admin(), timelock);
    assert_eq!(client.auditor(), auditor);
    assert_eq!(client.pausers(), Vec::from_array(&env, [pauser]));
}

/// The account whose signature the last call required, `None` if it required none.
fn signer(env: &Env) -> Option<Address> {
    env.auths().first().map(|(account, _)| account.clone())
}

#[test]
fn each_action_needs_the_signature_of_its_role() {
    let (env, admin, oracle, protocol, client) = setup();
    let (auditor, pauser) = (Address::generate(&env), Address::generate(&env));
    let sender = Address::generate(&env);
    let data = Bytes::from_slice(&env, b"pay");
    let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 1, &data);
    let policy = BytesN::from_array(&env, &[0u8; 32]);

    client.set_auditor(&auditor);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.grant_pauser(&pauser);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.revoke_pauser(&pauser);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.set_validation_configuration(&true, &false, &None);
    assert_eq!(signer(&env), Some(admin));

    client.add_tx(&oracle, &id, &policy, &env.ledger().timestamp(), &true);
    assert_eq!(signer(&env), Some(oracle));
    client.approve_or_reject_tx(&id, &true);
    assert_eq!(signer(&env), Some(auditor));
    client.require_trustline(&protocol, &sender, &1, &data);
    assert_eq!(signer(&env), Some(protocol));
}

/// Moves time forward, with a ledger every 5 seconds: the storage of a proof expires with ledgers.
fn wait(env: &Env, secs: u64) {
    env.ledger().with_mut(|l| {
        l.timestamp += secs;
        l.sequence_number += (secs / 5) as u32;
    });
}

#[test]
fn a_proof_lasts_exactly_as_long_as_its_validity() {
    // Validity of `setup`, from the oracle's timestamp or from the auditor's approval
    for (approval_required, validity) in [(false, 1_800), (true, 432_000)] {
        let (env, _admin, oracle, protocol, client) = setup();
        let sender = Address::generate(&env);
        let data = Bytes::from_slice(&env, b"pay");
        let id = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 1, &data);
        let policy = BytesN::from_array(&env, &[0u8; 32]);
        let state = || client.get_tx_state(&sender, &id, &Vec::new(&env));

        let now = env.ledger().timestamp();
        client.add_tx(&oracle, &id, &policy, &now, &approval_required);
        if approval_required {
            wait(&env, 1_790);
            client.approve_or_reject_tx(&id, &true);
        }
        wait(&env, validity - 1);
        assert_eq!(state(), TxState::Approved);
        wait(&env, 1);
        assert_eq!(state(), TxState::Expired);
        assert_eq!(
            client.try_require_trustline(&protocol, &sender, &1, &data),
            Err(Ok(Error::NotApproved))
        );
    }
}

/// A protected contract, written with the published `trustline-sdk`.
#[contract]
struct Payments;

#[contractimpl]
impl Payments {
    pub fn __constructor(env: Env, validation_engine: Address) {
        set_validation_engine(&env, &validation_engine);
    }

    pub fn pay(env: Env, sender: Address, to: Address, amount: i128) {
        sender.require_auth();
        require_trustline_addrs!(env, sender, amount, "pay"(to, amount), [to]);
    }
}

#[test]
fn a_published_proof_lets_the_protected_contract_run_once() {
    let (env, _admin, oracle, _protocol, client) = setup();
    let payments = PaymentsClient::new(&env, &env.register(Payments, (&client.address,)));
    let (sender, to) = (Address::generate(&env), Address::generate(&env));
    let other = Address::generate(&env);
    let amount: i128 = 100;
    // What the backend computes from `pay(address,i128)` and its arguments
    let data = encode_intent(&env, "pay", (to.clone(), amount));
    let id = intent_id(
        &env,
        ValidationMode::Dapp,
        &sender,
        &payments.address,
        amount,
        &data,
    );
    let policy = BytesN::from_array(&env, &[0u8; 32]);

    assert!(payments.try_pay(&sender, &to, &amount).is_err());
    client.add_tx(&oracle, &id, &policy, &env.ledger().timestamp(), &false);

    // The proof is for this sender, recipient and amount
    assert!(payments.try_pay(&other, &to, &amount).is_err());
    assert!(payments.try_pay(&sender, &other, &amount).is_err());
    assert!(payments.try_pay(&sender, &to, &(amount + 1)).is_err());
    // Only the protected contract spends it
    env.set_auths(&[]);
    assert!(client
        .try_require_trustline(&payments.address, &sender, &amount, &data)
        .is_err());
    env.mock_all_auths();

    payments.pay(&sender, &to, &amount);
    assert!(payments.try_pay(&sender, &to, &amount).is_err());
}
