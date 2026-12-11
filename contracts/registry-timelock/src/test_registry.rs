//! The timelock as admin of the Trustline registry, as `scripts/deploy-testnet.sh` sets it up.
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

    let registry_id = e.register(TrustlineRegistry, (deployer.clone(),));
    let registry = TrustlineRegistryClient::new(&e, &registry_id);
    registry.add_oracle(&Address::generate(&e));

    // Proposer multisig, a canceller multisig, no executors (anyone executes), no external admin
    let timelock_id = e.register(
        TimelockController,
        (
            DELAY,
            vec![&e, multisig.clone()],
            Vec::<Address>::new(&e),
            vec![&e, veto.clone()],
            None::<Address>,
        ),
    );
    let timelock = TimelockControllerClient::new(&e, &timelock_id);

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

/// Delay of the acceptance: the admin transfer delay in ledgers, plus a margin.
fn accept_delay() -> u32 {
    let ledgers = ADMIN_TRANSFER_DELAY_SECS.div_ceil(LEDGER_SECS) as u32 + 120;
    ledgers.max(DELAY)
}

fn hand_over(s: &Setup) {
    let e = &s.e;
    let accept = Symbol::new(e, "accept_admin_transfer");
    s.registry.begin_admin_transfer(&s.timelock.address);
    s.timelock.schedule(
        &s.registry.address,
        &accept,
        &Vec::new(e),
        &zero(e),
        &zero(e),
        &accept_delay(),
        &s.multisig,
    );

    // Not before the delay
    advance(e, accept_delay() - 1);
    assert!(s
        .timelock
        .try_execute(&s.registry.address, &accept, &Vec::new(e), &zero(e), &zero(e), &None)
        .is_err());

    // Then anyone executes it
    advance(e, 1);
    s.timelock.execute(&s.registry.address, &accept, &Vec::new(e), &zero(e), &zero(e), &None);
    assert_eq!(s.registry.admin(), s.timelock.address);
    assert_eq!(s.registry.pending_admin(), None);
}

#[test]
fn takes_over_the_registry_after_the_admin_transfer_delay() {
    let s = setup();
    assert!(s.timelock.has_role(&s.veto, &symbol_short!("canceller")).is_some());
    assert!(s.timelock.has_role(&s.veto, &symbol_short!("proposer")).is_none());
    assert_eq!(s.timelock.get_admin(), Some(s.timelock.address.clone()));

    hand_over(&s);
}

#[test]
fn changes_the_registry_only_after_its_delay_and_lets_a_canceller_veto() {
    let s = setup();
    let e = &s.e;
    hand_over(&s);

    // The deployer gives up its guardian right, through the timelock
    let revoke = Symbol::new(e, "revoke_guardian");
    let args: Vec<Val> = vec![e, s.deployer.into_val(e)];
    s.timelock.schedule(
        &s.registry.address,
        &revoke,
        &args,
        &zero(e),
        &zero(e),
        &DELAY,
        &s.multisig,
    );
    advance(e, DELAY);
    s.timelock.execute(&s.registry.address, &revoke, &args, &zero(e), &zero(e), &None);
    assert!(!s.registry.is_guardian(&s.deployer));

    // A new oracle is public for the whole delay, and the canceller vetoes it
    let rogue = Address::generate(e);
    let add = Symbol::new(e, "add_oracle");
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
fn leaves_the_deployer_without_rights_on_the_registry_once_handed_over() {
    let s = setup();
    hand_over(&s);

    // Only the deployer signs now: the registry wants the timelock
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
