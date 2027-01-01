import assert from 'node:assert/strict';
import test from 'node:test';
import { ASSETS, HOME, POLICY, isPage, mimeType, resourceName } from './entry/src/main/ets/pages/Origin.ts';

test('only the default page and four Web client links can navigate', () => {
  assert.ok(isPage(HOME));
  for (const game of ['ra2', 'yuri']) {
    for (const start of ['menu', 'battle']) {
      const link = new URL(HOME);
      link.searchParams.set('game', game);
      link.searchParams.set('start', start);
      assert.ok(isPage(link.href));
      assert.equal(resourceName('GET', link.href), 'index.html');
    }
  }
  assert.ok(!isPage(new URL('engine.mjs', HOME).href));
});

test('serve packaged resources with module, stylesheet and Wasm MIME types', () => {
  for (const asset of ASSETS) {
    assert.equal(resourceName('GET', new URL(asset, HOME).href), asset);
    if (/\.m?js$/.test(asset)) assert.equal(mimeType(asset), 'text/javascript');
  }
  assert.equal(mimeType('client_bg.wasm'), 'application/wasm');
  assert.equal(mimeType('style.css'), 'text/css');
  assert.equal(mimeType('index.html'), 'text/html');
  assert.match(POLICY, /worker-src 'self'/);
  assert.match(POLICY, /connect-src 'self'/);
  assert.doesNotMatch(POLICY, /'unsafe-eval'|'unsafe-inline'/);
});

test('reject other origins, methods, unexpected queries and unlisted files', () => {
  assert.equal(resourceName('POST', HOME), '');
  for (const url of [
    'file:///index.html', 'data:text/html,1', 'https://rera21.invalid.example/index.html',
    'https://rera21.invalid@evil.example/index.html', HOME + '?remote=1', HOME + '#x',
    'https://rera21.invalid/../client.js', 'https://rera21.invalid/%2e%2e/client.js',
    new URL('game.mix', HOME).href, new URL('client.js?remote=1', HOME).href
  ]) {
    assert.ok(!isPage(url));
    assert.equal(resourceName('GET', url), '');
  }
});
