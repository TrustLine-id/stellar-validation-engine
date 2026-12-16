#![cfg(test)]

// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env};

/// The account whose signature the last call required, `None` if it required none.
fn signer(env: &Env) -> Option<Address> {
    env.auths().first().map(|(account, _)| account.clone())
}

#[test]
fn set_and_check_sanction() {
    let env = Env::default();
    env.mock_all_auths();

    let owner = Address::generate(&env);
    let target = Address::generate(&env);
    let contract_id = env.register(SanctionsList, (&owner,));
    let client = SanctionsListClient::new(&env, &contract_id);

    assert!(!client.is_sanctioned(&target));
    client.set_sanction(&target, &true);
    assert!(client.is_sanctioned(&target));
    client.set_sanction(&target, &false);
    assert!(!client.is_sanctioned(&target));
}

#[test]
fn changes_need_the_signature_of_the_owner() {
    let env = Env::default();
    env.mock_all_auths();
    let (owner, new_owner) = (Address::generate(&env), Address::generate(&env));
    let target = Address::generate(&env);
    let client = SanctionsListClient::new(&env, &env.register(SanctionsList, (&owner,)));

    client.set_sanction(&target, &true);
    assert_eq!(signer(&env), Some(owner.clone()));
    client.set_owner(&new_owner);
    assert_eq!(signer(&env), Some(owner));

    client.set_sanction(&target, &false);
    assert_eq!(signer(&env), Some(new_owner));
}
