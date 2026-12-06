# Appendix G: Table Options *(extension)*

[Contents](README.md)

This appendix lists each option of a table of the built-in storage
engines, `rowstore` and `columnstore`, as INFORMATION_SCHEMA.TABLE_OPTIONS
lists it. The options whose names begin COLUMNSTORE are the column
store's alone, and the others are both stores'.

A table sets an option by
[CREATE TABLE](../sql/statements/create-table.md) ... WITH ( ... ), and
changes it by [ALTER TABLE](../sql/statements/alter-table.md) SET
( ... ). An option set to DEFAULT takes its default again.

The column *Changed* says how a change is made. In place means the rows
stay as they are. A rebuild makes the table anew and copies its rows, as
ALTER TABLE ... USING does.

| Option | Default | Values | Changed |
|---|---|---|---|
| COLUMNSTORE.BLOOM | none | AT MOST 8 OF THE TABLE'S COLUMNS, BY COMMAS | in place |
| COLUMNSTORE.COMPRESSION | AUTO | ONE OF AUTO, NONE | in place |
| COLUMNSTORE.FREEZE_DELAY | 0 | INTEGER FROM 0 TO 31622400 | in place |
| COLUMNSTORE.FREEZE_ROWS | 0 | INTEGER FROM 0 TO 9223372036854775807 | in place |
| COLUMNSTORE.GROUP_ROWS | 65536 | INTEGER FROM 2048 TO 65536 | in place |
| COLUMNSTORE.IMPRINTS | OFF | ONE OF ON, OFF | in place |
| COLUMNSTORE.LAYOUT | COLUMNS | ONE OF COLUMNS, PAX | in place |
| COLUMNSTORE.LOAD | DEFAULT | ONE OF DEFAULT, TREE, GROUPS | in place |
| COLUMNSTORE.ORDER | none | AT MOST 8 OF THE TABLE'S COLUMNS, BY COMMAS | in place |
| COLUMNSTORE.REWRITE_FRACTION | 0.2 | NUMBER FROM 0 TO 1 | in place |
| COLUMNSTORE.SKETCH | none | AT MOST 8 OF THE TABLE'S COLUMNS, BY COMMAS | in place |
| ENCODINGS | none | ENCODINGS, BY COMMAS | in place |
| OUT_OF_LINE | 0 | INTEGER FROM 0 TO 1073741824 | rebuild |
| STATISTICS.BUCKETS | 100 | INTEGER FROM 1 TO 10000 | in place |
| STATISTICS.REFRESH_FRACTION | 0.1 | NUMBER FROM 0 TO 1000 | in place |
| STATISTICS.REFRESH_ROWS | 50 | INTEGER FROM 0 TO 9223372036854775807 | in place |
| STATISTICS.SAMPLE | 10000 | INTEGER FROM 1 TO 1000000 | in place |
| TRANSACTIONS.HELD_BYTES | 1048576 | INTEGER FROM 4096 TO 1099511627776 | in place |
| TRANSACTIONS.TRACKED_ROWS | 65536 | INTEGER FROM 1 TO 9223372036854775807 | in place |

Each is described in a sentence.

