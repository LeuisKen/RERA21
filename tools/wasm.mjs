// Run after building both targets. Check each implementation against an
// independent encoding so two copies of the same Rust bug cannot agree silently.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const { target_directory: target } = JSON.parse(execFileSync('cargo', [
  'metadata', '--format-version', '1', '--locked', '--offline', '--no-deps'
]));
const native = execFileSync(join(target, 'debug', 'rera21-probe'));
const moduleBytes = readFileSync(join(target, 'wasm32-unknown-unknown', 'debug', 'rera21_probe.wasm'));
const { instance } = await WebAssembly.instantiate(moduleBytes);
const word = instance.exports.rera21_probe_word_v1;
const size = 20;
const count = 1024;
assert.equal(native.length, count * size);
for (let tick = 0; tick < count; ++tick) {
  const wasm = Buffer.alloc(size);
  for (let i = 0; i < size / 4; ++i) wasm.writeUInt32LE(word(tick, i) >>> 0, 4 * i);
  const expected = Buffer.alloc(size);
  const state = (BigInt(tick) << 32n) | BigInt(~tick >>> 0);
  expected.writeUInt32LE(tick);
  expected.writeBigUInt64LE(state, 4);
  expected.writeBigUInt64LE(BigInt.asUintN(64, (state << 17n) | (state >> 47n)), 12);
  assert.deepEqual(native.subarray(tick * size, (tick + 1) * size), expected, `native tick ${tick}`);
  assert.deepEqual(wasm, expected, `wasm tick ${tick}`);
}
console.log(`PASS: ${count} synthetic frames, native / Wasm / JS, ${size} bytes per frame`);
