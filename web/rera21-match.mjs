// The platform supplies the Wasm bytes. No page, lobby or transport is required.
const capacity = 65536;
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: true });

export async function createMatchClient(wasmBytes) {
  const { instance } = await WebAssembly.instantiate(wasmBytes);
  const { memory, rera21_buffer_v1, rera21_launch_v1, rera21_profiles_v1 } = instance.exports;
  const offset = rera21_buffer_v1() >>> 0;

  function response(length) {
    if (!length || length > capacity) throw new RangeError('Invalid match response length');
    // Rust allocations can grow memory, detaching views created before the call.
    return JSON.parse(decoder.decode(new Uint8Array(memory.buffer, offset, length)));
  }

  return {
    listProfiles() {
      if (!rera21_profiles_v1) throw new Error('This Wasm build does not support profile discovery');
      return response(rera21_profiles_v1() >>> 0);
    },
    launch(request, { checkOnly = false } = {}) {
      const json = JSON.stringify(request);
      if (json === undefined) throw new TypeError('Expected a JSON launch request');
      const input = encoder.encode(json);
      // Oversized requests use the same Rust error path as native stdin.
      if (input.length <= capacity) {
        new Uint8Array(memory.buffer, offset, capacity).set(input);
      }
      const length = rera21_launch_v1(Math.min(input.length, capacity + 1), checkOnly ? 1 : 0) >>> 0;
      return response(length);
    }
  };
}

// One dedicated coordinator per client. The original launch-only client
// remains usable with standalone Wasm bytes and no Worker dependency.
async function openBattle(root, threads, { timeoutMs, startupTimeoutMs, poolTimeoutMs }) {
  const worker = new Worker(new URL('./battle-worker.mjs', import.meta.url), { type: 'module' });
  const pending = new Map();
  let next = 0;
  let failure;
  let timer;
  // Detect a failed nested helper even when it cannot notify its blocked
  // coordinator. A failed match is never restarted or replayed implicitly.
  function watch(limit = timeoutMs) {
    clearTimeout(timer);
    if (!pending.size) return;
    timer = setTimeout(() => {
      // A suspended tab may deliver the timer before an already queued reply.
      if (globalThis.document?.hidden) return watch(limit);
      timer = setTimeout(() => stop(new Error('Battle worker timed out')), 250);
    }, limit);
  }
  function stop(reason = new Error('Battle client closed')) {
    if (failure) return;
    failure = reason;
    clearTimeout(timer);
    worker.terminate();
    for (const { reject } of pending.values()) reject(reason);
    pending.clear();
  }
  worker.onmessage = ({ data }) => {
    const promise = pending.get(data.id);
    if (!promise) return;
    if (data.phase === 'pool' && promise.op === 'init') return watch(poolTimeoutMs);
    if (data.error) return stop(new Error(data.error));
    pending.delete(data.id);
    watch();
    promise.resolve(data);
  };
  worker.onerror = e => stop(new Error(e.message || 'Battle worker failed'));
  worker.onmessageerror = () => stop(new Error('Invalid battle worker message'));
  function call(op, payload) {
    if (failure) return Promise.reject(failure);
    const id = ++next;
    return new Promise((resolve, reject) => {
      pending.set(id, { op, resolve, reject });
      try {
        worker.postMessage({ id, op, ...payload });
        if (pending.size === 1) watch(op === 'init' ? startupTimeoutMs : timeoutMs);
      } catch (e) {
        pending.delete(id);
        reject(e);
      }
    });
  }
  try {
    await call('init', { root, threads });
  } catch (e) {
    stop(e);
    throw e;
  }
  return {
    threads,
    close: () => stop(),
    async battle(request, { stamp = false, diagnostics = false } = {}) {
      const input = JSON.stringify(request);
      if (input === undefined) throw new TypeError('Expected a battle request');
      const result = await call('battle', { input, stamp, diagnostics });
      const state = JSON.parse(decoder.decode(result.bytes));
      return { state, stamp: result.stamp, tasks: result.tasks, millis: result.millis };
    },
    async acknowledgeCues(through) {
      if (!Number.isInteger(through) || through < 0 || through > 0xffffffff) {
        throw new RangeError('Expected a 32-bit unsigned cue sequence');
      }
      await call('ack', { through });
    },
  };
}

/**
 * root names the directory produced by tools/build-web.sh.
 * threads counts the coordinator as one lane. Set it to 1 for serial execution.
 */
export async function createBattleClient(root, {
  threads = Math.min(4, globalThis.navigator?.hardwareConcurrency || 1),
  requireThreads = false,
  timeoutMs = 30000,
  startupTimeoutMs = 120000,
  poolTimeoutMs = 5000,
} = {}) {
  if (!Number.isInteger(threads) || threads < 1 || threads > 16) {
    throw new RangeError('Expected 1 to 16 simulation threads');
  }
  const limits = { timeoutMs, startupTimeoutMs, poolTimeoutMs };
  if (Object.values(limits).some(t => !Number.isInteger(t) || t < 1 || t > 2147483647)) {
    throw new RangeError('Expected a positive timeout in milliseconds');
  }
  const url = new URL(root, globalThis.location.href);
  if (!url.pathname.endsWith('/')) url.pathname += '/';
  let fallbackReason;
  if (threads > 1 && globalThis.crossOriginIsolated && typeof SharedArrayBuffer === 'function') {
    try {
      return await openBattle(url.href, threads, limits);
    } catch (e) {
      if (requireThreads) throw e;
      fallbackReason = e.message;
    }
  } else if (threads > 1 || requireThreads) {
    fallbackReason = 'Parallel battle requires cross-origin isolation and multiple threads';
    if (requireThreads) throw new Error(fallbackReason);
  }
  return { ...await openBattle(url.href, 1, limits), fallbackReason };
}
