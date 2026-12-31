import assert from 'node:assert/strict';
import test from 'node:test';
import { File } from 'node:buffer';
import { mountFiles } from './resources.mjs';

// Simulate large local files without allocating their contents.
const reads = [];
globalThis.File ??= File;
globalThis.FileReaderSync = class {
  readAsArrayBuffer({ name, start, end, byte, delta }) {
    reads.push([name, start, end]);
    const bytes = new Uint8Array(end - start + delta);
    for (let i = 0; i < bytes.length; i++) bytes[i] = start + i + byte;
    return bytes.buffer;
  }
};
function local(name, size, byte = 1, delta = 0) {
  const file = new File([], name);
  Object.defineProperty(file, 'size', { value: size });
  file.slice = (start, end) => ({ name, start, end, byte, delta });
  return file;
}
test.beforeEach(() => { reads.length = 0; });

test('mounts only nonempty MIX files, preserving names and reading lazily', () => {
  mountFiles([local('RA2.MiX', 12), local('notes.txt', 8), local('empty.mix', 0), local('地图.mix', 9)]);
  assert.deepEqual(JSON.parse(mixList()), [['RA2.MiX', 12], ['地图.mix', 9]]);
  assert.throws(() => mixRead('ra2.mix', 0, 1), /Unknown/);
  assert.throws(() => mixRead('notes.txt', 0, 1), /Unknown/);
  assert.deepEqual(fontData(), new Uint8Array());
  assert.deepEqual(reads, []);
});

test('streams optional movies and mounts only the two known subtitle override names', () => {
  const game = local('game.mix', 32);
  const video = local('A01_F00E.BIK', 2 ** 30, 2);
  const ra2 = local('SUBTITLE.TXT', 16, 3);
  const yuri = local('subtitlemd.txt', 12, 4);
  mountFiles([game, video, ra2, yuri, local('subtitle-user.txt', 1), local('empty.bik', 0)]);
  assert.deepEqual(JSON.parse(mixList()), [game, video, ra2, yuri].map(f => [f.name, f.size]));
  assert.deepEqual(reads, []);
  assert.deepEqual(mixRead(video.name, video.size - 2, 2), Uint8Array.of(0, 1));
  assert.deepEqual(reads, [[video.name, video.size - (256 << 10), video.size]]);
  assert.deepEqual(mixRead(ra2.name, 0, 2), Uint8Array.of(3, 4));
  assert.deepEqual(mixRead(yuri.name, 0, 2), Uint8Array.of(4, 5));
  assert.throws(() => mountFiles([video, ra2, yuri]), /Select/);
  assert.throws(() => mountFiles([game, local('subtitle.txt', (4 << 20) + 1)]), /size/);
  assert.throws(() => mountFiles([game, local('bad.bik', 2 ** 30 + 1)]), /size/);
});

test('rejects invalid mounts and oversized or mislabeled fonts', () => {
  const file = local('test.mix', 10);
  for (const name of ['../bad.mix', 'sub\\bad.mix', 'C:bad.mix', 'a\0b.mix', '字'.repeat(700) + '.mix']) {
    assert.throws(() => mountFiles([local(name, 1)]), /flat/);
  }
  assert.throws(() => mountFiles([local('tiny.mix', 0)]), /Select/);
  assert.throws(() => mountFiles([file, file]), /Duplicate/);
  assert.throws(() => mountFiles(Array(10_001).fill(file)), /count/);
  assert.throws(() => mountFiles([local('huge.mix', 2 ** 30 + 1)]), /size/);
  assert.throws(() => mountFiles([file], local('large.ttf', 2 ** 26 + 1)), /size/);
  assert.throws(() => mountFiles([file], file), /font/);
  assert.deepEqual(reads, []);
});

test('rejects invalid and excessive ranges before any file access', () => {
  const size = 2 ** 30;
  mountFiles([local('a.mix', size)]);
  for (const [offset, count] of [[-1, 0], [1.5, 1], [NaN, 1], [0, -1], [0, 0.5],
    [0, Infinity], [size, 1], [Number.MAX_SAFE_INTEGER, 8], [0, 2 ** 26 + 1]]) {
    assert.throws(() => mixRead('a.mix', offset, count), RangeError);
  }
  assert.deepEqual(mixRead('a.mix', size, 0), new Uint8Array());
  assert.deepEqual(reads, []);
});

test('reuses small reads, clips the last page and bypasses cache across pages', () => {
  const page = 256 << 10;
  mountFiles([local('a.mix', page + 5), local('b.mix', 5, 2)], local('font.TTC', 2, 3));
  mixRead('a.mix', 10, 1)[0] = 99;
  assert.deepEqual(mixRead('a.mix', 10, 2), Uint8Array.of(11, 12));
  assert.deepEqual(mixRead('b.mix', 1, 1), Uint8Array.of(3));
  assert.deepEqual(mixRead('a.mix', page + 4, 1), Uint8Array.of(5));
  assert.deepEqual(mixRead('a.mix', page - 1, 2), Uint8Array.of(0, 1));
  assert.deepEqual(fontData(), Uint8Array.of(3, 4));
  assert.deepEqual(reads, [
    ['a.mix', 0, page], ['b.mix', 0, 5], ['a.mix', page, page + 5],
    ['a.mix', page - 1, page + 1], ['font.TTC', 0, 2],
  ]);
});

test('bounds cached pages and drops stale data on remount', () => {
  const files = Array.from({ length: 97 }, (_, i) => local(i + '.mix', 2));
  mountFiles(files);
  for (const file of files) mixRead(file.name, 0, 1);
  mixRead('0.mix', 0, 1);
  assert.equal(reads.length, 98);
  mountFiles([local('0.mix', 2, 9)]);
  assert.deepEqual(mixRead('0.mix', 0, 1), Uint8Array.of(9));
  assert.throws(() => mixRead('1.mix', 0, 1), /Unknown/);
});

test('never caches incomplete reads and checks font length', () => {
  mountFiles([local('bad.mix', 3, 1, -1)], local('bad.ttf', 3, 1, 1));
  assert.throws(() => mixRead('bad.mix', 0, 1), /Incomplete/);
  assert.throws(() => mixRead('bad.mix', 0, 1), /Incomplete/);
  assert.throws(() => fontData(), /Incomplete/);
  assert.equal(reads.length, 3);
});