- COLUMNSTORE.BLOOM. The columns, by commas, of which a table of the column store keeps a Bloom filter of each 1024 rows of each group it freezes, so an equality or IN on one skips the rows that cannot hold its values, groups frozen before written again so in the background; none if empty.
- COLUMNSTORE.COMPRESSION. Whether a table of the column store compresses the chunks of the groups it freezes from then on, each in the encoding that takes fewest bytes by AUTO, or its values as they are by NONE.
- COLUMNSTORE.FREEZE_DELAY. The seconds a row of a table of the column store stays as it was written after its commit before it may be frozen, so rows changed soon after are not.
- COLUMNSTORE.FREEZE_ROWS. The rows committed past the last group after which a table of the column store freezes them. Zero means COLUMNSTORE.GROUP_ROWS.
- COLUMNSTORE.GROUP_ROWS. The rows of each group a table of the column store freezes; groups frozen before keep theirs.
- COLUMNSTORE.IMPRINTS. Whether a table of the column store keeps, of the groups it freezes from then on, imprints of each column of exact numbers, datetimes or character strings, of each 64 rows the bins of the group's values they fall in, so a comparison, IN or LIKE prefix skips stretches of rows that cannot match within 1024; ON or OFF.
- COLUMNSTORE.LAYOUT. How a table of the column store lays out the groups it freezes. COLUMNS puts each column's values on pages of their own, so a scan of a few columns reads only theirs. PAX makes each page a range of rows, a chunk of each column on it, so a row read whole reads one page. Groups frozen before are written again so in the background.
- COLUMNSTORE.LOAD. How a load into a table of the column store holding no row past its groups writes its rows. TREE writes them through the table's tree, frozen into groups in the background as any rows. GROUPS writes each batch straight as a frozen group, seen by others once its transaction commits, on the load's own time. DEFAULT writes as GROUPS if the table has no index, no constraint but NOT NULL and no large object column, else as TREE.
- COLUMNSTORE.ORDER. The columns, by commas, by which a table of the column store sorts the rows of each group it freezes, ascending, so a condition on the first skips more of them, groups frozen before sorted again in the background; none, in the order they were written.
- COLUMNSTORE.REWRITE_FRACTION. The share of a frozen group's rows changed, deleted or added to, past which a table of the column store writes the group again with them. Zero means never.
- COLUMNSTORE.SKETCH. The columns, by commas, of which a table of the column store keeps a sketch of each group it freezes, a byte of each row ordered as its value, if the column is VARCHAR and its values are compressed by a table of symbols, so a comparison, IN or LIKE prefix compares the texts of few rows, groups frozen before written again so in the background; none if empty.
- ENCODINGS. The registered encodings, by commas, such as a compression or an encryption with its key (AES-256-GCM:KEY, ChaCha20-Poly1305:KEY), that the table's rows pass through as they are written, in its storage and the log; rows written before a change are read through their own, until the table is sealed again (`turboreld ... reseal`). See [Encryption](../operator/07-encryption.md).
- OUT_OF_LINE. Values of varying width longer than this, in bytes, are kept out of their row's record. Zero means a quarter of a page. A value of one width past 470 bytes, as a VECTOR of hundreds of dimensions, counts as one of varying width ([Storing vectors](../sql/14-vectors.md#storing-vectors)).
- STATISTICS.BUCKETS. The buckets of each column's histogram.
- STATISTICS.REFRESH_FRACTION. The share of the table's rows changed, and STATISTICS.REFRESH_ROWS more, after which its statistics are gathered again, once a plan has read them since.
- STATISTICS.REFRESH_ROWS. The changes past STATISTICS.REFRESH_FRACTION of the rows after which the statistics are gathered again.
- STATISTICS.SAMPLE. The most values of each column the statistics sample, a character string by its first 64 characters, a binary string its first 64 octets, a geometry by its envelope.
- TRANSACTIONS.HELD_BYTES. The bytes of a transaction's changes to the table held in memory, to undo them and check others' reads by; past them, changes are written to a spill area, and a committed one's rows kept as each column's least and greatest value.
- TRANSACTIONS.TRACKED_ROWS. The rows of a transaction's reads, or writes, of the table tracked one by one to check its commit, and its spatial windows; past them, every row is counted, or the windows one rectangle holding them all, which may refuse a commit that need not be.

## The column store

A table of the column store, `CREATE TABLE ... USING COLUMNSTORE`, keeps
the rows written to it as a table of the row store does, each row's
values together. So writing a row and fetching one by its key cost what
they cost there.

Once a group's worth of rows, COLUMNSTORE.GROUP_ROWS, is committed and no
transaction may still see them otherwise, they are frozen. They are
written again as a group with each column's values together, and the
least and greatest of each page of a column's values are kept. The
database freezes rows in the background, soon after they qualify, so no
transaction waits for it. Meanwhile queries read the rows not yet frozen
where they were written.

A query that reads a few columns of many frozen rows reads only those
columns' pages. A condition on a column skips, 1,024 rows at a time, the
values it cannot match. The more of a table's rows are frozen, and the
fewer of its columns a query reads, the faster it reads them.

Each page of a column's values is compressed unless
COLUMNSTORE.COMPRESSION is NONE. The page takes whichever of these
encodings takes fewest bytes, so that it holds more values.

- A value the same throughout is kept once.
- Numbers are kept as their differences from the least.
- A number repeated over consecutive rows is kept once for them all.
- An approximate number written as a decimal of few digits is kept as
  those digits, and is read back exactly as written.
