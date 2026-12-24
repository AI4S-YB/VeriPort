# unit

The implementer's own tests. They help development, but do not count as acceptance evidence.

The test files here are not discovered automatically by cargo; each one has to be declared in `Cargo.toml`:

```toml
[[test]]
name = "search"
path = "tests/unit/search.rs"
```
