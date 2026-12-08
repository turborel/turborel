# Versioning

How Turborel's releases are numbered and named, and what each kind of
release may change. The files a database is kept in and the wire protocol
have version numbers of their own, and this file lists them.

[Release numbers](#release-numbers) · [From 0.1.0](#from-010) ·
[Compatibility](#compatibility) · [Codenames](#codenames) ·
[Format and protocol versions](#format-and-protocol-versions) ·
[Where the version is](#where-the-version-is) · [Cutting a release](#cutting-a-release) ·
[Signing](#signing) · [Publishing](#publishing)

---

## Release numbers

A release is numbered MAJOR.MINOR.PATCH, as in
[Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html). One
number is the version of every part of Turborel at once. That is the
library, the protocol, the client, the server, `turboreld`, the
command-line client and the crates they rest on. They are released together, and a client and a
server of the same release always work together.

## From 0.1.0

The first release is 0.1.0, and it is stable. A release of 0.y.z makes
the same promise as a release of 1.y.z or of any later major version,
which [Compatibility](#compatibility) states. What is built on 0.1.0
keeps working with the releases after it.

## Compatibility

From 0.1.0, what a release may change follows from its number.

- A PATCH release (0.1.0 to 0.1.1) fixes what is wrong. It adds nothing, and
  changes no file format, no protocol version, nothing the Rust API
  offers, and no SQL that ran correctly before.
- A MINOR release (0.1.1 to 0.2.0) adds, and keeps what was. That covers
  SQL that ran correctly, settings, Rust API items and protocol
  capabilities, which are exchanged in Hello and Ready so that a client
  and a server of any two releases from 0.1.0 agree on the ones both
  have. The links between a replica group's members likewise offer their
  capabilities in each link's first frame, so members of two releases
  speak what both have (RULES.md D1680).
- A MAJOR release, which raises the first number, is the only one that
  may take something away or change it incompatibly, and it need not.
  If it changes a format so that a reader of the version before cannot
  read it, it raises that format's version and says how a database is
  brought to it.

A database made by any release from 0.1.0 opens with every later release
for as long as its formats stay at version 1, which they do through any
number of releases and major versions until a change needs another
(see [Format and protocol versions](#format-and-protocol-versions)).

## Codenames

Every major version from 1 has a codename. A minor or patch release that
marks a large milestone may have a codename of its own. Any other release
carries the codename of the last named release before it in its major
version, so every release from 1.0.0 has one. A release of 0.y.z has
none.

| Release | Codename |
|---|---|
| 0.y.z | none |
| 1.0.0 | Sprout |

Each later codename is chosen when its release is planned, and added here.
There is no fixed theme. A release is named with its codename, as
`Turborel 1.0.0 (Sprout)`, and so is what the server tells a client and
what the command-line client prints as a typed session begins.

## Format and protocol versions

Each format is written with its version where it is kept, and checked when
read. A version a release doesn't know is refused, never guessed at.
Every format and protocol is version 1 from 0.1.0. A format's version is
its own, not the release's, and it stays 1 through releases of 0.y.z,
1.y.z and later major versions for as long as no change needs another. A
format grows within version 1 only in ways an older reader is safe with.
These are feature sets, those a reader must know and those it may pass
over (RULES.md D1640), image sections an older image ends before, and
flag bits an older record leaves clear. A release refuses a file that
needs a feature it does not know, and never misreads it. A version is
raised only when a reader of the version before cannot read a change,
and only in a major release, if one ever needs it (see
[Compatibility](#compatibility)). The nightly opens the databases
releases made, and a database a nightly made may use a feature an
earlier release refuses.

| Format | Version | Where it is written | Defined in |
|---|---|---|---|
| Block file (the log's segments, the catalog file, the replication journal), its feature sets and its log's owner, a stream and a database's id, among it (RULES.md D1640, D1641) | 1 | the file's header | `disk/block/format.rs`, `FORMAT_VERSION`; `disk/block/owner.rs` |
| Page file (tables and indexes), its feature sets and each page's version in its trailer among it (RULES.md D1640, D1642) | 1 | the file's header | `disk/pager/format.rs`, `FORMAT_VERSION`; `disk/pager/version.rs` |
| Catalog and checkpoint image, how its users sign in, their default roles, the privileges on one schema's future objects, their certificate cutoffs, the users the owner protects, the logs of statements, the privileges on many schemas' future objects and last the remarks on objects, in that order, each of which an older image ends before, its feature sets, the database's id, each log stream's positions and the highest id and timestamp apart among it (RULES.md D1640, D1641, D1643, D1644, D2602, D2731, D2985, D3022, D3037, D3063, D3257, D3582) | 1 | the image's first byte | `db/image.rs`, `IMAGE_FORMAT`; `log/streams.rs`; `catalog/future.rs`; `catalog/comments.rs` |
| Partitioning descriptors, keys, bounds and index templates | 1 | the catalog image's, as part of it | `catalog/codec/partitions.rs` |
| Log record of a `<schema>` or a schema statement, whether its epochs hold the orders of creation that name its routines in its flags byte's bit 1, the byte an older record writes as 1 or 0 for typed statically and so leaves it clear (kinds 6 and 18, RULES.md D3412) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `log/record/definitions.rs` |
| Log record, what an index trained among its kinds (kind 29, RULES.md D1580) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION` |
| Log record, the changes of an index's structure among its kinds (kind 30, RULES.md D1584) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION` |
| Log record of a branch prepared, its fellow ranges after the anchor's other ranges (kind 37, RULES.md D3777, D4250) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `log/record/marks.rs` |
| Log record, a user the owner protects or leaves unprotected among its kinds, its name and one byte (kind 33, RULES.md D3063) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION` |
| Log record of a user, its verifier kept as its flags byte's bit 0 says, the byte an older record writes as 1 or 0 (kind 16, RULES.md D3022) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/made.rs` |
| Log record of a user, whether it owns the database in its flags byte's second bit, which an older record leaves clear (kind 16, RULES.md D2791) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/made.rs` |
| Log record of a user, its limits, way of signing in and default role after its verifier as its flags byte's bits 2 to 4 say, which an older record leaves clear (kind 16, RULES.md D2793 to D2795) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/made.rs` |
| Log record of a user, its default role taken away as its flags byte's bit 5 says, which an older record leaves clear (kind 16, RULES.md D2796, D2797) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/made.rs` |
| Log record of a user, a certificate cutoff set as its flags byte's bit 6 says, its eight bytes after all else the record holds, which an older record leaves clear (kind 16, RULES.md D3022) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/made.rs`; `db/users/cutoff.rs` |
| Log record of a user, its certificate cutoff taken away as its flags byte's bit 7 says, which an older record leaves clear and no record sets with bit 6 (kind 16, RULES.md D3022) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/made.rs`; `db/users/cutoff.rs` |
| Log record of whether a user's log of statements is on, and of an entry of that log, among its kinds (kinds 34 and 35, RULES.md D2981, D2984) | 1 | each record's first byte | `log/record.rs`, `RECORD_VERSION`; `db/users/statement_log.rs` |
| IVF trained state, its centroids and codec as a log record carries it | 1 | the record's version | `engine/ivf/logged.rs` |
| Row store table | 1 | its meta page | `engine/rows/meta.rs`, `TABLE_FORMAT` |
| Column store row group, its chunks among it (an ALP chunk's factors marked by its first byte's bit 0x80, RULES.md D353) | 1 | its header's first byte | `engine/columns/group.rs`, `GROUP_FORMAT`; `engine/columns/alp.rs`, `FACTORED` |
| B-link tree | 1 | its meta page | `engine/tree.rs`, `TREE_FORMAT` |
| Hash index, a key's B-link tree its bucket names by a marker of seven bytes among it (RULES.md D2751) | 1 | its meta page | `engine/hash.rs`, `FORMAT`; `engine/hash/overflow.rs`, `MARKER` |
| R-link tree, its meta page and nodes, the overflow tree's page at the meta page's end and a leaf count's high bit marking a rectangle's overflow rows among it (RULES.md D2752) | 1 | each page | `engine/rtree/meta.rs`, `META_VERSION`; `engine/rtree/node.rs`, `FORMAT`; `engine/rtree/overflow.rs` |
| `rtree` index locator, numeric or geometry | 1 | the locator's first byte | `index/rtree.rs`, `LOCATOR_VERSION` |
| `labels` and `reachability` index locators | 1 | the locator's first byte | `index/counted.rs` |
| `adjacency` index locator | 1 | the locator's first byte | `index/adjacency/options.rs` |
| `fulltext` index locator, and its tree's entries, documents numbered by row (RULES.md D1577) | 1 | the locator's first byte | `index/fulltext/options.rs`, `index/fulltext/keys.rs`, `index/fulltext/numbers.rs` |
| `json` index locator | 1 | the locator's first byte | `index/json/options.rs` |
| Vector index locators (`diskann`, `hnsw`, `ivf`) | 1 | the locator's first byte | `index/vector/index.rs` |
| `sparse` and hybrid index locators | 1 | the locator's first byte | `index/sparse/options.rs`, `index/vector/hybrid/options.rs` |
| DiskANN meta page, its count of deltas among its fields (RULES.md D1584) | 1 | its meta page | `engine/diskann/meta.rs` |
| HNSW meta page and chain, the image's count of deltas and the chain's runs of deltas among them, a list pruned among their kinds (RULES.md D1584) | 1 | each page | `engine/hnsw.rs`, `engine/hnsw/chain.rs`, `engine/hnsw/linked.rs`, `engine/hnsw/pruned.rs` |
| IVF meta page and lists | 1 | each page | `engine/ivf.rs`, `engine/ivf/lists.rs` |
| Sparse index blocks and summaries | 1 | each block | `engine/sparse/block.rs`, `engine/sparse/keys.rs` |
| VECTOR value and sparse vector image | 1 | the value's first byte | `vector.rs`, `VERSION`; `engine/sparse/vector.rs`, `IMAGE_VERSION` |
| Vector parameters and quantizer codebooks | 1 | their first byte | `vector/params.rs`, `vector/quantizer.rs` |
| JSON binary value | 1 | the value's first byte | `json/binary.rs` |
| XML stored value | 1 | the value's first byte | `xml/stored.rs` |
| FULLTEXT value and FT_PATTERN | 1 | the value's first byte | `fulltext/value.rs`, `fulltext/types/ft_pattern.rs` |
| GEOMETRY payload, type descriptor and TIN element | 1 | the value's first byte | `geometry/model/payload.rs`, `geometry/reference.rs`, `geometry/tin_element.rs` |
| UUID value, record and index key, 16 octets (RULES.md D180) | 1 | not written; a column's type names UUID | `value/types/uuid.rs` |
| Linear referencing values | 1 | the value's first byte | `spatial/lr/codec.rs` |
| Encrypted page sealing | 1 | the sealed header | `aes/src/sealer.rs` |
| Replication state in the journal | 1 | its first byte | `replication/src/vr/frame.rs`, `STATE_FORMAT` |
| Requests in a stopped member's directory, an owner recovery (`owner-recovery`) and a take-out (`alone`), and the recovery's outcome (`owner-recovery-outcome`) (RULES.md D2910, D2914, D3272) | 1 | each file's first byte | `server/src/replication/staged.rs`, `FORMAT`; `server/src/replication/outcome.rs`, `FORMAT` |
| The member file of a database's directory, `member`, one line saying what the directory holds, `standalone`, `member`, or `number=host:port` of a member made in place, written through `member.staged` (RULES.md D2932, D3670) | 1 | not written; its words | `src/db/stores/member.rs`, `STANDALONE`, `MEMBER`; `replication/src/grouped.rs` |
| Replication connection, its hello and the offer after it of capabilities, a group and the threads a member gives a part, an offer cut short stating no threads, and the first bytes of its frames (RULES.md D1680, D1518) | 1, a capability added without a new version | its hello, `TBREPL\0\x01` | `server/src/replication/net.rs`, `net/hello.rs`; `replication/src/capabilities.rs` |
| Replication connection, an ask for a run of an index's whole structure among its frames (tag 13, RULES.md D1584) | 1 | its hello, `TBREPL\0\x01` | `server/src/replication/net.rs`, `server/src/replication/wholes.rs` |
| Connection of a query's parts between members, or from a cluster range's writer to a follower's hub, and its messages (RULES.md D1515, D1680, D3741) | 1, a capability added without a new version | its hello, `TBPART\0\x01` | `server/src/replication/parts.rs`, `HELLO`; `parts/wire.rs` |
| Range link between the writers of a spanning database, and the messages of a branch, PREPARE naming the transaction's ranges but its anchor, and PREPARED? and REFUSED among its kinds (kinds 33 and 34, RULES.md D3788, D4250, D4251) | 1 | its hello, `TBSPAN\0\x01` | `server/src/replication/spans.rs`; `span/wire.rs`; `span/wire/fellows.rs` |
| Service link of a cluster's nodes, its hello and messages, requests and answers told by their first byte, a status naming its claim's writer among them, a refusal FULL of no room under the node's limit, a refusal UNBOUND of a range a node's certificate does not bind, requests CREATEAT of a group begun at a base and DROP of a group, and a follower's FOLLOW answered HEARD and a writer's FOLLOWERS (RULES.md D3102, D3105, D3106, D3425, D3590, D3601, D3603, D3740, D3741, D3742) | 1 | its hello, `TBSERV\0\x01` | `server/src/replication/net/hub.rs`, `SERVICE_HELLO`; `replication/src/service/wire.rs`; `replication/src/capabilities.rs`, `service` |
| Pieces of a long message on a link between nodes, each a frame of at most MAX_FRAME whose length word has its top bit set (MORE) while more follow; a group link's once both ends offer FRAGMENTS (capability bit 5), a service link's and a part's always (RULES.md D3304) | 1, the links', as no length within MAX_FRAME sets the bit | its link's hello | `server/src/replication/net/frames.rs`, `net/frames/blocking.rs`; `replication/src/capabilities.rs`, `FRAGMENTS` |
| Log service record, a range's record, a writer's claim with its nonce and address, or a floor, told by its first byte inside a log node's replication journal (RULES.md D3101) | 1 | each record's first byte | `replication/src/service/relay.rs`, `DATA`, `CLAIM`, `FLOOR` |
| Log node's directory, a group's journal and staging in `cluster/g<N>` of its own (RULES.md D3101, D3105) | 1 | not written; the directories' names | `server/src/cluster/logs.rs`, `GROUPS_DIR`; `replication/src/service/member.rs`, `JOURNAL` |
| Page node's store, each range a database of store objects under `/turborel/range<N>` (RULES.md D3106) | 1, the store objects' | the store objects' frames | `server/src/cluster/pages.rs`, `range_path`; `disk/store/frame.rs` |
| Ranges' tables of a transaction over ranges, KV and TXNS, a value kept after `=` and a status as P, C or A (RULES.md D3108, D3109) | 1 | not written; the tables' columns | `client/src/ranges/steps.rs` |
| Native protocol capabilities, and a message's tail of tagged fields | 1, the protocol's | Hello asks by name, Ready grants as bits | `protocol/src/capability.rs`, `protocol/src/tail.rs` |
| Native compressed frame (`z`), a zlib stream | 1, the protocol's; RFC 1950 | the stream's header | `protocol/src/compress.rs`, `protocol/src/zlib.rs` |
| Native export file | 1, the protocol's | none, its frames being the protocol's | `client/src/export.rs` |
| Native protocol, a UUID's field (tag 27) among it | 1 | the client's Hello | `protocol/src/lib.rs`, `VERSION`; `protocol/src/fields.rs` |
| Native protocol, the database a Hello names (tag 21, capability `database`, RULES.md D1550) among it | 1, the protocol's | the client's Hello | `protocol/src/request.rs`, `protocol/src/tail.rs`, `DATABASE` |
| Native protocol, the role a Hello or a ChangeUser names (tag 22, capability `role`, RULES.md D2605, D2606) among it | 1, the protocol's | the client's Hello | `protocol/src/request.rs`, `protocol/src/request/added.rs`, `protocol/src/tail.rs`, `ROLE` |
| Plug-in protocol | 1 | HELLO and WELCOME's first field | `plugin.rs`, `PROTOCOL` |
| Plug-in payloads of kinds 10 to 19 (rankings to sinks of events), an index method's operation 10, HOLDS, among them (RULES.md D2754) | 1, as the protocol | the protocol's version | `plugin/payload/` |
| Plug-in payloads of host kinds 20 to 31 (encodings to background jobs) | 1, as the protocol | the protocol's version | `plugin/payload/hosted.rs` |
| A plug-in type's stored value (key, binary and text forms) | 1, as the protocol | the protocol's version | `plugin/payload/types.rs` |
| Plug-in manifest (`turborel-plugin.manifest`), HOLDS among the words an index method SUPPORTS | 1 | its PROTOCOL item | `plugin/manifest.rs` |
| Plan form of an optimizer rule (kind 37) | 1 | its first field | `plugin/plan.rs`, `FORMAT` |
| Plug-in statistics (engine and index operations 8 and 9, STATISTICS and STATISTICS_DONE) | 1, as the protocol | the protocol's version | `plugin/payload/statistics.rs` |
| Extension package file | 1 | the byte after its magic `TBX\0` | `plugin/package/archive.rs`, `plugin/package.rs` `FORMAT` |
| Installed package digests file (`turborel-package.digests`) | 1 | its first line | `plugin/package/install.rs` |
| Extension lock file (`turborel-extensions.lock`), each package's license among it | 1 | its first line | `plugin/package/lock.rs` |
| Backup manifest (a stream of blocks, its counts u64, RULES.md D1629) | 1 | its head block's first byte | `backup/manifest.rs`, `MANIFEST_FORMAT` |
| Archive layout and timeline history | 1 | the history's first byte | `backup/timeline.rs`, `ARCHIVE_FORMAT` |
| Backup history entry | 1 | each entry's first byte | `backup/history.rs`, `HISTORY_FORMAT` |
| Store object (manifest, chunk tree and its nodes, checkpoint, copy descriptor and branch records, each framed with its kind, its feature sets and an XXH3-64 digest, a manifest naming the journal acknowledging its space's commits behind the bit `STORE_JOURNALED`, RULES.md D3592; versions an epoch of 24 bits above a count of 40, RULES.md D1630, D1631; a checkpoint naming each log stream's positions and the highest id and timestamp apart) | 1 | each object's frame | `disk/store/frame.rs`, `STORE_FORMAT`; `disk/store/manifest.rs`; `disk/features.rs`, `STORE_JOURNALED` |
| Store journal, a space's in a directory of STORAGE.JOURNAL named by the XXH3-64 of its name, holding its id, its lock and a block file log of records of the space's names and of a file's writes (RULES.md D3592) | 1, the block file's | the record's first byte | `disk/store/journal.rs`, `ID`, `LOG`; `disk/store/journal/records.rs`, `NAMES`, `WRITE` |

A log position, kept in records, images and messages, is a segment's
number in its top 32 bits above a block id in its low 32 (RULES.md
D1628), and so is a position of the undo store's log. A column store
table's directory of frozen groups counts them in a u64 whose high bit
marks stamps (RULES.md D1632). Each of these changed within version 1
before 0.1.0, so a database or backup made before it is made again.

Block files, page files, catalog images and store objects also declare
the features a reader must know and those it may pass over, two sets of
bits beside the version (RULES.md D1640). A reader refuses a file that
requires a bit it does not know, naming the file and the bit, and
passes over an optional one. So a later release adds to a format behind
a bit, and the format's version stays as it is. Turborel 0.1.0 writes
both sets empty, but for a store's manifest put while a local journal
acknowledges its commits, which requires bit 0, `STORE_JOURNALED`, and
names the journal and the point it covers (RULES.md D3592). A database made before these sets, the log's owner and
the page versions were added is refused as such, naming its file
(RULES.md D1645), and is made again, as the formats changed in place.

Turborel 0.1.0 speaks version 1 of the native protocol, and version 1
alone. Its server, its client library and its command-line client speak
it, and so does every driver that follows
[the protocol's chapter](doc/client/05-protocol.md). A server refuses a
Hello of a protocol version it does not speak, saying which it does
(SQLSTATE 08004). Version 1 carries a refusal written before the Hello is read,
which a client reads even when its Hello could not be sent, and
SQLSTATE 08T01, a refusal a client never retries.

## Where the version is

- Each crate's `Cargo.toml` gives the release's number, the same in all.
- `turborel::VERSION` is the number, and `turborel::product()` the
  product with it, as `turborel 0.1.0`. From 1.0.0 the product names the
  codename too, as `turborel 1.0.0 (Sprout)`.

## Cutting a release

A release is cut from main by a maintainer, in these steps.

1. Every change of the release is on main, and main passes
   `cargo xtask verify --coverage` on every platform.
2. Each crate's `Cargo.toml` gives the release's number, as do the
   dependencies of one crate on another, and the change is pushed to main.
3. A dry run builds every file of the release from main, signs it where
   the credentials are set, checks it and keeps it as the run's
   artifacts, publishing nothing. Each job must pass, and its log must
   say that signing is on for macOS and for Windows.

   ```
   gh workflow run release.yml --ref main -f dry_run=true
   gh run watch
   ```

4. The release's tag is made on that commit and pushed. Only a pushed tag
   `vX.Y.Z` publishes anything, and its number must be the crates'.

   ```
   git tag -a v0.1.0 -m "Turborel 0.1.0"
   git push origin v0.1.0
   ```

5. The tag starts `release.yml`, which builds, signs and checks the files
   again and makes the release as a draft, and `image.yml`, which
   publishes the image as `X.Y.Z` and `latest`, signed and attested.
6. The maintainer fills in the draft's notes, where its comments say,
   reads its files, and publishes it by hand. The documentation's site is
   built again once it is published.
7. The crates are published, as [Publishing](#publishing) says.

A draft can be deleted and the tag moved only until the release is
published. After that a fix is a new release.

## Signing

Each release's files are signed where the repository holds the
credentials, and left unsigned, as the run's log says, where it holds
none. A platform with only some of its credentials fails the run.

| Name | Kind | What it holds |
|---|---|---|
| `APPLE_APPLICATION_CERTIFICATE` | secret | the Developer ID Application certificate and its key, a `.p12` file in base64 |
| `APPLE_APPLICATION_CERTIFICATE_PASSWORD` | secret | the password of that `.p12` |
| `APPLE_INSTALLER_CERTIFICATE` | secret | the Developer ID Installer certificate and its key, a `.p12` file in base64 |
| `APPLE_INSTALLER_CERTIFICATE_PASSWORD` | secret | the password of that `.p12` |
| `APPLE_API_KEY` | secret | the text of an App Store Connect API key's `.p8` file, for notarization |
| `APPLE_API_KEY_ID` | secret | that key's ID |
| `APPLE_API_ISSUER_ID` | secret | the issuer ID of the account's API keys |
| `AZURE_CLIENT_ID` | variable | the application (client) ID of the app registration that signs |
| `AZURE_TENANT_ID` | variable | the directory (tenant) ID it is in |
| `AZURE_SUBSCRIPTION_ID` | variable | the subscription that holds the signing account |
| `AZURE_SIGNING_ENDPOINT` | variable | the signing account's endpoint, the URL of its region |
| `AZURE_SIGNING_ACCOUNT` | variable | the signing account's name |
| `AZURE_SIGNING_PROFILE` | variable | the name of its certificate profile |
| `RELEASE_GPG_PRIVATE_KEY` | secret | the release key's signing subkey, its secret exported in ASCII armour, the primary key's secret left out |
| `RELEASE_GPG_PASSPHRASE` | secret | the passphrase of that exported key |
| `RELEASE_GPG_FINGERPRINT` | variable | the fingerprint of the release key's primary key, which the manual prints |

`SHA256SUMS` is signed by the release key into `SHA256SUMS.asc`, and the
key's public half is published with each release as
`turborel-release-key.asc`. Windows signs with no secret. The workflow's OIDC token is traded for
Azure's through the app registration's federated credential, which
names this repository and the refs that may sign. A nightly is signed by
no certificate, and every file of a release or a nightly has its
SHA-256 in `SHA256SUMS` and an attestation of its build
(RULES.md D1610).

## Publishing

A release's crates are published to [crates.io](https://crates.io) together,
all at its number:

| Crate | Depends on |
|---|---|
| `turborel` | |
| `turborel-jemalloc` | |
| `turborel-icon` | |
| `turborel-lz4`, `turborel-aes`, `turborel-simd`, `turborel-protocol`, `turborel-plugin` | `turborel` |
| `turborel-client` | `turborel`, `turborel-protocol` |
| `turborel-replication` | `turborel` |
| `turborel-server` | `turborel`, `turborel-protocol`, `turborel-replication` |
| `turboreld` | `turborel`, `turborel-server`, `turborel-lz4`, `turborel-simd`, `turborel-aes`, `turborel-jemalloc` by its feature `jemalloc`, on by default, and `turborel-icon` to build |
| `turborel-cli` | `turborel`, `turborel-client`, and `turborel-icon` to build |

`turborel-test-support`, the tests' shared fixtures, and `xtask`, the
checks a change must pass, are not published (`publish = false`).

Every crate carries the license's text. The library's is the repository's
`LICENSE`, and each other crate's folder links to it, which `cargo package`
follows. The release's number is set in each crate's
`Cargo.toml` and in every dependency of one crate on another, which gives
its version beside its path, as crates.io requires.

A release is published from a clean checkout of a pushed commit that has
passed `cargo xtask verify --coverage`, first as a trial, then for good:

```
cargo publish --workspace --exclude xtask --exclude turborel-test-support --dry-run
cargo publish --workspace --exclude xtask --exclude turborel-test-support
```

Cargo publishes the crates in the order of their dependencies and waits
for each to be available before the next that needs it. crates.io limits
how many new crates an account publishes in a while. If the limit stops
you, publish the rest once it allows, each with `-p` and the crate's name,
in the order above. A published version can be yanked, so no new dependency
takes it, but it can't be deleted or published again. A fix is a new
release.
