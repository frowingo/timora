# Timora

A fast, simple desktop client for SQL and NoSQL databases. Built with Rust and
[GPUI Kit](https://github.com/longbridge/gpui-kit).

**Early development.** It connects to SQL Server, PostgreSQL, MySQL, MongoDB and SQLite, lists tables and
collections, runs queries and edits rows and documents. Queries for MongoDB can only read.
See the [roadmap](docs/roadmap.md).

Planned for v0.1: SQL Server, PostgreSQL, MongoDB, MySQL and SQLite.

## Run from source

Install [rustup](https://rustup.rs), then:

```sh
cargo run
```

To build an app you can install on a Mac, see [docs/releasing.md](docs/releasing.md).

More in [docs/development.md](docs/development.md).

## License

[Apache-2.0](LICENSE)
