# Appendix A: SQLSTATE and SQLCODE

[Contents](README.md)

Every statement completes with an SQLSTATE, five characters, and an
SQLCODE, a number. The client shows both of an error or a warning, as in
`turborel: SQLCODE -103 (SQLSTATE 42000): ...`. In a program,
[GET DIAGNOSTICS](../sql/statements/get-diagnostics.md) reads them.

## SQLSTATE values

An SQLSTATE is a class, its first two characters, and a subclass, the
other three. Subclass 000 is the class alone. Class 00 is success, 01 a
warning and 02 no data. Any other class is an exception, and the
statement is undone.

The classes are those of ISO/IEC 9075. The SQL/MM parts add subclasses
F01 to F98 to class 2F, SQL routine exception, and to class 01 for their
warnings. Full-Text and Spatial each give 2FF01 to 2FF03 a meaning of its
own, and the routine that raises one tells which part it is of. A class
beginning with T is implementation-defined, and class TB is Turborel's
own. So is every subclass that begins with T, as 01T01, 23T01 or 38T01,
whatever its class. A class beginning with a digit from 5 to 9 is
implementation-defined too, and Turborel uses class 53, of insufficient
resources, alone, for 53100, a change past the database's storage limit
or a member's of its group.
These are extensions, and are not marked one by one.
A SIGNAL statement may raise any SQLSTATE a program chooses.

