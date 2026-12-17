#![no_std]

// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
//! Shared Validation Engine logic.
//!
//! Used by:
//! - `validation-engine` — injectable `registry` in constructor (tests)
//! - `trustline-oracle-ve` — hardcoded Trustline registry (production)

pub mod clients;
mod events;

use soroban_sdk::{
    contracterror, contracttype, panic_with_error, Address, Bytes, BytesN, Env, String, Vec,
};
use trustline_sdk::intent::{final_tx_id, intent_id};
use trustline_sdk::types::ValidationMode;

use clients::{SanctionsListClient, TrustlineRegistryClient};
use events::{
    AdminDelayChangeCanceled, AdminDelayChangeScheduled, AdminTransferCanceled, AdminTransferStarted, AdminTransferred, AuditorUpdated, ConfigInit, ConfigUpdated, Paused, PauserUpdated, TxAdded,
    TxApproval, TxExecuted, TxPending, Unpaused, Upgraded, ValidationRegistryUpdated,
};

pub use clients::ValidationOracleClient;

/// Transaction validation states.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum TxState {
    Approved = 0,
    Rejected = 1,
    Expired = 2,
    Pending = 3,
    Unknown = 4,
}

impl From<TxState> for u32 {
    fn from(value: TxState) -> Self {
        value as u32
    }
}

const WEEK_OF_LEDGERS: u32 = 120_960;

/// Upper bound for `auto_validity_secs` and `manual_validity_secs` (30 days). Keeps the proof
/// storage TTL derived from them (`validity / 5` ledgers) well under the network maximum.
pub const MAX_VALIDITY_SECS: u64 = 30 * 86_400;

/// Initial wait between `begin_admin_transfer` and `accept_admin_transfer`: 3 days. The admin changes it
/// with `change_admin_transfer_delay`.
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

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Registry,
    Auditor,
    TrustlineOracleEnabled,
    SanctionsOracleEnabled,
    SanctionsList,
    SanctionsKey,
    AutoValiditySecs,
    ManualValiditySecs,
    MaxSkewSecs,
    Tx(BytesN<32>),
    /// Accounts allowed to `pause` (instance storage, so it lives as long as the engine).
    Pausers,
    /// Fail-closed emergency stop.
    Paused,
    /// Admin transfer started by `begin_admin_transfer`, waiting for `accept_admin_transfer`.
    PendingAdmin,
    /// Admin transfer delay, when changed from `ADMIN_TRANSFER_DELAY_SECS`.
    AdminTransferDelay,
    /// Change of the admin transfer delay scheduled by `change_admin_transfer_delay`.
    PendingAdminDelay,
    /// Ledger timestamp of the current pause, to pass to `unpause`.
    PausedAt,
}

/// An admin transfer waiting for the new admin to accept it.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingAdmin {
    pub new_admin: Address,
    /// Ledger timestamp from which `accept_admin_transfer` succeeds.
    pub accept_after: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TxMetadata {
    pub created_at: u64,
    pub valid_until: u64,
    pub state: TxState,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    Unauthorized = 1,
    ValidationExpired = 2,
    ValidationTooEarly = 3,
    AlreadySubmitted = 4,
    NotApproved = 5,
    Sanctioned = 6,
    NotPending = 7,
    SanctionsKeyUnknown = 8,
    InvalidConfiguration = 9,
    /// The engine is paused: every check fails and no proof can be published.
    Paused = 10,
    /// `unpause` on an engine that is not paused.
    NotPaused = 11,
    /// No admin transfer is pending.
    NoPendingAdmin = 12,
    /// The admin transfer delay has not elapsed yet.
    AdminTransferNotReady = 13,
    /// `unpause` names another pause than the current one (`paused_at`).
    NotCurrentPause = 14,
}

