//! One file with everything in it (accounts, transactions with your edits, trips, rules, budgets, holdings, settings), and
//! putting it back.
//!
//! Left out: how you sign in, and the keys to your banks. A restored account keeps its bank link when that link is still
//! here; otherwise connect the bank again and it carries on in the same account.
//!
//! The file is gzipped text: a line of JSON about the backup, then for each table a line with its name and a line with its
//! rows as Postgres writes them (never read as numbers here, so nothing is rounded).

use std::collections::HashMap;
use std::io::{Read, Write};

use chrono::{DateTime, Utc};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection};

/// Sign-in, bank keys and the app's own bookkeeping never leave.
const LEFT_OUT: [&str; 11] = [
    "_sqlx_migrations", "agent_tokens", "auth_attempts", "connections", "enroll_links", "owner_sessions", "passkeys", "provider_requests", "recovery_codes", "sync_runs", "webauthn_challenges",
];
/// Settings that belong to this copy of the app rather than to your data.
const OWN_SETTINGS: &str = "(key IN ('setup_tokens_used', 'webauthn_user_uuid', 'demo_requires_passkey', 'plaid_keys', 'card_catalog', 'limits_catalog') OR key LIKE 'bulk_undo%' OR key LIKE 'ignore_undo%' OR key LIKE 'backfill:%' OR key LIKE 'sync_claim:%')";
/// The largest file taken, and what it may unpack to.
pub const MAX_BYTES: usize = 20 * 1024 * 1024;
/// A restore reads the whole file into memory at once, so this also caps how much RAM one can use.
const MAX_UNPACKED: u64 = 64 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("{0}")]
    Refused(&'static str),
    #[error("{0}")]
    Db(#[from] sqlx::Error),
}

#[derive(Serialize, Deserialize)]
struct Head {
    lumaurel_backup: u32,
    /// The newest migration the data had been through.
    schema: i64,
    made_at: DateTime<Utc>,
}

#[derive(Debug)]
pub struct Restored {
    pub made_at: DateTime<Utc>,
    pub accounts: i64,
    pub transactions: i64,
}

/// The tables a backup holds, each after the ones it refers to.
async fn tables(db: &mut PgConnection) -> sqlx::Result<Vec<String>> {
    let all: Vec<String> = sqlx::query_scalar("SELECT relname::text FROM pg_class WHERE relkind = 'r' AND relnamespace = 'public'::regnamespace ORDER BY 1").fetch_all(&mut *db).await?;
    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT a.relname::text, b.relname::text FROM pg_constraint c JOIN pg_class a ON a.oid = c.conrelid JOIN pg_class b ON b.oid = c.confrelid
         WHERE c.contype = 'f' AND c.connamespace = 'public'::regnamespace AND a.oid <> b.oid",
    )
    .fetch_all(db)
    .await?;
    let mut left: Vec<String> = all.into_iter().filter(|t| !LEFT_OUT.contains(&t.as_str())).collect();
    let mut out: Vec<String> = vec![];
    while !left.is_empty() {
        let ready = |t: &String| !links.iter().any(|(from, to)| from == t && left.contains(to));
        let at = left.iter().position(ready).unwrap_or(0);
        out.push(left.remove(at));
    }
    Ok(out)
}

async fn schema(db: &mut PgConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT coalesce(max(version), 0) FROM _sqlx_migrations").fetch_one(db).await
}

