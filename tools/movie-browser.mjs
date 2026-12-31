// Exercise the shipped WebAssembly adapter without any installed game data.
import { createMovieClient, playMovie } from '/pkg/rera21-movie.mjs';

// One constant 8x8 picture with a mono DC tone in a one-entry MIX.
function pack(name, luma) {
  const index = new DataView(new ArrayBuffer(18));
  index.setUint16(0, 1, true);
  index.setUint32(2, 196, true);
  index.setUint32(6, 0x16b2862e, true); // CRC32 of TEST.BIK
  index.setUint32(14, 196, true);
  const frame = new DataView(new ArrayBuffer(196));
  const words = [188, 1, 132, 1, 8, 8, 30, 1, 0, 1, 1920, 22050, 7, 65, 196, 40, 1920];
  words.forEach((value, i) => frame.setUint32(4 + i * 4, value, true));
  frame.setUint8(72, 16);
  frame.setUint8(75, 24);
  frame.setUint8(102, 31 << 2);
  frame.setUint8(103, 31 << 3);
  frame.setUint32(108, 32, true);
  for (const [i, color] of [luma, 128, 128].entries()) {
    const base = 112 + i * 28;
    frame.setUint8(base + 11, 16);
    frame.setUint32(base + 12, 0x40100340 | (color >> 4) << 31, true);
    frame.setUint8(base + 16, (color >> 5) | (color & 15) << 3);
  }
  return new File([index, 'BIKi', new Uint8Array(frame.buffer, 4)], name);
}

export async function checkMovies() {
  const wasm = await (await fetch('/pkg/media.wasm')).arrayBuffer();
  const client = await createMovieClient(wasm);
  const canvas = document.createElement('canvas');
  const files = [pack('movies01.mix', 16), pack('movmd03.mix', 235)];
  for (const profile of ['ra2', 'yuri', 'ra2']) {
    await client.mount(files, profile);
    const clip = await client.readAsset('test.bik');
    client.open(clip);
    const { pcm } = client.next(48000);
    if (pcm.length !== 3200 || pcm.some(x => x !== -724)) throw Error('Movie audio mismatch');
    client.seek(0);
    if (!await playMovie(client, canvas) || client.info) throw Error('Movie did not finish');
    const pixel = canvas.getContext('2d').getImageData(0, 0, 1, 1).data;
    if (pixel[0] !== (profile === 'ra2' ? 0 : 255)) throw Error('Wrong movie profile');

    client.open(clip);
    const skip = new AbortController();
    const playing = playMovie(client, canvas, { loop: true, signal: skip.signal });
    skip.abort();
    const replacement = client.open(clip, { audio: false });
    if (await playing || client.info !== replacement || client.next().pcm.length) {
      throw Error('Skipping affected the replacement movie');
    }
    client.close();
  }
}
