#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ASSETS } from './entry/src/main/ets/pages/Origin.ts';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '../..');
const source = resolve(root, process.env.CARGO_TARGET_DIR || 'target', 'play');
const output = join(here, 'entry/src/main/resources/rawfile/play');
const args = process.argv.slice(2);

if (args.length === 0) {
  execFileSync('sh', ['tools/build-play.sh'], { cwd: root, stdio: 'inherit' });
} else if (args.length !== 1 || args[0] !== '--stage-only') {
  throw Error('Usage: node apps/harmonyos/prepare.mjs [--stage-only]');
}

// Do not copy arbitrary files from a shared target directory into the HAP.
for (const name of ASSETS) {
  const file = lstatSync(join(source, name));
  if (!file.isFile() || !file.size) throw Error('Missing Web client file: ' + name);
}
if (!WebAssembly.validate(readFileSync(join(source, 'client_bg.wasm')))) {
  throw Error('Invalid WebAssembly module. Rebuild the Web client.');
}
if (existsSync(output)) {
  if (!lstatSync(output).isDirectory()) throw Error('Unexpected staging path: ' + output);
  for (const name of readdirSync(output)) {
    if (!ASSETS.includes(name) || !lstatSync(join(output, name)).isFile()) {
      throw Error('Unexpected file in generated client directory: ' + name);
    }
  }
}
const media = join(here, 'AppScope/resources/base/media');
mkdirSync(media, { recursive: true });
copyFileSync(join(root, 'crates/client-core/branding/Icon.png'), join(media, 'app_icon.png'));
mkdirSync(output, { recursive: true });
for (const name of ASSETS) copyFileSync(join(source, name), join(output, name));
console.log('Staged ' + ASSETS.length + ' Web client files in ' + output);
