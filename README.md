# rust-coding-harness

Multi-provider Rust coding & inference harness (`agy-session`, `router`, `tools`, `harness-cli`) with `ratatui` TUI, `axum` HTTP gateway, `rusqlite` persistence, and `tokio` async runtime.

## Workspace Crates

- `crates/agy-session` — session & transcript management
- `crates/router` — multi-provider LLM routing & failover
- `crates/tools` — tool execution primitives
- `crates/harness-cli` — CLI / TUI / HTTP server entrypoint

## Quick Start

```powershell
# Build & test on local SSD (Windows LLVM-MinGW toolchain)
cargo test
cargo run -p harness-cli
```
