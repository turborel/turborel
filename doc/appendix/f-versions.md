# Appendix F: Versions

[Contents](README.md)

## Releases and codenames

A release is numbered MAJOR.MINOR.PATCH. One number covers the library,
the server, the client and the command-line client, which work together
when they are of one release. Each major release has a codename, as may
a minor or patch release that marks a large step. Any other release
carries its predecessor's. A release before 1.0.0 has none.

| Release | Codename |
|---|---|
| 0.y.z | none |
| 1.0.0 | Sprout |

The current release is 0.1.0. While the version is 0.y.z, a minor release
may change SQL, API, protocol and files, and a database made by one minor
release may not open with another. A patch release, as 0.1.0 to 0.1.1,
only fixes. From 1.0.0 a patch fixes, a minor adds,
and only a major release takes away. [VERSIONING.md](../../VERSIONING.md)
says what each may change.

The programs print their release.

```
$ turborel --version
turborel 0.1.0
$ turboreld --version
turborel 0.1.0
```

The client prints it with the server's as it begins, typed at a
terminal.

## Format and protocol versions

The files a database is kept in, the values and index structures stored
in them, and the protocols have version numbers of their own. A version a
release does not know is refused. Before 1.0.0 every one is 1, and a
format may change in a minor release without its version changing, so a
database made by one minor release may not open with another
([VERSIONING.md](../../VERSIONING.md#format-and-protocol-versions) lists
each, with where it is written).

Files grow within their version 1 by features. The log's and catalog's
files, the data file, the catalog image and each object of a store name
the features a reader must know and those it may pass over. A release
opening a file that requires a feature it does not know refuses it with
SQLCODE -916, naming the file and the feature's bit, as a later
release wrote it. A feature a reader may pass over is passed
over.

The native protocol grows within its version 1 by capabilities, each a
name a client asks for and a server grants
([The Native Protocol](../client/05-protocol.md#capabilities)). So a
client and a server of different releases speak what both know. The
capability `database`, a Hello naming the database it is of, is one of
them. A client that names a database of a server of an earlier release
has its connection failed, as that server takes no such field.

The links between the members of a replica group grow within their
version 1 the same way. Each link's first frame offers what the
member's release can carry and names its group, and the link carries
only what both members have, so members of different releases serve one group
([Links between members](../operator/09-replication.md#links-between-members)).
A member of a release that makes no offer is taken to have none of
these and to be of group 0. A member of another group is refused.
