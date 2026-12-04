//! SQLite schema and helpers.
//!
//! Everything is read over JSON-RPC now. The node stopped writing `pos.chain`
//! at v16, so BFT history comes from the fat pointers in PoW headers (`cert`,
//! `cert_signer`), written by the same pass that ingests PoW blocks and staking
//! actions. Bonds and roster snapshots are derived or fetched on demand.

use anyhow::Result;
use rusqlite::Connection;
use zcash_primitives::transaction::STAKING_PERIOD;

pub const SCHEMA_VERSION: i64 = 4;

pub fn open(path: &str) -> Result<Connection> {
    let conn = Connection::open(path)?;
    // WAL keeps read queries working while a long backfill is writing.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    init(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

fn init(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- ---------------------------------------------------------------- PoW / mining
-- `hash` is the RAW block hash. RPCs display block hashes byte-reversed;
-- reverse before comparing against anything copied out of a node response.
CREATE TABLE IF NOT EXISTS pow_block (
    height        INTEGER PRIMARY KEY,
    hash          BLOB    NOT NULL UNIQUE,
    time          INTEGER NOT NULL,
    bits          INTEGER,
    difficulty    REAL,
    size          INTEGER,
    tx_count      INTEGER NOT NULL,
    miner_address TEXT,
    subsidy_zats  INTEGER,
    -- The fat pointer this header carries: which finalized BFT block it names.
    fp_bft_height INTEGER,
    fp_round      INTEGER,
    fp_signers    INTEGER
);
CREATE INDEX IF NOT EXISTS idx_pow_block_miner ON pow_block(miner_address, height);
CREATE INDEX IF NOT EXISTS idx_pow_block_time  ON pow_block(time);

-- ---------------------------------------------------------------- BFT certificates
-- One row per finalized BFT block that some PoW header points at.
CREATE TABLE IF NOT EXISTS cert (
    bft_height       INTEGER PRIMARY KEY,
    bft_hash         BLOB    NOT NULL,
    round            INTEGER NOT NULL,
    -- The first PoW block whose header carried this certificate, and its time.
    first_pow_height INTEGER NOT NULL,
    first_time       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cert_time ON cert(first_time);

-- Who signed each certificate: the union over every header that carried it.
-- `reversed` marks a key that was written byte-reversed in the header and has
-- been put back in roster order (some miners did this, PoW 36,308-59,200).
CREATE TABLE IF NOT EXISTS cert_signer (
    bft_height INTEGER NOT NULL,
    pub_key    BLOB    NOT NULL,
    reversed   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (bft_height, pub_key)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_cert_signer_pk ON cert_signer(pub_key, bft_height);

-- ---------------------------------------------------------------- Staking
-- Decoded from VCrosslink transaction bodies. Not available from any RPC.
--   bond_key          -- `unique_pubkey` on every variant
--   target_finalizer  -- Create/Convert's target (`target_finalizer`/`this_finalizer`)
--   from_finalizer    -- Retarget only: the finalizer the bond leaves
--   to_finalizer      -- Retarget only: the finalizer the bond moves to
--   spends            -- v18 spending actions (tags 6-8): the bond version acted on
--   funder_address    -- Create only: address of the first transparent input
CREATE TABLE IF NOT EXISTS staking_action (
    txid             BLOB    NOT NULL,
    height           INTEGER NOT NULL,
    tx_index         INTEGER NOT NULL,
    kind             INTEGER NOT NULL,
    kind_name        TEXT    NOT NULL,
    amount_zats      INTEGER NOT NULL,  -- 0 for kinds that carry none (BeginDelegationUnbonding)
    bond_key         BLOB    NOT NULL,
    target_finalizer BLOB,
    from_finalizer   BLOB,
    to_finalizer     BLOB,
    -- Staking actions are only consensus-valid inside the staking day window;
    -- recorded so a violation shows up as data rather than being normalised away.
    staking_period   INTEGER NOT NULL,
    period_offset    INTEGER NOT NULL,
    spends           BLOB,
    funder_address   TEXT,
    PRIMARY KEY (txid, tx_index)
);
CREATE INDEX IF NOT EXISTS idx_staking_height ON staking_action(height);
CREATE INDEX IF NOT EXISTS idx_staking_bond   ON staking_action(bond_key, height);
CREATE INDEX IF NOT EXISTS idx_staking_target ON staking_action(target_finalizer, height);
CREATE INDEX IF NOT EXISTS idx_staking_to     ON staking_action(to_finalizer, height);
CREATE INDEX IF NOT EXISTS idx_staking_kind   ON staking_action(kind, height);

-- ---------------------------------------------------------------- Bonds
-- Rebuilt from staking_action by `bonds`; the rpc_* columns come from
-- getbondinfo, which is the only source of a bond's value after rewards.
CREATE TABLE IF NOT EXISTS bond (
    bond_key           BLOB PRIMARY KEY,
    created_height     INTEGER NOT NULL,
    created_txid       BLOB    NOT NULL,
    origin             TEXT    NOT NULL,  -- 'create' or 'convert'
    principal_zats     INTEGER NOT NULL,
    funder_address     TEXT,
    target_finalizer   BLOB    NOT NULL,  -- current target, after retargets
    retargets          INTEGER NOT NULL,
    state              TEXT    NOT NULL,  -- active | unbonding | withdrawn, from actions
    last_action_height INTEGER NOT NULL,
    withdrawn_zats     INTEGER,
    rpc_amount_zats    INTEGER,
    rpc_status         INTEGER,           -- 0 active, 1 unbonding, 2 withdrawn, 3 burned
    rpc_last_action    INTEGER,
    rpc_checked_height INTEGER
);
CREATE INDEX IF NOT EXISTS idx_bond_target ON bond(target_finalizer);

-- ---------------------------------------------------------------- Roster
-- Snapshots of the roster RPC, with each finalizer's reward bank.
CREATE TABLE IF NOT EXISTS roster_snapshot (
    pow_height        INTEGER NOT NULL,
    time              INTEGER NOT NULL,
    pub_key           BLOB    NOT NULL,
    voting_power      INTEGER NOT NULL,
    finalizer_address TEXT,
    reward_bank_zats  INTEGER,
    PRIMARY KEY (pow_height, pub_key)
) WITHOUT ROWID;
"#,
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', ?1)",
        [SCHEMA_VERSION.to_string()],
    )?;
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = st.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
    Ok(names.iter().any(|n| n == column))
}

fn table_rows(conn: &Connection, table: &str) -> Result<Option<i64>> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1", [table], |r| r.get(0))?;
    if exists == 0 {
        return Ok(None);
    }
    Ok(Some(conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?))
}

/// Bring a schema 2/3 database up to 4 in place.
fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = meta_get(conn, "schema_version")?.and_then(|s| s.parse().ok()).unwrap_or(0);
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    for (table, column, ty) in [
        ("pow_block", "fp_bft_height", "INTEGER"),
        ("pow_block", "fp_round", "INTEGER"),
        ("pow_block", "fp_signers", "INTEGER"),
        ("staking_action", "spends", "BLOB"),
        ("staking_action", "funder_address", "TEXT"),
    ] {
        if !has_column(conn, table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"))?;
        }
    }
    // Schema 3 recorded the Nightly calendar (period 150, window 70). Store the
    // calendar this build was compiled for.
    conn.execute(
        "UPDATE staking_action SET staking_period = ?1, period_offset = height % ?1",
        [STAKING_PERIOD as i64],
    )?;
    // The pos.chain tables can no longer be refreshed. Drop them when empty;
    // keep any data under a legacy name rather than destroy it.
    for table in ["bft_signature", "roster_entry", "bft_block"] {
        match table_rows(conn, table)? {
            Some(0) => conn.execute_batch(&format!("DROP TABLE {table}"))?,
            Some(_) => conn.execute_batch(&format!("ALTER TABLE {table} RENAME TO legacy_pos_{table}"))?,
            None => {}
        }
    }
    meta_set(conn, "schema_version", &SCHEMA_VERSION.to_string())?;
    Ok(())
}

pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    let mut st = conn.prepare("SELECT value FROM meta WHERE key = ?1")?;
    let mut rows = st.query([key])?;
    Ok(match rows.next()? {
        Some(r) => Some(r.get(0)?),
        None => None,
    })
}

pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}
