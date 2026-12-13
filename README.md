# beichen-sit

Independent Rust/WASM sitting and pose plugin for BeichenMC with GSit-compatible `/sit`, `/lay`, `/bellyflop`, `/crawl`, `/gsit`, and config.

Target runtime: **BeichenMC `v0.4.1` (MC 26.4)** (`beichenmc:plugin@0.14.0` WIT / `wasm32-wasip2`).

## Commands & permissions

- `/sit` (`gsit.sit`), `/lay` (`gsit.lay`), `/bellyflop` (`gsit.bellyflop`), `/crawl` (`gsit.crawl`), click-sitting (`gsit.click`), sitting on players (`gsit.player`), `/gsit toggle|playertoggle` (`gsit.toggle`), `/gsit reload` (`gsit.reload`, default `op`). All but `gsit.reload` default to `true`; an explicit deny in the permission backend wins over the defaults. Repeating a pose command (or sneaking) always ends the pose, even if the start permission was revoked meanwhile.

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
