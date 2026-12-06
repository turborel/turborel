# Full-Text Search Guide

[Contents](README.md)

A support desk keeps its tickets' text and needs the tickets that
mention a problem, whatever their wording's case or accents. This guide
searches them with TEXT_MATCHES *(extension)*, indexes them so a search
reads only the tickets it finds, and then searches them by pattern and
ranks them with CONTAINS and RANK of SQL/MM Full-Text. The
[reference](../sql/08-fulltext.md) gives every rule.

## The tickets

```sql
CREATE SCHEMA AUTHORIZATION ANN;
CREATE TABLE TICKETS (ID INTEGER PRIMARY KEY, SUBJECT VARCHAR(80), BODY VARCHAR(2000));
INSERT INTO TICKETS VALUES
    (1, 'Login fails', 'I can''t log in since the update. The password reset email never arrives.'),
    (2, 'Invoice wrong', 'The March invoice charges twice for the same order.'),
    (3, 'Résumé upload', 'Uploading a résumé as PDF fails with an error.'),
    (4, 'Password rules', 'Which characters may a password hold? The reset page does not say.'),
    (5, 'Refund', 'Please refund the second charge on my invoice.');
COMMIT;
```

```
OK
OK
OK
OK
```

## Searching

TEXT_MATCHES is true of a text that holds every word of the search, in
any order and anywhere in it.

```sql
SELECT ID, SUBJECT FROM TICKETS WHERE TEXT_MATCHES(BODY, 'password reset') ORDER BY ID;
```

```
           ID | SUBJECT
--------------+--------------------------------------------------------------
            1 | Login fails
            4 | Password rules
(2 rows)
```

Words are compared normalized, case folded and accents taken off, so
`RESUME` finds `résumé`.

```sql
SELECT ID FROM TICKETS WHERE TEXT_MATCHES(BODY, 'RESUME pdf');
```

```
           ID
--------------
            3
(1 row)
```

A word is matched as written, not by its stem, so `invoices` finds no
ticket that says `invoice`.

```sql
SELECT ID FROM TICKETS WHERE TEXT_MATCHES(BODY, 'invoice') ORDER BY ID;
SELECT ID FROM TICKETS WHERE TEXT_MATCHES(BODY, 'invoices');
```

```
           ID
--------------
            2
            5
(2 rows)
           ID
--------------
(0 rows)
```

Stop words, as `the` and `can't`, are left out of a search. A search of
stop words alone is true of every text.

```sql
SELECT ID, TEXT_MATCHES(BODY, 'can''t') AS MATCHED FROM TICKETS WHERE ID < 3 ORDER BY ID;
```

```
           ID | MATCHED
--------------+---------
            1 | TRUE
            2 | TRUE
(2 rows)
```

## Indexing

Without an index, a search reads every ticket. An index of the method
`fulltext` *(extension)* keeps each word's tickets, so a search reads
those alone. It is kept up to date as tickets change, and the planner
uses it when it costs less than reading the table, which these few
tickets may not. An index is made outside a transaction, so the
searches' is ended first ([CREATE INDEX](../sql/statements/create-index.md#rules)).

```sql
COMMIT;
CREATE INDEX TICKETS_BODY ON TICKETS (BODY) USING FULLTEXT;
SELECT OPTION_NAME, OPTION_VALUE, VALUE_SOURCE FROM INFORMATION_SCHEMA.INDEX_OPTIONS
    WHERE INDEX_NAME = 'TICKETS_BODY' ORDER BY OPTION_NAME;
COMMIT;
```

```
OK
OK
 OPTION_NAME                                                  | OPTION_VALUE                                                 | VALUE_SOURCE
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 FULLTEXT.B                                                   | 7.5E-1                                                       | DEFAULT
 FULLTEXT.K1                                                  | 1.2E0                                                        | DEFAULT
 FULLTEXT.LANGUAGE                                            | ENGLISH                                                      | DEFAULT
 FULLTEXT.RANKING                                             | BM25                                                         | DEFAULT
 FULLTEXT.STOP_WORDS                                          | DEFAULT                                                      | DEFAULT
(5 rows)
OK
```

