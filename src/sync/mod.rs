//! Fetching from SimpleFIN and Plaid and writing what arrives.
pub mod connections;
pub mod daily;
pub mod dedupe;
pub mod holdings_ingest;
pub mod policy;
pub mod reissued;
pub mod runner;
pub mod txn_ingest;
