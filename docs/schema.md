# Database schema

SQLite, WAL journaling. `schema_version` 4, recorded in `meta`. Every 32-byte
value is stored **raw**; see [byte-order.md](byte-order.md) for what to reverse
before comparing with node output.

```
getblock + raw header ──> pow_block ── fp_bft_height ──> cert ──> cert_signer   (who signed)
                     └──> staking_action ──(rebuild)──> bond <── getbondinfo     (value, status)
get_tfl_roster_* + getfinalizerrewardbalance ──> roster_snapshot
```

A database at schema 3 is migrated in place on first open: new columns are
added, stored staking offsets are recomputed with the featurenet calendar, and
the `pos.chain` tables are dropped if empty or renamed `legacy_pos_*` if not.

## `pow_block`

| Column | Type | Description |
|---|---|---|
| `height` | INTEGER PK | PoW height. |
| `hash` | BLOB | Raw block hash (reverse for display). |
| `time` | INTEGER | Header time, unix seconds. Miner-supplied; not strictly monotonic. Block 0 carries an upstream placeholder (2016). |
| `bits` | INTEGER | Compact difficulty target. |
| `difficulty` | REAL | As reported by `getblock`. |
| `size` | INTEGER | Bytes. |
| `tx_count` | INTEGER | Including the coinbase. |
| `miner_address` | TEXT | First coinbase output's address (the miner; later outputs are funding streams). |
| `subsidy_zats` | INTEGER | That output's value. |
| `fp_bft_height` | INTEGER | BFT height of the finalized block this header's fat pointer names. |
| `fp_round` | INTEGER | Its decision round. |
| `fp_signers` | INTEGER | Signatures in this header's copy of the certificate. |

## `cert`

One row per finalized BFT block that some header points at. BFT blocks decided
between two PoW blocks are skipped by the next header and do not appear.

| Column | Type | Description |
|---|---|---|
| `bft_height` | INTEGER PK | BFT height. |
| `bft_hash` | BLOB | Raw BFT block hash. |
| `round` | INTEGER | Round it was decided in. |
| `first_pow_height` | INTEGER | First PoW header that carried it. |
| `first_time` | INTEGER | That header's time; the closest thing to a decision time. |

## `cert_signer`

| Column | Type | Description |
|---|---|---|
| `bft_height` | INTEGER | Joins `cert`. |
| `pub_key` | BLOB | Finalizer key, raw (roster order). |
| `reversed` | INTEGER | 1 if the header wrote this key byte-reversed and it was put back in roster order (PoW 36,308–59,200). |

The union over every header carrying the certificate. `PRIMARY KEY (bft_height,
pub_key)`, plus `idx_cert_signer_pk (pub_key, bft_height)`.

## `staking_action`

| Column | Type | Description |
|---|---|---|
| `txid`, `tx_index` | BLOB, INTEGER | Primary key. Txid raw (reverse for `getrawtransaction`). |
| `height` | INTEGER | PoW height. |
| `kind`, `kind_name` | INTEGER, TEXT | `StakingActionKind`. Spending actions (v18 tags 6–8) are stored under their base kind with `spends` set. |
| `amount_zats` | INTEGER | 0 for kinds that carry none. |
| `bond_key` | BLOB | `unique_pubkey`. |
| `target_finalizer` | BLOB | Create/Convert target. |
| `from_finalizer`, `to_finalizer` | BLOB | Retarget only. |
| `staking_period`, `period_offset` | INTEGER | 10,368 and `height % 10368`. Non-exempt actions are valid only at offsets below 3,456. |
| `spends` | BLOB | v18 spending actions: the bond version acted on. |
| `funder_address` | TEXT | Create only: the address of the output spent by the first transparent input. |

## `bond`

Rebuilt from `staking_action` by `crosslink-indexer bonds`. The `rpc_*`
columns are kept across rebuilds while a bond's last action is unchanged.

| Column | Type | Description |
|---|---|---|
| `bond_key` | BLOB PK | Raw, as `getbondinfo` takes it. |
| `created_height`, `created_txid` | INTEGER, BLOB | |
| `origin` | TEXT | `create` or `convert` (from a finalizer's reward bank). |
| `principal_zats` | INTEGER | Amount at creation. |
| `funder_address` | TEXT | `reward bank` for conversions. |
| `target_finalizer` | BLOB | Current target, after retargets. |
| `retargets` | INTEGER | |
| `state` | TEXT | `active`, `unbonding` or `withdrawn`, from actions alone. |
| `last_action_height` | INTEGER | |
| `withdrawn_zats` | INTEGER | Amount of the withdrawal, if any. |
| `rpc_amount_zats` | INTEGER | Value now, rewards included. |
| `rpc_status` | INTEGER | 0 active, 1 unbonding, 2 withdrawn, 3 burned by a slashfork. Prefer this to `state`: a burn has no transaction. |
| `rpc_last_action`, `rpc_checked_height` | INTEGER | From `getbondinfo`, and the tip when it was asked. |

## `roster_snapshot`

| Column | Type | Description |
|---|---|---|
| `pow_height`, `time` | INTEGER | When the snapshot was taken. |
| `pub_key` | BLOB | Raw. |
| `voting_power` | INTEGER | Zats. Equals the finalizer's live bonds plus its reward bank. |
| `finalizer_address` | TEXT | `zfinv1…` once revealed (v18 nodes only). |
| `reward_bank_zats` | INTEGER | Unconverted commission. |

Seats are the top 12 by voting power.

## `meta`

| Key | Meaning |
|---|---|
| `schema_version` | 4. |
| `pow_indexed_through` | Last PoW height ingested; `pow` resumes after it. |

## Limits

* **No per-height roster.** The fat pointer carries signatures, not who was
  eligible, so participation is measured against each finalizer's own signing
  span. `roster_snapshot` gives stake at the moments you take snapshots.
* **Skipped BFT heights.** About a fifth of BFT heights are never named by a
  header (two decided between PoW blocks), so `cert` is a large sample, not a
  complete list.
* **One certificate per height.** The fat pointer holds the winning round's
  signatures only; who voted in failed rounds is not recorded anywhere public.