A desk of many tickets has its index built on several threads, the
database's workers. Each reads a share of the tickets into their words,
and the words are added in the order one thread reads the tickets, so the
index is the same on any number of threads. EXECUTOR.DEGREE, as the
session sets it, bounds the threads
([CREATE INDEX](../sql/statements/create-index.md)).

```sql
SET EXECUTOR.DEGREE = 2;
CREATE INDEX TICKETS_BODY_2 ON TICKETS (BODY) USING FULLTEXT;
SET EXECUTOR.DEGREE TO DEFAULT;
DROP INDEX TICKETS_BODY_2;
```

```
OK
OK
OK
OK
```

The index finds the rows a search without it finds. Its options choose
how it reads text. A desk whose tickets often say `please` can leave it
out of the index with its own stop words. That builds the index again,
while the table stays open to others. A language the tokenizer does not
know is refused.

```sql
ALTER INDEX TICKETS_BODY SET (FULLTEXT.STOP_WORDS = 'please, the');
ALTER INDEX TICKETS_BODY SET (FULLTEXT.LANGUAGE = KLINGON);
```

```
OK
turborel: SQLCODE -103 (SQLSTATE 42000): FULLTEXT.LANGUAGE is one of the 43 built-in languages or one an extension serves, not KLINGON
```

An index is of one character string or FULLTEXT column.

```sql
CREATE INDEX TICKETS_SUBJECT ON TICKETS (SUBJECT, BODY) USING FULLTEXT;
CREATE INDEX TICKETS_ID ON TICKETS (ID) USING FULLTEXT;
```

```
turborel: SQLCODE -900 (SQLSTATE 0A000): the fulltext index method indexes one character string or FULLTEXT column
turborel: SQLCODE -900 (SQLSTATE 0A000): the fulltext index method indexes one character string or FULLTEXT column
```

## Searching by pattern

TEXT_MATCHES asks for every word. CONTAINS reads a search pattern of
SQL/MM Full-Text [ISO/IEC 13249-2:2002], in which words are written in double quotes and may be
stemmed, joined by `&`, `|` and NOT, or asked to stand near each other.
It gives 1 or 0. A stemmed word finds `invoice` and `invoices` alike,
and NEAR finds `password` a few words from `reset`, in either order.

```sql
SELECT ID, SUBJECT FROM TICKETS WHERE CONTAINS(BODY, 'STEMMED FORM OF "invoices"') = 1 ORDER BY ID;
SELECT ID FROM TICKETS WHERE CONTAINS(BODY, '"password reset" | "refund"') = 1 ORDER BY ID;
SELECT ID FROM TICKETS WHERE CONTAINS(BODY, '"password" NEAR "reset" WITHIN 3 WORDS ANY ORDER') = 1 ORDER BY ID;
```

```
           ID | SUBJECT
--------------+--------------------------------------------------------------
            2 | Invoice wrong
            5 | Refund
(2 rows)
           ID
--------------
            1
            5
(2 rows)
           ID
--------------
            1
            4
(2 rows)
```

RANK scores how well a ticket matches, by BM25 over the index's
statistics, so the desk can show the best few first. With the index,
such a query reads the tickets in rank order and stops after the first
rows.

```sql
SELECT ID, SUBJECT, RANK(BODY, '"invoice" | "charge%"') AS SCORE FROM TICKETS
    WHERE CONTAINS(BODY, '"invoice" | "charge%"') = 1
    ORDER BY RANK(BODY, '"invoice" | "charge%"') DESC FETCH FIRST 2 ROWS ONLY;
```

```
           ID | SUBJECT                                                      |                    SCORE
--------------+--------------------------------------------------------------+--------------------------
            5 | Refund                                                       |     2.6002217094092983E0
            2 | Invoice wrong                                                |      2.468305162708714E0
(2 rows)
```

