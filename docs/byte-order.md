# Byte order

**Read this before querying tables directly.** Byte order has caused a wrong
conclusion about a finalizer, an unusable txid, and joins that silently matched
zero rows. It is the most likely source of a confidently wrong answer from this
database.

## The rule

**Every 32-byte value in this database is stored as RAW bytes.** Joins between
tables need no conversion. Conversion is only needed at the boundary with the
node, and the node is not consistent about it.

## What the node shows

**v20 changed this.** From v20 every RPC, log line, the wallet and the GUI show
keys and txids byte-reversed. Up to v19 the roster RPCs, `getbondinfo` and
`getfinalizerrewardbalance` used raw order instead. Both forms are 64 hex
characters, so a wrong guess fails silently: a v20 `getbondinfo` given a raw
key answers `null`.

| Value | RPCs and places | v20 | v19 and earlier |
|---|---|---|---|
| Finalizer key | `get_tfl_roster_zats`, `get_tfl_roster_with_addresses`, `get_tfl_roster_zec`, `getfinalizerrewardbalance` (argument) | **reversed** | raw |
| Finalizer key | `get_tfl_recency_status`, `wallet_staking_positions`, node logs (`Pub{xxxx}`) | **reversed** | reversed |
| Finalizer key | fat pointer bytes in PoW headers | raw | raw |
| Bond key | `getbondinfo` (argument), `wallet_staking_positions`, `wallet_staking_action` | **reversed** | raw for `getbondinfo` |
| Roster txid | `txids` in the roster RPCs | **reversed** | raw |
| Block hash, txid | `getblock`, `getblockhash`, `getrawtransaction` | **reversed** | reversed |
| BFT block hash | `cert.bft_hash` | raw; no RPC prints it | raw |

So on v20 the same finalizer appears as `433c5829…5c4409` in the roster, the
recency RPC and the logs, and as `09445c8c…583c43` in this database and in the
header bytes. On v19 the roster printed the raw form.

The indexer works out which convention a node uses once per run
(`Rpc::keys_reversed`): `get_tfl_recency_status` prints keys reversed on every
release, so whichever orientation of the roster's keys it shares is the
roster's. The roster's keys are put back in raw order before they are stored,
and `getbondinfo` is called with keys in the node's order.

One more trap: from PoW 36,308 to 59,200 some miners' builds wrote certificate
signer keys **reversed inside the header bytes**. The indexer puts those back in
raw roster order and marks them `cert_signer.reversed = 1`, so the table is
consistent; a script reading headers itself has to do the same.

## Per-column reference

| Column | Stored | To match the node |
|---|---|---|
| `cert_signer.pub_key` | raw | **reverse** for any v20 RPC or log; as-is for a v19 roster RPC |
| `roster_snapshot.pub_key` | raw | as `cert_signer` |
| `staking_action.target_finalizer`, `from_finalizer`, `to_finalizer` | raw | as `cert_signer` |
| `staking_action.bond_key`, `bond.bond_key` | raw | **reverse** for v20 `getbondinfo` and the wallet; as-is for v19 `getbondinfo` |
| `staking_action.txid`, `bond.created_txid` | raw | **reverse** for `getrawtransaction` |
| `pow_block.hash` | raw | **reverse** |
| `cert.bft_hash` | raw | — |

## Converting

The CLI prints finalizer keys, bond keys and txids reversed, as a v20 node shows
them, so its output pastes into v20 RPCs and matches the wallet, GUI and TUI.
`crosslink-indexer finalizer` and `bonds --key` accept a key in either order.
Only the database is raw.

SQLite has no built-in byte reverse, so reverse in your client:

```python
import sqlite3
db = sqlite3.connect("crosslink.sqlite")

from_logs = "433c5829...8c5c4409"            # recency RPC / logs form
raw = bytes.fromhex(from_logs)[::-1]          # -> storage order

db.execute("SELECT COUNT(*) FROM cert_signer WHERE pub_key = ?", (raw,)).fetchone()
```

```sh
python3 -c "print(bytes.fromhex('<hex>')[::-1].hex())"
```

## Sanity checks

1. **`finalizer <key>` reporting it never signed** usually means a key that is
   not a finalizer at all, since the command tries both orders.
2. **A PoW block hash should start with zeros** in display order. If your hex
   ends in zeros, it is reversed.
3. **A join returning exactly zero rows** is the classic signature. A genuine
   mismatch usually returns some rows.
