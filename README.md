<p align="center">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="artwork/turborel-logo-white.svg">
      <img src="artwork/turborel-logo.svg" alt="turborel" width="360">
    </picture>
</p>

> Turborel 0.1.0 is the first release, built for Linux, macOS and
> Windows as [v0.1.0](https://github.com/turborel/turborel/releases/tag/v0.1.0)
> and as the image `ghcr.io/turborel/turborel:0.1.0`. It is stable.
> A patch release only fixes and a minor release adds, keeping the SQL,
> settings, API, protocol and databases of the releases before, as
> [VERSIONING.md](VERSIONING.md) says.

Turborel (TUR-boh-rel) is a complete relational database system. Embed
it in a program, run it as a server,
<img src="artwork/turboreld-icon.svg" alt="" height="20" align="top"> `turboreld`,
for many clients at once, or replicate and distribute it across nodes.
Query it in SQL with
<img src="artwork/turborel-icon.svg" alt="" height="20" align="top"> `turborel`,
its command-line client. It is written in Rust.

## What it has

- Standard SQL as one language, from SQL-86 through SQL:2023.
  [CONFORMANCE.md](CONFORMANCE.md) lists every claimed feature.
- Transactions from READ COMMITTED to SERIALIZABLE on many threads, with
  multi-version concurrency control, savepoints, a write-ahead log and
  crash recovery.
- Row and column storage chosen per table,
  [partitioned tables](doc/sql/24-partitioning.md) and large objects.
- A cost-based optimizer and
  [parallel](doc/operator/04-settings.md#parallel-queries), vectorized
  execution within one memory budget, spilling to disk past it, with
  [EXPLAIN ANALYZE](doc/sql/statements/explain.md#explain-analyze) showing
  what each operator did.
- Queries whose parallel parts [spread](doc/operator/13-spreading.md)
  over the members of a replica group, a part lost with its member read
  again here.
- Indexes by B-link trees and hash tables, over expressions too,
  R-trees over coordinates and geometries, and indexes of words, JSON
  and XML documents, vectors and graphs, each
  [built in parallel](doc/operator/04-settings.md#parallel-queries).
- Analytic SQL with window functions, grouping sets, recursive queries and
  row pattern recognition.
- Exact numbers of up to 38 digits, DECFLOAT, arrays, multisets, row,
  distinct and structured types, [UUIDs](doc/sql/02-data-types.md#uuids),
  and application-time and system-versioned tables.
- SQL/JSON with a JSON type, and [SQL/XML](doc/sql/19-xml.md) with XQuery
  and XML Schema.
- [SQL/MM Spatial](doc/sql/10-spatial.md) with
  [topologies](doc/sql/16-topology.md),
  [spatial networks](doc/sql/18-spatial-networks.md) and
  [linear referencing](doc/sql/17-linear-referencing.md).
- [Full-text search](doc/data/01-fulltext.md) in 43 languages, and
  collations from binary order to the Unicode Collation Algorithm.
- [Vectors](doc/data/04-vectors.md) with nearest-neighbor and
  [hybrid search](doc/sql/15-hybrid-search.md), and embedding models.
- [Property graphs](doc/sql/21-property-graphs.md) queried by GRAPH_TABLE
  and [GQL](doc/sql/statements/execute-gql.md), with
  [graph algorithms](doc/sql/22-graph-algorithms.md).
- Stored procedures and functions in SQL/PSM, triggers, and
  [a routine debugger](doc/user/11-debugging.md).
- [Replication](doc/operator/09-replication.md) over mutual TLS, its
  primary moved on demand and new members seeded from backups, online
  [backups](doc/operator/10-backups.md) and recovery to a point in time.
- Files kept in an [object store](doc/operator/12-stores.md), with
  copies of a database as of any point that share its files.
- Compression and encryption at rest, and roles with privileges.
- Limits per user on connections, statements and workers, a
  [storage limit](doc/operator/03-databases.md#a-storage-limit) held
  across a replica group, and a
  [read-only switch](doc/operator/03-databases.md#a-read-only-database).
- External [plug-ins](doc/client/07-plugins.md) of many kinds, storage
  engines, index methods, data types and functions among them, run as
  processes of their own and installed from signed packages.
- A [native protocol](doc/client/05-protocol.md) over TCP with TLS 1.3
  and post-quantum key exchange, Unix sockets or Windows named pipes, and a
  [client library](doc/client/04-library-connections.md) that pools
  connections and chooses among several servers.
- [Several databases](doc/operator/03-databases.md#several-databases-in-one-server)
  in one server, each its own, opened and closed while the rest serve.
- [Monitoring](doc/operator/11-monitoring.md) of connections, statements,
  tables and indexes.

## Quick start

```
cargo build --release -p turboreld -p turborel-cli
target/release/turboreld --dir DB user add ann --owner        # make the database DB and its owner ANN, asking a password
target/release/turboreld --dir DB tls init                    # give DB a certificate authority of its own, and TLS
target/release/turboreld --dir DB                             # serve it
target/release/turborel -U ann -W --tls DB/tls/ca.pem         # from another terminal, connect and type SQL
```

The client verifies the server's certificate by default, here against
the authority `tls init` made, and a password is never proved over
plain TCP.
[Getting Started](doc/user/02-getting-started.md) goes on from here, and
[Connections](doc/operator/06-network.md) covers TCP and TLS.

```
cargo test --workspace   # the tests
cargo xtask verify       # every check a change must pass
```

## Documents

- [doc/](doc/README.md) holds the manuals, the User's Guide, the SQL
  Reference Manual, the Operator's Guide, the Client Reference,
  Specialized Data and Internals, with their appendices.
- [VERSIONING.md](VERSIONING.md) covers releases and the versions of the
  file formats and the protocol.
- [CONFORMANCE.md](CONFORMANCE.md) says what is implemented of the
  standards.
- [RULES.md](RULES.md) says how Turborel is designed, written and verified.
- [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md) cover
  contributing, and reporting an issue or a vulnerability.
- [LICENSE](LICENSE) and [TRADEMARK.md](TRADEMARK.md). The code is under
  the BSD-2-Clause Plus Patent License. The name Turborel and its logos
  are not, and TRADEMARK.md says how they may be used.
