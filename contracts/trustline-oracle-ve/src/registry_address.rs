//! The Trustline registry each TrustlineOracleVE build is bound to, one per network.
//! The default build is mainnet's; `--features testnet` (or `futurenet`) builds that network's engine.
//! `scripts/deploy-testnet.sh` rewrites the line of the network it deploys: commit this file with it.

#[cfg(not(any(feature = "testnet", feature = "futurenet")))]
pub const VALIDATION_REGISTRY: &str = "CCZBIQVKXPKM6RJMF27L374UGTQQ7VZQD2C5723ZUZQQCFXZAU5ASPSN";
#[cfg(feature = "testnet")]
pub const VALIDATION_REGISTRY: &str = "CCLUORGIQ4DCETWLRJ6QRBU6QEY6BEDHODHFN2IMYR4RPEYMOODQX5SW";