/// Everything, as of one moment.
pub async fn make(db: &mut PgConnection, now: DateTime<Utc>) -> anyhow::Result<Vec<u8>> {
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY").execute(&mut *tx).await?;
    let mut gz = GzEncoder::new(vec![], Compression::default());
    let head = Head { lumaurel_backup: 1, schema: schema(&mut tx).await?, made_at: now };
    writeln!(gz, "{}", serde_json::to_string(&head)?)?;
    for t in tables(&mut tx).await? {
        let only = if t == "app_settings" { format!("WHERE NOT {OWN_SETTINGS}") } else { String::new() };
        let rows: String = sqlx::query_scalar(&format!(r#"SELECT coalesce(jsonb_agg(to_jsonb(x)), '[]')::text FROM "{t}" x {only}"#)).fetch_one(&mut *tx).await?;
        writeln!(gz, "{t}\n{rows}")?;
    }
    Ok(gz.finish()?)
}

fn unpack(bytes: &[u8]) -> Result<String, BackupError> {
    const NOT_ONE: BackupError = BackupError::Refused("That isn't a Lumaurel backup file");
    let mut text = String::new();
    GzDecoder::new(bytes).take(MAX_UNPACKED + 1).read_to_string(&mut text).map_err(|_| NOT_ONE)?;
    if text.len() as u64 > MAX_UNPACKED {
        return Err(BackupError::Refused("That file is too large"));
    }
    Ok(text)
}

/// Replaces everything here with what the file holds, or changes nothing at all.
pub async fn restore(db: &mut PgConnection, bytes: &[u8]) -> Result<Restored, BackupError> {
    let text = unpack(bytes)?;
    let mut lines = text.lines();
    let head: Head = lines.next().and_then(|l| serde_json::from_str(l).ok()).ok_or(BackupError::Refused("That isn't a Lumaurel backup file"))?;
    let mut rows: HashMap<&str, &str> = HashMap::new();
    while let (Some(t), Some(r)) = (lines.next(), lines.next()) {
        rows.insert(t, r);
    }
    let mut tx = db.begin().await?;
    if head.lumaurel_backup != 1 || head.schema > schema(&mut tx).await? {
        return Err(BackupError::Refused("That backup is from a newer version of Lumaurel. Update this copy first"));
    }
    let tables = tables(&mut tx).await?;
    // `make` writes every table, so one that's missing means the end of the file is.
    if !text.ends_with('\n') || ["accounts", "categories", "transactions", "transaction_splits"].iter().any(|t| !rows.contains_key(t)) {
        return Err(BackupError::Refused("That backup file is incomplete"));
    }
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(crate::sync::runner::WRITE_LOCK).execute(&mut *tx).await?;
    let syncing: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM app_settings WHERE key LIKE 'sync_claim:%' AND updated_at > now() - interval '10 minutes')").fetch_one(&mut *tx).await?;
    if syncing {
        return Err(BackupError::Refused("A sync is running. Try again when it's done"));
    }
    let list = tables.iter().filter(|t| *t != "app_settings").map(|t| format!(r#""{t}""#)).collect::<Vec<_>>().join(", ");
    sqlx::query(&format!("TRUNCATE {list}")).execute(&mut *tx).await?;
    sqlx::query(&format!("DELETE FROM app_settings WHERE NOT {OWN_SETTINGS}")).execute(&mut *tx).await?;
    for t in &tables {
        let Some(&json) = rows.get(t.as_str()) else { continue };
        // Only the columns the file has: one added since gets its default.
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND is_generated = 'NEVER'
               AND column_name IN (SELECT jsonb_object_keys($2::jsonb->0)) ORDER BY ordinal_position",
        )
        .bind(t)
        .bind(json)
        .fetch_all(&mut *tx)
        .await?;
        if columns.is_empty() {
            continue;
        }
        let into = columns.iter().map(|c| format!(r#""{c}""#)).collect::<Vec<_>>().join(", ");
        let from = columns
            .iter()
            .map(|c| if t == "accounts" && c == "connection_id" { "(SELECT c.id FROM connections c WHERE c.id = x.connection_id)".to_string() } else { format!(r#"x."{c}""#) })
            .collect::<Vec<_>>()
            .join(", ");
        let only = if t == "app_settings" { format!("WHERE NOT {OWN_SETTINGS}") } else { String::new() };
        sqlx::query(&format!(r#"INSERT INTO "{t}" ({into}) SELECT {from} FROM jsonb_populate_recordset(NULL::"{t}", $1::jsonb) x {only}"#)).bind(json).execute(&mut *tx).await?;
    }
    // A backup from before first_seen_at: they were first seen when they were added, not now.
    sqlx::query("UPDATE transactions t SET first_seen_at = t.created_at WHERE NOT coalesce($1::jsonb->0 ? 'first_seen_at', true)").bind(rows["transactions"]).execute(&mut *tx).await?;
    // New rows are numbered after the restored ones.
    let numbered: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns WHERE table_schema = 'public' AND pg_get_serial_sequence(quote_ident(table_name), column_name) IS NOT NULL",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (t, c) in numbered.iter().filter(|(t, _)| tables.contains(t)) {
        sqlx::query(&format!(r#"SELECT setval(pg_get_serial_sequence('"{t}"', '{c}'), greatest((SELECT max("{c}") FROM "{t}"), 1))"#)).execute(&mut *tx).await?;
    }
    let (accounts, transactions): (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM accounts WHERE duplicate_of IS NULL), (SELECT count(*) FROM transactions t JOIN accounts a ON a.id = t.account_id WHERE a.duplicate_of IS NULL)")
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(Restored { made_at: head.made_at, accounts, transactions })
}
