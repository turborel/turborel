# Vector Guide *(extension)*

[Contents](README.md)

A recipe site keeps an embedding of each recipe, a vector a model made
of its text, so recipes alike in kind have vectors near each other. It
needs the recipes nearest one a reader likes, and the nearest a query's
vector. This guide stores the embeddings in a VECTOR column
*(extension)*, finds the nearest by distance, compares the metrics,
works with the vectors' arithmetic, and defines a distance of the site's
own.
The [reference](../sql/14-vectors.md) gives every rule.

## The recipes

Real embeddings have hundreds of dimensions. These have four, so the
numbers can be read. A column of hundreds or thousands is made and
written the same way, and its long vectors are kept out of line as long
text is ([Storing vectors](../sql/14-vectors.md#storing-vectors)).

```sql
CREATE SCHEMA AUTHORIZATION ANN;
CREATE TABLE RECIPES (ID INTEGER PRIMARY KEY, TITLE VARCHAR(40), EMBEDDING VECTOR(4));
INSERT INTO RECIPES VALUES
    (1, 'Tomato soup', '[0.9, 0.1, 0.0, 0.2]'),
    (2, 'Minestrone', '[0.8, 0.3, 0.1, 0.1]'),
    (3, 'Chocolate cake', '[0.0, 0.1, 0.9, 0.3]'),
    (4, 'Brownies', '[0.1, 0.0, 0.8, 0.4]'),
    (5, 'Green salad', '[0.4, 0.9, 0.0, 0.0]');
COMMIT;
```

```
OK
OK
OK
OK
```

The text is made a vector of the column's type as it is stored. Text
of another dimension count is refused, never cut or padded.

```sql
INSERT INTO RECIPES VALUES (6, 'Bread', '[0.3, 0.3, 0.3]');
```

```
turborel: SQLCODE -301 (SQLSTATE 22000): dimension mismatch: expected 4, got 3
```

## Finding the nearest

A reader liked the tomato soup. The recipes nearest it, by the
Euclidean distance the `<->` operator gives, are the ones to show next.
ORDER BY the distance and FETCH FIRST read every recipe and keep the
nearest.

```sql
SELECT TITLE, EMBEDDING <-> (SELECT EMBEDDING FROM RECIPES WHERE ID = 1) AS DISTANCE FROM RECIPES
    WHERE ID <> 1 ORDER BY DISTANCE FETCH FIRST 3 ROWS ONLY;
```

```
 TITLE                                    |                 DISTANCE
------------------------------------------+--------------------------
 Minestrone                               |       2.6457513166967E-1
 Green salad                              |     9.643650180005846E-1
 Brownies                                 |     1.1532562263894588E0
(3 rows)
```

A search box's text is embedded by the model too, and its vector is
given as a parameter or written as text.

```sql
SELECT TITLE FROM RECIPES ORDER BY EMBEDDING <=> '[0.1, 0.1, 0.9, 0.2]' FETCH FIRST 2 ROWS ONLY;
```

```
 TITLE
------------------------------------------
 Chocolate cake
 Brownies
(2 rows)
```

## Indexing

A site of millions of recipes cannot read each one for every query. A
vector index finds the nearest without reading them all. It is
approximate, and may miss a near row to answer sooner, so a query asks
for its answer with FETCH APPROX, and ORDER BY the distance the index
measures by.

```sql
COMMIT;
CREATE VECTOR INDEX RECIPES_V ON RECIPES (EMBEDDING) USING HNSW WITH (METRIC = 'COSINE');
SELECT TITLE FROM RECIPES ORDER BY VECTOR_DISTANCE(EMBEDDING, '[0.1, 0.1, 0.9, 0.2]', COSINE) FETCH APPROX FIRST 2 ROWS ONLY;
```

```
OK
OK
 TITLE
------------------------------------------
 Chocolate cake
 Brownies
(2 rows)
```

FETCH FIRST without APPROX is always exact, and reads every row. An
index of the method `diskann`, the default, keeps its graph on disk and
suits more vectors than memory holds. `hnsw`, used here, keeps a graph
in memory, `ivf` clusters the vectors into partitions, and `inverted`
keeps sparse vectors. [CREATE
VECTOR INDEX](../sql/statements/create-vector-index.md) has the methods
and how they are tuned. A database reopened does not read its vector
indexes as it opens. Each is read as a query or a write first uses it,
or by the database's maintenance soon after it opens, so the first
search after a start may take longer than the next, and finds the same
rows. A checkpoint writes an `hnsw` graph anew when its changes since
would take longer to replay than the graph to read, so that first read
after a crash takes about as long as after a clean close. A search by words and by vector at once is
[Hybrid Search](../sql/15-hybrid-search.md).

An index may keep its vectors smaller, as codes of a quantizer, by
QUANTIZATION SQ8, PQ or BQ. A search then measures the codes directly
from the query, never turning a code back into a vector, so a smaller
code is also a faster search, and the rows it finds are measured again
exactly before they are returned. SQ8 keeps a byte of each element and
finds nearly all the rows the full vectors find. PQ keeps fewer bytes,
searches at about SQ8's cost, and finds fewer of the nearest. BQ keeps
a bit of each element and is the cheapest by far, as its cost hardly
grows with the vectors' length. It ranks the rows only roughly, so the
search takes twice as many candidates to measure exactly, and its
recall is the lowest of the three. A metric a quantizer cannot measure
its codes by, such as JACCARD or one the site defines, makes the search
turn each code back into a vector, which can cost more than reading
the full vectors. [CREATE VECTOR
INDEX](../sql/statements/create-vector-index.md) has the options.

A large table's vector index is built on several threads, the
database's workers, which read its rows and take their vectors. The
graph is built of them in the order one thread reads them, so the index
is the same on any number of threads. EXECUTOR.DEGREE, as the session
sets it, bounds the threads
([CREATE INDEX](../sql/statements/create-index.md)).

On a replica group the primary logs each link its `hnsw` or `diskann`
graph makes, as a build ends and as each statement inserts or deletes,
and every other member applies them and links nothing of its own. So
each member holds the primary's graph link for link, whatever order its
writers ran in, and so does a database recovered after a crash or
restored from a backup. A member whose graph damage has parted from
the primary's tells it as the warning `index_unfollowed`, builds the
index again, and asks the primary for its whole graph, which it holds
once the primary's answer is replayed. A hybrid index's graph is linked
so too, and its text part is kept from the rows each member replays,
so its searches spread over every member as a full-text index's do.

```sql
COMMIT;
SET EXECUTOR.DEGREE = 2;
CREATE VECTOR INDEX RECIPES_V2 ON RECIPES (EMBEDDING) USING HNSW WITH (METRIC = 'COSINE');
SET EXECUTOR.DEGREE TO DEFAULT;
DROP INDEX RECIPES_V2;
```

```
OK
OK
OK
OK
OK
```

## Choosing a metric

VECTOR_DISTANCE names its metric. COSINE, the default, compares the
vectors' directions alone, so it suits a model whose vectors' lengths
mean nothing. EUCLIDEAN compares their positions, and DOT, the negated
dot product, suits vectors made of length 1. A smaller distance is
always the nearer.

```sql
SELECT TITLE, VECTOR_DISTANCE(EMBEDDING, '[0.9, 0.2, 0.0, 0.1]', COSINE) AS COSINE,
    VECTOR_DISTANCE(EMBEDDING, '[0.9, 0.2, 0.0, 0.1]', EUCLIDEAN) AS EUCLIDEAN,
    VECTOR_DISTANCE(EMBEDDING, '[0.9, 0.2, 0.0, 0.1]', DOT) AS DOT
    FROM RECIPES WHERE ID IN (1, 2, 5) ORDER BY ID;
```

```
 TITLE                                    |                   COSINE |                EUCLIDEAN |                      DOT
------------------------------------------+--------------------------+--------------------------+--------------------------
 Tomato soup                              |     1.162801023930149E-2 |     1.414213612422477E-1 |    -8.499999046325684E-1
 Minestrone                               |    1.6335059691790832E-2 |    1.7320507344417657E-1 |    -7.899999618530273E-1
 Green salad                              |      4.08767021850181E-1 |     8.660253693716803E-1 |    -5.399999618530273E-1
(3 rows)
```

Vectors have no order and no equality, so a query cannot sort, group
or compare them directly.

```sql
SELECT TITLE FROM RECIPES ORDER BY EMBEDDING;
```

```
turborel: SQLCODE -103 (SQLSTATE 42000): ORDER BY orders, groups, compares or keys values of VECTOR(4), which have no order and no equality; VECTOR_EQUALS compares vectors
```

## Working with vectors

The center of a group of vectors is their average. The site's "soups"
are the recipes near the center of the two soups' vectors.

```sql
SELECT FROM_VECTOR(AVG(EMBEDDING)) AS SOUPS FROM RECIPES WHERE ID IN (1, 2);
SELECT R.TITLE FROM RECIPES AS R, (SELECT AVG(EMBEDDING) FROM RECIPES WHERE ID IN (1, 2)) AS S (CENTER)
    ORDER BY R.EMBEDDING <-> S.CENTER FETCH FIRST 3 ROWS ONLY;
```

```
 SOUPS
--------------------------------------------------------------
 [0.85,0.2,0.05,0.15]
(1 row)
 TITLE
------------------------------------------
 Tomato soup
 Minestrone
 Green salad
(3 rows)
```

Arithmetic moves a vector. The tomato soup, less what makes it a soup
and more what makes a dessert, is nearest the desserts. A distance
operator binds less tightly than `+` and `-`, so the sum is measured.

```sql
SELECT R.TITLE FROM RECIPES AS R, RECIPES AS SOUP WHERE SOUP.ID = 1
    ORDER BY R.EMBEDDING <-> SOUP.EMBEDDING - '[0.8, 0, 0, 0]' + '[0, 0, 0.8, 0]' FETCH FIRST 1 ROW ONLY;
```

```
 TITLE
------------------------------------------
 Chocolate cake
(1 row)
```

A vector of length 1 keeps its direction alone. VECTOR_NORMALIZE makes
one, and VECTOR_QUANTIZE keeps a vector in a smaller format, here a
byte of each element.

```sql
SELECT FROM_VECTOR(VECTOR_NORMALIZE(EMBEDDING)) AS UNIT,
    FROM_VECTOR(VECTOR_QUANTIZE(EMBEDDING, INT8, 0.01, 0)) AS BYTES FROM RECIPES WHERE ID = 3;
```

```
 UNIT                                                         | BYTES
--------------------------------------------------------------+--------------------------------------------------------------
 [0,0.104828484,0.94345635,0.31448546]                        | [0,10,90,30]
(1 row)
```

## A distance the site defines

The site weighs the first dimension, savory, twice the others. A
distance function of SQL measures that way, and VECTOR_DISTANCE names
it as it names a metric.

```sql
CREATE VECTOR DISTANCE FUNCTION SAVORY (A VECTOR, B VECTOR) RETURNS FLOAT64 DETERMINISTIC
    PROPERTIES (SYMMETRIC, NON_NEGATIVE) LANGUAGE SQL
    AS 'VECTOR_NORM((A - B) * ''[2, 1, 1, 1]'')';
SELECT TITLE, VECTOR_DISTANCE(EMBEDDING, '[0.9, 0.1, 0.0, 0.2]', SAVORY) AS D FROM RECIPES ORDER BY D, ID;
```

```
OK
 TITLE                                    |                        D
------------------------------------------+--------------------------
 Tomato soup                              |                      0E0
 Minestrone                               |     3.162277340888977E-1
 Green salad                              |     1.2961480617523193E0
 Brownies                                 |      1.802775502204895E0
 Chocolate cake                           |      2.014944076538086E0
(5 rows)
```

[CREATE VECTOR DISTANCE FUNCTION](../sql/statements/create-vector-distance-function.md)
has every rule. The [reference](../sql/14-vectors.md) has sparse
vectors, the other formats, every function and the catalog's views.

## Reading in parallel

A query reading many rows is read on several threads in morsels
([Parallel queries](../operator/04-settings.md#parallel-queries)), and
on a replica group over its other members as well
([Spreading Queries](../operator/13-spreading.md)). A nearest read
through an `inverted` index is cut into parts at rows. Each part gives
its own nearest rows, and the best of them all are the query's, the
rows it gives read on one thread. The site keeps each recipe's tags as
a sparse vector of eight tags, and finds those most like a savory
starter's. Morsels of one row here stand for the many rows a real site
reads.

A nearest read through an `ivf` index is cut at the lists it probes, a
run of them a part, the nearest centroid's first. On a replica group
the primary logs the centroids it trains, and every other member places
its rows by them, so each member's lists hold the same rows and a part
reads the same lists wherever it runs. A part whose condition turns
away a row of its lists, or parts finding fewer rows than asked, make
the query read the index again on one thread, as the index alone would
search more lists then. A quantized index that re-ranks its candidates
reads its nearest rows on one thread. A nearest read through an `hnsw`
or `diskann` index walks the whole graph in every part, once on each
member, and each part keeps the candidates of its share of the rows, so
the parts together give the rows the read gives on one thread. They
share only the fetching and measuring of the candidates, so the read is
run in parts where its walk gives many candidates to re-rank, and on one
thread otherwise. A member whose graph is not the asking member's
declines its parts, and the asking member reads them.

```sql
CREATE TABLE TAGS (ID INTEGER PRIMARY KEY, TAGS VECTOR(8, FLOAT32, SPARSE));
INSERT INTO TAGS VALUES (1, '[8, [0, 3], [1.0, 0.5]]'), (2, '[8, [0, 4], [0.8, 0.9]]'),
    (3, '[8, [1, 5], [1.0, 0.7]]'), (4, '[8, [1, 6], [0.9, 0.4]]'), (5, '[8, [0, 2], [0.6, 1.0]]');
COMMIT;
CREATE VECTOR INDEX TAGS_V ON TAGS (TAGS) ORGANIZATION INVERTED;
SET EXECUTOR.DEGREE = 2;
SET EXECUTOR.MORSEL_ROWS = 1;
SET EXECUTOR.PARALLEL_MIN_ROWS = 0;
SELECT ID FROM TAGS ORDER BY VECTOR_DISTANCE(TAGS, '[8, [0, 2], [1.0, 0.5]]', DOT) FETCH APPROX FIRST 2 ROWS ONLY;
EXPLAIN SELECT ID FROM TAGS ORDER BY VECTOR_DISTANCE(TAGS, '[8, [0, 2], [1.0, 0.5]]', DOT) FETCH APPROX FIRST 2 ROWS ONLY;
```

```
OK
OK
OK
OK
OK
OK
OK
           ID
--------------
            5
            1
(2 rows)
 PLAN
--------------------------------------------------------------
 -- bound:
 Project TAGS.ID
   Limit fetch 2 approx
     Sort VECTOR_DISTANCE(TAGS.TAGS, ASSIGN('[8, [0, 2], [1.0, 0.5]]'), ASSIGN('DOT'))
       Project TAGS.ID, VECTOR_DISTANCE(TAGS.TAGS, ASSIGN('[8, [0, 2], [1.0, 0.5]]'), ASSIGN('DOT'))
         Scan ANN.TAGS
 -- rules: constant_folding
 -- optimized:
 Project TAGS.ID
   Limit fetch 2 approx
     Sort VECTOR_DISTANCE(TAGS.TAGS, TO_VECTOR('[8,[0,2],[1,0.5]]', 8, 'FLOAT32', 'SPARSE'), 'DOT')
       Project TAGS.ID, VECTOR_DISTANCE(TAGS.TAGS, TO_VECTOR('[8,[0,2],[1,0.5]]', 8, 'FLOAT32', 'SPARSE'), 'DOT')
         Scan ANN.TAGS
 -- physical:
 Project TAGS.ID
   Limit fetch 2 approx
     Sort VECTOR_DISTANCE(TAGS.TAGS, TO_VECTOR('[8,[0,2],[1,0.5]]', 8, 'FLOAT32', 'SPARSE'), 'DOT')
       Project TAGS.ID, VECTOR_DISTANCE(TAGS.TAGS, TO_VECTOR('[8,[0,2],[1,0.5]]', 8, 'FLOAT32', 'SPARSE'), 'DOT')
         Parallel  (degree=2, cut by rows of TAGS_V)
           NearestScan ANN.TAGS using TAGS_V [inverted]: VECTOR_DISTANCE(TAGS.TAGS, TO_VECTOR('[8,[0,2],[1,0.5]]', 8, 'FLOAT32', 'SPARSE'), 'DOT')  (first=2, cost=33.0; approximate DOT post-filter, target accuracy=index, search list=index, beam width=index, probes=index, rerank=every candidate by exact distance)
 -- plan id: 739b71e87edd15db
(21 rows)
```

## See also

[Vectors](../sql/14-vectors.md),
[Hybrid Search](../sql/15-hybrid-search.md),
[CREATE VECTOR INDEX](../sql/statements/create-vector-index.md) and
[CREATE VECTOR DISTANCE FUNCTION](../sql/statements/create-vector-distance-function.md).

Next, [XML Guide](05-xml.md).