- Character strings alike in their parts, as addresses, names or paths
  are, are kept as codes of those parts. They take far fewer pages than
  plain strings, and are read as fast.
- Few distinct values are kept once each.

A frozen row may be updated or deleted as any other. It is then kept as
rows written are, and its frozen values are not read. Once a fifth of its
group's rows are so (COLUMNSTORE.REWRITE_FRACTION), the group is written
again with them, and the deleted rows are gone from it. Fetching one
frozen row by its key reads a page of each of its columns, so it costs
more than in a table of the row store. COLUMNSTORE.FREEZE_DELAY keeps
rows that are changed soon after they are written from being frozen
while they still are.

### Order

COLUMNSTORE.ORDER sorts the rows of each group as it is frozen, or
written again, by the columns it names. They are sorted ascending, with
nulls where ORDER BY puts them. Each page of the first column's values
then holds a narrow range of them, so a condition on that column skips
most pages. A condition on a column the rows were in the order of before
then skips fewer, and fetching a row by its key costs a little more.

Once the option is set or changed, groups frozen before are written again
in the background, sorted as it says, a few at a time, until every group
is. Meanwhile queries read them in whichever order they are in.

A query ordered by the first columns the option names, each ascending,
reads the rows in that order as it scans them, merging the groups', and
needs no sort. Of an option naming S and G, ORDER BY S and ORDER BY S, G
are such queries. So is one ordered by those columns each descending, as
ORDER BY S DESC or ORDER BY S DESC, G DESC, which reads them in that
order backward. One mixing the two, as ORDER BY S DESC, G, is sorted.
With FETCH FIRST, such a query sorts no more than the first rows it asks
for, of the rows not yet frozen and of each group frozen before the
option was set.

A column the option names cannot be dropped until the option names it no
more. Each column is named as an identifier is, a regular one in any
case and a delimited one in double quotes.

### Bloom filters

COLUMNSTORE.BLOOM keeps a Bloom filter of each 1,024 frozen rows of each
column it names. It holds about 10 bits for each row, from which a query
learns that a value is surely not among those rows, or may be. A
condition `column = value`, or `column IN (...)`, of a column so named
then reads only the rows that may hold one of its values, though they lie
scattered through the table where its least and greatest values skip
none. Of many frozen rows of distinct values in no order, finding one
value reads only the few that may hold it, where without the filters it
reads them all.

With seven probes of 10 bits a row, a value not among the rows is taken
as perhaps among them about once in 120 times. Those rows are then read
and judged as any are. The filters take 1.25 bytes for each row, a sixth
as many again as a column of numbers of 8 bytes plain. So name only the
columns a query looks up by equality. A column of few values, each among
most of the 1,024 rows, gains nothing. Rows not yet frozen are read
without filters.

Once the option is set or changed, groups frozen before are written again
in the background, as for COLUMNSTORE.ORDER, and it names columns as that
option does.

### Imprints

COLUMNSTORE.IMPRINTS, OFF by default, keeps column imprints of each
frozen group's columns of exact numbers, datetimes and character strings.
A group's values of such a column are cut into at most 64 bins of about
as many rows each. Each 64 rows get a word with a bit set for each bin a
value of them falls in. A comparison with a constant, BETWEEN, IN, NOT IN
or a LIKE prefix of the column then skips the stretches of at least 256
rows whose words share no bit with the bins it may match, where the
least and greatest values of 1,024 rows skip none.

Imprints pay on columns whose values come in long stretches, such as
codes of rows written by one source at a time, and for conditions of
values found in few of them. A scan cut into many short stretches costs
more than it saves, which is why the option is off by default. A column
whose values are scattered evenly gets no imprints, as its 64 rows would
fall in most bins. A condition several columns share, and a condition
true of a null, are judged without imprints. The words take a byte for
each 8 rows. Groups frozen before the option is changed keep what they
have, and a query gives the same rows either way.

### Sketches

COLUMNSTORE.SKETCH keeps a column sketch of each frozen group's VARCHAR
columns it names whose values are compressed by a table of symbols, as
texts of many values each are, such as web addresses or names. The
group's values of such a column are cut into at most 255 bins of about as
many rows each, in their order, and a value found often among them gets a
bin of its own. Each row gets a byte, its bin's code.

