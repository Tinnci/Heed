# Rust toolchain

[rust-toolchain.toml](../rust-toolchain.toml) selects Rust 1.99.0, minimal profile, Clippy and rustfmt. Both packages use edition 2024; workspace resolver is 3. An older MSRV has not been established. Cross-compilation targets are installed separately.

```sh
rustup toolchain install 1.99.0 --profile minimal --component clippy --component rustfmt
rustup target add x86_64-pc-windows-msvc
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked
```

The Windows target alone does not establish native Windows acceptance. Current test results are in [core status](CORE_REFACTOR_PROGRESS.md); the original upgrade results and former Clippy recommendations are [archived](archive/README.md).

The upgrade replaced deprecated `AtomicUsize::fetch_update` with `try_update` while preserving orderings and callback/result handling. Vector decoding now uses sized `as_chunks::<4>()` arrays after length validation. Neither change requires a new runtime or database architecture.

Official references: [1.99 announcement](https://blog.rust-lang.org/2026/10/01/Rust-1.99.0/), [versioned release notes](https://doc.rust-lang.org/1.99.0/releases.html).
