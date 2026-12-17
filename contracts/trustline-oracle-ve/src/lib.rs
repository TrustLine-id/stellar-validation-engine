#![no_std]

// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
//! Trustline Oracle Validation Engine.
//!
//! Same surface as `validation-engine`, but the Trustline registry address is
//! baked into the WASM via [`registry_address::VALIDATION_REGISTRY`].

mod registry_address;

use soroban_sdk::{contract, contractimpl, Address, Bytes, BytesN, Env, String, Vec};
use trustline_sdk::types::ValidationMode;
use ve_core::Error;

pub use ve_core::{PendingAdmin, PendingAdminDelay, TxMetadata, TxState, ValidationOracleClient};

#[contract]
pub struct TrustlineOracleVE;

#[contractimpl]
impl TrustlineOracleVE {
    /// Initialize the instance; registry comes from the hardcoded constant.
    pub fn __constructor(
        env: Env,
        admin: Address,
        auto_validity_secs: u64,
        manual_validity_secs: u64,
        max_skew_secs: u64,
    ) {
        let registry = Address::from_str(&env, registry_address::VALIDATION_REGISTRY);
        ve_core::init(
            &env,
            admin,
            registry,
            auto_validity_secs,
            manual_validity_secs,
            max_skew_secs,
        );
    }

    pub fn admin(env: Env) -> Address {
        ve_core::admin(&env)
    }

    pub fn registry(env: Env) -> Address {
        ve_core::registry(&env)
    }

    pub fn auditor(env: Env) -> Address {
        ve_core::auditor(&env)
    }

    pub fn trustline_oracle_enabled(env: Env) -> bool {
        ve_core::trustline_oracle_enabled(&env)
    }

    pub fn sanctions_oracle_enabled(env: Env) -> bool {
        ve_core::sanctions_oracle_enabled(&env)
    }

    pub fn admin_transfer_delay(env: Env) -> u64 {
        ve_core::admin_transfer_delay(&env)
    }

    pub fn pending_admin(env: Env) -> Option<PendingAdmin> {
        ve_core::pending_admin(&env)
    }

    pub fn pending_admin_transfer_delay(env: Env) -> Option<PendingAdminDelay> {
        ve_core::pending_admin_transfer_delay(&env)
    }

    /// Schedule a new admin transfer delay (increase: after `min(new, 5 days)`; decrease: after
    /// `current - new`).
    pub fn change_admin_transfer_delay(env: Env, new_delay: u64) {
        ve_core::change_admin_transfer_delay(&env, new_delay)
    }

    pub fn rollback_admin_transfer_delay(env: Env) {
        ve_core::rollback_admin_transfer_delay(&env)
    }

    /// Start handing the engine over; `new_admin` accepts after `admin_transfer_delay()` (3 days initially).
    pub fn begin_admin_transfer(env: Env, new_admin: Address) {
        ve_core::begin_admin_transfer(&env, new_admin)
    }

    pub fn cancel_admin_transfer(env: Env) -> Result<(), Error> {
        ve_core::cancel_admin_transfer(&env)
    }

    /// Signed by the new admin, once the delay has passed.
    pub fn accept_admin_transfer(env: Env) -> Result<(), Error> {
        ve_core::accept_admin_transfer(&env)
    }

    pub fn set_auditor(env: Env, new_auditor: Address) {
        ve_core::set_auditor(&env, new_auditor)
    }

    pub fn update_validation_registry(env: Env, new_registry: Address) {
        ve_core::update_validation_registry(&env, new_registry)
    }

    pub fn set_validation_configuration(
        env: Env,
        trustline_enabled: bool,
        sanctions_enabled: bool,
        sanctions_key: Option<String>,
    ) -> Result<(), Error> {
        ve_core::set_validation_configuration(
            &env,
            trustline_enabled,
            sanctions_enabled,
            sanctions_key,
        )
    }

    pub fn pausers(env: Env) -> Vec<Address> {
        ve_core::pausers(&env)
    }

    pub fn is_pauser(env: Env, account: Address) -> bool {
        ve_core::is_pauser(&env, &account)
    }

