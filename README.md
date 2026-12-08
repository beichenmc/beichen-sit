# beichen-sit

Independent Rust/WASM sitting and pose plugin for BeichenMC with GSit-compatible `/sit`, `/lay`, `/bellyflop`, `/crawl`, `/gsit`, and config.

Target runtime: **BeichenMC `v0.3.0-mc26.4`** (`beichenmc:plugin` WIT / `wasm32-wasip2`).

## Build

```bash
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
```

Output component: `target/wasm32-wasip2/release/sit.wasm`

### Host unit tests

```bash
cargo test --target x86_64-unknown-linux-gnu
```

## Interoperability Notice

This is an independent Rust implementation built for BeichenMC. No upstream source code is copied or bundled. Not affiliated with or endorsed by GSit or its authors.

## License

MIT License (see `LICENSE`).
