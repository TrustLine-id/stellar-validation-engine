//! The timelock as admin of the Trustline registry from its deployment, as `scripts/deploy-testnet.sh`
//! sets it up.
extern crate std;

use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger},
    vec, Address, BytesN, Env, IntoVal, Symbol, Val, Vec,
};
use trustline_registry::{TrustlineRegistry, TrustlineRegistryClient, ADMIN_TRANSFER_DELAY_SECS};

use crate::{TimelockController, TimelockControllerClient};

const LEDGER_SECS: u64 = 5;
/// About 2 days of ledgers.
const DELAY: u32 = 34_560;

struct Setup<'a> {
    e: Env,
    deployer: Address,
    multisig: Address,
    veto: Address,
    registry: TrustlineRegistryClient<'a>,
    timelock: TimelockControllerClient<'a>,
}

/// Proposer multisig, a canceller multisig, no executors (anyone executes), no external admin.
fn deploy_timelock<'a>(e: &Env, multisig: &Address, veto: &Address) -> TimelockControllerClient<'a> {
    let id = e.register(
        TimelockController,
        (
            DELAY,
            vec![e, multisig.clone()],
            Vec::<Address>::new(e),
            vec![e, veto.clone()],
            None::<Address>,
        ),
    );
    TimelockControllerClient::new(e, &id)
}

/// The timelock first, then the registry with the timelock as admin from the start.
fn setup() -> Setup<'static> {
    let e = Env::default();
    e.mock_all_auths();
    // Operations wait days of ledgers: keep entries alive meanwhile.
    e.ledger().with_mut(|l| {
        l.min_persistent_entry_ttl = 1_000_000;
        l.min_temp_entry_ttl = 1_000_000;
        l.max_entry_ttl = 2_000_000;
    });

    let deployer = Address::generate(&e);
    let multisig = Address::generate(&e);
    let veto = Address::generate(&e);
    let timelock = deploy_timelock(&e, &multisig, &veto);

    let oracles = vec![&e, Address::generate(&e), Address::generate(&e)];
    let guardians = vec![&e, Address::generate(&e)];
    let registry_id = e.register(TrustlineRegistry, (timelock.address.clone(), oracles, guardians));
    let registry = TrustlineRegistryClient::new(&e, &registry_id);

    Setup { e, deployer, multisig, veto, registry, timelock }
}

fn zero(e: &Env) -> BytesN<32> {
    BytesN::from_array(e, &[0; 32])
}

fn advance(e: &Env, ledgers: u32) {
    e.ledger().with_mut(|l| {
        l.sequence_number += ledgers;
        l.timestamp += ledgers as u64 * LEDGER_SECS;
    });
}

/// Delay of an acceptance: the admin transfer delay in ledgers, plus a margin.
fn accept_delay() -> u32 {
    let ledgers = ADMIN_TRANSFER_DELAY_SECS.div_ceil(LEDGER_SECS) as u32 + 120;
    ledgers.max(DELAY)
}

#[test]
fn administers_the_registry_from_its_deployment() {
    let s = setup();
    assert!(s.timelock.has_role(&s.veto, &symbol_short!("canceller")).is_some());
    assert!(s.timelock.has_role(&s.veto, &symbol_short!("proposer")).is_none());
    assert_eq!(s.timelock.get_admin(), Some(s.timelock.address.clone()));
    assert_eq!(s.registry.admin(), s.timelock.address);
    assert_eq!(s.registry.pending_admin(), None);
    assert_eq!(s.registry.oracles().len(), 2);
    assert!(!s.registry.is_guardian(&s.deployer));
}

#[test]
fn changes_the_registry_only_after_its_delay_and_lets_a_canceller_veto() {
    let s = setup();
    let e = &s.e;
    let add = Symbol::new(e, "add_oracle");

    // A new oracle waits for the whole delay, then anyone executes it
    let oracle = Address::generate(e);
    let args: Vec<Val> = vec![e, oracle.into_val(e)];
    s.timelock.schedule(&s.registry.address, &add, &args, &zero(e), &zero(e), &DELAY, &s.multisig);
    advance(e, DELAY - 1);
    assert!(s
        .timelock
        .try_execute(&s.registry.address, &add, &args, &zero(e), &zero(e), &None)
        .is_err());
    advance(e, 1);
    s.timelock.execute(&s.registry.address, &add, &args, &zero(e), &zero(e), &None);
    assert!(s.registry.is_oracle(&oracle));

    // A rogue oracle is public for the whole delay, and the canceller vetoes it
    let rogue = Address::generate(e);
    let args: Vec<Val> = vec![e, rogue.into_val(e)];
    let id = s.timelock.schedule(
        &s.registry.address,
        &add,
        &args,
        &zero(e),
        &zero(e),
        &DELAY,
        &s.multisig,
    );
    s.timelock.cancel(&id, &s.veto);
    advance(e, DELAY);
    assert!(s
        .timelock
        .try_execute(&s.registry.address, &add, &args, &zero(e), &zero(e), &None)
        .is_err());
    assert!(!s.registry.is_oracle(&rogue));
}

#[test]
fn hands_the_registry_over_to_another_timelock_in_two_steps() {
    let s = setup();
    let e = &s.e;
    let next = deploy_timelock(e, &s.multisig, &s.veto);

    let begin = Symbol::new(e, "begin_admin_transfer");
    let args: Vec<Val> = vec![e, next.address.into_val(e)];
    s.timelock.schedule(&s.registry.address, &begin, &args, &zero(e), &zero(e), &DELAY, &s.multisig);
    advance(e, DELAY);
    s.timelock.execute(&s.registry.address, &begin, &args, &zero(e), &zero(e), &None);

    let accept = Symbol::new(e, "accept_admin_transfer");
    next.schedule(
        &s.registry.address,
        &accept,
        &Vec::new(e),
        &zero(e),
        &zero(e),
        &accept_delay(),
        &s.multisig,
    );
    advance(e, accept_delay() - 1);
    assert!(next
        .try_execute(&s.registry.address, &accept, &Vec::new(e), &zero(e), &zero(e), &None)
        .is_err());
    advance(e, 1);
    next.execute(&s.registry.address, &accept, &Vec::new(e), &zero(e), &zero(e), &None);
    assert_eq!(s.registry.admin(), next.address);
    assert_eq!(s.registry.pending_admin(), None);
}

#[test]
fn refuses_a_shorter_delay_and_a_proposal_from_the_canceller() {
    let s = setup();
    let e = &s.e;
    let add = Symbol::new(e, "add_oracle");
    let args: Vec<Val> = vec![e, Address::generate(e).into_val(e)];
    assert!(s
        .timelock
        .try_schedule(
            &s.registry.address,
            &add,
            &args,
            &zero(e),
            &zero(e),
            &(DELAY - 1),
            &s.multisig
        )
        .is_err());
    assert!(s
        .timelock
        .try_schedule(&s.registry.address, &add, &args, &zero(e), &zero(e), &DELAY, &s.veto)
        .is_err());
}

#[test]
fn the_deployer_never_has_rights_on_the_registry() {
    let s = setup();

    // Only the deployer signs: the registry wants the timelock
    let e = &s.e;
    e.set_auths(&[]);
    let oracle = Address::generate(e);
    e.mock_auths(&[soroban_sdk::testutils::MockAuth {
        address: &s.deployer,
        invoke: &soroban_sdk::testutils::MockAuthInvoke {
            contract: &s.registry.address,
            fn_name: "add_oracle",
            args: (oracle.clone(),).into_val(e),
            sub_invokes: &[],
        },
    }]);
    assert!(s.registry.try_add_oracle(&oracle).is_err());
}
