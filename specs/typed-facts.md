# Typed Facts

Every fact a `mem` tool derives from another system should carry its source, so a reader can tell which producer it came from. `TypedFact<T>` in `src/facts.rs` wraps a value with a non-optional `FactSource` and an `observed_at` time. Making `source` required means a new tool cannot be added without naming its producer.

`src/facts.rs` is the contract; the `FactSource` variants there are the producers. This spec does not copy them.

As of this edit, none of the typed-fact tools this spec used to list is published: `src/mcp_server/schemas.rs` defines no such tools, and the `FactsProvider` trait in `src/facts.rs` has no methods, and `PkbSearchServer` has an empty impl of it.
