# Encryption *(extension)*

[Contents](README.md)

## Keys

An encryption key is 32 bytes, written as 64 hexadecimal digits in a
file of the key directory `--keys` names. The file's name is the key's.

```
$ mkdir keys && openssl rand -hex 32 > keys/MASTER
$ turboreld --dir db --keys keys --set STORAGE.ENCODINGS=LZ4,AES-256-GCM:MASTER
```

STORAGE.ENCODINGS passes every file through its encodings in order, here
LZ4 compression and then AES-256-GCM encryption by the key MASTER. When
it is set as the database is made, as here, the database's data, log and
catalog hold no plaintext. An encrypted database is opened only with its
keys.

```
turboreld: cannot open db: SQLCODE -910 (SQLSTATE TB910): the keyring (none: give turboreld --keys DIR) has no key MASTER
```

Keep the keys apart from the database, and safe. Without them, the
database cannot be read by anyone, its operator included.

While anything of the database is encrypted, the event log tells no
statement's text ([Slow statements](08-diagnostics.md#slow-statements)).

## Ciphers

Two encryptions are served, each named with its key wherever an encoding
is named.

| Encoding | Where it is fast |
|---|---|
| `AES-256-GCM:KEY` | on processors with AES instructions, as most servers' are |
| `ChaCha20-Poly1305:KEY` | in software, on processors without them |

Each authenticates what it encrypts, and where it is kept. Data changed,
moved or encrypted by another key is refused as damaged (SQLCODE -916).
One key may serve both, as each derives keys of its own from it.

## Table encodings

A table's rows may pass through encodings of their own, compressed or
encrypted, set as the table is made or altered by its table option
ENCODINGS ([Appendix G](../appendix/g-table-options.md)).

```sql
CREATE TABLE SECRET (S VARCHAR(40)) WITH (ENCODINGS = 'AES-256-GCM:MASTER');
CREATE TABLE PACKED (S VARCHAR(40)) WITH (ENCODINGS = 'LZ4');
ALTER TABLE PACKED SET (ENCODINGS = 'LZ4,AES-256-GCM:MASTER');
```

```
OK
OK
OK
```

A key not in the key directory is refused. An encrypted table is indexed
only where STORAGE.ENCODINGS encrypts the files too, as an index's keys
are its values.

## Retiring a key

A change of a table's ENCODINGS is made in place. Rows written after pass
through the new encodings, while rows written before keep theirs, and
their key. A key is retired by first naming another in the table's
ENCODINGS.

```sql
ALTER TABLE SECRET SET (ENCODINGS = 'ChaCha20-Poly1305:SPARE');
COMMIT;
```

```
OK
OK
```

Then the table's rows are sealed again by its schema's owner, while the
server runs.

```sql
ALTER TABLE SECRET RESEAL;
COMMIT;
```

```
OK
OK
```

With the server stopped, `turboreld` seals them instead.

```
$ turboreld --dir db --keys keys reseal ANN.SECRET
ANN.SECRET sealed again
```

Either copies the table's rows anew through the encodings it names, and
makes its indexes anew ([ALTER TABLE](../sql/statements/alter-table.md)).
`reseal` commits, and closes the database, which checkpoints it. Once
committed, the rows need the old key no more after a checkpoint follows
(CHECKPOINT.AFTER_CHANGES, CHECKPOINT.AFTER_BYTES,
CHECKPOINT.AFTER_MS, or the database closed). Once each table that named the old key is sealed again, and
checkpointed, its file may leave the key directory.

## The files' formats

STORAGE.ENCODINGS is changed on a running server by the database's
owner, or as the server starts.

```sql
SET DATABASE STORAGE.ENCODINGS = 'LZ4,AES-256-GCM:SPARE';
```

```
OK
```

After the change, the log writes a new segment, the catalog a new file,
and the data file each page it writes again, through the new encodings.
What was written before is read through its own, as every file names
them, so the old key stays in the key directory meanwhile.

The job `turborel-rekey` then writes the data file's other pages again,
from the first to the last. It reads STORAGE.REKEY_BYTES_PER_SECOND of
the file a second, 8 MiB by default, and 0 pauses it. Once no page is
left it takes a checkpoint, which drops the log's old segments. Every
file is then in the new formats, which the event log tells once as
`formats_settled` ([Diagnostics](08-diagnostics.md)), and the old key may
leave the key directory. INFORMATION_SCHEMA.FILE_FORMATS shows the owner
what is still behind meanwhile.

```sql
SELECT KIND, IS_SETTLED, BEHIND FROM INFORMATION_SCHEMA.FILE_FORMATS;
```

```
 KIND    | IS_SETTLED |               BEHIND
---------+------------+----------------------
 DATA    | YES        |                    0
 LOG     | YES        |                    0
 CATALOG | YES        |                    0
(3 rows)
```

