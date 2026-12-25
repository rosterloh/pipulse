# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Build & Check Commands

```bash
# Type-check (no binary produced) — fast feedback during development
cargo check                                  # hw (default)
cargo check --no-default-features --features sim  # simulator

# Build release binary for the Pi
cargo build --release                        # hw (default)

# Run the simulator locally (requires SDL2: sudo apt install libsdl2-dev)
cargo run --no-default-features --features sim

# Headless PNG snapshot — the simulator saves the first frame and exits (used in CI)
EG_SIMULATOR_DUMP=/tmp/pipulse.png cargo run --no-default-features --features sim

# Regenerate the README screenshots (fixed demo data; see README "Simulator")
for page in overview network; do
  SDL_VIDEODRIVER=dummy PIPULSE_DEMO=1 PIPULSE_PAGE=$page PIPULSE_SIM_SCALE=2 \
    EG_SIMULATOR_DUMP=docs/images/$page.png cargo run --no-default-features --features sim
done

# Lint (CI runs these with -D warnings)
cargo fmt --check
cargo clippy --all-targets
cargo clippy --all-targets --no-default-features --features sim

# Unit tests (CI runs both; sim needs SDL2)
cargo test
cargo test --no-default-features --features sim
```

Tests are inline `#[cfg(test)] mod tests` in each module (it's a binary crate, so there is no `tests/` dir). Pages are checked as text through Ratatui's `TestBackend`; `main.rs` drives the real mousefood path into an in-memory `DrawTarget` to check icon placement. Some tests sample the live host via `sysinfo`.

## Building a .deb Package

Packaging uses [`cargo-deb`](https://crates.io/crates/cargo-deb). Install it once with `cargo install cargo-deb`.

```bash
# Build and package in one step (native, e.g. on the Pi itself)
cargo deb

# Build the binary separately first, then package without rebuilding
cargo build --release
cargo deb --no-build

# Cross-compile for 64-bit Pi from a dev machine
# Requires: rustup target add aarch64-unknown-linux-gnu
#           apt install crossbuild-essential-arm64
#           .cargo/config.toml linker entry for aarch64
cargo deb --target aarch64-unknown-linux-gnu

# Install on the target machine
sudo dpkg -i target/debian/pipulse_*.deb
```

The `.deb` installs:
- `/usr/local/bin/pipulse` — the binary
- `/usr/lib/systemd/system/pipulse.service` — the unit file

`postinst` automatically enables and starts the service via `deb-systemd-helper`. `prerm`/`postrm` stop and clean up on removal. The `debian/` directory is intentionally empty — `cargo-deb` generates the maintainer scripts from its built-in systemd templates.

## Feature Flags

| Flag | Default | Effect |
|---|---|---|
| `hw` | yes | Enables `src/display/hw.rs` — real SPI/GPIO hardware path |
| `sim` | no | Enables `src/display/sim.rs` — SDL2 simulator window |

`hw` and `sim` are mutually exclusive at runtime (main.rs dispatches via `#[cfg]`). Always pass `--no-default-features` when enabling `sim`. Headless screenshots need no extra feature: with `EG_SIMULATOR_DUMP` set, `embedded-graphics-simulator` saves the first `Window::update` to PNG and exits.

## Architecture

The codebase is split into six files:

- **`src/metrics.rs`** — reads system data. `Metrics` holds long-lived `sysinfo` handles (`System`, `Networks`, `Disks`, `Components`) that are refreshed in place each tick (a source that fails is logged once and shows its fallback value); `Metrics::sample()` returns a `Snapshot` (IP/interface, hostname, CPU/mem/disk %, temperature, uptime, load average and network rx/tx rates). The primary interface is the first non-virtual one with an IPv4 address, in name order. No hardware dependency.

- **`src/ui.rs`** — builds the Ratatui layout and renders it. `render<B: Backend>(terminal, state)` is fully generic over the backend, so it works identically for both hw and sim. `AppState` borrows the network history rather than cloning it. `AppState` wraps the `metrics::Snapshot`. To add a new metric: add a field to `Snapshot`, add a row to the page's `Layout`, and render a new `Paragraph`. No display code needed. The terminal uses mousefood's 7×13 fonts (regular + bold, set in `new_terminal`), giving 18 rows × 34 columns; `CHAR_H` in main.rs must match the font height, and the Overview icons are drawn at `ui::OVERVIEW_ICON_ROW`.

- **`src/dimmer.rs`** — `Config::from_env()` reads `PIPULSE_DIM_TIMEOUT` (seconds, 0 = never) and `PIPULSE_DIM_LEVEL` (percent). `Dimmer` is a pure timer driven with explicit `Instant`s: `press()` returns whether the press only woke the display, `update()` returns the new brightness when it changes. Unit-tested.

- **`src/input.rs`** (feature `hw`) — `ButtonReader` polls the two miniPiTFT buttons (GPIO 23/24, active-low) and reports edge-triggered `Prev`/`Next` events.

- **`src/display/`** — conditionally compiled display backends:
  - `hw.rs` (feature `hw`): opens `/dev/gpiochip0` (GPIO via `linux-embedded-hal::CdevPin`) and `/dev/spidev0.0` (SPI via `linux-embedded-hal::SpidevDevice`), then initialises the ST7789 via `mipidsi::Builder`. Returns `HwDisplay`, which owns the `mipidsi::Display` and a `Backlight`: a thread owning the backlight `LineHandle` that holds it high/low at 100/0 % and software-PWMs it at 200 Hz in between (GPIO 22 has no hardware PWM).
  - `sim.rs` (feature `sim`): `new_screen()` is the 240×240 `SimulatorDisplay<Rgb565>` Ratatui renders into; `Device` owns the SDL `Window` and composites the screen onto a mock Mini PiTFT board (buttons highlight while pressed), scaled by `PIPULSE_SIM_SCALE` (default 3) with a pixel grid on the LCD only; `set_brightness` scales the LCD colours to simulate dimming.

- **`src/main.rs`** — wires everything together. `App` owns the metrics collector, current page and network history; `App::tick()` samples, renders and draws icons, and is shared by `run_hw()` and `run_sim()`. Metrics come from a `Source`: live `metrics::Metrics`, or (sim only, `PIPULSE_DEMO=1`) `metrics::Demo` with fixed sample data for screenshots. When the display layout changes, regenerate `docs/images/*.png` with the command above. Both create one long-lived `Terminal`, so Ratatui only redraws changed cells. Both loops feed button presses to a `dimmer::Dimmer` (a press while dimmed only wakes) and apply its brightness changes, and poll input every `POLL` (20 ms) and sample/redraw every `TICK` (1 s); a page change redraws immediately. Icons are drawn straight onto the display via `terminal.backend_mut().display_mut()` after each draw; `App::set_page()` clears the terminal on a page change so stale icons don't survive on the new page. Errors are returned as `AppError` (with the underlying cause) and printed by `main()`.

### Key design decisions

- **`mousefood`** (`EmbeddedBackend`) is the bridge between Ratatui and `embedded-graphics`. It takes `&mut D` where `D: DrawTarget<Color = Rgb565>`, so both the real display and `SimulatorDisplay` satisfy it.
- **No `ExclusiveDevice`/`NoCs` needed**: `SpidevDevice` already implements `embedded_hal::spi::SpiDevice` directly; CE0 chip-select is managed by the kernel.
- **`Box::leak`** is used to give the 512-byte SPI buffer a `'static` lifetime, which `mipidsi::SpiInterface<'static, ...>` requires (so the display type is `'static`, satisfying the `D: 'static` bound on mousefood's `Backend` impl).
- **Hardware crates are optional**: `embedded-hal`, `linux-embedded-hal` and `mipidsi` are only compiled with the `hw` feature, and `linux-embedded-hal`/`sysinfo` have their unused default features disabled.
- The systemd unit (`scripts/pipulse.service`) runs as a `DynamicUser` with `SupplementaryGroups=spi gpio` and standard sandboxing; no root or `CAP_SYS_RAWIO` is needed.

## CI

- **CI** (`ci.yml`): `cargo fmt --check`, `cargo clippy --all-targets` and `cargo test` with `-D warnings` for `hw` and `sim`. Run the same locally before pushing.
- **Screenshots** (`screenshots.yml`): on PRs, renders before/after PNGs and comments links to them; on pushes to `main`, builds the sim to warm the cargo cache for future PRs.
