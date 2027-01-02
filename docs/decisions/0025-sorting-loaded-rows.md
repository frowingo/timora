# 25. Sort the rows that are loaded

Date: 2027-01-02. Status: accepted.

**Decision.** A click on the name of a column sorts the rows on the screen: ascending,
descending, and then the order of the query again. No query runs.

**Why not ask the server.** The query would have to run a second time. It can be slow, cost money or
change data, and adding `ORDER BY` to any text needs a parser.

**When only a part is loaded,** the first 1,000 rows are sorted and not the whole table. The
smallest value on the screen is then not always the smallest of the table. The line about the
limit says so, and says to sort in the query instead.

**The order.** Numbers, times and texts are compared as what they are. Case and accents are ignored,
so `Ş` is next to `S`. That is not the exact alphabet of Turkish, or of the server. NULL is
always last. Equal rows keep their order.

**Copying and exporting** the loaded rows follow the screen. An export of all rows runs
the query, so it has the order of the query.

**Revisit if** users expect the alphabet of their language.
