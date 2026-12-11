#![no_std]
// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
//! Trustline Registry (Soroban).
//!
//! - Oracle allowlist: `add_oracle` / `remove_oracle` / `is_oracle` / `oracles`
//! - Guardians: may only remove an oracle, drop a pending admin transfer or a pending change of the
//!   admin transfer delay, at once (emergency, outside the admin's timelock)
//! - Key → address records (sanctions lists, etc.): `set_record` / `get_record`
//! - Enumeration: `get_all_records` via an on-chain key index
//! - Admin transfer in two steps, after a delay (3 days initially, changed with `change_admin_transfer_delay`)
//!
//! Not upgradeable: every VE of the network reads `is_oracle` from this contract. Deployed with its
//! final admin (the registry's timelock), its first oracles and its guardians, so that nobody holds it
//! alone, even briefly.
//!
//! Keys are hashed with keccak256 of the UTF-8 bytes.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, Address, BytesN, Env, String, Vec,
};

mod events;
use events::{
    RegistryAdminDelayCanceled, RegistryAdminDelayScheduled, RegistryAdminTransferCanceled,
    RegistryAdminTransferStarted, RegistryAdminTransferred, RegistryGuardianUpdated, RegistryInit,
    RegistryOracleUpdated, RegistryRecordRemoved, RegistryRecordSet,
};

/// Initial wait between `begin_admin_transfer` and `accept_admin_transfer`: 3 days, as for the VE. The
/// admin changes it with `change_admin_transfer_delay`.
pub const ADMIN_TRANSFER_DELAY_SECS: u64 = 3 * 86_400;

/// Longest wait before an increase of the admin transfer delay takes effect: 5 days.
pub const ADMIN_DELAY_INCREASE_WAIT_SECS: u64 = 5 * 86_400;

/// A change of the admin transfer delay scheduled by `change_admin_transfer_delay`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingAdminDelay {
    pub new_delay: u64,
    /// Ledger timestamp from which `new_delay` applies.
    pub effect_after: u64,
}

#[contract]
pub struct TrustlineRegistry;

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    /// Accounts allowed to publish proofs (`add_tx` on the engines).
    Oracles,
    Record(BytesN<32>),
    /// Enumeration index of original string keys.
    RecordKeys,
    /// Whether a hashed key was already pushed into `RecordKeys`.
    KeySeen(BytesN<32>),
    /// Accounts allowed to `remove_oracle`.
    Guardians,
    /// Admin transfer started by `begin_admin_transfer`, waiting for `accept_admin_transfer`.
    PendingAdmin,
    /// Admin transfer delay, when changed from `ADMIN_TRANSFER_DELAY_SECS`.
    AdminTransferDelay,
    /// Change of the admin transfer delay scheduled by `change_admin_transfer_delay`.
    PendingAdminDelay,
}

/// An admin transfer waiting for the new admin to accept it.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingAdmin {
    pub new_admin: Address,
    /// Ledger timestamp from which `accept_admin_transfer` succeeds.
    pub accept_after: u64,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    Unauthorized = 1,
    EmptyKey = 2,
    /// `remove_oracle` called by an account that is not a guardian, or `cancel_admin_transfer` /
    /// `rollback_admin_transfer_delay` by an account that is neither the admin nor a guardian.
    NotGuardian = 3,
    NoPendingAdmin = 4,
    /// `accept_admin_transfer` before the admin transfer delay has passed.
    AdminTransferNotReady = 5,
}