pub fn init(
    env: &Env,
    admin: Address,
    registry: Address,
    auto_validity_secs: u64,
    manual_validity_secs: u64,
    max_skew_secs: u64,
) {
    // A zero validity makes every `add_tx` fail; a skew above the auto validity lets an
    // oracle publish proofs that outlive their storage TTL.
    if auto_validity_secs == 0
        || manual_validity_secs == 0
        || auto_validity_secs > MAX_VALIDITY_SECS
        || manual_validity_secs > MAX_VALIDITY_SECS
        || max_skew_secs > auto_validity_secs
    {
        panic_with_error!(env, Error::InvalidConfiguration);
    }
    env.storage().instance().set(&DataKey::Admin, &admin);
    env.storage().instance().set(&DataKey::Registry, &registry);
    env.storage().instance().set(&DataKey::Auditor, &admin);
    env.storage()
        .instance()
        .set(&DataKey::Pausers, &Vec::from_array(env, [admin.clone()]));
    env.storage()
        .instance()
        .set(&DataKey::TrustlineOracleEnabled, &true);
    env.storage()
        .instance()
        .set(&DataKey::SanctionsOracleEnabled, &false);
    env.storage()
        .instance()
        .set(&DataKey::AutoValiditySecs, &auto_validity_secs);
    env.storage()
        .instance()
        .set(&DataKey::ManualValiditySecs, &manual_validity_secs);
    env.storage()
        .instance()
        .set(&DataKey::MaxSkewSecs, &max_skew_secs);

    ConfigInit {
        admin,
        registry,
        auto_validity_secs,
        manual_validity_secs,
    }
    .publish(env);
}

pub fn admin(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Admin).unwrap()
}

pub fn registry(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Registry).unwrap()
}

/// Approves or rejects Pending proofs (`approve_or_reject_tx`). The admin at `init`, until `set_auditor`.
pub fn auditor(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Auditor).unwrap()
}

/// Current wait between `begin_admin_transfer` and `accept_admin_transfer`, including a scheduled change
/// whose effect time has passed.
pub fn admin_transfer_delay(env: &Env) -> u64 {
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
pub fn pending_admin_transfer_delay(env: &Env) -> Option<PendingAdminDelay> {
    pending_delay_raw(env).filter(|p| env.ledger().timestamp() < p.effect_after)
}

/// Admin: schedule a new admin transfer delay. An increase takes
/// effect after `min(new_delay, ADMIN_DELAY_INCREASE_WAIT_SECS)`, a decrease after the difference between
/// the current and the new delay, so a delay can never be shortened faster than it runs. Replaces a change
/// that has not taken effect yet.
pub fn change_admin_transfer_delay(env: &Env, new_delay: u64) {
    require_admin_auth(env);
    let current = admin_transfer_delay(env);
    let wait = if new_delay > current {
        new_delay.min(ADMIN_DELAY_INCREASE_WAIT_SECS)
    } else {
        current - new_delay
    };
    let effect_after = env.ledger().timestamp().saturating_add(wait);
    set_pending_delay(env, Some(PendingAdminDelay { new_delay, effect_after }));
    AdminDelayChangeScheduled { new_delay, effect_after }.publish(env);
}

/// Admin: drop a scheduled change of the admin transfer delay that has not taken effect yet.
pub fn rollback_admin_transfer_delay(env: &Env) {
    require_admin_auth(env);
    set_pending_delay(env, None);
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
            AdminDelayChangeCanceled {}.publish(env);
        }
    }
    match pending {
        Some(p) => env.storage().instance().set(&DataKey::PendingAdminDelay, &p),
        None => env.storage().instance().remove(&DataKey::PendingAdminDelay),
    }
    bump_instance(env);
}

pub fn pending_admin(env: &Env) -> Option<PendingAdmin> {
    env.storage().instance().get(&DataKey::PendingAdmin)
}

/// Admin: start handing the engine over to `new_admin`, who can accept once the admin transfer delay
/// (`admin_transfer_delay`) has passed. Replaces any transfer already pending.
pub fn begin_admin_transfer(env: &Env, new_admin: Address) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    let accept_after = env
        .ledger()
        .timestamp()
        .saturating_add(admin_transfer_delay(env));
    env.storage().instance().set(
        &DataKey::PendingAdmin,
        &PendingAdmin {
            new_admin: new_admin.clone(),
            accept_after,
        },
    );
    bump_instance(env);
    AdminTransferStarted {
        new_admin,
        accept_after,
    }
    .publish(env);
}

