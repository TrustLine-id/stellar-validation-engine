// SPDX-License-Identifier: GPL-2.0-or-later
// Copyright (C) 2026 Trustline Digital Asset Ltd.
use soroban_sdk::{contractevent, Address, BytesN};

#[contractevent(topics = ["cfg", "init"], data_format = "vec")]
pub struct ConfigInit {
    pub admin: Address,
    pub registry: Address,
    pub auto_validity_secs: u64,
    pub manual_validity_secs: u64,
}

#[contractevent(topics = ["cfg", "upd"], data_format = "vec")]
pub struct ConfigUpdated {
    pub trustline_enabled: bool,
    pub sanctions_enabled: bool,
}

#[contractevent(topics = ["cfg", "registry"], data_format = "vec")]
pub struct ValidationRegistryUpdated {
    pub previous_registry: Address,
    pub new_registry: Address,
}

#[contractevent(topics = ["tx", "added"], data_format = "vec")]
pub struct TxAdded {
    pub final_id: BytesN<32>,
    pub policy_hash: BytesN<32>,
}

#[contractevent(topics = ["tx", "pend"], data_format = "vec")]
pub struct TxPending {
    pub final_id: BytesN<32>,
    pub id: BytesN<32>,
}

#[contractevent(topics = ["tx", "appr"], data_format = "vec")]
pub struct TxApproval {
    pub final_id: BytesN<32>,
    pub decision: bool,
}

#[contractevent(topics = ["tx", "exec"], data_format = "single-value")]
pub struct TxExecuted {
    pub final_id: BytesN<32>,
}

#[contractevent(topics = ["cfg", "adm_start"], data_format = "vec")]
pub struct AdminTransferStarted {
    pub new_admin: Address,
    pub accept_after: u64,
}

#[contractevent(topics = ["cfg", "adm_cancel"], data_format = "single-value")]
pub struct AdminTransferCanceled {
    pub new_admin: Address,
}

#[contractevent(topics = ["cfg", "admin"], data_format = "vec")]
pub struct AdminTransferred {
    pub old_admin: Address,
    pub new_admin: Address,
}

#[contractevent(topics = ["cfg", "auditor"], data_format = "vec")]
pub struct AuditorUpdated {
    pub old_auditor: Address,
    pub new_auditor: Address,
}

#[contractevent(topics = ["cfg", "pauser"], data_format = "vec")]
pub struct PauserUpdated {
    pub account: Address,
    pub enabled: bool,
}

#[contractevent(topics = ["cfg", "pause"], data_format = "single-value")]
pub struct Paused {
    pub pauser: Address,
}

#[contractevent(topics = ["cfg", "unpause"], data_format = "single-value")]
pub struct Unpaused {
    pub admin: Address,
}

#[contractevent(topics = ["cfg", "upgrade"], data_format = "single-value")]
pub struct Upgraded {
    pub new_wasm_hash: BytesN<32>,
}

#[contractevent(topics = ["cfg", "dly_sched"], data_format = "vec")]
pub struct AdminDelayChangeScheduled {
    pub new_delay: u64,
    pub effect_after: u64,
}

#[contractevent(topics = ["cfg", "dly_cancel"], data_format = "vec")]
pub struct AdminDelayChangeCanceled {}