The [pattern reference](../sql/09-fulltext-patterns.md) has every form
of a pattern, phrases and wild cards, sentences and paragraphs,
sound-alike and misspelled words, and thesauri. The
[reference](../sql/08-fulltext.md) has the FULLTEXT type, which keeps a
document's language with its text, and how ranking can be tuned.

## Searching in parallel

A search of many tickets runs on several threads, as a scan of a table
does ([Parallel queries](../operator/04-settings.md#parallel-queries)).
The index numbers each ticket by its row, so a search is cut into parts
of rows, and each thread reads the tickets of its rows alone, its words'
lists from the first of them on. A read of the best tickets by RANK is
cut so too, each part giving the best of its rows, all ranked by the
statistics the query read, and the parts' best are merged. On a member
of a replica group, parts may be read on the other members too, as each
holds the same tickets under the same rows ([Spreading
queries](../operator/13-spreading.md)). A part ranking by RANK takes the
statistics the query read with it, so a member that holds tickets added
since ranks each ticket as the query's own member does. EXPLAIN shows
the part cut by the rows of the index. The rows are those the search
finds on one thread, and their ranks the same.

```sql
INSERT INTO TICKETS WITH RECURSIVE N (I) AS (VALUES (CAST(6 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 4000)
  SELECT I, 'Printer ' || CAST(I AS VARCHAR(4)),
    'The printer on floor ' || CAST(MOD(I, 9) AS VARCHAR(1)) || CASE WHEN MOD(I, 25) = 0 THEN ' jams on every page.' ELSE ' prints.' END
  FROM N;
COMMIT;
SET EXECUTOR.DEGREE = 2;
SET EXECUTOR.MORSEL_ROWS = 16;
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
SELECT COUNT(*) FROM TICKETS WHERE CONTAINS(BODY, '"jams" & "printer"') = 1 AND ID <> 100;
EXPLAIN SELECT COUNT(*) FROM TICKETS WHERE CONTAINS(BODY, '"jams" & "printer"') = 1 AND ID <> 100;
SET EXECUTOR.DEGREE TO DEFAULT;
SET EXECUTOR.MORSEL_ROWS TO DEFAULT;
SET EXECUTOR.PARALLEL_MIN_ROWS TO DEFAULT;
```

```
OK
OK
OK
OK
OK

----------------------
                  159
(1 row)
 PLAN
--------------------------------------------------------------
 -- bound:
 Project COUNT(*)
   Aggregate group by [] computing [COUNT(*)]
     Filter CONTAINS(TICKETS.BODY, ASSIGN('"jams" & "printer"'), 'TICKETS_BODY') = 1 AND TICKETS.ID <> 100
       Scan ANN.TICKETS
 -- rules: constant_folding
 -- optimized:
 Project COUNT(*)
   Aggregate group by [] computing [COUNT(*)]
     Filter CONTAINS(TICKETS.BODY, CAST('"jams" & "printer"' AS FT_PATTERN), 'TICKETS_BODY') = 1 AND TICKETS.ID <> 100
       Scan ANN.TICKETS
 -- physical:
 Project COUNT(*)
   Parallel  (degree=2, cut by rows of TICKETS_BODY)
     Aggregate group by [] computing [COUNT(*)]
       Filter CONTAINS(TICKETS.BODY, CAST('"jams" & "printer"' AS FT_PATTERN), 'TICKETS_BODY') = 1 AND TICKETS.ID <> 100  (est. rows=145)
         IndexScan ANN.TICKETS using TICKETS_BODY [fulltext]: CONTAINS(TICKETS.BODY, CAST('"jams" & "printer"' AS FT_PATTERN))  (est. rows=160, cost=1388.0)
 -- plan id: 9b6cdb5a03f5c06a
(18 rows)
OK
OK
OK
```

## See also

[Full-Text Search](../sql/08-fulltext.md),
[Full-Text Patterns](../sql/09-fulltext-patterns.md),
[CREATE INDEX](../sql/statements/create-index.md),
[ALTER INDEX](../sql/statements/alter-index.md) and
[Hybrid Search](../sql/15-hybrid-search.md).

Next, [Spatial Guide](02-spatial.md).