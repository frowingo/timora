# 23. Azure Cosmos DB through Microsoft's library, read only

Date: 2026-12-28. Status: accepted.

**Decision.** `timora-drivers/src/cosmos.rs` uses `azure_data_cosmos` 1.1, the official
library, for accounts with Cosmos DB's own NoSQL API. It signs in with an account key and
only reads. An account with the API for MongoDB is a MongoDB connection.

**Why this library.** It is stable since version 1. A container is split over many
servers, and each answers only for its part. The library puts `ORDER BY`, `GROUP BY`,
`COUNT` and `DISTINCT` together again, follows a container that is split while it is read,
and signs the requests. Speaking HTTP ourselves would mean writing all of that. It adds
many crates, so only the features that are needed are on.

**Read only.** The query language cannot write, so every query is safe to run again.
Editing would need the partition key and the version (`_etag`) of each item.

**A query is for one container**, which it does not name: `FROM c` is whatever container
it is sent to. So `Capabilities::queries_one_table` is set, the tab has a second picker,
and `QueryRequest::table` carries the choice. The history and kept tabs remember it.

**Request units.** Azure charges for each read. The driver reports the units used so far
after each page (`QueryEvent::Charged`), and the status bar and the messages show them.
They are those of all attempts, also of repeated ones.

- The driver asks for no page after the row limit, and pages are not larger than the limit.
- Exporting more than is shown has to read again. Timora asks before that, and says what
  the shown rows used (`Capabilities::charges_for_queries`).
- No row counts in the explorer: the service has no free estimate.
- "Fields" and "Design" look at the first items only, which uses a few units.

**Cancelling.** The service has no way to stop a query, and needs none: it works only
while it answers a request for one page. Cancelling drops that request and asks for no
other. A test counts the bytes behind a proxy to show it.

**Connections do not break.** Each request stands alone. After a problem with the network
the query fails, and the next one simply works, so nothing is reset.

**Limits of the library.**

- A `DISTINCT` without `TOP` or `ORDER BY` is refused, because the library would have to
  hold an unknown amount in memory. The message says what to add. Up to 100,000 are held.
- Without encryption, and without checking the certificate, it only connects to an emulator
  on this computer. "Trust server certificate" does nothing for other addresses.
- It is told to use HTTP/1.1. It would try HTTP/2 first, and against a server or proxy
  without it, falling back depends on timing: connecting failed now and then in the tests.
- A prebuilt library of Microsoft for planning queries (`libqueryplaninterop`) is copied next
  to the build. It belongs to an internal feature that is off: Timora does not link or load
  it, and it does not have to be in the packaged app.
- Once per start it asks `169.254.169.254` whether it runs on a machine in Azure. That
  address never leaves the local network and nothing about the user is sent. It cannot be
  turned off, and can delay the first connection by two seconds.

**Tests** use Microsoft's emulator for Linux, which is a preview. It accepts every key and
charges a made-up number of units. A small fake server gives the answers it never does:
a wrong key, keys that are turned off, and the firewall. Not tried yet on a real account.

**Not supported.** Sign-in with Entra ID, so also accounts whose keys are turned off;
choosing a region; writing; stored procedures; vector and full text search were not tried.

**What would change our mind.** A library that stays behind the service, or accounts that
only allow Entra ID, which would need the sign-in planned for later.
