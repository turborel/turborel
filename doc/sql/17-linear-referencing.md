# Linear Referencing

[Contents](README.md)

Linear referencing places things by a distance along a line, such as a
post 25 meters along a road, rather than by coordinates. SQL/MM Spatial
§15 gives the types that do it. A linear referencing method, an ST_LRM,
says how distances are measured. A linear element, such as an
ST_LRCurve, is the line they are measured along. A position expression,
an ST_PositionExp, names an element, a method and a distance, and
locates a point. Read [Spatial Data](10-spatial.md) first for the
geometry types.

The examples on this page are run in order, by the user ANN, who has a
table of roads:

```sql
CREATE SCHEMA AUTHORIZATION ANN;
CREATE TABLE ROADS (ID INTEGER, ROAD ST_LRCURVE, LRM ST_LRM);
```

```
OK
OK
```

## Methods and measures

An ST_LRM is made by its constructor, or read from its well-known text.
An ST_LRMeasure is a measure and, if given, its unit. Their observers are
methods, and a mutator returns a changed copy:

```sql
INSERT INTO ROADS VALUES (0, NULL, NEW ST_LRM(1, 'km', 'absolute', 'metre', ARRAY['posts']));
SELECT LRM.ST_LRMNAME() AS NAME, LRM.ST_LRMTYPE() AS KIND, LRM.ST_UNITOFMEASURE() AS UNIT,
    LRM.ST_LRMNAME('chainage').ST_LRMNAME() AS RENAMED
    FROM ROADS;
SELECT ST_LRMEASURE(2.5, 'foot').ST_UNITOFMEASURE() AS UNIT FROM ROADS;
```

```
OK
 NAME                                                         | KIND                                                         | UNIT                                                         | RENAMED
--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------+--------------------------------------------------------------
 km                                                           | absolute                                                     | metre                                                        | chainage
(1 row)
 UNIT
--------------------------------------------------------------
 foot
(1 row)
```

## Locating a point

A road is an ST_LRCurve of a geometry. Here road 1 runs 100 meters east,
measured by LRM 1 from 0. A position expression of the road, the method
and a distance locates the point 25 meters along, and ST_LRPosition finds
the distance of a point back:

```sql
INSERT INTO ROADS VALUES (1, NEW ST_LRCURVE(1, 1, ST_LRMEASURE(0), CAST(NULL AS VARCHAR(8)),
    CAST(NULL AS ST_STARTVALUE ARRAY[2]), ST_GEOMFROMTEXT('LINESTRING (0 0, 100 0)')), NULL);
SELECT ST_ASTEXT(ROAD.ST_POINT(ST_POSITIONEXP(ROAD, ST_LRMFROMTEXT('LRM LRMID 1, LRMNAME "km", LRMTYPE "absolute", LRMUOM "metre"'),
    ST_DISTANCEEXP(ST_LRMEASURE(25, 'metre'))))) AS AT_25
    FROM ROADS WHERE ID = 1;
```

```
OK
 AT_25
--------------------------------------------------------------
 POINT (25 0)
(1 row)
```

## Vector offsets

A position can lie off its element by up to three offset vectors, an
ST_VectorOffsetExp. It is made of an ARRAY of ST_VECTOR values, and
ST_VECTORS gives them back, or a copy with others:

```sql
SELECT ST_VECTOROFFSETEXP(ARRAY[ST_VECTOR(1e0, 2e0), ST_VECTOR(0e0, 1e0)]) AS OFFSETS FROM ROADS WHERE ID = 1;
SELECT ST_VECTOROFFSETEXP(ARRAY[ST_VECTOR(1e0, 2e0)]).ST_VECTORS(ARRAY[ST_VECTOR(3e0, 4e0, 5e0)]).ST_VECTORS()[1].ST_Z() AS Z
    FROM ROADS WHERE ID = 1;
```

```
 OFFSETS
--------------------------------------------------------------
 VECTOROFFSETS (VECTOR (1 2), VECTOR (0 1))
(1 row)
                        Z
--------------------------
                      5E0
(1 row)
```

## Methods and columns in the catalog

