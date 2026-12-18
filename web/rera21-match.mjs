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