A comparison with a string, BETWEEN, IN, NOT IN or a LIKE prefix of the
column then keeps or leaves each row by its code alone. It compares with
its constants only the rows of the one bin a constant falls within,
where without the sketch it compares every row. A query gives the same
rows either way, of a column of another collation too, which is judged
without the sketch. A column of a dictionary's texts, of numbers or of
datetimes gets no sketch, as it gains nothing. The codes take a byte for
each row. Once the option is set or changed, groups frozen before are
written again in the background, as for COLUMNSTORE.ORDER, and it names
columns as that option does.

```sql
CREATE TABLE HITS (K BIGINT, URL VARCHAR(100)) USING COLUMNSTORE
  WITH (COLUMNSTORE.SKETCH = 'URL');
SELECT COUNT(*) FROM HITS WHERE URL LIKE 'http://site7.example/%';
```

```
OK

----------------------
                    0
(1 row)
```

Whatever the options, a query judges first, of each group, the condition
that keeps fewest of its rows by the least and greatest values of each
1,024 rows, and by imprints where it has them.

### Conditions

A condition `column LIKE pattern` or `column NOT LIKE pattern` on a
VARCHAR column is judged of the frozen strings where they lie, none read
out to be searched, when the pattern is a constant with no `_` whose
characters other than its `%`s take 253 octets at most. Strings kept as
codes of their parts are matched by their codes, and of few distinct
strings kept once each, each is matched once for all its rows. The
condition is judged after the query's other conditions on the group, and
the other columns are read only of the rows it keeps. A pattern with
`_`, a LIKE under a collation that folds or contracts characters, and a
CHARACTER column are searched as text. A query gives the same rows either
way.

A condition the group's rows were judged by is not judged of them a
second time. Where the conditions keep most rows of a range the range is
read whole, and the query then looks only at the rows they kept. So
EXPLAIN ANALYZE shows the scan of a table of the column store under a
filter giving the rows its conditions kept, and the filter over it
keeping as many where every condition was judged of the group.

### Layout

COLUMNSTORE.LAYOUT says how a frozen group is laid out on its pages.
COLUMNS, the default, puts each column's values on pages of their own. A
query then reads only the pages of the columns it names, which suits
scans of a few columns of many rows. PAX puts on each page a range of the
group's rows, as many as fit, with the values of each column of them
apart on it. A query that reads a row whole, as by its key, then reads
one page where COLUMNS reads one for each column. This costs a scan of a
few columns, which then reads every column's values. Each column's values
are kept in the same encodings either way, and a query gives the same
rows. A row too long for a page with the rest is laid out as COLUMNS
lays it out. Once the option is changed, groups frozen before are
written again in the background, as for COLUMNSTORE.ORDER.

### Memory

Of each frozen group the database keeps in memory only a summary. It
holds the range of rows the group holds, and each column's least and
greatest values and nulls. A query passes over a group whose summary
says no row of it can match, without reading more of it. The rest of
what describes a group, of each 1,024 rows of each column, is read as a
query needs it. Some of it is kept for the queries after, reserved of
MEMORY.BUDGET_BYTES. By default as much is kept as the budget has room
for, and it is given back first when a query, a sort or the pool needs
the memory. COLUMNSTORE.HEADER_CACHE_BYTES set to a number of bytes
bounds it. INFORMATION_SCHEMA.MEMORY_RESERVATIONS lists it as the
headers of frozen row groups, a MiB at a time. What was read longest ago
is given up first, and read again when it is needed.

A query also keeps, of each group it reads whole, which runs of its
rows its condition kept. A later query of the same condition reads only
those runs, and passes over a group that kept none. A group written
again is kept anew, so the rows are always those a query reads without
it. EXECUTOR.CONDITION_CACHE turns this on or off, and
EXECUTOR.CONDITION_CACHE_BYTES bounds it, by default a sixteenth of the
budget. MEMORY_RESERVATIONS lists it as the condition cache, and
INFORMATION_SCHEMA.SERVER shows the groups found in it and not.

### Choosing a store

What a table holds, and what a query of it gives, is the same in either
store. Only how fast each query runs differs. ALTER TABLE ... USING
moves a table to the other, its rows copied. The setting TABLES.ENGINE
gives tables created without USING their store.

Plug-in engines declare options of their own, listed alike.