    pub fn grant_pauser(env: Env, account: Address) {
        ve_core::grant_pauser(&env, account)
    }

    pub fn revoke_pauser(env: Env, account: Address) {
        ve_core::revoke_pauser(&env, account)
    }

    pub fn paused(env: Env) -> bool {
        ve_core::paused(&env)
    }

    /// Ledger timestamp of the current pause, to pass to `unpause`; 0 when not paused.
    pub fn paused_at(env: Env) -> u64 {
        ve_core::paused_at(&env)
    }

    /// Fail-closed emergency stop, by a pauser (see `ve_core::pause`).
    pub fn pause(env: Env, pauser: Address) -> Result<(), Error> {
        ve_core::pause(&env, pauser)
    }

    /// Lift the emergency stop started at `pause_timestamp`, i.e. `paused_at` (admin only).
    pub fn unpause(env: Env, pause_timestamp: u64) -> Result<(), Error> {
        ve_core::unpause(&env, pause_timestamp)
    }

    pub fn upgrade(env: Env, new_wasm_hash: BytesN<32>) {
        ve_core::upgrade(&env, new_wasm_hash)
    }

    pub fn version(env: Env) -> u32 {
        ve_core::version(&env)
    }

    pub fn compute_intent_id(
        env: Env,
        mode: ValidationMode,
        sender: Address,
        protocol: Address,
        value: i128,
        data: Bytes,
    ) -> BytesN<32> {
        ve_core::compute_intent_id(&env, mode, sender, protocol, value, data)
    }

    pub fn add_tx(
        env: Env,
        oracle: Address,
        id: BytesN<32>,
        policy_hash: BytesN<32>,
        timestamp: u64,
        approval_required: bool,
    ) -> Result<(), Error> {
        ve_core::add_tx(&env, oracle, id, policy_hash, timestamp, approval_required)
    }

    pub fn approve_or_reject_tx(env: Env, id: BytesN<32>, decision: bool) -> Result<(), Error> {
        ve_core::approve_or_reject_tx(&env, id, decision)
    }

    pub fn require_trustline(
        env: Env,
        protocol: Address,
        sender: Address,
        value: i128,
        data: Bytes,
    ) -> Result<(), Error> {
        ve_core::require_trustline(&env, protocol, sender, value, data)
    }

    pub fn require_trustline_addrs(
        env: Env,
        protocol: Address,
        sender: Address,
        value: i128,
        data: Bytes,
        addresses: Vec<Address>,
    ) -> Result<(), Error> {
        ve_core::require_trustline_addrs(&env, protocol, sender, value, data, addresses)
    }

    pub fn require_trustline_adv(
        env: Env,
        protocol: Address,
        mode: ValidationMode,
        sender: Address,
        value: i128,
        data: Bytes,
        addresses: Vec<Address>,
    ) -> Result<(), Error> {
        ve_core::require_trustline_adv(&env, protocol, mode, sender, value, data, addresses)
    }

    pub fn check_trustline_status(
        env: Env,
        protocol: Address,
        sender: Address,
        value: i128,
        data: Bytes,
    ) -> bool {
        ve_core::check_trustline_status(&env, protocol, sender, value, data)
    }

    pub fn check_status_addrs(
        env: Env,
        protocol: Address,
        sender: Address,
        value: i128,
        data: Bytes,
        addresses: Vec<Address>,
    ) -> bool {
        ve_core::check_status_addrs(&env, protocol, sender, value, data, addresses)
    }

    pub fn check_status_adv(
        env: Env,
        protocol: Address,
        mode: ValidationMode,
        sender: Address,
        value: i128,
        data: Bytes,
        addresses: Vec<Address>,
    ) -> bool {
        ve_core::check_status_adv(&env, protocol, mode, sender, value, data, addresses)
    }

    pub fn get_tx_state(
        env: Env,
        sender: Address,
        id: BytesN<32>,
        addresses: Vec<Address>,
    ) -> TxState {
        ve_core::get_tx_state(&env, sender, id, addresses)
    }
}
