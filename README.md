# rera21 · Open-source Rust RTS engine

**English** · [简体中文](README.zh-CN.md) · [MIT license](LICENSE) · [Open an issue](https://github.com/ra2web/rera21/issues/new) · [Submit a pull request](https://github.com/ra2web/rera21/compare)

**rera21 is an MIT-licensed real-time strategy (RTS) game engine that RA2WEB is building in Rust for native platforms and the web.** Our benchmarks are *Command & Conquer: Red Alert 2* (RA2) and *Red Alert 2: Yuri’s Revenge* (YR). We want orders to feel responsive, large battles to run smoothly, and every player to see the same outcome.

[中文简介](README.zh-CN.md) · rera21 是 RA2WEB 用 Rust 开发的开源即时战略游戏引擎，采用 MIT 许可证，以《红警2》和《红警2：尤里的复仇》为体验标杆。

**Can I play it yet?** There’s no playable client or live multiplayer yet. You can test the native and WebAssembly (Wasm) launch interfaces, run the Rust spatial benchmark, or render a static GLB scene through two cameras.

## Can I build a commercial game with rera21?

**Yes. You decide whether to publish your own source code.** We chose the permissive [MIT License](LICENSE) so you can build an open-source game, sell a proprietary RTS, or integrate the engine into a commercial multiplayer platform. Keep the copyright and permission notices in copies or substantial portions of the engine.

The [MIT License](https://opensource.org/license/mit) does not impose the source distribution requirements that [GPLv3](https://opensource.org/license/gpl-3.0#section6) places on covered software. Third-party code and assets retain their own terms. rera21 is an independent project and includes no original Red Alert game assets.

## How large are the battles we’re designing for?

These are **three engineering targets**. We have yet to benchmark them individually or together.

| Workload | Target | How we’ll test it |
| --- | --- | --- |
| Skirmish AI | Up to **160 AI-controlled players** in one match | Measure simulation time and command latency while many AI players make decisions at once. |
| Large maps | Up to **1,000 × 1,000 cells** (one million cells) | Track memory use, pathfinding time, and frame-time spikes while moving groups and scrolling across the map. |
| Online multiplayer | Stable matches with **around 30 human players** | Run full matches on separate clients, introduce delay and packet loss, and check for stalls, desyncs, and inconsistent results. |

### How will the engine keep matches smooth and synchronized?

The planned architecture gives one Rust simulation control of the match. Rendering and audio read snapshots. Pathfinding and AI can compute in parallel, then the simulation applies their decisions in a fixed order. A slower display or a different number of worker threads should leave the outcome unchanged.

We’ll replay the same commands on native and Wasm builds and compare each tick. If two runs end with the same score but disagree halfway through, the [trace comparator](crates/trace/src/lib.rs) can pinpoint the first divergent frame.

## Can I use AI to contribute?

**Yes. We actively encourage AI-assisted development and pull requests, including draft PRs.** Use your preferred coding agent to investigate a bug, write a failing test, improve documentation, or implement a feature.

Stuck halfway through? [Open a draft PR](https://github.com/ra2web/rera21/compare) with what you tried, what you expected, and where it broke. **The maintainers will take responsibility for resolving blockers**, including integration issues and failing checks. A small reproducible example is enough to get started.

## Every contribution gets credit

We credit **everyone who contributes**, including people who share the project, make videos, write tutorials, submit PRs, report bugs, provide useful references in issues, test builds, or translate documentation.

Tell us the name or handle you want us to use in the PR or issue. If your contribution happened elsewhere, [send us a link or a short description](https://github.com/ra2web/rera21/issues/new?title=Contributor%20credit). We’ll include your name and what you contributed in the project credits. You can also choose to remain anonymous.

## Try the engine tools

From the repository root, use Git, [rustup](https://rustup.rs/), Node.js 22 or later, and a POSIX shell. The [Rust toolchain configuration](rust-toolchain.toml) selects stable Rust, Clippy, rustfmt, and the Wasm target. The checks use synthetic data and require no game installation.

```sh
cargo fetch --locked
./tools/check.sh
cargo bench --locked -p rera21-sim --bench spatial
```

### What does the first phase cover?

Phase one focuses on simulation, maps, assets, controls and battlefield rendering. The static GLB preview switches between an orthographic RTS camera and a first-person observer.

Run this command on a native machine with a GPU and open `artifacts/world/index.html` to switch between the two captured frames.

```sh
cargo run --locked -p rera21-render-wgpu --features preview --example world
```

### How do I switch between RA2 and Yuri?

The [game catalog](crates/profiles/src/lib.rs) registers `ra2` and `yuri` with the same classic RTS module. A platform can discover profiles and select one per match using the v2 launch protocol. The v1 request keeps its existing event format and defaults to Yuri. Other game types can supply their own options and session data. Current builds validate requests and run a synthetic probe. Playable sessions and game asset loading are still in development.

```sh
cargo run --locked -p rera21-match -- --list-profiles
cargo run --locked -p rera21-match -- --launch examples/platform-ra2.json --check
cargo run --locked -p rera21-match -- --launch examples/platform-yuri.json --check
```

### Can a multiplayer platform launch the engine without a lobby?

**Yes.** The standalone `rera21-match` target accepts a [JSON launch request](examples/platform.json) from a file or standard input. Web hosts can use the [Wasm adapter](web/rera21-match.mjs). Both entry points bypass the built-in lobby.

```sh
cargo run --locked -p rera21-match -- --launch examples/platform.json
```

The example runs a 1,024-frame synthetic probe and returns `probe-started` and `probe-ended`. A real `online` request currently returns `session_unavailable` with exit code 3.

### How do I compare two runs?

[`rera21-probe`](crates/probe/) generates synthetic data. The checks compare native Rust and Wasm output against an independent JavaScript implementation, frame by frame. The [`rera21-trace`](crates/trace/) v1 format uses 20 bytes per frame for the tick number, state fingerprint, and event fingerprint. When comparing traces from the same build, also verify that each run reached its expected duration or end condition.
