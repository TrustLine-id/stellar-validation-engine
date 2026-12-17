# Trustline Stellar (Soroban) Validation Engine

> Part of the Trustline Stellar / Soroban stack, developed with support from the [Stellar Community Fund](https://communityfund.stellar.org) (**SCF #44**).

## Overview

The Trustline Validation Engine is a set of Soroban smart contracts for building compliance and validation solutions on Stellar. It provides a modular framework for transaction validation, sanctions screening, and registry management, with instance upgrades and oracle integration. The system is designed for use cases requiring robust compliance, such as regulated DeFi, on-chain KYC/AML, and enterprise blockchain applications.

## Security

Trust model, key custody, replay protection and known limitations are documented in
[SECURITY.md](SECURITY.md). Report vulnerabilities privately to security@trustline.id.
These contracts have not been externally audited yet. For production, the engine's `admin`
should be a Trustline-protected timelock: see [VE admin](#ve-admin-admin).

## Features

- **Validation Engine** — Core logic for transaction validation, supporting automatic and manual (auditor) approval flows
- **Sanctions List** — Interface and reference implementation for on-chain sanctions screening
- **Trustline Registry** — Shared registry for oracle allowlisting and key → address records
- **Upgradeable instances** — Per-client deploy; `upgrade(new_wasm_hash)` with `admin.require_auth()`
- **Implementations** — Injectable `validation-engine` (tests / custom deploys) and production `trustline-oracle-ve` (hardcoded registry)

## Directory Structure

```
contracts/
  trustline-registry/   # Shared TL registry (oracles + set_record / get_record / get_all_records)
  registry-timelock/    # Registry admin: OpenZeppelin's timelock controller (MIT)
  ve-core/              # Shared VE logic + CPI clients (lib only)
  validation-engine/    # Injectable registry constructor (tests / generic deploys)
  trustline-oracle-ve/  # Production VE (VALIDATION_REGISTRY in WASM; mainnet, or feature `testnet`)
  sanctions-list/       # Reference sanctions list (is_sanctioned)
scripts/
  deploy-core.sh         # Deploy registry + its timelock, patch VALIDATION_REGISTRY (Trustline core)
  check-wasm-hashes.sh   # Verify release WASM digests vs wasm-hashes.txt
  record-wasm-hashes.sh  # Rebuild and refresh wasm-hashes.txt
versions.env             # pinned Rust + Stellar CLI (shared with CI)
wasm-hashes.txt          # expected sha256 of release WASM artifacts
```

Shared intent hashing and `ValidationMode` live in the published [`trustline-sdk`](https://crates.io/crates/trustline-sdk) crate (repo: [`stellar-sdk`](https://github.com/TrustLine-id/stellar-sdk)). `TxState` and `ValidationOracleClient` live in this package.

## Main Contracts

### ve-core

Shared library implementing the oracle-based validation logic used by both engine facades:

- Transaction metadata tracking (creation, expiry, state)
- Oracle pre-validation (`add_tx`) and one-shot consumption (`require_trustline*`)
- Sanctions screening via a registry-resolved list contract
- Admin / auditor configuration
- Fail-closed emergency stop (`pause`) held by dedicated pausers (see [Emergency stop](#emergency-stop))
- Intent id hashing (via `trustline-sdk`)

Also exports `ValidationOracleClient` — the oracle / backend / admin CPI surface
(`add_tx`, `approve_or_reject_tx`, `get_tx_state`, feature-flag getters, `registry`,
`compute_intent_id`, `version`). It is **not** part of the integrator SDK;
integrating contracts should use `trustline_sdk::ValidationEngineClient`
(`require_*` / `check_*`) instead.

### sanctions-list

Minimal sanctions screening surface (`SanctionsList` contract):

```rust
fn is_sanctioned(addr: Address) -> bool;
```

Reference contract also exposes owner-controlled `set_sanction`.

### trustline-registry

Trustline-controlled registry (`TrustlineRegistry` contract):

| Method | Role |
|--------|------|
| `add_oracle(oracle)` / `remove_oracle(guardian, oracle)` / `is_oracle` / `oracles()` | Oracle publishing allowlist (removal by guardians, at once), listable |
| `set_record(key, addr)` / `get_record(key)` | Key → address (keccak256 of UTF-8 key) |
| `get_all_records()` | Enumerate live records |
| `remove_record(key)` | Clear a record (key stays indexed; filtered from listing) |

Constructor: `(admin, oracles, guardians)`: deployed with its timelock as admin, its first oracles and
its guardians. Not upgradeable (see [Registry admin](#registry-admin)).

### registry-timelock

Admin of the registry: OpenZeppelin's timelock controller for Soroban
([stellar-contracts](https://github.com/OpenZeppelin/stellar-contracts) v0.8.0,
`examples/timelock-controller`, MIT License, see its `LICENSE`), with one addition: extra
cancellers in the constructor. Constructor: `(min_delay, proposers, executors, cancellers, admin)`,
delays in ledgers. Proposers schedule (`schedule`) and cancel, cancellers only cancel (`cancel`),
executors execute (`execute`; anyone when there are none). With `admin = None`, the timelock
administers itself: its own roles and `update_delay` also go through its delay. Its tests run the
registry under the timelock, and its move to another timelock.

### validation-engine

Injectable facade over `ve-core` (`ValidationEngine` contract) whose `__constructor` takes an explicit `registry` address. Used for unit tests and custom deploys.

### trustline-oracle-ve

Production facade over `ve-core` (`TrustlineOracleVE` contract) with the Trustline registry address baked into the WASM at **deploy time** (`VALIDATION_REGISTRY` in `registry_address.rs`, one line per network). The default build is bound to the mainnet registry; `stellar contract build --package trustline-oracle-ve --features testnet` builds the engine bound to the testnet registry. Prefer this for production. Patching the const only affects **new** Wasm builds / new deploys; upgrading an existing instance does **not** re-read the const (registry is stored in instance storage at construction). The admin moves an existing instance to another registry with `update_validation_registry`.

## Implementation Contracts

- **trustline-oracle-ve** — Production Validation Engine with hardcoded registry and instance `upgrade`
- **validation-engine** — Injectable-registry engine for tests and generic deploys
- **sanctions-list** — Owner-controlled sanctions list for testing and development
- **trustline-registry** — Shared oracle allowlist + key → address records (not upgradeable)
- **registry-timelock** — Admin of the registry: OpenZeppelin's timelock controller

## Contract interface

Signatures below are the Validation Engine's public entrypoints, identical on both facades
(`trustline-oracle-ve` and `validation-engine`). `Dapp` is the only `ValidationMode` supported
today and is what the non-`_adv` helpers pass.

### Enforcing (consume a proof, change state)

| Function | Signature | Auth | Notes |
|---|---|---|---|
| `require_trustline` | `(protocol: Address, sender: Address, value: i128, data: Bytes) -> Result<(), Error>` | `protocol` | Consumes the proof. Use this unless you need sanctions screening on extra addresses. |
| `require_trustline_addrs` | `(protocol, sender, value, data, addresses: Vec<Address>) -> Result<(), Error>` | `protocol` | As above, plus sanctions screening on every address in `addresses`. |
| `require_trustline_adv` | `(protocol, mode: ValidationMode, sender, value, data, addresses) -> Result<(), Error>` | `protocol` | Full form. The other two delegate to this with `mode = Dapp`. |

All three consume the proof on success: it is spendable exactly once. `protocol.require_auth()`
means only the protected contract can spend proofs addressed to it.

### Query (read only, do not consume)

| Function | Signature | Returns |
|---|---|---|
| `check_trustline_status` | `(protocol, sender, value, data) -> bool` | `true` when a spendable proof exists |
| `check_status_addrs` | `(protocol, sender, value, data, addresses) -> bool` | as above, including sanctions screening |
| `check_status_adv` | `(protocol, mode, sender, value, data, addresses) -> bool` | full form |
| `get_tx_state` | `(sender: Address, id: BytesN<32>, addresses: Vec<Address>) -> TxState` | `Approved`, `Rejected`, `Expired`, `Pending` or `Unknown` |
| `compute_intent_id` | `(mode, sender, protocol, value, data) -> BytesN<32>` | the intent id, for off-chain reconciliation |

> Never gate a state change on `check_*`. It reports status without consuming, so a proof
> checked and not consumed can be spent by a later call. Use `require_trustline*` to enforce.

### Oracle and auditor

| Function | Signature | Auth |
|---|---|---|
| `add_tx` | `(oracle: Address, id: BytesN<32>, policy_hash: BytesN<32>, timestamp: u64, approval_required: bool) -> Result<(), Error>` | `oracle`, and must pass `registry.is_oracle` |
| `approve_or_reject_tx` | `(id: BytesN<32>, decision: bool) -> Result<(), Error>` | `auditor` |

`approval_required = false` stores the proof as `Approved` with
`valid_until = timestamp + auto_validity_secs`. `true` stores it as `Pending` for the auditor.

### Administration

| Function | Signature | Auth |
|---|---|---|
| `admin` | `() -> Address` | none |
| `registry` | `() -> Address` | none |
| `auditor` | `() -> Address` | none |
| `version` | `() -> u32` | none |
| `trustline_oracle_enabled` | `() -> bool` | none |
| `sanctions_oracle_enabled` | `() -> bool` | none |
| `admin_transfer_delay` | `() -> u64` | none (in seconds; 3 days initially) |
| `pending_admin_transfer_delay` | `() -> Option<PendingAdminDelay>` | none (`new_delay`, `effect_after`) |
| `change_admin_transfer_delay` | `(new_delay: u64)` | `admin` |
| `rollback_admin_transfer_delay` | `()` | `admin` |
| `pending_admin` | `() -> Option<PendingAdmin>` | none (`new_admin`, `accept_after`) |
| `begin_admin_transfer` | `(new_admin: Address)` | `admin` |
| `cancel_admin_transfer` | `() -> Result<(), Error>` | `admin` |
| `accept_admin_transfer` | `() -> Result<(), Error>` | `new_admin`, after `accept_after` |
| `set_auditor` | `(new_auditor: Address)` | `admin` |
| `set_validation_configuration` | `(trustline_enabled: bool, sanctions_enabled: bool, sanctions_key: Option<String>) -> Result<(), Error>` | `admin` |
| `update_validation_registry` | `(new_registry: Address)` | `admin` |
| `upgrade` | `(new_wasm_hash: BytesN<32>)` | `admin` |
| `paused` | `() -> bool` | none |
| `paused_at` | `() -> u64` | none (timestamp of the current pause, 0 when not paused) |
| `pausers` / `is_pauser` | `() -> Vec<Address>` / `(account: Address) -> bool` | none |
| `grant_pauser` / `revoke_pauser` | `(account: Address)` | `admin` |
| `pause` | `(pauser: Address) -> Result<(), Error>` | `pauser`, and must be a pauser |
| `unpause` | `(pause_timestamp: u64) -> Result<(), Error>` | `admin`; `pause_timestamp` must be `paused_at()` |

The admin changes in two steps: the admin calls `begin_admin_transfer(new_admin)`, then `new_admin` signs `accept_admin_transfer`
once `admin_transfer_delay` (3 days initially) has passed. Until then the current admin keeps every
right and can `cancel_admin_transfer`; a new `begin_admin_transfer` replaces the pending one and
restarts the delay. A wrong address can therefore never take over, and a transfer is public for
the whole delay before it happens. `begin_admin_transfer` and `cancel_admin_transfer` emit
`["cfg", "adm_start"]` (`new_admin`, `accept_after`) and `["cfg", "adm_cancel"]`.

The admin changes the delay: `change_admin_transfer_delay`
schedules the new delay, which applies after `min(new_delay, 5 days)` for an increase and after
`current - new_delay` for a decrease, so a delay can never be shortened faster than it runs. A
transfer already begun keeps its `accept_after`. `rollback_admin_transfer_delay` drops a change
that has not applied yet. Events: `["cfg", "dly_sched"]` (`new_delay`, `effect_after`) and
`["cfg", "dly_cancel"]` when a pending change is dropped or replaced.

`accept_admin_transfer`, `set_auditor` and `upgrade` emit `["cfg", "admin"]`, `["cfg", "auditor"]` and
`["cfg", "upgrade"]` events.

`update_validation_registry(new_registry)` points the engine at another registry: `add_tx` then
accepts only that registry's oracles, and `set_validation_configuration` resolves sanctions keys in it.
The sanctions list already resolved is kept. Event: `["cfg", "registry"]` (`previous_registry`, `new_registry`).

`init` sets the auditor to the admin. A deployment using the manual approval path must call
`set_auditor` to separate the roles. Setting `trustline_enabled = false` disables enforcement
entirely: see [SECURITY.md](SECURITY.md) for why that is fail open. The incident lever is `pause`.

### Emergency stop

`pause(pauser)` stops the engine on-chain, at once and without going through the admin (or its
timelock). It fails **closed**, whatever the validation configuration, even with the Trustline
oracle disabled:

| While paused | Effect |
|---|---|
| `require_trustline*` | Fails with `Paused` (10): every protected call fails |
| `check_*` | Return `false` |
| `get_tx_state` | Returns `Rejected` |
| `add_tx` | Fails with `Paused`: no proof can be published |
| `approve_or_reject_tx`, admin functions | Unchanged (an approved proof still cannot be spent until the engine resumes) |

Pausers are a dedicated role, distinct from the admin. The
admin is the first pauser at `init`; the admin grants and revokes others. Only the admin can
`unpause`, so that resuming goes through the admin's timelock when there is one. Admin functions
keep working while the engine is paused, so `revoke_pauser` can run before `unpause` (see
[Incident response](#incident-response)). Events:
`["cfg", "pauser"]` (`account`, `enabled`), `["cfg", "pause"]` (`pauser`), `["cfg", "unpause"]`
(`admin`). The pause survives `upgrade`.

`unpause` names the pause it lifts: it takes the ledger timestamp of the current pause, `paused_at()`
(0 when the engine is not paused), and fails with
`NotCurrentPause` (14) for any other value. An `unpause` scheduled on the timelock therefore works for
one incident only: if two proposers each schedule one, the second cannot lift a later pause, and
none can be prepared in advance, since the timestamp is only known once the engine is paused.

### trustline-registry

| Function | Signature | Auth |
|---|---|---|
| `__constructor` | `(admin: Address, oracles: Vec<Address>, guardians: Vec<Address>)` | deployment |
| `add_oracle` | `(oracle: Address)` | `admin` |
| `remove_oracle` | `(guardian: Address, oracle: Address) -> Result<(), Error>` | `guardian`, and `is_guardian(guardian)` |
| `is_oracle` / `oracles` | `(oracle: Address) -> bool` / `() -> Vec<Address>` | none |
| `guardians` / `is_guardian` | `() -> Vec<Address>` / `(account: Address) -> bool` | none |
| `grant_guardian` / `revoke_guardian` | `(account: Address)` | `admin` |
| `set_record` | `(key: String, addr: Address) -> Result<(), Error>` | `admin` |
| `get_record` | `(key: String) -> Option<Address>` | none |
| `get_all_records` | `() -> (Vec<String>, Vec<Address>)` | none |
| `remove_record` | `(key: String) -> Result<(), Error>` | `admin` |
| `begin_admin_transfer` | `(new_admin: Address)` | `admin` |
| `cancel_admin_transfer` | `(caller: Address) -> Result<(), Error>` | `caller`, the admin or a guardian, at once |
| `accept_admin_transfer` | `() -> Result<(), Error>` | pending `new_admin`, once `admin_transfer_delay()` (3 days initially) has passed |
| `change_admin_transfer_delay` | `(new_delay: u64)` | `admin`; same rules as the VE |
| `rollback_admin_transfer_delay` | `(caller: Address) -> Result<(), Error>` | `caller`, the admin or a guardian, at once |
| `admin` / `pending_admin` / `admin_transfer_delay` / `pending_admin_transfer_delay` | views | none |
| `version` | `() -> u32` (3) | none |

Events: `["reg", "oracle"]` (`oracle`, `approved`), `["reg", "guardian"]` (`account`, `enabled`),
`["reg", "record"]`, `["reg", "rm"]`, `["reg", "adm_start"]`, `["reg", "adm_cancel"]`,
`["reg", "admin"]`, `["reg", "dly_sched"]`, `["reg", "dly_cancel"]`. Errors: `Unauthorized` (1), `EmptyKey` (2), `NotGuardian` (3),
`NoPendingAdmin` (4), `AdminTransferNotReady` (5).

## VE admin (`admin`)

The `admin` passed to the constructor controls the engine's sensitive operations:

- WASM upgrades (`upgrade`)
- Validation configuration and registry (`set_validation_configuration`, including
  `trustline_enabled = false`, which disables enforcement; `update_validation_registry`)
- Roles (`set_auditor`, `grant_pauser` / `revoke_pauser`), resuming after a pause (`unpause`)
- Admin transfers (`begin_admin_transfer` / `cancel_admin_transfer`)

It is **strongly recommended** that the admin ultimately not be a single key. Instead, hold it
behind:

1. A **multisig**, so admin actions require several signers: a Stellar account with several
   signers and a threshold, or a smart account.
2. A **timelock**, so scheduled actions are subject to a public delay before execution.
   The recommended choice is the
   [`trustlined-timelock`](https://github.com/TrustLine-id/stellar-sdk#trustline-protected-timelock)
   contract of stellar-sdk:
   OpenZeppelin's timelock controller for Soroban (the `timelock` module of
   [`stellar-governance`](https://crates.io/crates/stellar-governance)) whose proposals need a
   Trustline proof, with a delay and a Trustline requirement per operation (proposers `schedule`,
   executors `execute` once the delay has passed, cancellers `cancel`).

The engine's admin functions do not call Trustline themselves: the timelock checks the
**proposer** with Trustline when an operation is scheduled, and the proof covers the whole
operation (target, function, args, delay).

A typical production setup is: team members' accounts as proposers (each authenticates with
Trustline) and a multisig as canceller, which can veto any operation during its delay →
`trustlined-timelock` as the VE instance's `admin` → validation engine. This combines Trustline
checks and multi-party oversight with a timelocked execution window, on top of the engine's
built-in admin transfer delay (3 days initially). The engine needs no change for it: the timelock calls the
engine itself when it executes an operation, which satisfies `admin.require_auth()`.

Recommended per-operation configuration of the timelock for the engine:

| Engine operation | Delay | Trustline proof to schedule |
|---|---|---|
| `upgrade`, `set_validation_configuration`, `update_validation_registry`, `set_auditor`, `begin_admin_transfer`, `change_admin_transfer_delay` | long (the timelock's default) | yes |
| `grant_pauser`, `rollback_admin_transfer_delay` | default | yes |
| `revoke_pauser` | default | **no**: it must be possible while the engine is paused (see [Incident response](#incident-response)) |
| `accept_admin_transfer` | default | **no**: it only completes a transfer the current admin started |
| `cancel_admin_transfer` | short, below the engine's admin transfer delay (3 days initially), or it comes too late | **no**: it only drops a pending transfer, and must be possible while the engine is paused, as accepting the transfer is |
| `unpause` | short | **no**: while the engine is paused it rejects every proof, so resuming must not need one |
| `pause` | not through the timelock | no (pausers only) |

Operations on the timelock itself (its roles, delays and configuration) need a Trustline proof and
at least its default delay. Any other operation must be configured, or the timelock refuses it: list
every function you may need, including the ones meant for repairs. An operation that is ready but not
executed within the timelock's grace period (recommended: 30 days) expires.

A configured operation, or one on the timelock itself, needs no proof when it is scheduled with at
least the timelock's **escape delay** (recommended: 7 days): the timelock relies on a Validation Engine, often the one it
administers, and can thus still repair it if that engine cannot validate proofs. Cancellers can veto
it like any other operation. The timelock is its own admin, for good: its delays, its configuration
and its roles change only through operations scheduled on it, and its admin cannot be transferred or
renounced.

The timelock is itself a protected contract: register it, with the function `schedule` (value 0)
and a policy for its proposers, on [onboarding.trustline.id](https://onboarding.trustline.id),
which does this for you if you wish.

On Soroban:

- The timelock counts its delays in **ledgers**, not seconds (about 5 seconds per
  ledger: 48 hours is about 34,560 ledgers).
- Like any contract, its instance and its scheduled operations must be kept alive (see
  [Storage and rent](SECURITY.md#storage-and-rent)).

The pausers and the auditor must **not** sit behind the timelock: both have to act at once. Give
the pause right (`grant_pauser`) to a guardian (a multisig with a low threshold, or a monitoring
service), and the auditor role (`set_auditor`) to whoever reviews pending proofs.

**Onboarding:** to simplify Trustline integration, the multisig and the timelock do **not** need
to be in place at deployment. Deploy the engine with the deployer as `admin`, configure it, then
hand it over to the timelock. `init` also makes the deployer the auditor and the only pauser, and
an admin transfer moves neither role: reassign them first, while the deployer can still do it at
once.

1. The deployer calls `grant_pauser(<pauser>)`, `revoke_pauser(<deployer>)` and, if the engine uses
   the manual approval path, `set_auditor(<auditor>)`. Check `pausers()` and `auditor()`.
2. The deployer calls `begin_admin_transfer(<timelock>)`.
3. A proposer schedules, on the timelock, the call `accept_admin_transfer()` on the engine
   (`schedule(<engine>, "accept_admin_transfer", [], …)`, no Trustline proof needed). Schedule it while the admin transfer delay runs, so
   that both delays elapse together.
4. Once both delays have passed, an executor calls `execute(...)` on the timelock. Check that
   `admin()` returns the timelock and `pending_admin()` returns nothing.

Plan that migration promptly: until it completes, the deployer retains full control over
upgrades and configuration. Alternatively, pass the timelock as `admin` to the constructor; every
configuration change then goes through the timelock from the start.

### Incident response

- **A pauser keeps the engine paused.** `pause` is immediate, and a compromised pauser can pause
  again after every `unpause`. While the engine is paused it rejects every proof, which is why
  `revoke_pauser` and `unpause` are configured without one in the timelock: schedule
  `revoke_pauser(<pauser>)`, then `unpause(<paused_at>)` with the
  `revoke_pauser` operation as `predecessor`, so that the engine resumes only once the pauser is gone. Admin functions keep working while the
  engine is paused.
- **The registry changes.** Every engine of the network reads `is_oracle` from the Trustline
  registry, whose changes wait on its own timelock (at least 48 hours) and can be watched. If a
  change is not acceptable, pause your engine (pausers act at once), then move it to another
  registry with `update_validation_registry`, through the escape delay if the engine can no longer
  validate proofs.
- **The engine cannot validate proofs** (oracle removed, proposers locked out of Trustline):
  schedule the repair with the timelock's escape delay.

## Registry admin

The registry is shared by every VE of the network: `is_oracle` decides whose proofs they all
accept. It is **not upgradeable**, and its admin is a standard timelock whose proposer is a
multisig: [`registry-timelock`](#registry-timelock), OpenZeppelin's timelock controller for
Soroban. [`scripts/deploy-core.sh`](#trustline-core--scriptsdeploy-coresh) deploys the
timelock first, then the registry with the timelock as admin, its oracles and its guardians: no
single key ever administers the registry, not even during the deployment.

| Registry operation | Who | Delay |
|---|---|---|
| `add_oracle`, `set_record`, `remove_record`, `grant_guardian`, `revoke_guardian`, `begin_admin_transfer`, `change_admin_transfer_delay` | the timelock: the proposer multisig schedules, a canceller can veto, anyone executes | the timelock's delay (at least 48 hours) |
| `accept_admin_transfer` | the next admin (e.g. a new timelock), when the registry moves to it | its own delay, after the admin transfer delay |
| `cancel_admin_transfer`, `rollback_admin_transfer_delay` | guardians at once, or the timelock | at once (guardians) |
| `remove_oracle` | guardians, not through the timelock | at once |

Recommended setup: a multisig account as proposer, the team members' accounts as cancellers, so
that each of them can veto alone, no executors (anyone executes a ready operation), no external
admin (the timelock administers itself, see below), and monitoring of the registry's and the
timelock's events. `oracles()` lists the trusted oracles.

**Why the timelock administers itself.** The registry's timelock has no external admin: changing
its delay (`update_delay`) or its proposers, executors and cancellers (`grant_role`,
`revoke_role`) is an operation of the timelock itself, which waits for its delay and can be
vetoed like any other. An external admin, even a multisig, would change them at once: it could
revoke every canceller and shorten the delay, then change the registry without delay and without
veto. The delay and the veto would then protect against everyone but that admin.

The consequence is a **risk of deadlock, not a security risk**: a canceller can also veto its own
removal. A canceller whose key is stolen can thus cancel every operation of the timelock, for as
long as the attacker wants, and the registry's administration is frozen. It cannot do anything
else: cancelling grants nothing and changes nothing. The registry keeps working (its oracles
publish, the engines validate, guardians still remove an oracle at once). The way out is a new
registry with its own timelock, to which each engine moves with `update_validation_registry`.
On mainnet, the cancellers are two team members' own accounts, which are also the guardians
and signers of the proposer multisig, each held by a single key: a member vetoes with the key
they already hold, with no dedicated account to manage. We accept the deadlock risk above. A
recovery signer on each account would reduce it, and can be added later without any operation
of the timelock: its weight alone reaches the account's high threshold, while the member's key
does not, so that a stolen key is replaced without changing the account's address.

**Guardians** remove an oracle, drop a pending admin transfer (`cancel_admin_transfer`) or a
pending change of the admin transfer delay (`rollback_admin_transfer_delay`) at once, without delay
and without Trustline: these are defensive, emergency-only actions, and they cannot grant anything.
Once the timelock has executed a transfer, its cancellers can no longer stop it: during the
transfer delay (3 days initially), a guardian still can. A guardian can only delay a legitimate
transfer, until the admin revokes its right. Guardians are set at deployment (`GUARDIANS`); the
admin is not one unless listed, and the timelock grants or revokes others. Removing an oracle is
not retroactive: proofs it already published stay valid until they expire.

## Error codes

Soroban has no revert strings: a failed call surfaces as `Error(Contract, #N)`. These are the
Validation Engine's codes. They reach an integrator's caller through whichever contract
invoked the engine, so a firewall or a protected contract will trap with the engine's code.

| # | Name | Meaning and usual cause |
|---|---|---|
| 1 | `Unauthorized` | The caller is not permitted. For `add_tx` the publisher is not a registry-approved oracle; for owner-only entrypoints the signer is not the owner. |
| 2 | `ValidationExpired` | Returned by `add_tx` only, when the supplied timestamp is already past its validity window. A proof that expires *after* publication is not reported with this code: `check_oracle_state` reports `Expired` and the consuming call fails with code 5. |
| 3 | `ValidationTooEarly` | The proof timestamp is further in the future than `max_skew_secs` allows. |
| 4 | `AlreadySubmitted` | A proof for this intent id already exists with the same timestamp. Proofs are single use: re-run pre-validation for a fresh one. |
| 5 | `NotApproved` | No spendable proof for this exact intent. Pre-validation was skipped, the proof was published for a different sender, amount or arguments than the call being made, or the proof existed and has expired or already been consumed. **This is the code you will see most often.** |
| 6 | `Sanctioned` | The sender or one of the supplied addresses is flagged by the sanctions oracle. |
| 7 | `NotPending` | `approve_or_reject_tx` was called on an intent that is absent or not in the `Pending` state. |
| 8 | `SanctionsKeyUnknown` | `set_validation_configuration` enabled sanctions but the registry key was missing or unresolvable. |
| 9 | `InvalidConfiguration` | Constructor only: `auto_validity_secs` or `manual_validity_secs` is 0 or above 30 days (`MAX_VALIDITY_SECS`), or `max_skew_secs` exceeds `auto_validity_secs`. |
| 10 | `Paused` | The engine is paused (see [Emergency stop](#emergency-stop)): every `require_trustline*` and `add_tx` fails until the admin calls `unpause`. Also returned by `pause` when already paused. |
| 11 | `NotPaused` | `unpause` was called on an engine that is not paused. |
| 12 | `NoPendingAdmin` | `accept_admin_transfer` or `cancel_admin_transfer` without a pending transfer (never started, cancelled, or already accepted). |
| 13 | `AdminTransferNotReady` | `accept_admin_transfer` before `accept_after`: the admin transfer delay has not passed. |
| 14 | `NotCurrentPause` | `unpause` was called with another timestamp than `paused_at()`: it names an earlier pause. |

`TxState` values returned by `get_tx_state`: `Approved`, `Rejected`, `Expired`, `Pending`,
`Unknown`. `Unknown` means no entry exists, which is also what an archived or already
consumed proof looks like.

## Getting Started

### Prerequisites

- [Rust](https://rustup.rs/) **1.98.0** with target `wasm32v1-none` ([`rust-toolchain.toml`](rust-toolchain.toml) installs it via rustup)
- [Stellar CLI](https://developers.stellar.org/docs/tools/cli) **27.1.0** (`stellar`, same pin as [`versions.env`](versions.env) and CI)

```bash
rustup target add wasm32v1-none
```

### Installation

```bash
git clone https://github.com/TrustLine-id/stellar-validation-engine.git
cd stellar-validation-engine
```

Add to your contract (this repo depends on **`trustline-sdk`** from crates.io):

```toml
[dependencies]
trustline-sdk = "0.3"
soroban-sdk = "28"
```

For local development alongside an unpublished `trustline-sdk` checkout, see [`.cargo/config.toml.example`](.cargo/config.toml.example).

### Build contracts

```bash
stellar contract build
./scripts/check-wasm-hashes.sh
```

Builds are reproducible with the pinned Rust (`rust-toolchain.toml`) and Stellar CLI
(`versions.env`). The sha256 digests of the release WASM must match the committed
[`wasm-hashes.txt`](wasm-hashes.txt): clients deploy `TrustlineOracleVE` by the hash
published in `deployments.json`, so anyone can rebuild it and compare: each upload records the
`source_commit` that rebuilds it (and its `cargo_features`, if any; record both after committing).
`trustline_oracle_ve.wasm` is the mainnet engine; `check-wasm-hashes.sh` also builds the testnet
engine (feature `testnet`, in `target/testnet`) and checks it as `trustline_oracle_ve.testnet.wasm`.
After an intentional contract change, rebuild without a local `.cargo/config.toml` and refresh
the baselines with `./scripts/record-wasm-hashes.sh`.

### Test contracts

Run `stellar contract build` first. One upgrade test embeds the compiled WASM with
`include_bytes!`, so `cargo test` fails on a clean checkout until the build has run.

```bash
stellar contract build && cargo test --workspace
```

Run a single package:

```bash
cargo test -p validation-engine --lib
cargo test -p trustline-registry --lib
cargo test -p registry-timelock
```

### Deploy

#### Trustline core — `scripts/deploy-core.sh`

The script deploys to testnet (default) or mainnet (`STELLAR_NETWORK=mainnet`).
Every step is commented in the script. It checks every address before sending anything, then,
in one run:

1. deploys the registry's timelock, [`registry-timelock`](#registry-timelock), administering itself:
   proposers `TIMELOCK_PROPOSERS` (a multisig in production), extra cancellers
   `TIMELOCK_CANCELLERS`, executors `TIMELOCK_EXECUTORS` (anyone by default), one delay
   `TIMELOCK_DELAY` (34560 ledgers, about 2 days, by default);
2. deploys `TrustlineRegistry` with the timelock as admin, the backend oracles (`BACKEND_ORACLES`)
   and the guardians (`GUARDIANS`), and checks that its admin is the timelock;
3. patches this network's `VALIDATION_REGISTRY` line (commit this), builds `trustline-oracle-ve` for
   it (feature `testnet` on testnet) and **uploads** it (does not deploy);
4. appends an entry to [`deployments.json`](deployments.json), with the timelock.

The deployer only pays: it gets no right on the registry or the timelock. On mainnet the script
refuses to run without a proposer other than the deployer, cancellers, guardians, and a delay of at
least 34560 ledgers; it warns when there is no guardian.

```bash
export STELLAR_ACCOUNT=alice        # funded CLI identity, pays for the deployment
export BACKEND_ORACLES=G…           # the backend's publisher(s)
# On mainnet, required; optional on testnet:
# export TIMELOCK_PROPOSERS=G…       # a multisig account; default on testnet: the deployer
# export TIMELOCK_CANCELLERS=G…,G…   # default: none (proposers can cancel)
# export GUARDIANS=G…,G…
# Optional:
# export STELLAR_NETWORK=testnet
# export TIMELOCK_EXECUTORS=G…       # default: none, anyone executes
# export TIMELOCK_DELAY=34560        # ledgers

./scripts/deploy-core.sh
```

Clients instantiate a VE with the printed `VE_WASM_HASH`:

```bash
export VE_WASM_HASH=<hash from deploy / deployments.json>
export REGISTRY_ID=<C… from deploy / deployments.json>
stellar contract deploy --wasm-hash "$VE_WASM_HASH" ... -- \
  --admin <ADMIN> \
  --auto-validity-secs 1800 \
  --manual-validity-secs 432000 \
  --max-skew-secs 60
```

Commit & push `registry_address.rs` + `deployments.json` after a core deploy you want recorded in git.

Wire a sanctions list (optional):

```bash
# Deploy sanctions-list, then, through the registry's timelock (schedule, then execute after its delay):
stellar contract invoke --id <TIMELOCK> -- schedule --target <REG> --function set_record \
  --args '[{"string":"MY_KEY"},{"address":"<SANCTIONS_ID>"}]' --predecessor 0…0 --salt <SALT> \
  --delay <DELAY> --proposer <PROPOSER>
stellar contract invoke --id <VE> -- set_validation_configuration \
  --trustline_enabled true --sanctions_enabled true --sanctions_key "MY_KEY"
```

## Development Notes

- **Soroban SDK**: 28.x (Stellar `soroban-sdk` crate)
- **Integrator SDK**: `trustline-sdk = "0.3"` from [crates.io](https://crates.io/crates/trustline-sdk) (repo: [stellar-sdk](https://github.com/TrustLine-id/stellar-sdk))
- **Proof storage**: temporary entries + ledger TTL; applicative `valid_until` remains the source of truth for certificate expiry
- **Upgradeability**: instance `upgrade(new_wasm_hash)` with admin auth
- **Sanctions**: optional; disabled by default until configured via registry key

## Related repositories

| Repo | Role |
|------|------|
| [stellar-validation-engine](https://github.com/TrustLine-id/stellar-validation-engine) | This repo — on-chain VE, registry, sanctions |
| [stellar-sdk](https://github.com/TrustLine-id/stellar-sdk) | Integrator crate `trustline-sdk` on crates.io |
| [stellar-demo-app](https://github.com/TrustLine-id/stellar-demo-app) | React demo |

## License

Copyright (C) 2026 [Trustline Digital Asset Ltd.](https://www.trustline.id). Licensed under the [GNU General Public License v2.0 or later](LICENSE) — see also [NOTICE](NOTICE).

## Contact

- [Trustline](https://www.trustline.id)
- Email: contact@trustline.id
- Issues: https://github.com/TrustLine-id/stellar-validation-engine/issues
