# Operations

## Keeping the database current

Every command is incremental; a full backfill of the featurenet takes under a
minute.

```sh
#!/bin/sh
# refresh.sh
set -e
cd /home/you/crosslink-indexer
B=./target/release/crosslink-indexer
$B pow --quiet
$B roster > /dev/null
$B bonds > /dev/null
$B dashboard --out /var/www/board.html
$B finalizers --alert-minutes 30   # exits 2, naming the finalizer, if a seat goes silent
```

```cron
*/10 * * * * /home/you/crosslink-indexer/refresh.sh >> /var/log/crosslink-indexer.log 2>&1
```

`pow` is safe to interrupt: each batch commits atomically with its resume
marker. It only ingests up to the BFT-finalized height, so nothing it stores can
be orphaned; on start it also checks the last stored blocks against the node and
rewinds any that left the best chain (older builds indexed to the tip).

`roster` adds a snapshot each run (27 rows). `bonds` calls `getbondinfo` for
every bond that is not withdrawn, about 10k calls, which takes under a second
on a local node.

## Upgrades

Each featurenet upgrade gives transactions a new consensus branch id, and a
parser that does not know an id rejects every staking transaction carrying it.
That failure is easy to miss: the v14 build logged a warning and indexed **no
staking actions at all** after FeaturenetUpgrade1 (PoW 55,296).

Before each upgrade height (`crosslink-indexer calendar` lists them):

1. Point `Cargo.toml` at a monolith tree that knows the new branch id (the
   release, or the `dev` worktree ahead of a release).
2. `cargo build --release` and `cargo test --release`.
3. After the upgrade height, check `pow` logged no `VCrosslink parse failed`
   warnings, and that `stats` still finds new staking actions.

If warnings did appear, rebuild and re-index from the upgrade height:

```sh
crosslink-indexer pow --from 165000
```

Also update `src/schedule.rs` when a release moves an upgrade, end-of-support or
slashfork height; no RPC reports them.

## Rebuilding

```sh
# a PoW range, idempotently
crosslink-indexer pow --from 150000 --to 160000

# everything, from scratch (under a minute)
rm -f crosslink.sqlite*
crosslink-indexer pow --from 0
crosslink-indexer roster && crosslink-indexer bonds
```

`rm` the `-wal` and `-shm` files alongside the database, which is what the glob
is for.

## Performance

Measured against a local v17 node, 8 fetch threads:

| Operation | Rate | Full run |
|---|---|---|
| `pow` backfill | ~3,400 blocks/s | ~47 s for 162k |
| `pow` incremental | — | under a second |
| `bonds` (10.5k bonds) | — | under a second |

`pow` costs two RPCs per block (`getblock <h> 2` and the raw header) plus one
per new bond for its funder. It is bounded by the node, not SQLite; raise
`--threads` on a remote node with high latency.

## Querying during a backfill

WAL journaling is enabled, so reads do not block on the writer.

## Backups

The database is fully reproducible from the node, so it usually does not need
backing up. For a consistent copy while the indexer may be running:

```sh
sqlite3 crosslink.sqlite ".backup crosslink-backup.sqlite"
```

## Troubleshooting

**`VCrosslink parse failed`** — the build is behind the network's upgrades.
See [Upgrades](#upgrades).

**`failed to select a version for the requirement core2 = "^0.3"`** — the
`Cargo.lock` was deleted or updated. See
[installation.md](installation.md#why-cargolock-is-committed).

**A join against a pasted key returns zero rows** — byte order. Joins between
tables need no conversion; joins against values pasted from
`get_tfl_recency_status` or logs do. `finalizer` accepts either order.

**`pow` fails to connect** — check the endpoint and that RPC is enabled:

```sh
curl -s -X POST -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}' \
  http://127.0.0.1:8232/
```

If the node has `enable_cookie_auth = true`, this tool does not send cookie
credentials; disable cookie auth for the local endpoint or proxy it.

**`database or disk is full` on a disk with space** — SQLite cannot write its
temp files (common in sandboxes with a read-only `/tmp`). Set `SQLITE_TMPDIR` to
a writable directory.