/// Admin: drop the pending transfer.
pub fn cancel_admin_transfer(env: &Env) -> Result<(), Error> {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    let pending = pending_admin(env).ok_or(Error::NoPendingAdmin)?;
    env.storage().instance().remove(&DataKey::PendingAdmin);
    bump_instance(env);
    AdminTransferCanceled {
        new_admin: pending.new_admin,
    }
    .publish(env);
    Ok(())
}

/// New admin: complete the pending transfer, once the delay has passed. The new admin signs,
/// so an address nobody controls can never become admin.
pub fn accept_admin_transfer(env: &Env) -> Result<(), Error> {
    let pending = pending_admin(env).ok_or(Error::NoPendingAdmin)?;
    if env.ledger().timestamp() < pending.accept_after {
        return Err(Error::AdminTransferNotReady);
    }
    pending.new_admin.require_auth();
    let old_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    env.storage()
        .instance()
        .set(&DataKey::Admin, &pending.new_admin);
    env.storage().instance().remove(&DataKey::PendingAdmin);
    bump_instance(env);
    AdminTransferred {
        old_admin,
        new_admin: pending.new_admin,
    }
    .publish(env);
    Ok(())
}

pub fn set_auditor(env: &Env, new_auditor: Address) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    let old_auditor: Address = env.storage().instance().get(&DataKey::Auditor).unwrap();
    env.storage()
        .instance()
        .set(&DataKey::Auditor, &new_auditor);
    bump_instance(env);
    AuditorUpdated {
        old_auditor,
        new_auditor,
    }
    .publish(env);
}

/// Points the engine at another registry: oracle checks (`add_tx`) and later sanctions key lookups
/// (`set_validation_configuration`) use it from now on. The sanctions list already resolved is kept.
pub fn update_validation_registry(env: &Env, new_registry: Address) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    let previous_registry: Address = env.storage().instance().get(&DataKey::Registry).unwrap();
    env.storage()
        .instance()
        .set(&DataKey::Registry, &new_registry);
    bump_instance(env);
    ValidationRegistryUpdated {
        previous_registry,
        new_registry,
    }
    .publish(env);
}

/// Configure Trustline / sanctions flags; resolves sanctions list via registry key.
pub fn set_validation_configuration(
    env: &Env,
    trustline_enabled: bool,
    sanctions_enabled: bool,
    sanctions_key: Option<String>,
) -> Result<(), Error> {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();

    env.storage()
        .instance()
        .set(&DataKey::TrustlineOracleEnabled, &trustline_enabled);
    env.storage()
        .instance()
        .set(&DataKey::SanctionsOracleEnabled, &sanctions_enabled);

    if sanctions_enabled {
        let key = sanctions_key.ok_or(Error::SanctionsKeyUnknown)?;
        let registry_addr: Address = env.storage().instance().get(&DataKey::Registry).unwrap();
        let reg = TrustlineRegistryClient::new(env, &registry_addr);
        let list = reg.get_record(&key).ok_or(Error::SanctionsKeyUnknown)?;
        env.storage().instance().set(&DataKey::SanctionsList, &list);
        env.storage().instance().set(&DataKey::SanctionsKey, &key);
    } else {
        env.storage().instance().remove(&DataKey::SanctionsList);
        env.storage().instance().remove(&DataKey::SanctionsKey);
    }

    bump_instance(env);
    ConfigUpdated {
        trustline_enabled,
        sanctions_enabled,
    }
    .publish(env);
    Ok(())
}

/// Accounts allowed to `pause`. The admin is the first one, as with the auditor.
pub fn pausers(env: &Env) -> Vec<Address> {
    env.storage()
        .instance()
        .get(&DataKey::Pausers)
        .unwrap_or_else(|| Vec::new(env))
}

pub fn is_pauser(env: &Env, account: &Address) -> bool {
    pausers(env).contains(account)
}

