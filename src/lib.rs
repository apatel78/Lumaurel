//! Personal finance app: SimpleFIN/Plaid sync, CSV import, categories,
//! budgets, income and investments, behind a single owner's passkeys.

// sqlx rows are read as plain tuples next to the query that defines them; naming
// each tuple type would move the column list away from the SQL it mirrors.
#![allow(clippy::type_complexity)]

pub mod auth;
pub mod backup;
pub mod categorize;
pub mod config;
pub mod contributions;
pub mod apy;
pub mod demo;
pub mod export;
pub mod fake_simplefin;
pub mod imports;
pub mod income;
pub mod investments;
pub mod lambda;
pub mod ledger;
pub mod models;
pub mod money;
pub mod providers;
pub mod published;
pub mod recurring;
pub mod rewards;
pub mod spending;
pub mod state;
pub mod sync;
pub mod trips;
pub mod ui;
pub mod util;
pub mod web;
