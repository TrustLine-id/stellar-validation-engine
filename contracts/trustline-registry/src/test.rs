#![cfg(test)]
extern crate std;

// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
use super::*;
use soroban_sdk::{testutils::Address as _, vec, Address, Env, String};

fn setup() -> (Env, Address, TrustlineRegistryClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let none = Vec::<Address>::new(&env);
    let id = env.register(TrustlineRegistry, (&admin, none.clone(), none));
    let client = TrustlineRegistryClient::new(&env, &id);
    (env, admin, client)
}

/// The account whose signature the last call required, `None` if it required none.
fn signer(env: &Env) -> Option<Address> {
    env.auths().first().map(|(account, _)| account.clone())
}

#[test]
fn constructor_sets_the_admin_oracles_and_guardians() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let (oracle, second) = (Address::generate(&env), Address::generate(&env));
    let (alice, bob) = (Address::generate(&env), Address::generate(&env));
    let id = env.register(
        TrustlineRegistry,
        (
            &admin,
            vec![&env, oracle.clone(), second.clone()],
            vec![&env, alice.clone(), bob.clone()],
        ),
    );
    let client = TrustlineRegistryClient::new(&env, &id);
    assert_eq!(client.admin(), admin);
    assert_eq!(client.pending_admin(), None);
    assert_eq!(client.oracles(), vec![&env, oracle.clone(), second.clone()]);
    assert!(client.is_oracle(&oracle) && client.is_oracle(&second));
    assert_eq!(client.guardians(), vec![&env, alice, bob]);
    // The admin is not a guardian unless listed
    assert!(!client.is_guardian(&admin));
}

#[test]
fn oracle_add_and_remove() {
    let (env, _admin, client) = setup();
    let (oracle, other) = (Address::generate(&env), Address::generate(&env));
    let guardian = Address::generate(&env);
    client.grant_guardian(&guardian);
    assert!(!client.is_oracle(&oracle));
    client.add_oracle(&oracle);
    client.add_oracle(&other);
    // Adding twice keeps one entry
    client.add_oracle(&oracle);
    assert!(client.is_oracle(&oracle));
    assert_eq!(client.oracles(), vec![&env, oracle.clone(), other.clone()]);
    client.remove_oracle(&guardian, &oracle);
    assert!(!client.is_oracle(&oracle));
    assert_eq!(client.oracles(), vec![&env, other]);
}

#[test]
fn only_guardians_remove_oracles() {
    let (env, _admin, client) = setup();
    let oracle = Address::generate(&env);
    let guardian = Address::generate(&env);
    let stranger = Address::generate(&env);
    client.add_oracle(&oracle);

    assert_eq!(
        client.try_remove_oracle(&stranger, &oracle),
        Err(Ok(Error::NotGuardian))
    );
    client.grant_guardian(&guardian);
    assert!(client.is_guardian(&guardian));
    client.remove_oracle(&guardian, &oracle);
    assert!(!client.is_oracle(&oracle));

    client.revoke_guardian(&guardian);
    assert!(!client.is_guardian(&guardian));
    client.add_oracle(&oracle);
    assert_eq!(
        client.try_remove_oracle(&guardian, &oracle),
        Err(Ok(Error::NotGuardian))
    );
}

#[test]
fn removing_an_oracle_needs_the_guardian_signature() {
    use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
    use soroban_sdk::IntoVal;
    let env = Env::default();
    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    let guardian = Address::generate(&env);
    let id = env.register(
        TrustlineRegistry,
        (&admin, Vec::<Address>::new(&env), vec![&env, guardian.clone()]),
    );
    let client = TrustlineRegistryClient::new(&env, &id);
    client
        .mock_auths(&[MockAuth {
            address: &admin,
            invoke: &MockAuthInvoke {
                contract: &id,
                fn_name: "add_oracle",
                args: (oracle.clone(),).into_val(&env),
                sub_invokes: &[],
            },
        }])
        .add_oracle(&oracle);
    // No signature from the guardian
    assert!(client.try_remove_oracle(&guardian, &oracle).is_err());
    assert!(client.is_oracle(&oracle));
}

