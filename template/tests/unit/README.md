# unit

实现 Agent 自己的测试。它们帮助开发，但不算验收证据。

这里的测试文件不会被 cargo 自动发现，要在 `Cargo.toml` 里逐个声明：

```toml
[[test]]
name = "search"
path = "tests/unit/search.rs"
```
