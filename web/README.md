# Interactive client

The native executable and the WebAssembly worker both build the
`rera21_client_core` library in `crates/desktop`. This keeps the existing
desktop package, launch commands and distribution scripts. The library owns
the game, menu, battlefield, picking, cursor geometry, rendering and mixer.
Platform adapters own the display surface, resource reads, system input and
audio device.

## Local browser build

Install the stable Rust target and the wasm-bindgen CLI version in Cargo.lock.
No web server or game data is embedded in this build.

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked --bin wasm-bindgen --version '=0.2.130' wasm-bindgen-cli
./tools/build-play.sh
node --test web/play/*.test.mjs
python3 -m http.server 8080 --bind 127.0.0.1 --directory "${CARGO_TARGET_DIR:-target}/play"
```

Open `http://127.0.0.1:8080/?game=ra2&start=battle` or use
`?game=yuri&start=menu`. Choose the MIX files from an installation you own
(including base files for Yuri) and a local font with the required glyphs.
For movies, include the optional movie archives or individual BIK files.
You can also select subtitle.txt and subtitlemd.txt for the respective modes.
The worker reads the files locally. Changing mode or reloading the page starts
a new session and requires a fresh selection.

The game has a fixed 4:3 canvas with browser-controlled fullscreen. Click
inside a live battle to lock and control the in-game cursor. Escape releases
the mouse and cancels an active tool or opens the battle menu. Safari may
consume the first Escape to dismiss its own banner. Switching tabs or
pausing releases capture. Click again in the battlefield to reacquire.
The toolbar lock preference, touch input and browsers without Pointer Lock
all support absolute input. Sound is opt-in.

The interactive worker decodes movies on demand with the same Rust decoder,
mixer and caption timing as the desktop client. Desktop playback uses a
separate decoding thread. Installers, MOD management, file-based saves and
external map management require the native executable. The headless workers
below remain a separate API.

# Battle workers

The host can run the same Rust battle requests in a single Worker or a Worker
with a pool of helpers. The main thread receives snapshots and never waits on
a shared-memory lock. The host supplies the lobby, transport and renderer.

## Build

Use the repository's stable Rust toolchain for the standalone binary. Only
the threaded artifact needs a nightly toolchain with the Rust sources.
Install the wasm-bindgen CLI version matching Cargo.lock.

```sh
export RERA21_NIGHTLY=nightly-2026-09-10
rustup toolchain install "$RERA21_NIGHTLY" --profile minimal --component rust-src
cargo install --locked --bin wasm-bindgen --version '=0.2.130' wasm-bindgen-cli
./tools/build-web.sh
```

Serve the contents of `target/web/` (or `$CARGO_TARGET_DIR/web/`) together,
including the generated `snippets/` directory. Keep `battle-worker.mjs` next
to `rera21-match.mjs`. Serve Wasm as `application/wasm`, modules as JavaScript
and the page over HTTPS or localhost. To enable shared memory use these
response headers and make all subresources compatible with isolation.

```http
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

## Integrate

```js
import { createBattleClient } from './web/rera21-match.mjs';

const match = await createBattleClient('/pkg/', { threads: 4 });
try {
  for await (const request of orderedRequests) {
    const { state, stamp } = await match.battle(request, { stamp: true });
    if (state.error) throw new Error(state.error);
    await present(state, stamp);
  }
} finally {
  match.close();
}
```

Send the start request first. [The replay fixture](../tools/parallel-scenario.mjs)
shows the input format. One client owns one session. The optional sync stamp
is a 64-bit BigInt. Acknowledge displayed mission cues with
`await match.acknowledgeCues(through)`. The v2 input limit is 4 MiB. The worker
can read an oversized reply from a separate buffer without repeating the command.
The original `createMatchClient(bytes)` still accepts the standalone Wasm file
for synchronous launch and profile checks.

* Counts include the coordinator. One lane forces serial execution. Defaults
  follow available parallelism up to four, and explicit counts allow 1–16.
  Native hosts use `RERA21_SIM_THREADS`. Setting `RERA21_SERIAL_SIM` takes
  precedence. Configure these before first use.
* Check `match.threads` and `match.fallbackReason` to see the selected backend.
  Missing isolation or pool startup failure selects standalone Wasm before play.
  Set `requireThreads: true` to reject fallback. Downloads and compilation use
  `startupTimeoutMs` (120000). Starting helpers uses `poolTimeoutMs` (5000).
  After startup, worker faults or no progress for `timeoutMs` (30000) stop
  the client and reject pending requests. Times are in milliseconds. The
  watchdog pauses for hidden tabs and allows queued replies on resume.
  Recovery requires an authoritative replay or a new session.
* Workers observe immutable ranges. Threat evaluation, damage predictions,
  random draws and commands stay ordered. Thread count and timing are local
  settings, independent of the match protocol.

Run `./tools/check.sh compare-parallel` with Node.js and Chrome installed
(`CHROME_BIN` can override the executable). This diagnostic build compares
the internal stamp and the response digest after every request, verifies
helper activity and tests dense combat, oversized replies, rejected requests
and startup fallback paths.
Timing covers request handling and response serialization inside Rust.
It excludes browser messaging, presentation and network latency.

## Bink movies

The web build also produces `media.wasm` and `rera21-movie.mjs`. Both battle
modes can use the same independent movie client. The host supplies a dedicated 2D canvas
and either individual BIK bytes or a list of top-level MIX files from the
user's installation.
Start the audio context during a user gesture before playing a clip.

```js
import { createMovieClient, playMovie } from '/pkg/rera21-movie.mjs';

const wasm = await (await fetch('/pkg/media.wasm')).arrayBuffer();
const movie = await createMovieClient(wasm);
const controller = new AbortController();
skipButton.onclick = () => controller.abort();
await movie.mount(mixFiles, 'yuri'); // File[] from the host, profile 'ra2' or 'yuri'
movie.open(await movie.readAsset('a01_f00e.bik'));
const finished = await playMovie(movie, canvas, {
  audioContext, signal: controller.signal,
});
```

Mounting reads only archive indexes. RA2 ignores expansion packs, while Yuri
prefers its own movies before looking up shared ones. Close a playing clip
before reading the next entry. If the host already resolves game assets, omit
the mount and use `movie.open(clipBytes)` directly.

Playback owns the client until the promise settles. It sizes the backing
canvas to the movie. Use CSS to fit the display area. Natural completion
returns `true`, skipping returns `false`, and errors reject the promise.
All three close the clip. The host retains the audio context. Pass a
`destination` node for mixing or omit `audioContext` for silent playback.
Use `movie.open(clipBytes, { audio: false })` and `loop: true` in the playback
options for a silent backdrop.

For custom presentation, `open` accepts an ArrayBuffer or Uint8Array of up to
64,000,000 bytes and returns `{ width, height, frames, fpsNum, fpsDen, channels,
sampleRate }`. The same metadata is available as `movie.info`. Use
`movie.seek(zeroBasedFrame)` to reposition the next read. Each `movie.next()`
returns `{ index, rgba, pcm }` or `null` at the end. RGBA is a Uint8ClampedArray
and PCM is interleaved signed 16-bit audio for this picture at its original
sample rate. To feed a device directly, `movie.next(audioContext.sampleRate)`
returns stereo PCM converted to that rate, with continuous filter history
until a seek or a change of output format. Both views expire on the next client call. Copy any data you
need to keep. Release the decoder with `movie.close()`.