#[test]
fn admin_transfer_waits_for_the_delay_and_the_new_admin() {
    use soroban_sdk::testutils::Ledger as _;
    let (env, _admin, client) = setup();
    let new_admin = Address::generate(&env);

    assert_eq!(
        client.try_accept_admin_transfer(),
        Err(Ok(Error::NoPendingAdmin))
    );
    client.begin_admin_transfer(&new_admin);
    let pending = client.pending_admin().unwrap();
    assert_eq!(pending.new_admin, new_admin);
    assert_eq!(
        client.try_accept_admin_transfer(),
        Err(Ok(Error::AdminTransferNotReady))
    );

    env.ledger()
        .with_mut(|l| l.timestamp = pending.accept_after);
    client.accept_admin_transfer();
    assert_eq!(client.admin(), new_admin);
    assert_eq!(client.pending_admin(), None);
}

#[test]
fn admin_transfer_can_be_canceled() {
    let (env, admin, client) = setup();
    assert_eq!(
        client.try_cancel_admin_transfer(&admin),
        Err(Ok(Error::NoPendingAdmin))
    );
    client.begin_admin_transfer(&Address::generate(&env));
    client.cancel_admin_transfer(&admin);
    assert_eq!(client.pending_admin(), None);
    assert_eq!(client.admin(), admin);
}

#[test]
fn record_set_get_remove() {
    let (env, _admin, client) = setup();
    let list = Address::generate(&env);
    let key = String::from_str(&env, "TRUSTLINE_TEST_ORACLE");

    assert_eq!(client.get_record(&key), None);
    client.set_record(&key, &list);
    assert_eq!(client.get_record(&key), Some(list.clone()));
    client.remove_record(&key);
    assert_eq!(client.get_record(&key), None);
}

#[test]
fn get_all_records_lists_live_keys_only() {
    let (env, _admin, client) = setup();
    let list_a = Address::generate(&env);
    let list_b = Address::generate(&env);
    let key_a = String::from_str(&env, "SANCTIONS_A");
    let key_b = String::from_str(&env, "SANCTIONS_B");

    let (keys0, addrs0) = client.get_all_records();
    assert_eq!(keys0.len(), 0);
    assert_eq!(addrs0.len(), 0);

    client.set_record(&key_a, &list_a);
    client.set_record(&key_b, &list_b);
    // Update must not duplicate the key in the index.
    client.set_record(&key_a, &list_a);

    let (keys, addrs) = client.get_all_records();
    assert_eq!(keys.len(), 2);
    assert_eq!(addrs.len(), 2);
    assert_eq!(keys.get(0).unwrap(), key_a);
    assert_eq!(addrs.get(0).unwrap(), list_a);
    assert_eq!(keys.get(1).unwrap(), key_b);
    assert_eq!(addrs.get(1).unwrap(), list_b);

    client.remove_record(&key_a);
    let (keys2, addrs2) = client.get_all_records();
    assert_eq!(keys2.len(), 1);
    assert_eq!(addrs2.len(), 1);
    assert_eq!(keys2.get(0).unwrap(), key_b);
    assert_eq!(addrs2.get(0).unwrap(), list_b);
}

#[test]
fn version_is_3() {
    let (_env, _admin, client) = setup();
    assert_eq!(client.version(), 3);
}

#[test]
fn admin_transfer_delay_changes_after_a_wait() {
    use soroban_sdk::testutils::Ledger as _;
    let (env, admin, client) = setup();
    let day = 86_400u64;
    let start = env.ledger().timestamp();
    assert_eq!(client.admin_transfer_delay(), 3 * day);

    // A decrease applies after the difference with the current delay
    client.change_admin_transfer_delay(&day);
    assert_eq!(
        client.pending_admin_transfer_delay(),
        Some(PendingAdminDelay {
            new_delay: day,
            effect_after: start + 2 * day,
        })
    );
    env.ledger().with_mut(|l| l.timestamp = start + 2 * day);
    assert_eq!(client.admin_transfer_delay(), day);

    // An increase applies after min(new delay, 5 days); a new change replaces it
    let now = env.ledger().timestamp();
    client.change_admin_transfer_delay(&(30 * day));
    assert_eq!(
        client.pending_admin_transfer_delay().unwrap().effect_after,
        now + 5 * day
    );
    client.change_admin_transfer_delay(&(2 * day));
    assert_eq!(
        client.pending_admin_transfer_delay(),
        Some(PendingAdminDelay {
            new_delay: 2 * day,
            effect_after: now + 2 * day,
        })
    );
    client.rollback_admin_transfer_delay(&admin);
    assert_eq!(client.pending_admin_transfer_delay(), None);
    assert_eq!(client.admin_transfer_delay(), day);

    client.begin_admin_transfer(&Address::generate(&env));
    assert_eq!(client.pending_admin().unwrap().accept_after, now + day);
}

