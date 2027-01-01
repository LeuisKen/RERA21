// This worker owns one BattleSession. Rayon helpers only observe its snapshot.
// Keep synchronous waits and JSON serialization away from the browser UI.
let api;
let offset;
let capacity;
let scratch;
const encoder = new TextEncoder();

async function initialize({ root, threads, id }) {
  if (threads > 1) {
    const mod = await import(new URL('threaded.js', root));
    api = await mod.default();
    if (!(api.memory.buffer instanceof SharedArrayBuffer)) throw Error('Expected shared memory');
    postMessage({ id, phase: 'pool' });
    await mod.initThreadPool(threads - 1);
    scratch = new Uint8Array(256);
  } else {
    const response = await fetch(new URL('serial.wasm', root));
    if (!response.ok) throw Error(`Wasm fetch failed (${response.status})`);
    api = (await WebAssembly.instantiate(await response.arrayBuffer())).instance.exports;
  }
  capacity = api.rera21_battle_capacity_v2() >>> 0;
  offset = api.rera21_battle_buffer_v2() >>> 0;
}

self.onmessage = async ({ data }) => {
  const { id, op } = data;
  try {
    if (op === 'init') {
      await initialize(data);
      postMessage({ id });
    } else if (op === 'ack') {
      api.rera21_battle_ack_cues_v1(data.through);
      postMessage({ id });
    } else if (op === 'battle') {
      const input = data.input;
      const slab = new Uint8Array(api.memory.buffer, offset, capacity);
      // TextEncoder cannot write directly to shared Wasm memory in some
      // engines. Grow a private staging buffer only for large requests.
      const needed = Math.min(capacity, input.length * 3);
      if (scratch && scratch.length < needed) {
        scratch = new Uint8Array(needed);
      }
      const { read, written } = encoder.encodeInto(input, scratch || slab);
      if (scratch && read === input.length) slab.set(scratch.subarray(0, written));
      const start = data.diagnostics && performance.now();
      let length = api.rera21_battle_v2(read === input.length ? written : capacity + 1) >>> 0;
      const millis = data.diagnostics && performance.now() - start;
      let address = offset;
      if (length === 0) {
        const extra = BigInt.asUintN(64, api.rera21_battle_overflow_v1());
        length = Number(extra >> 32n);
        address = Number(extra & 0xffffffffn);
        if (!length) throw Error('Battle response serialization failed');
      } else if (length > capacity) {
        throw Error('Invalid battle response length');
      }
      // Memory can grow in battle_v2. Transfer a private copy of just the
      // response, never the shared heap or a stale pre-call view.
      const bytes = new Uint8Array(api.memory.buffer, address, length).slice();
      const stamp = data.stamp ? BigInt.asUintN(64, api.rera21_battle_sync_v1()) : undefined;
      const tasks = data.diagnostics ? api.rera21_battle_tasks_v1?.() : undefined;
      postMessage({ id, bytes, stamp, tasks, millis }, [bytes.buffer]);
    } else {
      throw new Error('Invalid battle operation');
    }
  } catch (e) {
    postMessage({ id, error: String(e) });
  }
};
