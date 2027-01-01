// Build a portable offline handoff preview from the same client a platform embeds.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { createMatchClient } from '../sdk/web/rera21-match.mjs';

const wasm = readFileSync(join(process.env.CARGO_TARGET_DIR || 'target',
  'wasm32-unknown-unknown', 'release', 'rera21_match.wasm'));
const client = await createMatchClient(wasm);
const { schemaVersion, profiles } = client.listProfiles();
if (schemaVersion !== 2 || !profiles.length) throw new Error('Expected a non-empty v2 profile catalog');

const read = path => readFileSync(path, 'utf8');
const example = JSON.parse(read('examples/platform.json'));
if (example.mode !== 'probe') throw new Error('Only the synthetic probe is supported');
const adapter = read('sdk/web/rera21-match.mjs');
if (/<\/script/i.test(adapter)) throw new Error('The adapter cannot be embedded inline');
const embedded = [
  adapter,
  'const wasmBase64 = ' + JSON.stringify(wasm.toString('base64')) + ';',
  'const example = ' + JSON.stringify(example).replaceAll('<', '\\u003c') + ';'
].join('\n');
const html = read('sdk/web/profile-preview.html').replace('/* EMBED_CLIENT */', () => embedded);
mkdirSync('artifacts/profiles', { recursive: true });
writeFileSync('artifacts/profiles/index.html', html);
console.log('artifacts/profiles/index.html · ' + profiles.length + ' profiles');