#[test]
fn only_the_admin_changes_the_admin_transfer_delay() {
    let (env, admin, client) = setup();
    env.set_auths(&[]);
    assert!(client.try_change_admin_transfer_delay(&0).is_err());
    assert!(client.try_rollback_admin_transfer_delay(&admin).is_err());
}

#[test]
fn guardians_cancel_a_pending_admin_transfer_at_once() {
    use soroban_sdk::testutils::Ledger as _;
    let (env, admin, client) = setup();
    let guardian = Address::generate(&env);
    let stranger = Address::generate(&env);
    let new_admin = Address::generate(&env);
    client.grant_guardian(&guardian);

    client.begin_admin_transfer(&new_admin);
    assert_eq!(
        client.try_cancel_admin_transfer(&stranger),
        Err(Ok(Error::NotGuardian))
    );
    client.cancel_admin_transfer(&guardian);
    assert_eq!(client.pending_admin(), None);

    // The new admin can no longer accept, even after the delay
    env.ledger()
        .with_mut(|l| l.timestamp += ADMIN_TRANSFER_DELAY_SECS);
    assert_eq!(
        client.try_accept_admin_transfer(),
        Err(Ok(Error::NoPendingAdmin))
    );
    assert_eq!(client.admin(), admin);

    // A revoked guardian no longer can
    client.begin_admin_transfer(&new_admin);
    client.revoke_guardian(&guardian);
    assert_eq!(
        client.try_cancel_admin_transfer(&guardian),
        Err(Ok(Error::NotGuardian))
    );
    assert!(client.pending_admin().is_some());
}

#[test]
fn guardians_roll_back_a_pending_delay_change_at_once() {
    let (env, _admin, client) = setup();
    let guardian = Address::generate(&env);
    let stranger = Address::generate(&env);
    client.grant_guardian(&guardian);

    client.change_admin_transfer_delay(&0);
    assert!(client.pending_admin_transfer_delay().is_some());
    assert_eq!(
        client.try_rollback_admin_transfer_delay(&stranger),
        Err(Ok(Error::NotGuardian))
    );
    client.rollback_admin_transfer_delay(&guardian);
    assert_eq!(client.pending_admin_transfer_delay(), None);
    assert_eq!(client.admin_transfer_delay(), ADMIN_TRANSFER_DELAY_SECS);
}

#[test]
fn canceling_an_admin_transfer_needs_the_caller_signature() {
    let (env, _admin, client) = setup();
    let guardian = Address::generate(&env);
    client.grant_guardian(&guardian);
    client.begin_admin_transfer(&Address::generate(&env));
    client.change_admin_transfer_delay(&0);
    // No signature from the guardian
    env.set_auths(&[]);
    assert!(client.try_cancel_admin_transfer(&guardian).is_err());
    assert!(client.try_rollback_admin_transfer_delay(&guardian).is_err());
    assert!(client.pending_admin().is_some());
    assert!(client.pending_admin_transfer_delay().is_some());
}

#[test]
fn changes_need_the_signature_of_the_admin() {
    use soroban_sdk::testutils::Ledger as _;
    let (env, admin, client) = setup();
    let (account, new_admin) = (Address::generate(&env), Address::generate(&env));
    let key = String::from_str(&env, "SANCTIONS");

    client.set_record(&key, &account);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.remove_record(&key);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.add_oracle(&account);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.grant_guardian(&account);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.revoke_guardian(&account);
    assert_eq!(signer(&env), Some(admin.clone()));
    client.begin_admin_transfer(&new_admin);
    assert_eq!(signer(&env), Some(admin));

    // The new admin signs to accept, then signs the changes
    env.ledger()
        .with_mut(|l| l.timestamp += ADMIN_TRANSFER_DELAY_SECS);
    client.accept_admin_transfer();
    assert_eq!(signer(&env), Some(new_admin.clone()));
    client.set_record(&key, &account);
    assert_eq!(signer(&env), Some(new_admin));
}
