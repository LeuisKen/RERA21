import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { createMatchClient } from '../sdk/web/rera21-match.mjs';

const profile = process.argv.includes('--release') ? 'release' : 'debug';
const { target_directory: target } = JSON.parse(execFileSync('cargo', [
  'metadata', '--format-version', '1', '--locked', '--offline', '--no-deps'
]));
const native = join(target, profile, process.platform === 'win32' ? 'rera21-match.exe' : 'rera21-match');
const wasm = join(target, 'wasm32-unknown-unknown', profile, 'rera21_match.wasm');
const client = await createMatchClient(readFileSync(wasm));
const example = JSON.parse(readFileSync('examples/platform.json', 'utf8'));

let cases = 0;
function verifyProfiles() {
  const catalog = {
    schemaVersion: 2,
    profiles: [
      { id: 'ra2', name: 'Red Alert 2', module: 'classic-rts', revision: 1 },
      { id: 'yuri', name: "Yuri's Revenge", module: 'classic-rts', revision: 1 }
    ]
  };
  const stdout = execFileSync(native, ['--list-profiles'], { encoding: 'utf8', timeout: 10000 });
  assert.deepEqual(JSON.parse(stdout), catalog);
  assert.deepEqual(client.listProfiles(), catalog);
  cases++;
}

function verify(request, code, expectedEvents, checkOnly = false) {
  const args = ['--launch', '-'];
  if (checkOnly) args.push('--check');
  const result = spawnSync(native, args, { input: JSON.stringify(request), encoding: 'utf8', timeout: 10000 });
  if (result.error) throw result.error;
  assert.equal(result.status, code, result.stderr || result.stdout);
  const events = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.deepEqual(events.map(e => e.event), expectedEvents);
  assert.deepEqual(client.launch(request, { checkOnly }), { exitCode: code, events });
  if (code === 0) {
    for (const event of events) {
      assert.equal(event.gameId, request.gameId);
      if (request.schemaVersion === 2) {
        assert.equal(event.profileId, request.profileId);
        assert.equal(event.profileRevision, 1);
      } else {
        assert.ok(!Object.hasOwn(event, 'profileId') && !Object.hasOwn(event, 'profileRevision'));
      }
    }
    if (!checkOnly) assert.equal(events.at(-1).frames, 1024);
  }
  cases++;
  return events;
}

const probeEvents = ['probe-started', 'probe-ended'];
verify(example, 0, probeEvents);
verify(example, 0, ['validated'], true);
verify({ ...example, mode: 'online' }, 3, ['error']);
const v2 = { ...example, schemaVersion: 2 };
assert.equal(verify(v2, 2, ['error'])[0].code, 'missing_profile');
const missing = { ...example };
delete missing.gameId;
verify(missing, 2, ['error']);
// The request fits in 65,536 JS code units, but exceeds the byte limit in UTF-8.
verify({ ...example, playerName: '测'.repeat(22000) }, 2, ['error']);

verifyProfiles();
const ra2 = { ...v2, profileId: 'ra2' };
const yuri = { ...v2, profileId: 'yuri' };
for (const request of [ra2, yuri]) {
  verify(request, 0, ['validated'], true);
  assert.equal(verify(request, 0, probeEvents)[1].checksum, 1486768170);
  const guest = { ...request, hostMode: false, mode: 'online' };
  delete guest.gameOpts;
  verify(guest, 0, ['validated'], true);
  assert.equal(verify(guest, 3, ['error'])[0].code, 'session_unavailable');
}
for (const [request, error] of [
  [{ ...example, profileId: 'ra2' }, 'invalid_request'],
  [{ ...example, schemaVersion: 99 }, 'unsupported_version'],
  [{ ...v2, profileId: '' }, 'unknown_profile'],
  [{ ...v2, profileId: 'RA2' }, 'unknown_profile'],
  [{ ...v2, profileId: null }, 'invalid_request'],
  [{ ...v2, profileId: 4 }, 'invalid_request'],
  [{ ...yuri, profileRevision: 1 }, 'invalid_request'],
  [{ ...ra2, gameOpts: { ...ra2.gameOpts, profileId: 'yuri' } }, 'invalid_request'],
  [{ ...v2, mode: 'online', profileId: 'unregistered' }, 'unknown_profile']
]) {
  assert.equal(verify(request, 2, ['error'], true)[0].code, error);
}
// Reuse the same Wasm instance after failures. Old events must not leak to this match.
verifyProfiles();
verify(ra2, 0, probeEvents);
verify({ ...example, gameId: 'demo-002' }, 0, probeEvents);
console.log(`PASS: direct launch (${profile}), native / Wasm, ${cases} cases`);
