# crosslink-indexer

Builds a queryable SQLite database of a Crosslink node's history, for analytics
on **mining**, **staking**, and **finalizer behaviour**, and renders a
finalizer board from it.

## What it does

Everything is read over the node's JSON-RPC, but two of the three domains are
not exposed by any RPC in usable form:

| Domain | Where the node keeps it | How this tool reads it |
|---|---|---|
| Mining / PoW blocks | block store | `getblock` |
| Finalizer behaviour | BFT chain inside zebra-state (no RPC for history) | the **fat pointer** at the end of every PoW header: the latest finalized BFT block and its certificate's signers |
| Staking actions | inside raw transaction bodies | raw bytes deserialised with the node's own consensus code |
| Bond values, roster, reward banks | node state | `getbondinfo`, `get_tfl_roster_*`, `getfinalizerrewardbalance` snapshots |

Staking actions live in the `VCrosslink` transaction variant (tx version 7,
version group `0xFFFFFFFE`), serialised after the Orchard bundle. No RPC decodes
them, so this is a Rust binary linked against the monolith's own
`zcash_primitives`.

Until v16 the node wrote its BFT chain to a `pos.chain` file, which earlier
versions of this tool read. That file no longer exists; the fat pointers are
the replacement. They miss only BFT blocks decided between two PoW blocks
(where the next header points past them) and carry no per-height roster, so
eligibility is inferred from each finalizer's own signing span.

## What you get

On the featurenet at PoW ~219k / BFT ~158k (v20):

```
pow_block        219,012 rows   blocks, miners, subsidies, difficulty, fat pointer
cert             129,387 rows   one per finalized BFT block a header points at
cert_signer    1,378,599 rows   who signed each certificate
staking_action    15,252 rows   bonds, conversions, retargets, unbondings, withdrawals
bond              14,724 rows   lifecycle per bond, plus its value from the node
roster_snapshot       55 rows   per snapshot: stake, seat, address, reward bank
```

A full backfill takes under a minute (~3,400 blocks/s with 8 fetch threads).
Every command is incremental.

## Quickstart

Requires a sibling worktree of the monolith at the `v20` tag (see
[docs/installation.md](docs/installation.md)).

```sh
cargo build --release
ln -s "$PWD/target/release/crosslink-indexer" ~/.local/bin/crosslink-indexer

crosslink-indexer pow          # blocks, staking actions, certificates (to the finalized height)
crosslink-indexer roster       # stake, seats, addresses, reward banks
crosslink-indexer bonds        # bond lifecycle + live values; per-finalizer APR and funders
crosslink-indexer finalizers   # 7-day reliability board
crosslink-indexer calendar     # staking window, upgrades, end of support, slashforks
crosslink-indexer slash        # bonds a scheduled slashfork would burn
crosslink-indexer dashboard --out board.html
```

For monitoring, run `pow` and then `finalizers --alert-minutes 30` from cron:
it exits 2 and names any seated finalizer that has not signed in 30 minutes.

## Documentation

| Document | What's in it |
|---|---|
| [docs/installation.md](docs/installation.md) | Build requirements, the path dependency, why `Cargo.lock` is committed |
| [docs/concepts.md](docs/concepts.md) | The Crosslink data model — BFT vs PoW, certificates, rosters, staking periods, bond lifecycle |
| [docs/cli.md](docs/cli.md) | Every command and flag, with examples and resume semantics |
| [docs/schema.md](docs/schema.md) | Every table and column, and how the tables join |
| [docs/queries.md](docs/queries.md) | A cookbook of analytics queries |
| [docs/byte-order.md](docs/byte-order.md) | **Read before writing queries.** Several hex conventions are in play |
| [docs/operations.md](docs/operations.md) | Keeping it current, upgrades, performance |
| [docs/findings.md](docs/findings.md) | Notable things the index has surfaced so far |

## Things to know up front

**Byte order will bite you.** Keys and txids are stored raw. From v20 every
RPC, log and the wallet shows them byte-reversed; up to v19 the roster RPCs,
`getbondinfo` and `getfinalizerrewardbalance` used raw order. The indexer
detects which a node uses, and prints keys reversed as v20 does. See
[docs/byte-order.md](docs/byte-order.md).

**Network upgrades change the parser.** Each featurenet upgrade gives staking
transactions a new consensus branch id, and a parser that does not know it
rejects every one of them silently (this is how the v14 build missed every
staking action after PoW 55,296). Build against a monolith that knows every
upgrade scheduled on the network; `calendar` lists them. It builds against the
v20 tag, which knows FeaturenetUpgrade4 (PoW 213,000).

**The working directory picks your database.** `--db` defaults to the relative
path `crosslink.sqlite` and is created on first use. Pass an absolute path to
work from anywhere.

## License

MIT — see [LICENSE](LICENSE).