/// Admin: let `account` pause the engine.
pub fn grant_pauser(env: &Env, account: Address) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    let mut list = pausers(env);
    if !list.contains(&account) {
        list.push_back(account.clone());
        env.storage().instance().set(&DataKey::Pausers, &list);
    }
    bump_instance(env);
    PauserUpdated {
        account,
        enabled: true,
    }
    .publish(env);
}

/// Admin: take the pause right back from `account`.
pub fn revoke_pauser(env: &Env, account: Address) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    let mut list = pausers(env);
    if let Some(i) = list.first_index_of(&account) {
        list.remove(i);
        env.storage().instance().set(&DataKey::Pausers, &list);
    }
    bump_instance(env);
    PauserUpdated {
        account,
        enabled: false,
    }
    .publish(env);
}

pub fn paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

/// Ledger timestamp of the current pause, to pass to `unpause`; 0 when the engine is not paused.
pub fn paused_at(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::PausedAt)
        .unwrap_or(0)
}

/// Pauser: fail-closed emergency stop. While paused, `require_trustline*` fails with `Paused`,
/// `check_*` return false, `get_tx_state` returns `Rejected` and `add_tx` is refused, whatever the
/// validation configuration. Kept apart from the admin so that it acts at once even when the admin
/// is a timelock; only the admin can resume.
pub fn pause(env: &Env, pauser: Address) -> Result<(), Error> {
    pauser.require_auth();
    if !is_pauser(env, &pauser) {
        return Err(Error::Unauthorized);
    }
    if paused(env) {
        return Err(Error::Paused);
    }
    env.storage().instance().set(&DataKey::Paused, &true);
    env.storage()
        .instance()
        .set(&DataKey::PausedAt, &env.ledger().timestamp());
    bump_instance(env);
    Paused { pauser }.publish(env);
    Ok(())
}

/// Admin: lift the emergency stop started at `pause_timestamp` (`paused_at`). Naming the pause keeps an
/// `unpause` left over from an earlier incident, e.g. a second one still scheduled on the admin's
/// timelock, from lifting a later pause.
pub fn unpause(env: &Env, pause_timestamp: u64) -> Result<(), Error> {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    if !paused(env) {
        return Err(Error::NotPaused);
    }
    if pause_timestamp != paused_at(env) {
        return Err(Error::NotCurrentPause);
    }
    env.storage().instance().set(&DataKey::Paused, &false);
    env.storage().instance().remove(&DataKey::PausedAt);
    bump_instance(env);
    Unpaused { admin }.publish(env);
    Ok(())
}

pub fn upgrade(env: &Env, new_wasm_hash: BytesN<32>) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    Upgraded {
        new_wasm_hash: new_wasm_hash.clone(),
    }
    .publish(env);
    env.deployer()
        .update_current_contract(soroban_sdk::ContractExecutable::Wasm(new_wasm_hash));
}

pub fn version(_env: &Env) -> u32 {
    4
}

pub fn compute_intent_id(
    env: &Env,
    mode: ValidationMode,
    sender: Address,
    protocol: Address,
    value: i128,
    data: Bytes,
) -> BytesN<32> {
    intent_id(env, mode, &sender, &protocol, value, &data)
}