#[contractimpl]
impl TrustlineRegistry {
    /// `admin` should be the registry's timelock: the registry then never has a single-key admin.
    /// `oracles` publish proofs from the start;
    /// `guardians` remove an oracle at once. The admin is not a guardian unless listed.
    pub fn __constructor(env: Env, admin: Address, oracles: Vec<Address>, guardians: Vec<Address>) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::Oracles, &Vec::<Address>::new(&env));
        env.storage()
            .instance()
            .set(&DataKey::Guardians, &Vec::<Address>::new(&env));
        env.storage()
            .persistent()
            .set(&DataKey::RecordKeys, &Vec::<String>::new(&env));
        bump_persistent(&env, &DataKey::RecordKeys);
        RegistryInit { admin }.publish(&env);
        for oracle in oracles.iter() {
            set_oracle(&env, oracle, true);
        }
        for guardian in guardians.iter() {
            set_guardian(&env, guardian, true);
        }
    }

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Admin).unwrap()
    }

    /// Current wait between `begin_admin_transfer` and `accept_admin_transfer`.
    pub fn admin_transfer_delay(env: Env) -> u64 {
        current_delay(&env)
    }

    /// Scheduled change of the admin transfer delay that has not taken effect yet.
    pub fn pending_admin_transfer_delay(env: Env) -> Option<PendingAdminDelay> {
        pending_delay(&env)
    }

    /// Admin: schedule a new admin transfer delay. An increase takes
    /// effect after `min(new_delay, ADMIN_DELAY_INCREASE_WAIT_SECS)`, a decrease after the difference
    /// between the current and the new delay, so a delay can never be shortened faster than it runs.
    /// Replaces a change that has not taken effect yet.
    pub fn change_admin_transfer_delay(env: Env, new_delay: u64) {
        require_admin(&env);
        let current = current_delay(&env);
        let wait = if new_delay > current {
            new_delay.min(ADMIN_DELAY_INCREASE_WAIT_SECS)
        } else {
            current - new_delay
        };
        let effect_after = env.ledger().timestamp().saturating_add(wait);
        set_pending_delay(
            &env,
            Some(PendingAdminDelay {
                new_delay,
                effect_after,
            }),
        );
        RegistryAdminDelayScheduled {
            new_delay,
            effect_after,
        }
        .publish(&env);
    }

    /// Admin or guardian (`caller`): drop a scheduled change of the admin transfer delay that has not
    /// taken effect yet, at once.
    pub fn rollback_admin_transfer_delay(env: Env, caller: Address) -> Result<(), Error> {
        require_admin_or_guardian(&env, &caller)?;
        set_pending_delay(&env, None);
        Ok(())
    }

    pub fn pending_admin(env: Env) -> Option<PendingAdmin> {
        env.storage().instance().get(&DataKey::PendingAdmin)
    }

    /// Admin: start handing the registry over to `new_admin`, who can accept once the admin transfer
    /// delay (`admin_transfer_delay`) has passed. Replaces any transfer already pending.
    pub fn begin_admin_transfer(env: Env, new_admin: Address) {
        require_admin(&env);
        let accept_after = env.ledger().timestamp().saturating_add(current_delay(&env));
        env.storage().instance().set(
            &DataKey::PendingAdmin,
            &PendingAdmin {
                new_admin: new_admin.clone(),
                accept_after,
            },
        );
        bump_instance(&env);
        RegistryAdminTransferStarted {
            new_admin,
            accept_after,
        }
        .publish(&env);
    }

    /// Admin or guardian (`caller`): drop the pending transfer, at once. Guardians can stop a transfer
    /// the admin started, during the transfer delay, without going through the admin's timelock.
    pub fn cancel_admin_transfer(env: Env, caller: Address) -> Result<(), Error> {
        require_admin_or_guardian(&env, &caller)?;
        let pending = Self::pending_admin(env.clone()).ok_or(Error::NoPendingAdmin)?;
        env.storage().instance().remove(&DataKey::PendingAdmin);
        bump_instance(&env);
        RegistryAdminTransferCanceled {
            new_admin: pending.new_admin,
        }
        .publish(&env);
        Ok(())
    }

    /// New admin: complete the pending transfer, once the delay has passed. The new admin
    /// signs, so an address nobody controls can never become admin.
    pub fn accept_admin_transfer(env: Env) -> Result<(), Error> {
        let pending = Self::pending_admin(env.clone()).ok_or(Error::NoPendingAdmin)?;
        if env.ledger().timestamp() < pending.accept_after {
            return Err(Error::AdminTransferNotReady);
        }
        pending.new_admin.require_auth();
        let old_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        env.storage()
            .instance()
            .set(&DataKey::Admin, &pending.new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        bump_instance(&env);
        RegistryAdminTransferred {
            old_admin,
            new_admin: pending.new_admin,
        }
        .publish(&env);
        Ok(())
    }

    /// Admin: grant oracle publishing rights.
    pub fn add_oracle(env: Env, oracle: Address) {
        require_admin(&env);
        set_oracle(&env, oracle, true);
    }

    /// Guardian: revoke oracle publishing rights, at once. Proofs the oracle already published
    /// stay valid until they expire.
    pub fn remove_oracle(env: Env, guardian: Address, oracle: Address) -> Result<(), Error> {
        guardian.require_auth();
        if !Self::is_guardian(env.clone(), guardian) {
            return Err(Error::NotGuardian);
        }
        set_oracle(&env, oracle, false);
        Ok(())
    }

    /// Accounts allowed to publish proofs.
    pub fn oracles(env: Env) -> Vec<Address> {
        env.storage()
            .instance()
            .get(&DataKey::Oracles)
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Accounts allowed to `remove_oracle`, `cancel_admin_transfer` and
    /// `rollback_admin_transfer_delay` at once.
    pub fn guardians(env: Env) -> Vec<Address> {
        env.storage()
            .instance()
            .get(&DataKey::Guardians)
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn is_guardian(env: Env, account: Address) -> bool {
        Self::guardians(env).contains(&account)
    }

    /// Admin: let `account` act as a guardian.
    pub fn grant_guardian(env: Env, account: Address) {
        require_admin(&env);
        set_guardian(&env, account, true);
    }

    /// Admin: take the guardian right back from `account`.
    pub fn revoke_guardian(env: Env, account: Address) {
        require_admin(&env);
        set_guardian(&env, account, false);
    }

    pub fn is_oracle(env: Env, oracle: Address) -> bool {
        Self::oracles(env).contains(&oracle)
    }

    /// Register an address under a string key.
    pub fn set_record(env: Env, key: String, addr: Address) -> Result<(), Error> {
        require_admin(&env);
        if key.is_empty() {
            return Err(Error::EmptyKey);
        }
        let hashed = hash_key(&env, &key);
        index_key_if_new(&env, &key, &hashed);

        let data_key = DataKey::Record(hashed.clone());
        env.storage().persistent().set(&data_key, &addr);
        bump_persistent(&env, &data_key);
        bump_instance(&env);
        RegistryRecordSet { key, hashed, addr }.publish(&env);
        Ok(())
    }

    /// Resolve a key to an address. Returns `None` if unset.
    pub fn get_record(env: Env, key: String) -> Option<Address> {
        if key.is_empty() {
            return None;
        }
        let hashed = hash_key(&env, &key);
        env.storage().persistent().get(&DataKey::Record(hashed))
    }

    /// All live records. Keys whose address was removed are skipped.
    pub fn get_all_records(env: Env) -> (Vec<String>, Vec<Address>) {
        let all_keys: Vec<String> = env
            .storage()
            .persistent()
            .get(&DataKey::RecordKeys)
            .unwrap_or_else(|| Vec::new(&env));
        bump_persistent(&env, &DataKey::RecordKeys);

        let mut keys = Vec::new(&env);
        let mut addrs = Vec::new(&env);
        for key in all_keys.iter() {
            let hashed = hash_key(&env, &key);
            if let Some(addr) = env
                .storage()
                .persistent()
                .get::<_, Address>(&DataKey::Record(hashed))
            {
                keys.push_back(key);
                addrs.push_back(addr);
            }
        }
        (keys, addrs)
    }

    /// Clear a record. The string key remains in the enumeration index and is
    /// filtered out of `get_all_records` when the address is gone.
    pub fn remove_record(env: Env, key: String) -> Result<(), Error> {
        require_admin(&env);
        if key.is_empty() {
            return Err(Error::EmptyKey);
        }
        let hashed = hash_key(&env, &key);
        env.storage()
            .persistent()
            .remove(&DataKey::Record(hashed.clone()));
        bump_instance(&env);
        RegistryRecordRemoved { key, hashed }.publish(&env);
        Ok(())
    }

    pub fn version(_env: Env) -> u32 {
        3
    }
}

/// Current wait between `begin_admin_transfer` and `accept_admin_transfer`, including a scheduled change
/// whose effect time has passed.
fn current_delay(env: &Env) -> u64 {
    match pending_delay_raw(env) {
        Some(p) if env.ledger().timestamp() >= p.effect_after => p.new_delay,
        _ => env
            .storage()
            .instance()
            .get(&DataKey::AdminTransferDelay)
            .unwrap_or(ADMIN_TRANSFER_DELAY_SECS),
    }
}

/// Scheduled change of the admin transfer delay that has not taken effect yet.
fn pending_delay(env: &Env) -> Option<PendingAdminDelay> {
    pending_delay_raw(env).filter(|p| env.ledger().timestamp() < p.effect_after)
}

fn pending_delay_raw(env: &Env) -> Option<PendingAdminDelay> {
    env.storage().instance().get(&DataKey::PendingAdminDelay)
}

/// Stores `pending`, first making a change whose effect time has passed the current delay (and reporting
/// the cancellation of one that has not).
fn set_pending_delay(env: &Env, pending: Option<PendingAdminDelay>) {
    if let Some(old) = pending_delay_raw(env) {
        if env.ledger().timestamp() >= old.effect_after {
            env.storage()
                .instance()
                .set(&DataKey::AdminTransferDelay, &old.new_delay);
        } else {
            RegistryAdminDelayCanceled {}.publish(env);
        }
    }
    match pending {
        Some(p) => env
            .storage()
            .instance()
            .set(&DataKey::PendingAdminDelay, &p),
        None => env.storage().instance().remove(&DataKey::PendingAdminDelay),
    }
    bump_instance(env);
}

fn require_admin(env: &Env) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
}

/// `caller` signs and is the admin or a guardian.
fn require_admin_or_guardian(env: &Env, caller: &Address) -> Result<(), Error> {
    caller.require_auth();
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    if *caller != admin && !TrustlineRegistry::is_guardian(env.clone(), caller.clone()) {
        return Err(Error::NotGuardian);
    }
    Ok(())
}

fn hash_key(env: &Env, key: &String) -> BytesN<32> {
    let bytes = key.to_bytes();
    env.crypto().keccak256(&bytes).into()
}

/// Push `key` into the enumeration index on first sight.
fn index_key_if_new(env: &Env, key: &String, hashed: &BytesN<32>) {
    let seen_key = DataKey::KeySeen(hashed.clone());
    let already: bool = env.storage().persistent().get(&seen_key).unwrap_or(false);
    if already {
        return;
    }

    let mut keys: Vec<String> = env
        .storage()
        .persistent()
        .get(&DataKey::RecordKeys)
        .unwrap_or_else(|| Vec::new(env));
    keys.push_back(key.clone());
    env.storage().persistent().set(&DataKey::RecordKeys, &keys);
    env.storage().persistent().set(&seen_key, &true);
    bump_persistent(env, &DataKey::RecordKeys);
    bump_persistent(env, &seen_key);
}

/// Adds `account` to (or removes it from) the list under `key`, which lives in instance storage:
/// these lists are short, and stay alive with the instance.
fn set_member(env: &Env, key: &DataKey, account: &Address, member: bool) {
    let mut list: Vec<Address> = env
        .storage()
        .instance()
        .get(key)
        .unwrap_or_else(|| Vec::new(env));
    match (member, list.first_index_of(account)) {
        (true, None) => list.push_back(account.clone()),
        (false, Some(i)) => {
            list.remove(i);
        }
        _ => {}
    }
    env.storage().instance().set(key, &list);
    bump_instance(env);
}

fn set_oracle(env: &Env, oracle: Address, approved: bool) {
    set_member(env, &DataKey::Oracles, &oracle, approved);
    RegistryOracleUpdated { oracle, approved }.publish(env);
}

fn set_guardian(env: &Env, account: Address, enabled: bool) {
    set_member(env, &DataKey::Guardians, &account, enabled);
    RegistryGuardianUpdated { account, enabled }.publish(env);
}

fn bump_instance(env: &Env) {
    const WEEK_OF_LEDGERS: u32 = 120_960;
    let max = env.storage().max_ttl();
    env.storage()
        .instance()
        .extend_ttl(max.saturating_sub(WEEK_OF_LEDGERS), max);
}

/// Bump-on-write for long-lived registry entries (records, index).
fn bump_persistent(env: &Env, key: &DataKey) {
    const WEEK_OF_LEDGERS: u32 = 120_960;
    let max = env.storage().max_ttl();
    env.storage()
        .persistent()
        .extend_ttl(key, max.saturating_sub(WEEK_OF_LEDGERS), max);
}

mod test;
