// ArkWeb resolves this reserved origin inside the HAP. Never derive a rawfile
// path from an arbitrary request or expose a native bridge to a remote page.
const BASE = 'https://rera21.invalid/';
export const HOME = BASE + 'index.html';
export const POLICY = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; " +
  "worker-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; " +
  "base-uri 'none'; form-action 'none'";
export const ASSETS: string[] = [
  'index.html', 'style.css', 'page.mjs', 'input.mjs', 'lock.mjs',
  'engine.mjs', 'resources.mjs', 'client.js', 'client_bg.wasm'
];

export function isPage(url: string): boolean {
  return url === HOME || url === HOME + '?game=ra2&start=menu' ||
    url === HOME + '?game=ra2&start=battle' || url === HOME + '?game=yuri&start=menu' ||
    url === HOME + '?game=yuri&start=battle';
}

export function resourceName(method: string, url: string): string {
  if (method !== 'GET' || !url.startsWith(BASE)) return '';
  if (isPage(url)) return 'index.html';
  const name = url.substring(BASE.length);
  return ASSETS.includes(name) ? name : '';
}

export function mimeType(name: string): string {
  if (name === 'client_bg.wasm') return 'application/wasm';
  if (name === 'index.html') return 'text/html';
  if (name === 'style.css') return 'text/css';
  return 'text/javascript';
}