/// Register a pre-validated transaction.
///
/// Auth: `oracle.require_auth()` + registry `is_oracle(oracle)`.
pub fn add_tx(
    env: &Env,
    oracle: Address,
    id: BytesN<32>,
    policy_hash: BytesN<32>,
    timestamp: u64,
    approval_required: bool,
) -> Result<(), Error> {
    if paused(env) {
        return Err(Error::Paused);
    }
    oracle.require_auth();

    let registry_addr: Address = env.storage().instance().get(&DataKey::Registry).unwrap();
    let reg = TrustlineRegistryClient::new(env, &registry_addr);
    if !reg.is_oracle(&oracle) {
        return Err(Error::Unauthorized);
    }

    let auto_validity: u64 = env
        .storage()
        .instance()
        .get(&DataKey::AutoValiditySecs)
        .unwrap();
    let max_skew: u64 = env.storage().instance().get(&DataKey::MaxSkewSecs).unwrap();
    let now = env.ledger().timestamp();

    if timestamp.saturating_add(auto_validity) <= now {
        return Err(Error::ValidationExpired);
    }
    if timestamp > now.saturating_add(max_skew) {
        return Err(Error::ValidationTooEarly);
    }

    let key = DataKey::Tx(id.clone());
    if let Some(existing) = env.storage().temporary().get::<_, TxMetadata>(&key) {
        if existing.created_at == timestamp {
            return Err(Error::AlreadySubmitted);
        }
    }

    let meta = if approval_required {
        TxMetadata {
            created_at: timestamp,
            valid_until: 0,
            state: TxState::Pending,
        }
    } else {
        TxMetadata {
            created_at: timestamp,
            valid_until: timestamp.saturating_add(auto_validity),
            state: TxState::Approved,
        }
    };

    env.storage().temporary().set(&key, &meta);
    extend_proof_ttl(env, &key, auto_validity);

    let final_id = final_tx_id(env, &id, timestamp);
    TxAdded {
        final_id: final_id.clone(),
        policy_hash,
    }
    .publish(env);

    if approval_required {
        TxPending {
            final_id,
            id,
        }
        .publish(env);
    }

    bump_instance(env);
    Ok(())
}

pub fn approve_or_reject_tx(env: &Env, id: BytesN<32>, decision: bool) -> Result<(), Error> {
    let auditor: Address = env.storage().instance().get(&DataKey::Auditor).unwrap();
    auditor.require_auth();

    let key = DataKey::Tx(id.clone());
    let mut meta: TxMetadata = env
        .storage()
        .temporary()
        .get(&key)
        .ok_or(Error::NotPending)?;
    if meta.state != TxState::Pending {
        return Err(Error::NotPending);
    }

    let final_id = final_tx_id(env, &id, meta.created_at);
    TxApproval {
        final_id,
        decision,
    }
    .publish(env);

    if decision {
        let manual: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ManualValiditySecs)
            .unwrap();
        meta.valid_until = env.ledger().timestamp().saturating_add(manual);
        meta.state = TxState::Approved;
        env.storage().temporary().set(&key, &meta);
        extend_proof_ttl(env, &key, manual);
    } else {
        env.storage().temporary().remove(&key);
    }

    bump_instance(env);
    Ok(())
}

pub fn require_trustline(
    env: &Env,
    protocol: Address,
    sender: Address,
    value: i128,
    data: Bytes,
) -> Result<(), Error> {
    let addresses = Vec::new(env);
    require_trustline_adv(
        env,
        protocol,
        ValidationMode::Dapp,
        sender,
        value,
        data,
        addresses,
    )
}

pub fn require_trustline_addrs(
    env: &Env,
    protocol: Address,
    sender: Address,
    value: i128,
    data: Bytes,
    addresses: Vec<Address>,
) -> Result<(), Error> {
    require_trustline_adv(
        env,
        protocol,
        ValidationMode::Dapp,
        sender,
        value,
        data,
        addresses,
    )
}

pub fn require_trustline_adv(
    env: &Env,
    protocol: Address,
    mode: ValidationMode,
    sender: Address,
    value: i128,
    data: Bytes,
    addresses: Vec<Address>,
) -> Result<(), Error> {
    protocol.require_auth();
    let id = intent_id(env, mode, &sender, &protocol, value, &data);
    validate_and_consume(env, &sender, &id, &addresses)
}

pub fn check_trustline_status(
    env: &Env,
    protocol: Address,
    sender: Address,
    value: i128,
    data: Bytes,
) -> bool {
    let addresses = Vec::new(env);
    check_status_adv(
        env,
        protocol,
        ValidationMode::Dapp,
        sender,
        value,
        data,
        addresses,
    )
}

pub fn check_status_addrs(
    env: &Env,
    protocol: Address,
    sender: Address,
    value: i128,
    data: Bytes,
    addresses: Vec<Address>,
) -> bool {
    check_status_adv(
        env,
        protocol,
        ValidationMode::Dapp,
        sender,
        value,
        data,
        addresses,
    )
}