Here every file is settled. While the job is at work, the data file
shows NO, and the pages still behind. BEHIND counts the pages of the data file not yet looked at, the log's
segments in other formats, and the catalog's file if it is behind. A
crash, or the database closed, leaves the pages written again as they
are. The job goes on from the first page as the database opens, looking
at the pages written again without writing them. On a database no server
holds, `turboreld rekey` does it all at once.

```
$ turboreld --dir db --keys keys --set STORAGE.ENCODINGS=LZ4,AES-256-GCM:SPARE rekey
the files are written in the encodings LZ4,AES-256-GCM:SPARE, the checksum's own key
```

A table's own encodings (ENCODINGS, above) are the table's, and its rows
are sealed again by `reseal`, not by the sweep. A plug-in's own files,
under `plugins/`, and the log a replica keeps of its group are not
written again.

## Checksums

Every block and page of the database's files carries a checksum, of the
hash function STORAGE.CHECKSUM names as the database is made. The
default is XXH3_64, which finds damage, not a forger. `turboreld`
computes XXH3_64 and CRC-32/ISCSI on the processor's vector and CRC
instructions where it has them, and the checksums are the same as the
portable code makes, so a file reads on any machine. Three
cryptographic ones are served.

| STORAGE.CHECKSUM | What it stops |
|---|---|
| `SHA-256` | damage, and changes made without the checksums written again |
| `SHA-512` | the same, its checksums of 512 bits |
| `HMAC-SHA-256` | a forger without its key, `--checksum-key NAME` of `--keys` |

```
$ turboreld --dir db --keys keys --checksum-key MASTER --set STORAGE.CHECKSUM=HMAC-SHA-256
```

A database checksummed with HMAC-SHA-256 is opened only with
`--checksum-key` naming a key of the key directory. Without one, it is
refused, its hash function not given (SQLCODE -910, `checksummed with
hash function 12 (HMAC-SHA-256), which is not given`). Each file names
the key its checksums were made with, which the key directory must hold.
A key missing from it refuses the file (SQLCODE -910). A key whose bytes
changed fails the checksums, so the database is refused as damaged
(SQLCODE -916). The key that checksums are made with is changed as the
encodings are.

```sql
COMMIT;
SET DATABASE STORAGE.CHECKSUM_KEY = 'SPARE';
```

```
OK
OK
```

The old key is needed until `turborel-rekey` has written every page
checksummed with it again ([The files' formats](#the-files-formats)). An
encryption authenticates what it encrypts already, so the checksum
matters most to files not encrypted.

### Hash functions

STORAGE.CHECKSUM may name any of the hash functions built in.

| Name | Digest | |
|---|---|---|
| `XXH3_64` | 8 bytes | the default; xxHash's XXH3, 64 bits |
| `XXH3_128` | 16 bytes | XXH3, 128 bits |
| `CRC-32/ISCSI` | 4 bytes | CRC-32C |
| `CRC-32/ISO-HDLC` | 4 bytes | the CRC-32 of zip and Ethernet |
| `CRC-64/ECMA-182`, `CRC-64/XZ`, `CRC-64/NVME` | 8 bytes | the 64-bit CRCs |

```
$ turboreld --dir db --set STORAGE.CHECKSUM=CRC-32/ISCSI
```

The engine's hash tables, Bloom filters, hash partitions and sketches
hash by xxHash too, its values the reference implementation's on every
machine, so a file hashed on one reads on any other. XXH3's loops over
long inputs are kernels too. `turboreld` registers those of the crate
`turborel-simd`, which run them on SSE2, AVX2, AVX-512 or NEON, whichever
the processor has, to the same values. EXECUTOR.KERNELS = 'PORTABLE' sets
them aside for a session's statements in the executor. A column store
table keeps the kernels registered, which it takes as it opens.

```sql
SET EXECUTOR.KERNELS = 'PORTABLE';
```

```
OK
```

xxHash is Yann Collet's, under the BSD 2-Clause license, which a binary
distribution of Turborel reproduces.

```
xxHash - Extremely Fast Hash algorithm
Copyright (C) 2012-2023 Yann Collet

BSD 2-Clause License (https://www.opensource.org/licenses/bsd-license.php)

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

   * Redistributions of source code must retain the above copyright
     notice, this list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above
     copyright notice, this list of conditions and the following disclaimer
     in the documentation and/or other materials provided with the
     distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## See also

- [Running the Server](02-turboreld.md)
- [ALTER TABLE](../sql/statements/alter-table.md)
- [Appendix G: Table Options](../appendix/g-table-options.md)
- [Appendix C: Settings](../appendix/c-settings.md)
