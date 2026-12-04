# Volume VI: Internals

For contributors, reviewers and anyone who wants to know how Turborel
works.

[Turborel Documentation](../README.md)

This volume explains how Turborel is built. It describes the parts of
the system, the contracts between them and the rules they all keep, and
it gives the reason for each choice and what the choice rules out. It
covers the design that has settled. The mechanism of one module, its
layouts and its fast paths, is documented beside its code.

The volume has no authority of its own. RULES.md decides and the code
does. Where the volume disagrees with either, the volume is wrong and is
fixed. It carries no constant, layout or measurement, and it names the
setting or the decision that holds one.

## Who it is for

- A contributor, human or agent, before a first change in an area.
- A reviewer who needs to know whether a change fits the design.
- A plug-in author who wants the model behind the SDK.
- An operator who wants to know why a database is durable, and how.

## How to read it

Chapters 1 and 2 are the map and the rules every part keeps. Read them
first. Chapters 3 to 10 then follow a statement down from its text to
the disk, and chapters 11 to 14 go out to the server, replication,
plug-ins and the cluster, so each part is met in the order the work reaches it. A reader
with one area in mind may go from chapter 2 straight to its chapter.

A section is cited by its number, as 8.3 is section 3 of chapter 8. A
decision of RULES.md is cited by its number in parentheses, as (D25), and
a code rule by its name, as (R-ERR-4). Each chapter ends with See also,
which lists the decisions, contracts and modules it rests on and the
pages of the other volumes that go with it. SQL as users write it is in
the User's Guide and the SQL Reference Manual, running a server in the
Operator's Guide, and the protocol and plug-in authoring in the Client
Reference.

## Contents

1. [The System as a Whole](01-system.md), the crates, the layers and the
   path of a statement.
2. [What the Design Keeps](02-invariants.md), the rules every part keeps
   and why.
3. [From Text to Plan](03-statements.md), parsing, binding, rewrite rules
   and the physical planner.
4. [Execution](04-execution.md), iterators, batches, morsels, memory
   grants and spill.
5. [The Catalog](05-catalog.md), snapshots of the definitions,
   transactional schema changes and settings.
6. [Tables and Indexes](06-tables.md), the storage engine and index
   method contracts, and the row and column stores.
7. [Transactions and Versions](07-transactions.md), the coordinator,
   logical time, versions and isolation.
8. [The Log and Recovery](08-log.md), the one commit point, checkpoints
   and the one replay.
9. [The Storage Foundation](09-storage.md), files, blocks, pages,
   shadowing and the buffer pool.
10. [Threads, Memory and Time](10-runtime.md), the thread manager, the
    memory budget, the clock, diagnostics and cancellation.
11. [The Server](11-server.md), network threads apart from statements,
    bounded connections and capabilities.
12. [Replication](12-replication.md), opaque bytes, Viewstamped
    Replication and a database that follows.
13. [Plug-ins](13-plugins.md), three tiers, calls a batch at a time, and
    what the database checks.
14. [The Cluster](14-cluster.md), log, page and compute nodes, writers
    fenced by claims, and transactions over ranges.

## Terms of the volume

| Term | Defined in |
|---|---|
| storage engine, index method | [6.1](06-tables.md#61-two-contracts-and-a-row-id) |
| row store, row id | [6.4](06-tables.md#64-the-row-store) |
| column store, frozen group | [6.5](06-tables.md#65-the-column-store-a-row-store-with-frozen-groups) |
| recheck | [6.10](06-tables.md#610-what-an-index-answers-and-why-every-answer-is-rechecked) |
| snapshot of the definitions | [5.2](05-catalog.md#52-snapshots-of-the-definitions) |
| generation of a table's storage | [5.5](05-catalog.md#55-generations-and-transactions-that-began-before) |
| transaction coordinator | [7.1](07-transactions.md#71-who-owns-what) |
| commit timestamp, stable and durable timestamps, horizon | [7.2](07-transactions.md#72-logical-time) |
| commit record, log position | [8.1](08-log.md#81-one-log-one-commit-point) |
| checkpoint | [8.8](08-log.md#88-checkpoints) |
| block file, pager file | [9.4](09-storage.md#94-two-forms-of-file) |
| shadowed file, side file | [9.5](09-storage.md#95-shadowed-files) |
| buffer pool, eviction | [9.7](09-storage.md#97-the-buffer-pool) |
| batch, selection | [4.2](04-execution.md#42-batches) |
| morsel | [4.5](04-execution.md#45-morsels) |
| job | [10.1](10-runtime.md#101-threads-and-jobs) |
| memory budget, grant, standing reservation | [10.3](10-runtime.md#103-the-memory-budget) |
| home thread | [11.3](11-server.md#113-a-connections-session-and-its-home) |
| capability | [11.7](11-server.md#117-a-protocol-that-grows-by-capabilities) |
| replica, primary, backup replica | [chapter 12](12-replication.md) |
| extension, host plug-in, tier | [13.1](13-plugins.md#131-three-tiers-over-one-set-of-contracts) |

## Keeping it true

A change that makes anything this volume states untrue updates the
chapter that states it in the same commit, or declares the chapter
unaffected with its reason (R-DOC-10). Each chapter is mapped to the
decisions, rules, contracts and modules it rests on, and `cargo xtask
internals` refuses a change to any of them that leaves its chapter
unsealed.