A method defined by ST_DEFINELRM, called by [CALL](statements/call.md),
is a row of ST_INFORMTN_SCHEMA.ST_LRMS
([The Spatial Information Schema](10-spatial.md#the-spatial-information-schema)), and a column registered by
ST_REGISTERLRCOLUMN says which method its elements use. With both, a
position expression may name its element and method by identifier, and
ST_LRPosition measures by the element's default method:

```sql
CALL ST_DEFINELRM('KM', 1, 'ACME', 7, 'LRMID 1, LRMNAME "km", LRMTYPE "absolute", LRMUOM "metre"', 'posts');
CALL ST_REGISTERLRCOLUMN('ANN', 'ROADS', 'ROAD', 1);
SELECT LRM_NAME, LRMID, DESCRIPTION FROM ST_INFORMTN_SCHEMA.ST_LRMS;
SELECT ST_ASTEXT(ROAD.ST_POINT(ST_POSITIONEXP(1, 1, ST_DISTANCEEXP(ST_LRMEASURE(25, 'metre'))))) AS AT_25
    FROM ROADS WHERE ID = 1;
SELECT ROAD.ST_LRPOSITION(ST_POINT(40, 0)).ST_DISTANCEEXP().ST_DISTANCEALONG().ST_MEASURE() AS ALONG
    FROM ROADS WHERE ID = 1;
```

```
OK
OK
 LRM_NAME                                                     |        LRMID | DESCRIPTION
--------------------------------------------------------------+--------------+--------------------------------------------------------------
 KM                                                           |            1 | posts
(1 row)
 AT_25
--------------------------------------------------------------
 POINT (25 0)
(1 row)
                    ALONG
--------------------------
                      4E1
(1 row)
```

ST_UNREGISTERLRCOLUMN and ST_DROPLRM take them away again. A method still
used by a registered column cannot be dropped:

```sql
CALL ST_DROPLRM('KM');
CALL ST_UNREGISTERLRCOLUMN('ANN', 'ROADS', 'ROAD');
CALL ST_DROPLRM('KM');
```

```
turborel: SQLCODE -201 (SQLSTATE 23000): [ISO/IEC 13249-3:2016 (DIS, SC32 N2593) §21.2] ST_LR_COLUMNS: LRM_SUPPORTED: column ROAD of ANN.ROADS is registered with KM
OK
OK
```

## Errors

| SQLSTATE | SQLCODE | When |
|---|---|---|
| 01F82 | warning | The default measure of an element is changed |
| 2FF02 | -301 | An argument is out of its routine's range |
| 2FF03 | -301 | An argument is null |
| 2FF08 | -301 | An element is not of a type that is a linear element |
| 2FF10, 2FF25 | -301 | Values of different SRIDs or coordinate dimensions are mixed |
| 2FF13 | -301 | A measure is divided by zero |
| 2FF14, 2FF89 | -301 | A unit is not one that is supported, or an offset is given without its unit |
| 2FF17 | -301 | A point is empty |
| 2FF22, 2FF24 | -301 | Well-known text or GML is malformed |
| 2FF79 | -301 | A distance is longer than the curve |
| 2FF81 | -301 | A linear referencing method is not valid |
| 2FF83, 2FF88, 2FF90 | -301 | A referent and a position do not fit together, two positions cannot be compared, or a TOWARDS referent has no FROM |
| 2FF84 | -301 | A measure is missing its values |
| 2FF87 | -301 | A position cannot be translated to the method asked for |
| 2FF91 to 2FF95 | -301 | A vector, lateral or vertical offset, or an offset referent, is given where the method does not take it |
| 23000 | -201 | A method still used by a registered column is dropped, or a catalog row would break a constraint of the Spatial Information Schema |

## Standard

The types, their methods and the catalog are those of ISO/IEC
13249-3:2016, SQL/MM Spatial, §15 and §21. The readings taken of the
text are listed in [CONFORMANCE.md](../../CONFORMANCE.md).

## See also

[Spatial Data](10-spatial.md),
[Topology-Geometry](16-topology.md),
[Spatial Networks](18-spatial-networks.md),
[CALL](statements/call.md),
[The Spatial Information Schema](10-spatial.md#the-spatial-information-schema)
