# manifest — agent-projects/rust-coding-harness

- **reads:** `Cargo.toml`, `crates/`, `docs/`, local `.harness/` provider config (never synced)
- **writes:** SQLite usage/session state (`rusqlite`), compiled Rust binaries (`target/` local only)
- **provides:** multi-provider Rust coding & inference harness (`agy-session`, `router`, `tools`, `harness-cli`) with `axum` HTTP gateway and `ratatui` TUI
- **needs:** Rust toolchain (`cargo`, LLVM-MinGW `x86_64-pc-windows-gnu` on Windows)
- **entry point:** `cargo run -p harness-cli`
- **tests:** `cargo test`
