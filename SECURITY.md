# Security

This document describes the trust model, key custody, replay protection and known
limitations of the Trustline Validation Engine for Stellar / Soroban.

It is written for integrators evaluating whether to protect a contract with Trustline,
and for reviewers assessing the deployed stack, on mainnet and testnet. It describes the system **as
implemented today**, not as intended. Where the current implementation is weaker than the
target design, that is stated plainly under [Known limitations](#known-limitations).

Scope: the contracts in this repository (`ve-core`, `validation-engine`,
`trustline-oracle-ve`, `trustline-registry`, `registry-timelock`, `sanctions-list`) and their interaction with
the off-chain Trustline backend. The integration crate and example contracts live in
[stellar-sdk](https://github.com/TrustLine-id/stellar-sdk); the reviewer harness lives in
[stellar-demo-app](https://github.com/TrustLine-id/stellar-demo-app).

---

## Design principle

Decisioning is off-chain, enforcement is on-chain.

The Trustline backend evaluates policy and, on approval, publishes a short-lived proof to
the Validation Engine via `add_tx`. The protected contract calls `require_trustline*`,
which recomputes the intent id from the call it is actually about to perform and consumes
the matching proof. A proof is single use: `consume_validation` removes the storage entry
on success.

The engine never decides anything. It records that a decision was made, binds it to one
specific intent, and lets exactly one call spend it.

---

## Roles and privileges

| Role | Held by | Can do | Authorization |
|---|---|---|---|
| **VE admin** | The client's deployer at deployment, then its timelock (recommended: stellar-sdk's `trustlined-timelock`) | `begin_admin_transfer` / `cancel_admin_transfer` (the new admin accepts after the admin transfer delay, 3 days initially), `change_admin_transfer_delay` / `rollback_admin_transfer_delay`, `set_auditor`, `set_validation_configuration`, `update_validation_registry`, `upgrade`, `grant_pauser` / `revoke_pauser`, `unpause` | `admin.require_auth()` |
| **Auditor** | Defaults to the admin at `init` | `approve_or_reject_tx` on Pending proofs | `auditor.require_auth()` |
| **Pauser** | The admin at `init`; others granted by the admin | `pause` (fail-closed emergency stop) | `pauser.require_auth()` **and** `is_pauser(pauser)` |
| **Oracle** | Trustline backend publisher keys, set at the registry's deployment (`oracles()` lists them) | `add_tx` (publish proofs) | `oracle.require_auth()` **and** `registry.is_oracle(oracle)` |
| **Registry admin** | The registry's timelock (`registry-timelock`), from deployment: no single key ever holds it | `add_oracle`, `set_record`, `remove_record`, `grant_guardian` / `revoke_guardian`, `begin_admin_transfer` / `cancel_admin_transfer` (the new admin accepts after the admin transfer delay, 3 days initially), `change_admin_transfer_delay` / `rollback_admin_transfer_delay`. The registry is not upgradeable. | `admin.require_auth()`; `caller.require_auth()` for `cancel_admin_transfer` / `rollback_admin_transfer_delay` |
| **Registry guardian** | Set at deployment; others granted by the admin | `remove_oracle`, `cancel_admin_transfer`, `rollback_admin_transfer_delay` (at once, emergency only) | `guardian.require_auth()` **and** `is_guardian(guardian)` |
| **Registry timelock proposer** | A multisig account | `schedule` any registry operation, or an operation on the timelock itself (its roles, its delay); `cancel` | `proposer.require_auth()` **and** the role |
| **Registry timelock canceller** | Accounts set at deployment (e.g. one per team member), and the proposers | `cancel` a scheduled operation (veto) | `canceller.require_auth()` **and** the role |
| **Registry timelock executor** | Nobody: anyone executes a ready operation | `execute` once the delay has passed | none (the operation must be ready) |
| **Protocol contract** | The integrator's contract | Consume its own proofs via `require_trustline*` | `protocol.require_auth()` |
| **Sanctions list owner** | Deployer key | `set_sanction`, `set_owner` | `owner.require_auth()` |

Two properties are worth stating explicitly because they are load-bearing:

- **`init` sets the auditor to the admin, and the admin as the only pauser.** A production
  deployment that uses the manual approval path must call `set_auditor` to separate the two
  roles. An admin transfer moves neither role: reassign them before handing the engine over to
  its timelock (README, *VE admin*), or the deployer key keeps them. `auditor()` and `pausers()`
  show who holds them.
- **`require_trustline_adv` calls `protocol.require_auth()`.** Only the protected contract
  itself can consume proofs addressed to it. A third party cannot call the engine directly
  to burn another protocol's proofs, even though intent ids are derivable from public data.

---

## Key custody

**Registry.** `scripts/deploy-core.sh` deploys the registry's timelock first, then the
registry with the timelock as admin, its oracles and its guardians: the deployer key only pays
and gets no right. On testnet the proposer may be the deployer (the script's default); on
mainnet the script refuses that, and requires cancellers, guardians and a delay of at least 48
hours. The backend publisher keys are separate accounts.

**Sanctions list.** The reference `sanctions-list` contract is owned by a single key
(`set_owner` moves it).

**VE instances in production.** The admin of each VE instance should be a Trustline-protected
timelock (stellar-sdk's `trustlined-timelock`, built on OpenZeppelin's timelock for Soroban):
proposers need a Trustline proof to schedule an operation, a multisig can cancel it during its
delay, and the pausers and the auditor are kept outside the timelock so that they can act at once. The README
(*VE admin*) describes the setup and how to hand an engine over to the timelock after
onboarding.

**The timelock relies on the engine it administers.** A `trustlined-timelock` checks its
proposers with a Validation Engine, often the one it administers. If that engine cannot validate
proofs (paused, its oracle removed, a proposer locked out), operations that need a proof cannot
be scheduled. Its escape delay (recommended: 7 days) lets proposers schedule any
operation configured on it, or on the timelock itself, without a proof, under the cancellers' veto,
so the engine can always be repaired: configure the functions meant for repairs. `revoke_pauser`
and `unpause` are configured without a proof for the same reason (README, *Incident response*).

**Registry in production.** The registry admin is a standard timelock (OpenZeppelin's timelock
controller) with a multisig as proposer and at least 48 hours of delay. Guardians, outside the
timelock, act at once but can only remove an oracle or stop a pending admin transfer or delay
change. The README (*Registry admin*) gives the setup.

**Registry changes reach every engine.** Every engine of the network reads `is_oracle` from the
registry. A change is public on the registry's timelock for its whole delay before it applies;
clients who do not accept it pause their engine and move it to another registry
(`update_validation_registry`), see README, *Incident response*.

**What a compromised key can do:**

| Compromised | Blast radius |
|---|---|
| Oracle / publisher | Publish arbitrary proofs, so any intent passes policy. Cannot alter engine configuration. Cannot forge a proof for an intent it does not construct correctly. |
| VE admin | Disable enforcement entirely via `set_validation_configuration(trustline_enabled = false)`, point the engine at another registry, replace the auditor, upgrade the WASM. This is the highest-value key, hence the recommended Trustline-protected timelock with a multisig as canceller (README, *VE admin*): its actions then need a Trustline proof to be scheduled and are public for the timelock delay before they apply. |
| Registry admin | Authorize an arbitrary oracle, which is equivalent to publisher compromise, and take over records. The admin is the registry's timelock: each of these needs the proposer multisig and is public for at least 48 hours, during which a canceller can veto it. |
| Registry timelock proposer (multisig) | Schedule any registry change, or a change of the timelock itself. Nothing applies before the delay, and any canceller can veto it. |
| Registry timelock canceller | Cancel scheduled operations, including the revocation of its own role: it can freeze the registry's administration, never make a change (limitation 10). |
| VE timelock proposer | Schedule changes of the engine. Each needs a Trustline proof, unless it waits for the escape delay (7 days recommended) or is configured without one (`unpause`, `revoke_pauser`, `accept_admin_transfer`, `cancel_admin_transfer`); all are public for their delay and the cancellers can veto them. |
| Registry guardian | Remove oracles: every VE of the network then refuses new proofs until the admin adds an oracle back. Cancel admin transfers and changes of the admin transfer delay, delaying a legitimate one. Denial of service only; it cannot let anything through. The admin revokes it with `revoke_guardian`. |
| Auditor | Approve or reject Pending proofs. No effect on the auto-approved path. |
| Pauser | Stop the engine until the admin resumes it: every protected call fails, and it can pause again after every `unpause`. Denial of service only; it cannot let anything through. The admin revokes it with `revoke_pauser`, before resuming (README, *Incident response*). |

---

## Replay protection

Replay protection rests on the intent id and on single-use consumption.

```
intent_id = sha256( XDR( network_id, mode, sender, protocol, value, data ) )
```

`data` is the canonical encoding of the call being made (function name and arguments), so a
proof is bound to one caller, one protected contract, one value and one exact call.

What this gives you:

- **Cross-network replay is prevented.** `network_id` is in the preimage, so a testnet proof
  cannot be replayed on mainnet.
- **Cross-contract replay is prevented.** `protocol` is in the preimage.
- **Cross-caller replay is prevented.** `sender` is in the preimage, and consumption
  additionally requires the protocol contract's own authorization.
- **Argument substitution is prevented.** Changing any argument changes `data` and therefore
  the id. The `wrong_intent_cannot_consume_proof` test asserts three separate near-misses
  cannot spend a proof.
- **Double spend is prevented.** `consume_validation` removes the entry on success, so a
  proof is spendable exactly once.
- **Stale proofs expire.** `valid_until = timestamp + auto_validity_secs`; past that the
  state reads `Expired` and consumption fails with `NotApproved`.
- **Clock skew is bounded.** `add_tx` rejects a timestamp more than `max_skew_secs` in the
  future (`ValidationTooEarly`) or already past its validity window
  (`ValidationExpired`).

Integrators must compute `data` with the same canonical encoding the backend uses:
`utf8(action_name) || args_xdr` (see `trustline_sdk::encode_intent` / `require_trustline*!`).
The backend rebuilds those bytes from structured `functionPrototype` + positional args;
protected contracts no longer export `*_intent_data` simulation helpers.

---

## Known limitations

None is exploitable by an unprivileged third party; all of them require a
compromised or misbehaving privileged key, or affect only the manual approval path.

1. **`add_tx` replay guard is timestamp-scoped.** The guard rejects a re-add only when
   `existing.created_at == timestamp`. An oracle can therefore re-add the same intent id
   with a different timestamp and overwrite the stored proof, including overwriting a
   `Pending` proof with an `Approved` one and bypassing the auditor. This requires oracle
   rights and is the intended behaviour.

2. **Disabling the oracle is fail open, not fail closed.**
   `set_validation_configuration(trustline_enabled = false)` makes `consume_validation`
   return success with no proof read and `check_*` report `Approved` for everything. It is
   not an incident lever: use `pause`, which fails closed and is held by dedicated pausers
   that act without the admin (see the README, *Emergency stop*).

3. **Oracle revocation is not retroactive.** `remove_oracle(guardian, oracle)` stops new
   publications, but proofs already published by that oracle remain valid and spendable
   until they expire. Effective revocation latency is therefore up to `auto_validity_secs`.

4. **Pending proofs use the auto validity budget for storage TTL.** A proof awaiting the
   auditor is stored with `valid_until = 0` and its ledger TTL extended by
   `auto_validity_secs`, not `manual_validity_secs`. On a deployment configured with a short
   auto validity, the entry can be archived well before the intended manual window elapses,
   and a Pending proof that expires reads as `Unknown` rather than `Expired`. The manual
   approval path is currently work-in-progress and is not yet supported by all Trustline
   components.

5. **`policy_hash` is not persisted.** It is emitted in the `TxAdded` event and is not stored
   in `TxMetadata`, so an auditor approving later has no on-chain getter for the policy that
   was evaluated. Reconciliation is possible from event history (`TxPending` / `TxAdded` via
   `final_id`).

6. **The intent preimage does not bind a nonce or an expiry.** Two identical intents from the
   same sender for the same call collapse to one id, so they cannot be distinguished or held
   concurrently. Expiry is a deployment-wide constant applied at registration rather than a
   per-intent value inside the hash.

7. **`encode_call_data` is not injective.** The function name is appended without a length
   prefix, so `("pay", b"_nativeX")` and `("pay_native", b"X")` produce identical bytes. No
   shipped contract is affected, since `pay_native` and `pay_tokens` do not prefix-collide
   and the firewall always uses the literal `forward`. Integrators whose protected methods
   have names where one is a prefix of another should be aware. Length-prefixing changes every
   intent id, on-chain and in the backend at once: it is tracked as a breaking change and not
   in `trustline-sdk` 0.3.0.

8. **Storage rent is not actively managed.** Registry records and firewall operator entries are
   bumped on write but not on read, so an entry that is never rewritten can be archived after
   its TTL. A production deployment needs a TTL extension job. See
   [Storage and rent](#storage-and-rent).

9. **`renounce_role` on a timelock is immediate.** OpenZeppelin's access control lets any role
   holder give up its role at once, with only its own signature. If the last proposer of a
   timelock renounces, nothing can be scheduled on it anymore: the registry then keeps its
   oracles and guardians but can no longer change (guardians still act), and an engine stays
   on its configuration. Keep the proposer a multisig, never call `renounce_role` on it, and
   watch the timelocks' role events.

10. **A canceller can veto its own removal.** The registry's timelock administers itself, so
   that no admin can bypass its delay and its veto: revoking a canceller is an operation of the
   timelock, which that canceller can cancel. A canceller whose key is stolen can thus freeze the
   registry's administration. This is a deadlock, not a security risk: cancelling makes no
   change, and the registry keeps working. The same holds for a VE timelock that administers
   itself. Recovery and mitigations: README, *Registry admin*.

---

## Storage and rent

Soroban storage is rented, not bought. Every entry carries a TTL that must be paid to
extend.

- **Proofs** live in temporary storage, are extended at publication and self-evict. This is
  correct and needs no maintenance.
- **Instance state** (admin, registry, auditor, configuration; the registry's oracles and
  guardians) is bumped on most write paths.
- **Registry records** are bumped when written.
- **Timelocks** keep each scheduled operation in persistent storage: it must stay alive for the
  whole delay, and their instances like any other.

Any long-lived deployment needs a scheduled job that extends the TTL of registry state,
scheduled operations and contract instances. This is not implemented in this repository.

This applies to test deployments as well as production ones. A contract instance whose TTL
lapses is archived and its entrypoints stop resolving until the entry is restored, so a
demonstration stack left unattended will stop working. Extend the instances with
`stellar contract extend` and confirm the remaining ledger budget with
`stellar contract info ttl`. In production the registry is managed by Trustline, which
takes care of this.

---

## Sanctions screening

Sanctions screening is **disabled by default** (`init` sets `SanctionsOracleEnabled` to
`false`) and the Trustline oracle is **enabled by default**. That polarity is deliberate:
the absence of configuration must not silently disable enforcement.

When enabled, the sanctions list address is resolved once through the registry at
configuration time and snapshotted. Re-pointing the registry record does not move the
engine to a new list until `set_validation_configuration` is called again.

There is currently no third party publishing a sanctions feed on Stellar. The interface is
implemented and tested against the reference `sanctions-list` contract, but it has not been
exercised against a production feed.

---

## Reporting a vulnerability

Report security issues privately to **security@trustline.id**. Please do not open a public
GitHub issue for a suspected vulnerability.

Include where possible: affected contract and version, the deployed contract id if relevant,
a description of the impact, and reproduction steps or a proof of concept. We aim to
acknowledge within three business days.

The contracts in this repository are deployed on mainnet (see [deployments.json](deployments.json))
and operated under the governance described above. They have **not** undergone an external
security audit yet. Until they have, weigh this before protecting significant value with them:
cap the value at risk, and keep your own pause and timelock on the protected contract.

---

## Related documents

| Document | Scope |
|---|---|
| [README.md](README.md) | Architecture, contract interface, error codes |
| [stellar-sdk](https://github.com/TrustLine-id/stellar-sdk) | Integration crate and example contracts |
| [BACKEND_PREVALIDATION_API.md](https://github.com/TrustLine-id/stellar-demo-app/blob/master/BACKEND_PREVALIDATION_API.md) | Backend pre-validation API and canonical `data` rules |
