# Appendix E: Implementation-Defined Choices

[Contents](README.md)

The standards leave some things to each implementation. These are
Turborel's choices. The sections after the first give those of the SQL
parts and the other standards, each row linked to its entry in
CONFORMANCE.md.

## By clause of the standard

| What | Turborel |
|---|---|
| The character set; its order | Unicode, SQL_TEXT; strings ordered by Unicode scalar value, unless a collation says otherwise |
| LIKE under a collation | by each character's folding; under UNICODE and the collations of languages, each run of the pattern's characters matches a part of the value equal to it |
| The end of a line | `\n` or `\r\n` |
| NUMERIC and DECIMAL of no precision | 18 digits |
| DECIMAL; INTEGER; SMALLINT; BIGINT | as written; NUMERIC(10, 0); NUMERIC(5, 0); NUMERIC(18, 0) |
| FLOAT, REAL, DOUBLE PRECISION | 24 binary digits for FLOAT(p) of p up to 24, else 53; REAL 24; DOUBLE PRECISION and FLOAT 53 |
| DECFLOAT of no precision; the greatest precision | 34 digits; 34 |
| The range of DECFLOAT | an exponent of its leading digit from -6143 to 6144 |
| Rounding to DECFLOAT | half to even |
| An arithmetic result with a DECFLOAT operand | DECFLOAT(34) |
| A DECFLOAT value as text | plain, unless it has more than 34 digits before the point or 6 zeros after it, then in E notation |
| The precision of COUNT, SUM and AVG; their scales | COUNT 18, as BIGINT; SUM 38, of the argument's scale; AVG 38, of the argument's scale and 2 more, at most 38; of DECFLOAT, DECFLOAT(34) |
| A quotient of exact numbers | Of (p1, s1) by (p2, s2), p1 - s1 + s2 integer digits and scale max(6, s1 + p2 + 1), fewer as the integer digits need, truncated |
| A sum, difference or product of exact numbers | the digits its operands' types give, at most 38 |
| A number stored in an exact type of a smaller scale | an exact one or a DECFLOAT truncated; an approximate one rounded |
| Where nulls sort | after every value, so last ascending and first descending |
| The national character set | SQL_TEXT, so NATIONAL CHARACTER is CHARACTER |
| The longest fraction of a second | 6 digits, microseconds |
| An interval's leading field | at most 9 digits |
| The difference of two datetimes | truncated, toward 0, to its least field |
| A session's time zone | the setting SESSION.TIME_ZONE, +00:00 unless set |
| The least and greatest time zone displacements | -12:59 and +14:00 |
| CURRENT_USER, SESSION_USER, SYSTEM_USER | CURRENT_USER the session's authorization identifier, or null in a trigger or routine of a schema a role owns; SESSION_USER and SYSTEM_USER the session's user |
| Who may create a role | the database's owner, and each user it allows by ALTER USER ... CREATE ROLE; holding USER_ADMIN gives no such right |
| The default schema | the session's authorization identifier, until SET SCHEMA |
| The catalog's name | the setting CATALOG.NAME, TURBOREL unless set |
| What a CREATE SCHEMA needs | a session's own schema, its AUTHORIZATION its own identifier or the role it has set |
| Whether a session may SET SESSION AUTHORIZATION | a session begun by the database's owner, to any; any other, only to its own |
| The isolation levels | SERIALIZABLE as itself; REPEATABLE READ as snapshot isolation; READ COMMITTED and READ UNCOMMITTED with a snapshot of each statement |
| A session's end with a transaction open | COMMIT, or ROLLBACK, as the setting SESSION.COMMIT_AT_END says; ROLLBACK once a conflict (TB911) or a rollback (class 40) failed a statement of it, those being the unrecoverable errors [ISO/IEC 9075:1992 §20.1 GR2a] |
| The most savepoints of a transaction | 1,024 |
| The class of a change past the database's storage limit | 53, insufficient resources, a class the standard leaves to the implementation, subclass 100, so CLASS_ORIGIN and SUBCLASS_ORIGIN are not ISO 9075 [ISO/IEC 9075-2:2023 §24.1] |
| ROLLBACK TO SAVEPOINT: cursors, prepared statements, diagnostics | every open cursor closed, one opened before the savepoint too; no prepared statement deallocated; the diagnostics area tells of the ROLLBACK as of any statement |
| The diagnostics area | one condition, of the last statement; MORE is N |
| An SQL-server's name | an address, 'host:port' or a socket's path |
| The databases of an SQL-server *(extension)* | its default, and those its SERVER.DATABASES lists or its program serves, each named by an identifier a client's Hello gives ([Several databases in one server](../operator/03-databases.md#several-databases-in-one-server)) |
| A view | not materialized, its query read into each query that reads it |
| A constraint not named | named for its table, its kind and a number, as `T_PRIMARY1` |
| The null treatment of a UNIQUE constraint or predicate that writes none | NULLS DISTINCT |
| Two rows all null, under NULLS NOT DISTINCT | the same, so a key refuses the second, and UNIQUE is false of them |
| A sequence generator of no type; its bounds unwritten | NUMERIC(18); ascending, 1 to the type's greatest value, descending, its least to -1 |
| The values a crash skips of a sequence generator | at most 1024, those reserved and not given out |
| A recursive query with no fixpoint | refused after EXECUTOR.MAX_ITERATIONS iterations, a million unless the session sets another, 0 for no limit |
| Whether the error of an inessential part of a condition is raised [ISO/IEC 9075:1992 §3.3.4.4] | as the plan reads it. A conjunct of a row another conjunct is false of, or of a row an index, a skipped block or a pruned partition never reads, may go unevaluated. Every row a statement returns or changes has each conjunct evaluated, so its error is raised |
| How a recursive query is evaluated | over every row each iteration, as the standard says, or over only the rows the last iteration added where that gives the same rows |
| The order of a recursive query's rows | as they are found, unless ORDER BY orders them |
| An array type's maximum cardinality written without one; the greatest | 65,535; 65,535 |
| The names of a row's fields made of values, as by ROW(...) | F1, F2 and so on, by place, described as UNNAMED |
| UNNEST's ordinality column | INTEGER |
| A distinct type's source of an exact or an approximate type | NUMERIC of its precision and scale; FLOAT of its precision |
| The SQL-path, where a function's name not qualified is found | the schema of the statement's names, the session's default schema or a schema statement's own |
| A session's transform group of a distinct type | the one its definition makes, so a value goes to and from the host as its source's |
| The order of ARRAY_AGG's elements without ORDER BY | as the rows are read |
| Which identifiers are users | any, of a program's own session; of a server's client, the users the database keeps, each signed into only by the mechanisms it takes, password, certificate or either (RULES.md D2730) |
| JSON_VALUE and JSON_QUERY of no RETURNING | CHARACTER VARYING(32767) |
| A PASSING argument of an interval | cast to CHARACTER VARYING(32767) |
| The JSON text of a context item or a FORMAT JSON argument | parsed WITHOUT UNIQUE KEYS before the path is evaluated, so text that is not JSON is SQLSTATE 22032 whether the path reads it or not |
| Members of one key in JSON text | all kept, in the order written; a member accessor takes the first, `.*` and keyvalue() give all, and none raises an exception |
| A subscript that is not a whole number | truncated toward zero |
| The type of number() | a number's own; of a string, that of the numeric literal it is |
| The type of string() | CHARACTER VARYING(32767) |
| keyvalue()'s `id` | the object's place in the sequence keyvalue() is applied to, from 0 |
| A comparison, like_regex or starts with of one item in error and one that succeeds | True in lax mode, Unknown in strict mode |
| Which error datetime() raises of several items in error | the first item's |
| A path whose evaluation must raise an exception, as `strict $[last+1]` | accepted, the exception raised as it is evaluated |
| An SQL/JSON item as JSON text | no white space between tokens; members in the order kept; only `"`, `\` and control characters escaped; a DECFLOAT without an exponent |
| JSON_OBJECT, JSON_ARRAY, JSON_OBJECTAGG and JSON_ARRAYAGG of no RETURNING | CHARACTER VARYING(32767) |
| A constructor's input of a type it does not keep, as a date | cast to CHARACTER VARYING(32767) |
| An element FORMAT JSON of JSON_ARRAY or JSON_ARRAYAGG | parsed WITHOUT UNIQUE KEYS |
| The order of JSON_ARRAYAGG's elements without ORDER BY | as the rows are read |
| An XML document's DTD | its internal subset read, its entities expanded and its attribute defaults added; no external DTD or external entity read |

## SQL/XML

| What | Turborel | Entry |
|---|---|---|
| The years of XQuery's dates | 0001 to 9999, as SQL's are, else err:FODT0001 | [Limits of XQuery's atomic values](../../CONFORMANCE.md#sqlxml) |
| The fraction of a second of XQuery's times and durations | to the microsecond, more digits dropped | [Limits of XQuery's atomic values](../../CONFORMANCE.md#sqlxml) |
| The range of an XQuery duration | within 128 bits of months or of microseconds, else err:FODT0002 | [Limits of XQuery's atomic values](../../CONFORMANCE.md#sqlxml) |
| The precision of `xs:decimal` and `xs:integer` | any digits up to 1,024, past which an operation overflows with err:FOAR0002. No integer wraps | [The precision of operations](../../CONFORMANCE.md#sqlxml) |
| A quotient of `xs:decimal` values | exact if it ends within 18 digits after the period, or the scale of either operand, and truncated there otherwise | [The precision of operations](../../CONFORMANCE.md#sqlxml) |
| An `xs:decimal` cast to an SQL exact number | its fraction cut to 38 digits | [Limits of XQuery's atomic values](../../CONFORMANCE.md#sqlxml) |
| An identifier's character no XML name holds | written `_xHHHH_`, or `_xHHHHHH_` beyond the Basic Multilingual Plane. Fully escaped, a colon and a leading `xml` are escaped too | [How an application invokes the mappings of names](../../CONFORMANCE.md#sqlxml) |
| An escape `_xHHHH_` of a code point that is no assigned character | kept as it is written, not read as a character | [An escape of no character](../../CONFORMANCE.md#sqlxml) |

## SQL/MM Full-Text

| What | Turborel | Entry |
|---|---|---|
| FT_MaxTextLength and FT_MaxPatternLength | 32,767 characters. A longer text is SQLSTATE 22001 | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| FT_MaxLanguageLength | 32 | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| FT_DefaultLanguage | ENGLISH | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| The languages | the 43 the tokenizer knows, named in English, in any case. Another, an empty or a null one is SQLSTATE 2FF02 | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| FT_MinRankValue and FT_MaxRankValue | 0 and the greatest DOUBLE PRECISION | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| FT_RankDeterminism | NOT DETERMINISTIC. A rank is fixed within a statement, which reads its index's statistics once | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| The relations of a thesaurus a statement takes | at most 65,535 | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| The order of FULLTEXT values | by language, then by text in code point order | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |
| A document of no characters | Contains gives 0 and Rank 0 of every pattern | [Implementation-defined values](../../CONFORMANCE.md#implementation-defined-values) |

## SQL/MM Spatial

| What | Turborel | Entry |
|---|---|---|
| The relationships | exact on the stored binary64 coordinates, except that snap rounding may make a crossing meet a feature within half a unit in the last place | [Readings of the standard](../../CONFORMANCE.md#readings-of-the-standard) |
| ST_3DLocateAlong and ST_3DLocateBetween of a surface or a solid | an empty point | [Readings of the standard](../../CONFORMANCE.md#readings-of-the-standard) |
| SRIDs | labels that need name no defined system. Only a lookup, by ST_Transform or a unit form, needs one | [Readings of the standard](../../CONFORMANCE.md#readings-of-the-standard-1) |
| ST_MaxAngleString and ST_MaxDirectionString | 64 | [Readings of the standard](../../CONFORMANCE.md#readings-of-the-standard-2) |
| ST_MaxTopologyName | 128, the identifier length | [Topology](../../CONFORMANCE.md#implementation-defined-and-implementation-dependent-choices) |
| The identifiers of a topology's nodes, edges and faces | the greatest of the table plus 1. A replaced edge's identifier is never reused | [Topology](../../CONFORMANCE.md#implementation-defined-and-implementation-dependent-choices) |
| The face ST_RemEdgeModFace keeps | the left face | [Topology](../../CONFORMANCE.md#implementation-defined-and-implementation-dependent-choices) |
| ST_CreateTopoGeo's numbering | nodes by position, x then y, and edges in the order its noder finds them | [Topology](../../CONFORMANCE.md#implementation-defined-and-implementation-dependent-choices) |
| ST_MaxNetworkName | 128. A longer name fails on assignment, SQLSTATE 22001 | [Networks](../../CONFORMANCE.md#readings-of-the-standard-4) |

## Vectors

| What | Turborel | Entry |
|---|---|---|
| VECTOR_DISTANCE written with no metric | the metric of an index of the first vector's column, else COSINE | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| A vector as text | shortest round-trip numbers, `[a,b,c]` with no spaces | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| Widening an approximate search | asked again twice as wide, at most 4 times, then the table read exactly | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| The filter strategy | a pre-filter below 1% estimated selectivity, a post-filter above 50%, and an in-filter between | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| TARGET ACCURACY | 90 by default | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| HNSW | M 16, EF_CONSTRUCTION 200, EF_SEARCH 64 | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| IVF | LISTS the square root of the rows, at least 16, and PROBES the fewest lists it measured to meet TARGET ACCURACY, and within a radius every list its covering radius leaves open, or by DOT at least an eighth | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| DiskANN | MAX_DEGREE 64, BUILD_LIST 100, ALPHA 1.2, SEARCH_LIST 100, BEAM_WIDTH 4, and PQ codes of half the dimensions | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| INVERTED | blocks of 128 postings, weights FLOAT32 | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| RERANK_FACTOR | 4 of HNSW and IVF, and DiskANN's whole search list | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| Hybrid search | TOP_N × 4 candidates, and RRF's K 60 | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| The embedding batch | 64 texts, or a model's BATCH_SIZE, and 4,096 texts embedded ahead by the queue | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |
| When the embedding queue runs | after each commit that wrote, and as the database opens, by the job `turborel-embedding` | [Vectors and their indexes](../../CONFORMANCE.md#vectors-and-their-indexes) |

## Property graphs

| What | Turborel | Entry |
|---|---|---|
| An element's identity | ELEMENT_ID the canonical JSON text of its element table's alias and key | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| The default match mode | REPEATABLE ELEMENTS | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| The search limits | MAX_PATH_LENGTH and MAX_PATHS_PER_PARTITION none, MAX_SEARCH_STATES 10,000,000, and ON LIMIT ERROR | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| Parallel search and algorithms | EXECUTOR.GRAPH_THREADS threads, 1 by default. A search is parallel once its estimated states reach GRAPH.PARALLEL_MIN_STATES, 16,384 by default | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| ANY SHORTEST from many starts | MS-BFS of 64 starts at once where their reach covers the graph, else BFS from each start | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| The joins of a rigid pattern | at most 64, and at most 4 whole scans of edge tables of no adjacency index | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| Unrolling a quantifier | of at most 3 iterations within no other, at most 16 rigid patterns | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| GRAPH_ALGO_RUNS | the latest 1000 runs, kept in memory | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |
| An adjacency index's name and DIRECTION | `GRAPH_ALIAS_ADJACENCY` if none is written, and BOTH | [Property graphs](../../CONFORMANCE.md#property-graphs-1) |

[CONFORMANCE.md](../../CONFORMANCE.md) lists each choice with the rule
it is of.