| SQLSTATE | Condition |
|---|---|
| 00000 | Successful completion |
| 01001 | Warning: cursor operation conflict |
| 01002 | Warning: disconnect error |
| 01003 | Warning: null value eliminated in set function: a set function left out a null |
| 01004 | Warning: string data, right truncation: a string cut to fit a parameter, or by CAST |
| 01005 | Warning: insufficient item descriptor areas: DESCRIBE of more than an SQL descriptor area's occurrences |
| 01006 | Warning: privilege not revoked |
| 01007 | Warning: privilege not granted |
| 01009 | Warning: search condition too long for the Information Schema |
| 0100A | Warning: query expression too long for the Information Schema |
| 0100F | Warning: statement too long for the Information Schema, of a trigger's action, a method's or a routine's body |
| 01010 | Warning: column cannot be mapped: XMLMAP left out a column the user may read, whose type does not map to XML |
| 01F01 | SQL/MM Spatial warning: invalid position: a method of a position given one outside the value, its result null |
| 01F82 | SQL/MM Spatial warning: changing default measure may invalidate position expressions using this linear element |
| 01T01 | Warning: the transaction active was rolled back by a Reset or a ChangeUser of the native protocol, told as a notice |
| 01T02 | Warning: an optimizer rule of an extension was skipped, as it failed or gave a plan not valid; the statement was planned without it |
| 01T03 | Warning: a user's default role was passed over as its session began, as granted to it or to PUBLIC no more; the session began with no role, told as a notice |
| 01W61 | Warning: a GRAPH_TABLE's search ended at a limit ON LIMIT TRUNCATE, its rows those of the paths found (GRF-0061) |
| 02000 | No data |
| 07000 | Dynamic SQL error |
| 07001 | Dynamic SQL error: the arguments do not match the dynamic parameters |
| 07002 | Dynamic SQL error: the INTO clause does not match the columns |
| 07003 | Dynamic SQL error: a cursor specification cannot be executed |
| 07004 | Dynamic SQL error: a USING clause is needed for the dynamic parameters |
| 07005 | Dynamic SQL error: a prepared statement is no cursor specification |
| 07006 | Dynamic SQL error: restricted data type attribute violation: a value of a type not cast to its parameter's or item's, or a string longer than the longest of its kind given for a dynamic parameter |
| 07007 | Dynamic SQL error: an INTO clause is needed for the columns |
| 07008 | Dynamic SQL error: invalid descriptor count: COUNT less than 0 or more than the occurrences |
| 07009 | Dynamic SQL error: invalid descriptor index: an item number not of the occurrences |
| 0700C | Dynamic SQL error: undefined DATA value: DATA got of an item of a row, or of an array's or a multiset's element |
| 0700D | Dynamic SQL error: invalid DATA target: DATA set of an item of a row, or of an array's or a multiset's element |
| 0700E | Dynamic SQL error: invalid LEVEL value: a LEVEL set out of order with the items before it |
| 0700G | Dynamic SQL error: invalid pass-through surrogate value, a polymorphic table function's surrogate that stands for no row of its table |
| 0700H | Dynamic SQL error: PIPE ROW not during PTF execution |
| 08000 | Connection exception |
| 08001 | Connection exception: the client cannot connect |
| 08002 | Connection exception: connection name in use |
| 08003 | Connection exception: connection does not exist |
| 08004 | Connection exception: the server refused the connection, as past SERVER.MAX_CONNECTIONS or its user's CONNECTION LIMIT, a client in the clear where the server takes TCP over TLS alone, a protocol version other than 1, or a database the Hello names that the server does not serve or is closing |
| 08006 | Connection exception: connection failure |
| 08007 | Connection exception: transaction resolution unknown: a commit in doubt, its commit record not synced, or a replica's journal write of it failed after it may have reached the disk; decided when the database is opened again from its log; a client never runs the commit again on its own, and the application decides |
| 08T01 | Connection exception: refused, not to be retried, as the node's operator holds the database REFUSED; its message is the operator's, and a client tries no other host |
| 08T02 | Connection exception: refused while the database is opened again in place, as a replica's node starts, is deposed or takes over, or while a replica's database made anew, or whose log was lost, awaits its group's state; made again once it is open or the state is installed, which a client does on its own within its connect timeout |
| 08T03 | Connection exception: sent on, as the node of a cluster that took the connection does not write the range it names, or as no range holds a key after a step was sent on as far as it may go; a connection's detail is the host and port of the node that writes the range, which a client connects to next *(extension)* |
| 08T04 | Connection exception: refused, not to be retried, as the range of a cluster that took the connection keeps bounds and the client did not ask for the capability `range`, as one of an earlier release does not, so it would write keys the range no longer holds *(extension)* |
| 08T05 | Connection exception: refused, as the node of a cluster that took the connection serves several ranges and has no default range, CLUSTER.DEFAULT_RANGE, and the connection names no range and no database; its message names the ranges the node serves, and a client names one, its database, or the node's own database NODE *(extension)* |
| 09000 | Triggered action exception: a trigger's action failed; the message gives the trigger, the triggers whose actions it was nested in, and the SQLSTATE and message of the failure, each told once |
| 0A000 | Feature not supported: valid SQL Turborel does not process |
| 0A001 | Feature not supported: multiple server transactions |
| 0D000 | Invalid target type specification: TREAT of a value whose most specific type is not the target's or below it |
| 0F001 | Locator exception: invalid specification: a large object locator freed, of a transaction that ended, or never given |
| 0K000 | Resignal when handler not active, a RESIGNAL outside a handler |
| 0N002 | SQL/XML mapping error: invalid XML character: XMLCAST, XMLELEMENT, XMLFOREST, XMLPI or XMLTEXT of a string holding a character no XML 1.1 character |
| 0P000 | Invalid role specification, SET ROLE of a role not granted to the user or to PUBLIC, or of a value naming no role |
| 0S000 | Invalid transform group name specification, SET TRANSFORM GROUP of text that is no group name |
| 0W000 | Prohibited statement encountered during trigger execution: a savepoint statement in a procedure a trigger's action calls; told in the message of the 09000 it raises |
| 0W001 | Prohibited statement encountered during trigger execution: modify table modified by data change delta table, an AFTER trigger's change of the subject table of a FINAL TABLE; told in the message of the 09000 it raises |
| 0Z002 | Diagnostics exception, stacked diagnostics accessed without active handler, GET STACKED DIAGNOSTICS outside a handler |
| 10000 | XQuery error: XMLDOCUMENT of a value holding an attribute standing alone; XMLCAST of text that is no value of the XML Schema type cast to, or of more than one atomic value; XMLELEMENT of an attribute after other content, or of two attributes of one name; any static, type or dynamic error of a query XMLQUERY, XMLEXISTS or XMLTABLE evaluates, or static error of the library module CREATE XQUERY MODULE registers, its message naming the error's code, as err:XPST0008 |
| 20000 | Case not found for case statement, a CASE statement of no WHEN that matches and no ELSE |
| 21000 | Cardinality violation: a subquery of one row gave more, or ELEMENT a multiset of more than one element |
| 22000 | Data exception: a path's `%` of an approximate number or one with a fraction; vectors of other dimension counts or formats |
| 22001 | String data, right truncation: a string too long for its type, JSON_QUERY's JSON text longer than its returned type whatever ON ERROR says among them; FROM_VECTOR of a vector whose text is longer than a character string |
| 22002 | Null value, no indicator parameter |
| 22003 | Numeric value out of range: a value that does not fit its type, given as a parameter, cast from text, as the text of more digits than the maximum precision, or computed; a number of JSON text of more than 34 significant digits among them, wherever JSON text is read, IS JSON too; a vector element out of its format's range, NaN or infinite, or a vector distance that overflows |
| 22004 | Null value not allowed: a null name of a member of JSON_OBJECT or JSON_OBJECTAGG |
| 22005 | Error in assignment |
| 22007 | Invalid datetime format |
| 22008 | Datetime field overflow |
| 22009 | Invalid time zone displacement value |
| 2200B | Escape character conflict: SIMILAR's escape `:` in a pattern of a character set identifier |
| 2200C | Invalid use of escape character: SIMILAR's escape, one of the characters its pattern gives a meaning, written alone in the pattern |
| 2200D | Invalid escape octet: an octet LIKE's escape octet not of one octet |
| 2200E | Null value in array target: an element assigned of a null array |
| 2200H | Sequence generator limit exceeded: NEXT VALUE FOR of a generator of NO CYCLE past its last value |
| 2200L | Not an XML document: a value stored in, or cast to, an XML(DOCUMENT) type that is no document, or XMLSERIALIZE DOCUMENT of one; or the document of CREATE XML SCHEMA the null value or an XML value that is no document |
| 2200M | Invalid XML document: XMLPARSE DOCUMENT of text that is no well-formed document, or CREATE XML SCHEMA of one; XMLVALIDATE DOCUMENT of a value that is no document |
| 2200N | Invalid XML content: XMLPARSE CONTENT of text that is no well-formed content, or content XMLELEMENT or XMLFOREST maps to XML that is none; XMLVALIDATE CONTENT of a value that is not one document node |
| 2200Q | Multiset value overflow: a multiset of more than 65,535 elements |
| 2200R | XML value overflow: XMLAGG of values holding more than 64 MiB together |
| 2200S | Invalid comment: XMLCOMMENT of text holding two hyphens together, ending with one, or holding a character no XML 1.1 character |
| 2200T | Invalid processing instruction: XMLPI of text holding '?>' |
| 2200U | Not an XQuery document node: a value stored in, or cast to, an XML(CONTENT) type that is not one document node |
| 2200V | Invalid XQuery context item: XMLQUERY, XMLEXISTS or XMLTABLE passed a context item of more than one item |
| 2200W | XQuery serialization error: an XML value with no serialization, as an attribute standing alone, serialized or sent to a client |
| 22011 | Substring error |
| 22012 | Division by zero, of a vector among them |
| 22013 | Invalid preceding or following size in window function: a frame's offset negative or null |
| 22014 | Invalid argument for NTILE function: a number of tiles below 1 |
| 22015 | Interval field overflow |
| 22016 | Invalid argument for NTH_VALUE function: a row below 1 |
| 22018 | Invalid character value for cast, text that is no vector among them |
| 22019 | Invalid escape character: an escape of LIKE or SIMILAR not of one character |
| 2201B | Invalid regular expression: a pattern of SIMILAR that is no regular expression |
| 2201E | Invalid argument for natural logarithm: LN of 0 or below |
| 2201F | Invalid argument for power function: POWER of 0 to a negative power, or of a negative number to a power not whole; SQRT of a negative number |
| 2201G | Invalid argument for width bucket function: WIDTH_BUCKET of a count of buckets below 1, or of equal bounds |
| 2201H | Invalid row version: a row of a system-versioned table changed whose system-time start is later than the transaction's timestamp |
| 2201J | XQuery sequence cannot be validated: XMLVALIDATE SEQUENCE of an atomic value, an attribute or a text node |
| 2201K | XQuery document node cannot be validated: XMLVALIDATE of a document node with a text child |
| 2201L | No XML schema found: XMLVALIDATE of no ACCORDING TO of an element whose namespace has no registered XML Schema the user may use |
| 2201M | Element namespace not declared: an element clause names a namespace its registered XML Schema has not |
| 2201N | Global element not declared: an element clause names an element its registered XML Schema does not declare |
| 2201P | No XML element with the specified QName: XMLVALIDATE of an element not of the name its element clause gives |
| 2201Q | No XML element with the specified namespace: XMLVALIDATE of an element not of the namespace its element clause gives |
| 2201R | Validation failure: XMLVALIDATE, or CAST BY VALUE to a type of XMLSCHEMA, of an element not valid; a value no validation made stored in, or cast to, a type of XMLSCHEMA |
| 2201S | Invalid XQuery regular expression: a pattern no XQuery regular expression |
| 2201T | Invalid XQuery option flag: a flag of a character none of s, m, i, x and q |
| 2201U | Attempt to replace a zero-length string: TRANSLATE_REGEX of a match of no characters, or of a pattern that matches the empty string |
| 2201V | Invalid XQuery replacement string: a `$` before no digit, or a `\` before neither `$` nor `\` |
| 2201W | Invalid row count in fetch first clause: a count of FETCH FIRST below 1, or null, or a percentage of the rows whose count is |
| 2201X | Invalid row count in result offset clause: an offset below 0, or null |
| 22020 | Invalid period value: a period whose start is not before its end |
| 22021 | Character not in repertoire: a character large object a client writes by its locator whose octets are not UTF-8 |
| 22022 | Indicator overflow |
| 22025 | Invalid escape sequence |
| 22027 | Trim error |
| 2202A | Null value in field reference: a field of a null row assigned |
| 2202D | Null value substituted for mutator subject parameter: an attribute of a null structured value assigned |
| 2202E | Array element error: an element referenced not of the array, or an array trimmed of more elements than it has; VECTOR_ELEMENT or VECTOR_SLICE outside the vector, or VECTOR_TO_ARRAY of more elements than an array holds |
| 2202F | Array data, right truncation: an array, or a multiset cast to an array, of more elements than its target's maximum cardinality |
| 2202J | Invalid argument for row pattern navigation function: a logical or physical offset of PREV, NEXT, FIRST or LAST below 0, or null |
| 2202K | Skip to non-existent row: AFTER MATCH SKIP TO a variable no row of the match is mapped to |
| 2202L | Skip to first row of match: AFTER MATCH SKIP TO a variable whose row it names is the match's first |
| 2202V | Non-Boolean SQL/JSON item: a path's boolean() of an item neither a truth value nor a string |
| 2202W | Non-date SQL/JSON item: a path's date() of an item that is no string |
| 2202X | Non-string SQL/JSON item: a path's string() of an array, an object or the SQL/JSON null |
| 2202Y | Non-time SQL/JSON item: a path's time() of an item that is no string, or time_tz() of one neither a string nor a number |
| 2202Z | Non-timestamp SQL/JSON item: a path's timestamp() of an item that is no string, or timestamp_tz() of one neither a string nor a number |
| 22030 | Duplicate JSON object key value: JSON_OBJECT or JSON_OBJECTAGG WITH UNIQUE KEYS of two members of one name |
| 22031 | Invalid argument for SQL/JSON datetime function: a path's datetime() of an item that is no character string, or of a string that is no date, time or timestamp, or that its template does not read |
| 22032 | Invalid JSON text: a context item or PASSING argument of JSON_EXISTS, JSON_VALUE or JSON_QUERY, or a value FORMAT JSON of a constructor, that is no JSON text, or an item JSON_QUERY serializes that has none, as a datetime, or a parent's item of no JSON text chained to JSON_TABLE's NESTED COLUMNS under ERROR ON ERROR |
| 22033 | Invalid SQL/JSON subscript: an array subscript of a path that is not one number, or in strict mode outside the array |
| 22034 | More than one SQL/JSON item: JSON_VALUE, or JSON_QUERY without a wrapper, of a path that gives two items or more |
| 22035 | No SQL/JSON item: JSON_VALUE or JSON_QUERY of ERROR ON EMPTY, of a path that gives no item |
| 22036 | Non-numeric SQL/JSON item: a path's double(), bigint(), integer(), decimal() or number() of an item neither a number nor a string, or ceiling(), floor() or abs() of one no number |
| 22037 | Non-unique keys in a JSON object: JSON text WITH UNIQUE KEYS of an object of a key twice, as a value FORMAT JSON of JSON_OBJECT WITH UNIQUE KEYS |
| 22038 | Singleton SQL/JSON item required: an operand of a path's arithmetic that is not one number |
| 22039 | SQL/JSON array not found: an array accessor, or in strict mode size(), of an item that is no array |
| 2203A | SQL/JSON member not found: in strict mode, a member accessor of an item that is no object with the member |
| 2203B | SQL/JSON number not found: a path's sign of an item that is no number |
| 2203C | SQL/JSON object not found: in strict mode, `.*` of an item that is no object |
| 2203D | Too many JSON array elements: JSON_ARRAY or JSON_ARRAYAGG of more than 1,048,576 elements |
| 2203E | Too many JSON object members: JSON_OBJECT or JSON_OBJECTAGG of more than 1,048,576 members |
| 2203F | SQL/JSON scalar required: JSON_VALUE of an array or an object |
| 2203G | SQL/JSON item cannot be cast to target type: JSON_VALUE of an item whose type does not cast to the returned type, as true to INTEGER |
| 22W34 | Data exception: a CHEAPEST selector's COST of an edge that is negative or no number (GRF-0034) |
| 23000 | Integrity constraint violation |
| 23001 | Integrity constraint violation: restrict violation, a row deleted or re-keyed that a FOREIGN KEY of RESTRICT references |
| 23T01 | Integrity constraint violation: no partition holds the row, of a partitioned table, or a partition's bound does not hold a row written to it or attached |
| 24000 | Invalid cursor state |
| 25000 | Invalid transaction state |
| 25001 | Invalid transaction state: active SQL-transaction, of SET ROLE |
| 25006 | Invalid transaction state: read-only SQL-transaction, of TRUNCATE TABLE and MERGE, and of every change while DATABASE.READ_ONLY is ON; other changes in a READ ONLY transaction are 25000 |
| 25007 | Schema and data statement mixing not supported, of a transaction over ranges whose branch on another range would change both definitions and rows |
| 26000 | Invalid SQL statement name |
| 27000 | Triggered data change violation: a row changed twice by referential actions |
| 27001 | Triggered data change violation: modify table modified by data change delta table, a referential action's change of the subject table of a FINAL TABLE |
| 28000 | Invalid authorization specification |
| 28T01 | Invalid authorization specification: a client's certificate, verified and of the user named, was issued before the user's certificate cutoff, ALTER USER ... REFUSE CERTIFICATES ISSUED BEFORE. SQLCODE -919 |
| 28T02 | Invalid authorization specification: a cluster node's certificate binds it, or binds the node asked, to other ranges than the one a request or CLUSTER.RANGES names, names no role that asks the request or another role than the node's own, asks as a page node's seed a claim of a range a writer has claimed or an append or sync under a claim no seed took there, or, CLUSTER.CERTIFICATES CLOSED, names no role, or of a compute node or follower no range ([Cluster](../operator/14-cluster.md#certificates)). SQLCODE -104 |
| 2B000 | Dependent privilege descriptors still exist |
| 2D000 | Invalid transaction termination: COMMIT or ROLLBACK while an ATOMIC compound statement runs |
| 2E000 | Invalid connection name |
| 2F002 | SQL routine exception: modifying SQL-data not permitted, of a plug-in's procedure that does not say MODIFIES SQL DATA |
| 2F005 | SQL routine exception: function executed no return statement, of a function whose body is no RETURN |
| 2FF01 | SQL/MM Full-Text exception: invalid search expression, a pattern not of the [pattern language](../sql/09-fulltext-patterns.md) |
| 2FF02 | SQL/MM Full-Text exception: invalid language specification, a language null, empty or unknown; of a spatial routine, SQL/MM Spatial exception: invalid argument |
| 2FF03 | SQL/MM Full-Text exception: effectively empty search expression, every word of the pattern a stop word; of a spatial routine, SQL/MM Spatial exception: null argument |
| 2FF04 | SQL/MM Spatial exception: invalid intersection matrix: ST_RELATE's matrix not nine of `T`, `F`, `0`, `1`, `2` and `*` |
| 2FF05 | SQL/MM Spatial exception: duplicate value: two rows of a shortest path's table of one identifier |
| 2FF06 | SQL/MM Spatial exception: element is an empty set: a compound curve's or surface's part empty |
| 2FF07 | SQL/MM Spatial exception: null exterior ring: a polygon's or a triangle's ring missing |
| 2FF08 | SQL/MM Spatial exception: element is not a valid type: a value not of the type it is assigned or cast to, or a solid's shell of another type |
| 2FF09 | SQL/MM Spatial exception: element is a null value: an array's element, or an arc's point, null |
| 2FF10 | SQL/MM Spatial exception: mixed spatial reference systems: a network's geometry of another SRID |
| 2FF11 | SQL/MM Spatial exception: non-contiguous curves: a compound curve whose parts do not meet end to start |
| 2FF12 | SQL/MM Spatial exception: curve value is not a linestring value: a polygon's exterior ring given a curve that is not a line string |
| 2FF13 | SQL/MM Spatial exception: attempted division by zero, of an angle or a linear referencing routine |
| 2FF14 | SQL/MM Spatial exception: unsupported unit specified: a unit not a linear unit of ST_UNITS_OF_MEASURE, or an SRID's system of no linear unit |
| 2FF15 | SQL/MM Spatial exception: failed to transform geometry: ST_TRANSFORM of a value it cannot move to the SRID's system |
| 2FF16 | SQL/MM Spatial exception: not an empty set: a value given to a point, vector or cast method that is not empty where an empty one is required |
| 2FF17 | SQL/MM Spatial exception: empty point value: an empty point where a point is needed, as a node's or an arc's |
| 2FF18 | SQL/MM Spatial exception: point value not well formed: a coordinate not finite |
| 2FF19 | SQL/MM Spatial exception: points are equal: a direction between two equal points |
| 2FF20 | SQL/MM Spatial exception: linestring is not a line: an angle or direction of a line string of more than two points |
| 2FF21 | SQL/MM Spatial exception: degenerate line has no direction |
| 2FF22 | SQL/MM Spatial exception: invalid well-known text representation, or a typed constructor's text of another type |
| 2FF23 | SQL/MM Spatial exception: invalid well-known binary representation |
| 2FF24 | SQL/MM Spatial exception: invalid GML representation, or a typed constructor's GML of another type |
| 2FF25 | SQL/MM Spatial exception: mixed coordinate dimensions: parts of one value with and without Z or M |
| 2FF27 | SQL/MM Spatial exception: coincident edge: an edge added that coincides with another |
| 2FF28 | SQL/MM Spatial exception: coincident node: a node added where another is |
| 2FF29 | SQL/MM Spatial exception: curve not simple: an edge's curve that is not simple |
| 2FF30 | SQL/MM Spatial exception: edge crosses node: an edge's curve through a node |
| 2FF31 | SQL/MM Spatial exception: empty network: a network checked has no node and no link |
| 2FF32 | SQL/MM Spatial exception: empty topology: ST_VALIDATETOPOGEO of an empty topology |
| 2FF33 | SQL/MM Spatial exception: end node not geometry end: a link's curve not ending at its end node's point |
| 2FF34 | SQL/MM Spatial exception: geometry crosses a node |
| 2FF35 | SQL/MM Spatial exception: geometry crosses an edge |
| 2FF36 | SQL/MM Spatial exception: geometry intersects an edge |
| 2FF37 | SQL/MM Spatial exception: geometry not within face |
| 2FF38 | SQL/MM Spatial exception: link has null geometry: a link split by a point has no curve |
| 2FF39 | SQL/MM Spatial exception: nodes in different faces: ST_ADDISOEDGE of nodes in different faces |
| 2FF40 | SQL/MM Spatial exception: non-connected edges: edges healed that share no node |
| 2FF41 | SQL/MM Spatial exception: non-connected links: links healed that share no node |
| 2FF42 | SQL/MM Spatial exception: non-empty view: a network filled that has nodes or links |
| 2FF43 | SQL/MM Spatial exception: non-existent edge |
| 2FF44 | SQL/MM Spatial exception: non-existent face |
| 2FF45 | SQL/MM Spatial exception: non-existent link |
| 2FF46 | SQL/MM Spatial exception: non-existent node |
| 2FF47 | SQL/MM Spatial exception: non-existent schema: a topology or network read that is not there |
| 2FF48 | SQL/MM Spatial exception: non-existent view: a topology or network without one of its views |
| 2FF49 | SQL/MM Spatial exception: not a logical link: a link split logically has a curve |
| 2FF50 | SQL/MM Spatial exception: not isolated node: a node moved or removed that a link ends at |
| 2FF51 | SQL/MM Spatial exception: not within face: a point not within the face it is added to |
| 2FF52 | SQL/MM Spatial exception: other edges connected: the node two healed edges share ends another edge |
| 2FF53 | SQL/MM Spatial exception: other links connected: the node two healed links share ends another link |
| 2FF54 | SQL/MM Spatial exception: point not on edge: a split's point not on the edge |
| 2FF55 | SQL/MM Spatial exception: point not on link: a split's point not within the link |
| 2FF56 | SQL/MM Spatial exception: schema already exists: of ST_INITTOPONET |
| 2FF57 | SQL/MM Spatial exception: start node not geometry start: a link's curve not starting at its start node's point |
| 2FF58 | SQL/MM Spatial exception: null node geometry: a link's curve changed whose node has no point |
| 2FF59 | SQL/MM Spatial exception: unknown spatial reference system: an SRID or a GML srsName no system has |
| 2FF60 | SQL/MM Spatial exception: universal face has no geometry: ST_GETFACEGEOMETRY of face 0 |
| 2FF61 | SQL/MM Spatial exception: invalid universal face: ST_CREATETOPOGEO of a topology whose one face is not face 0 |
| 2FF62 | SQL/MM Spatial exception: invalid topology name |
| 2FF63 | SQL/MM Spatial exception: topology privilege denied |
| 2FF64 | SQL/MM Spatial exception: invalid network name: a name that is no name or names no network |
| 2FF65 | SQL/MM Spatial exception: network privilege denied |
| 2FF66 | SQL/MM Spatial exception: triangles cannot have holes: a triangle given interior rings |
| 2FF67 | SQL/MM Spatial exception: polygon value is not a triangle value: a TIN given a patch that is not a triangle |
| 2FF68 | SQL/MM Spatial exception: element is not an ST_Triangle type: ST_TOTRIANGLEARY of an element of another type |
| 2FF69 | SQL/MM Spatial exception: element is not an ST_PolyhdrlSurface type: ST_TOPOLYHDRLARY, ST_TOCOMPSURFARY or ST_TOBREPSOLIDARY of an element of another type |
| 2FF70 | SQL/MM Spatial exception: element is not an ST_TIN type: ST_TOTINARY of an element of another type, or a TIN routine given another value |
| 2FF71 | SQL/MM Spatial exception: at least 3 points are required: a TIN built from the rows of a TIN table of fewer than three points |
| 2FF72 | SQL/MM Spatial exception: both geometries must be 3D: a 3D routine of two values given one without z |
| 2FF73 | SQL/MM Spatial exception: geometry is not 3D: a solid's shell not 3D |
| 2FF74 | SQL/MM Spatial exception: invalid geometry: a TIN element's geometry not of the type its element type takes |
| 2FF75 | SQL/MM Spatial exception: exterior ring not four points: a triangle's ring |
| 2FF76 | SQL/MM Spatial exception: curve has multiple segments: ST_CENTER, ST_RADIUS or ST_BULGE of more than one arc |
| 2FF77 | SQL/MM Spatial exception: exactly three points: a circle not of three points |
| 2FF78 | SQL/MM Spatial exception: points are collinear: a circle given three points on one line |
| 2FF79 | SQL/MM Spatial exception: the given distance is longer than curve: ST_POINTATDISTANCE |
| 2FF80 | SQL/MM Spatial exception: the point is not on the curve: ST_DISTANCETOPOINT |
| 2FF81 | SQL/MM Spatial exception: invalid LRM: an lrmid no linear referencing method has, or a method of a type not one of the four |
| 2FF83 | SQL/MM Spatial exception: potentially incompatible referent position and location |
| 2FF84 | SQL/MM Spatial exception: missing measure values: a curve given by parameters with M but no measures, or measures without M |
| 2FF85 | SQL/MM Spatial exception: non-contiguous surfaces: a surface of a compound surface that does not meet the one before it in a curve |
| 2FF86 | SQL/MM Spatial exception: incorrect number of vectors: ST_REFLOCATION given a placement of other than two directions |
| 2FF87 | SQL/MM Spatial exception: cannot translate: a linear referencing position that cannot be translated to the method asked for |
| 2FF88 | SQL/MM Spatial exception: indeterminate equality, of two linear referencing positions |
| 2FF89 | SQL/MM Spatial exception: offset unit must be specified, of a linear referencing method with offsets |
| 2FF90 | SQL/MM Spatial exception: towards referent requires a from referent |
| 2FF91 | SQL/MM Spatial exception: illegal with vector offset |
| 2FF92 | SQL/MM Spatial exception: illegal with lateral offset |
| 2FF93 | SQL/MM Spatial exception: illegal with vertical offset |
| 2FF94 | SQL/MM Spatial exception: illegal with offset referent description |
| 2FF95 | SQL/MM Spatial exception: illegal with offset referent geometry |
| 2FF96 | SQL/MM Spatial exception: mixed Is3D: ST_REFLOCATION given a placement of a dimension not SELF's |
| 2FF97 | SQL/MM Spatial exception: m coordinates not allowed: a solid's shell or a placement given measures |
| 2FF98 | SQL/MM Spatial exception: null exterior shell: a solid's shell empty |
| 2H000 | Invalid collation name |
| 33000 | Invalid SQL descriptor name |
| 34000 | Invalid cursor name: of a cursor allocated, or a positioned statement prepared |
| 35000 | Invalid condition number |
| 36002 | Cursor sensitivity exception: request failed, of TRUNCATE TABLE while a cursor of the transaction reads the table |
| 38000 | External routine exception: a plug-in's error of a class a routine may not raise |
| 38T01 | External routine exception: a plug-in's process ended, crashed or closed a pipe; the next call starts another |
| 38T02 | External routine exception: a plug-in's call ran past PLUGINS.CALL_TIMEOUT_MS, or a starting plug-in gave no WELCOME in time, its process stopped |
| 38T03 | External routine exception: a plug-in broke protocol 1, its process stopped |
| 38T04 | External routine exception: a plug-in sent more than PLUGINS.MAX_MESSAGE_BYTES in a message or PLUGINS.MAX_CALL_BYTES in a call |
| 38T05 | External routine exception: a plug-in cannot be started, its directory under none of PLUGINS.DIRECTORIES, its executable missing, or no cryptography given to check its package |
| 38T06 | External routine exception: a manifest breaks a rule of format 1 |
| 38T07 | External routine exception: a package's files are not those its digests name, or another of its version is installed |
| 38T08 | External routine exception: a package is not signed by a trusted key where a signature is required, or its signature does not verify |
| 38T09 | External routine exception: the packages required cannot be resolved, a cycle or a conflict of ranges |
| 38T10 | External routine exception: a plug-in's table or index could not be told a change made or undone, and is damaged until the database opens again |
| 38T11 | External routine exception: a host plug-in failed, so the node stopped until it starts again and recovers |
| 3B001 | Savepoint exception: invalid specification: RELEASE or ROLLBACK TO a savepoint not of the current savepoint level, or established before the atomic execution context running began |
| 3B002 | Savepoint exception: too many: a transaction's 1,025th savepoint |
| 3C000 | Ambiguous cursor name: a cursor declared and one allocated, of one name |
| 3D000 | Invalid catalog name: an identifier chain of four or more that names no catalog, column or field |
| 3F000 | Invalid schema name |
| 40000 | Transaction rollback |
| 40001 | Transaction rollback: serialization failure |
| 40002 | Transaction rollback: integrity constraint violation, at commit |
| 40003 | Transaction rollback: statement completion unknown: ALTER RANGE lost its page node's answer, so whether the range was restored is not known until its compute node serves again |
| 42000 | Syntax error or access rule violation: a statement breaks a rule of its form, its names, its types or its privileges, run directly or prepared alike; an exact numeric literal of more digits than the maximum precision, 38, or an approximate one beyond the range of DOUBLE PRECISION |
| 42T01 | Syntax error or access rule violation: a holder of USER_ADMIN named a user it does not manage, the owner, a holder or itself, a user the owner protects or one that holds BACKUP, MONITOR, or a role, schema, right or privilege the holder lacks, a connection of one, or a new user's name the database knows already, or granted MONITOR or BACKUP to one; or a holder of OPERATOR ran a statement of the owner's the role does not permit. SQLCODE -104 |
| 42T02 | Syntax error or access rule violation: BACKUP DATABASE or RESCAN BACKUP TARGET named a target the node's BACKUP.TARGETS does not allow, nor ARCHIVE.TARGET, or one with a `..` step, or SET DATABASE named such an ARCHIVE.TARGET. Nothing is written. SQLCODE -104 |
| 42T03 | Syntax error or access rule violation: ALTER USER named a user the node's USERS.PINNED pins, to change its password, its sign-in or its certificate cutoff. SQLCODE -104 |
| 42T04 | Syntax error or access rule violation: ALTER USER ... NOT PROTECTED named a user the node's USERS.PINNED pins. SQLCODE -104 |
| 42T05 | Syntax error or access rule violation: DROP USER named a user the node's USERS.PINNED pins. SQLCODE -104 |
| 44000 | With check option violation |
| 45000 | Unhandled user-defined exception: a SIGNAL or RESIGNAL of a condition declared with no SQLSTATE that no handler handled |
| 53100 | Insufficient resources: disk full, a change that would leave the database's files, or those of a member of its group of replicas, past STORAGE.MAX_BYTES, with the room its checkpoints keep, or a write growing a spill file or a replica's staged file past it; or a login refused while a replica's database, whose opening again in place the limit refused, waits for room to be opened again, which raising STORAGE.MAX_BYTES or freeing files ends |
| 54061 | Program limit exceeded: a GRAPH_TABLE's search passed MAX_PATH_LENGTH, MAX_PATHS_PER_PARTITION or MAX_SEARCH_STATES (GRF-0061) |
| TB910 | The Rust API was misused, or a defect, or a registered vector distance function that breaks its contract; or a change of a replica group ALTER DATABASE refuses, REPLICATION MEMBERS of a database no server can make a group, keeping fewer than half the group's members, rounded up, or adding a member numbered no higher than every number the group has given, and PRIMARY TO of a database kept by no group or while a change of the members or a hand-over is pending ([ALTER DATABASE](../sql/statements/alter-database.md)) |
| TB911 | Conflict with another transaction: the statement undone, the transaction going on |
| TB912 | Refused by the transaction policy |
| TB914 | A table damaged by a change that could not be undone |
| TB915 | A file could not be read, written or synced |
| TB916 | Stored data failed its checksum or format |
| TB918 | The memory budget is spent, a buffer pool has no frame free, a recursive query takes more iterations than EXECUTOR.MAX_ITERATIONS, or a user runs as many statements as its STATEMENT LIMIT allows *(extension)* |
| TB920 | The statement was canceled |
| TBB01 | A backup or an archived segment failed its checksum or format, its object named |
| TBB02 | A restore's recovery target is not among the records the backup and the archive hold from the backup's end on, or a copy's point, or a range's restored in place, not among those the checkpoints kept and the log reach, past the log's end, on a stretch a restore in place undid or reached only across one, or a range's point before a change of its bounds |
| TBB03 | Archiving is refused, the archive holding the database's timeline as another database's, begun apart from it. SQLCODE -910 |
| TBD01 | A debugger's request its target's state does not allow: attached already, not paused, not paused in the pause a resume names, or no such breakpoint |
| TBR01 | A session's REPLICATION.READ_AFTER names a log position the database did not apply within STATEMENT.TIMEOUT_MS |
| TBR02 | A table of an engine that keeps its state outside the database's directory and log, as a plug-in's engine does, which no state transfer carries. It is refused as it is made in a replicated database, and the database is not exported, started as a replica or promoted while it holds one. SQLCODE -900 |
| TBR03 | A hand-over of a replica group's primacy, by ALTER DATABASE REPLICATION PRIMARY TO, is refused, its member no member, this node, or not caught up within a view timeout. The primary serves on. SQLCODE -910 |
| TBR04 | A statement on a member removed from its replica group, which learned it entered an epoch that does not name it. Its database serves nothing, not even a read, until its server is stopped. A backup's refusal of a change is 25000. SQLCODE -917 |
| TBS01 | A statement on a database kept in a store whose directory a newer opener took, which it learned by a commit or by its look each STORAGE.FENCE_CHECK_MS. Its database serves nothing, not even a read, until it is stopped. SQLCODE -917 |
| TBS02 | An opening of a database kept in a store whose newest manifest names a journal that acknowledged commits since, which this opener has not, its STORAGE.JOURNAL empty or another directory. Nothing is changed. It opens with STORAGE.JOURNAL naming the journal's directory, or once `turboreld --discard-journal` gives the journal up by its id. SQLCODE -915 |

An error of the rules of a statement's form, its names or its privileges
is class 42, whether the statement is run directly or prepared, by
PREPARE, EXECUTE IMMEDIATE or a client [ISO/IEC 9075-2:2023 §20.7 GR6c,
§22.1 GR6a]. The SQLCODE, -101, -102, -103 or -104, tells which kind of rule.

## SQLCODE values

The SQLCODE is 0 of a success or a warning, 100 of no data, and
negative of an exception.

| SQLCODE | Exception |
|---|---|
| -101 | Lexical: a character or a token not of SQL |
| -102 | Format: the statement not written as its syntax says |
| -103 | A Syntax Rule broken: a name not defined, a type not fitting, a rule of the statement |
| -104 | A privilege not held |
| -201 | A constraint broken |
| -301 | A data exception |
| -401 | An exception a SIGNAL or RESIGNAL raised that no handler handled, its SQLSTATE the one signaled |
| -501 | A cursor's state |
| -811 | Cardinality |
| -900 | Valid SQL Turborel does not process |
| -910 | The Rust API misused, or a defect |
| -911 | A conflict with another transaction |
| -912 | The transaction policy |
| -913 | A commit failed, the transaction rolled back |
| -914 | A table damaged by a failed undo |
| -915 | An I/O error |
| -916 | Corrupt stored data |
| -917 | An invalid transaction state |
| -918 | The memory budget spent, a buffer pool with every frame held, a recursive query past its iterations, a statement past its user's STATEMENT LIMIT, or the database's storage limit reached |
| -919 | A connection exception |
| -920 | The statement canceled |
| -921 | A dynamic SQL error |
| -922 | A commit in doubt: whether it committed is known once the database is opened again |

## Property graph conditions

A statement of property graphs that breaks one of their rules fails
with SQLCODE -103, SQLSTATE 42000, as any statement whose Syntax Rule is
broken. Its message begins with a code of Turborel's own that names
the condition, as in `GRF-0003 ...`. Two conditions found as a search runs have SQLSTATEs of
their own instead. GRF-0034 is SQLSTATE 22W34, and GRF-0061 is 54061, or
the warning 01W61 under ON LIMIT TRUNCATE. GRF-0013, GRF-0024 and
GRF-0070 are Turborel's own.

| Code | Condition |
|---|---|
| GRF-0001 | No property graph of the name |
| GRF-0002 | An element table that is no table or view, or one a graph cannot use, as a declared temporary table |
| GRF-0003 | A key or an endpoint not written and not found: write KEY, or SOURCE KEY and DESTINATION KEY |
| GRF-0004 | An endpoint whose vertex table is not of the graph |
| GRF-0005 | The graph is INVALID until [ALTER PROPERTY GRAPH](../sql/statements/alter-property-graph.md) ... COMPILE checks it again |
| GRF-0011 | A label shared by element tables whose property names differ, or whose types of one property have no type in common |
| GRF-0012 | An element table, label or property the graph has not |
| GRF-0013 | A property specification of an element pattern that names a property its elements have not |
| GRF-0021 | An implicit join on a conditional singleton, a variable bound under `?` or in only some operands of an alternation |
| GRF-0022 | A group variable of a quantified pattern read as one element, as a property of it |
| GRF-0023 | An argument of SAME or ALL_DIFFERENT that is no unconditional singleton |
| GRF-0024 | A variable the pattern does not declare |
| GRF-0031 | A quantifier without an upper bound, under no restrictor but WALK and no selector |
| GRF-0032 | An aggregate over a group variable without an upper bound, in a prefilter |
| GRF-0033 | A selector inside a parenthesized path pattern |
| GRF-0034 | A CHEAPEST selector's COST of an edge that is negative or no number |
| GRF-0041 | PREV nested in PREV |
| GRF-0051 | A GQL write a graph over tables cannot take, as labels that name no one table or an element whose key is not given |
| GRF-0052 | DELETE of a vertex that has edges, which DETACH DELETE deletes too |
| GRF-0053 | A GQL write a typed graph's type refuses, as a label or property it has not |
| GRF-0061 | A search past MAX_PATH_LENGTH, MAX_PATHS_PER_PARTITION or MAX_SEARCH_STATES |
| GRF-0070 | A hint that names no variable of the pattern, or GRAPH_DIRECTION that names no edge variable |

## Standard

The classes come from ISO/IEC 9075-2:2023 §24.1, whose Table 40 has one
class, 42, of syntax error or access rule violation, and from
ISO/IEC 9075:1992 §22.1, Table 23, of the other classes. The SQL/MM
Spatial conditions are those of ISO/IEC 13249-3:2016 (DIS) §22,
Table 16. SQLCODE comes from X3.135-1986 §4.10.1, which leaves the negative
numbers of exceptions to the implementor.

## See also

- [Errors and Diagnostics](../user/10-errors.md)
- [GET DIAGNOSTICS](../sql/statements/get-diagnostics.md)
