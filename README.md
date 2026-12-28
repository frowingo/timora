# Timora

A fast, simple desktop client for SQL and NoSQL databases. Built with Rust and
[GPUI Kit](https://github.com/longbridge/gpui-kit).

**Early development.** It connects to SQL Server, PostgreSQL, MySQL, MongoDB, SQLite and
Azure Cosmos DB, lists tables and collections, runs queries and edits rows and documents.
Queries for MongoDB can only read, and Azure Cosmos DB is read only.
See the [roadmap](docs/roadmap.md).

Planned for v0.1: SQL Server, PostgreSQL, MongoDB, MySQL, SQLite and Azure Cosmos DB.

## Run from source

Install [rustup](https://rustup.rs), then:

```sh
cargo run
```

To build an app you can install on a Mac, see [docs/releasing.md](docs/releasing.md).

More in [docs/development.md](docs/development.md).

## License

[Apache-2.0](LICENSE)