pub fn check_status_adv(
    env: &Env,
    protocol: Address,
    mode: ValidationMode,
    sender: Address,
    value: i128,
    data: Bytes,
    addresses: Vec<Address>,
) -> bool {
    let id = intent_id(env, mode, &sender, &protocol, value, &data);
    get_tx_state_inner(env, &sender, &id, &addresses) == TxState::Approved
}

pub fn get_tx_state(
    env: &Env,
    sender: Address,
    id: BytesN<32>,
    addresses: Vec<Address>,
) -> TxState {
    get_tx_state_inner(env, &sender, &id, &addresses)
}

fn validate_and_consume(
    env: &Env,
    sender: &Address,
    id: &BytesN<32>,
    addresses: &Vec<Address>,
) -> Result<(), Error> {
    if paused(env) {
        return Err(Error::Paused);
    }
    if check_sanctions(env, sender, addresses) == TxState::Rejected {
        return Err(Error::Sanctioned);
    }
    consume_validation(env, id)
}

fn consume_validation(env: &Env, id: &BytesN<32>) -> Result<(), Error> {
    // When the Trustline oracle is disabled, sanctions are the only gate.
    // There is no oracle proof to read or consume.
    if !trustline_oracle_enabled(env) {
        let final_id = final_tx_id(env, id, 0);
        TxExecuted { final_id }.publish(env);
        bump_instance(env);
        return Ok(());
    }

    if check_oracle_state(env, id) != TxState::Approved {
        return Err(Error::NotApproved);
    }

    let key = DataKey::Tx(id.clone());
    let meta: TxMetadata = env.storage().temporary().get(&key).unwrap();
    let final_id = final_tx_id(env, id, meta.created_at);

    TxExecuted { final_id }.publish(env);

    env.storage().temporary().remove(&key);
    bump_instance(env);
    Ok(())
}

fn get_tx_state_inner(
    env: &Env,
    sender: &Address,
    id: &BytesN<32>,
    addresses: &Vec<Address>,
) -> TxState {
    if paused(env) {
        return TxState::Rejected;
    }
    let sanctions = check_sanctions(env, sender, addresses);
    if sanctions != TxState::Approved {
        return sanctions;
    }
    check_oracle_state(env, id)
}

fn check_oracle_state(env: &Env, id: &BytesN<32>) -> TxState {
    if !trustline_oracle_enabled(env) {
        return TxState::Approved;
    }

    let key = DataKey::Tx(id.clone());
    let Some(meta) = env.storage().temporary().get::<_, TxMetadata>(&key) else {
        return TxState::Unknown;
    };
    if meta.state != TxState::Approved {
        return meta.state;
    }
    if meta.valid_until > env.ledger().timestamp() {
        TxState::Approved
    } else {
        TxState::Expired
    }
}

pub fn trustline_oracle_enabled(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::TrustlineOracleEnabled)
        .unwrap_or(true)
}

pub fn sanctions_oracle_enabled(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::SanctionsOracleEnabled)
        .unwrap_or(false)
}

fn check_sanctions(env: &Env, sender: &Address, addresses: &Vec<Address>) -> TxState {
    if !sanctions_oracle_enabled(env) {
        return TxState::Approved;
    }

    let list: Address = env
        .storage()
        .instance()
        .get(&DataKey::SanctionsList)
        .unwrap();
    let client = SanctionsListClient::new(env, &list);

    if client.is_sanctioned(sender) {
        return TxState::Rejected;
    }
    for addr in addresses.iter() {
        if client.is_sanctioned(&addr) {
            return TxState::Rejected;
        }
    }
    TxState::Approved
}

fn extend_proof_ttl(env: &Env, key: &DataKey, validity_secs: u64) {
    let ledgers = ((validity_secs / 5) as u32).saturating_add(120).max(100);
    env.storage().temporary().extend_ttl(key, ledgers, ledgers);
}

fn bump_instance(env: &Env) {
    let max = env.storage().max_ttl();
    env.storage()
        .instance()
        .extend_ttl(max.saturating_sub(WEEK_OF_LEDGERS), max);
}

fn require_admin_auth(env: &Env) {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
}
