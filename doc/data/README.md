# Volume V: Specialized Data

For SQL users whose data is more than numbers and strings. Each guide gives a kind of data, the queries asked of it, and the indexes that serve them.

[Turborel Documentation](../README.md)

## Contents

| Guide | What it does |
|---|---|
| [Full-Text Search Guide](01-fulltext.md) | searches support tickets by their words, whatever their case and accents, indexes them, searches them by pattern and shows the best ranked first |
| [Spatial Guide](02-spatial.md) | imports delivery addresses, searches a map window, matches orders to service areas, checks routes against roadworks and finds the nearest depots |
| [JSON Guide](03-json.md) | stores orders as JSON documents, checks them, reads their values, finds orders by their items, turns the items into rows and builds JSON for a reply |
| [Vector Guide](04-vectors.md) | stores recipes' embeddings, finds the nearest by distance, indexes them, compares the metrics, works with the vectors' arithmetic and defines a distance of the site's own |
| [XML Guide](05-xml.md) | stores suppliers' catalogs as XML documents, validates them by an XML Schema, reads their values, finds catalogs by their products, turns the products into rows, asks XQuery for more, builds orders as XML and indexes the documents by path and value |
| [Graph Guide](06-graphs.md) | presents a bank's accounts and transfers as a graph, follows money along paths, finds the shortest and cheapest, and indexes the transfers for the search |

Each guide runs on tables it makes as it goes, in a fresh database, as
ANN. Terms are defined in the [Glossary](../appendix/glossary.md). The
[SQL Reference Manual](../sql/README.md) gives each function's rules and
errors, and [The Embedded Library](../client/06-embedding.md) gives the
Rust interfaces.
