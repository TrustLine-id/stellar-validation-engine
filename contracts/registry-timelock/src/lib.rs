//! Timelock of the Trustline registry.
//!
//! OpenZeppelin's timelock controller for Soroban (`examples/timelock-controller` of
//! [stellar-contracts](https://github.com/OpenZeppelin/stellar-contracts) v0.8.0, MIT License,
//! see `LICENSE`), with one addition: extra cancellers in the constructor, so that a second
//! multisig can veto operations from the start.
#![no_std]

mod contract;
#[cfg(test)]
mod test;
#[cfg(test)]
mod test_registry;

pub use contract::*;
