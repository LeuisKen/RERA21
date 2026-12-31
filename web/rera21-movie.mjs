// A movie owns its media instance. No frame, clock or sound enters the battle worker.
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8', { fatal: true });

export async function createMovieClient(wasmBytes) {
  const { instance } = await WebAssembly.instantiate(wasmBytes);
  const { memory, media_input, media_run, media_output } = instance.exports;
  let info, archives, mounting = false;

  function run(command, body) {
    const header = encoder.encode(JSON.stringify(command));
    const size = header.length + (body?.length || 0);
    const input = media_input(size) >>> 0;
    if (!input) throw new RangeError('Invalid media request length');
    const bytes = new Uint8Array(memory.buffer, input, size);
    bytes.set(header);
    if (body) bytes.set(body, header.length);

    // A decode can grow memory and detach the input view.
    const length = media_run(header.length) >>> 0;
    const offset = media_output() >>> 0;
    const output = new DataView(memory.buffer, offset, length);
    const end = 4 + output.getUint32(0, true);
    if (end > length) throw new Error('Invalid media header length');
    const meta = JSON.parse(decoder.decode(new Uint8Array(output.buffer, offset + 4, end - 4)));
    if (meta.error) throw new Error(meta.error);
    return { meta, data: new Uint8Array(output.buffer, offset + end, length - end) };
  }

  function close() {
    if (!info) return;
    info = undefined;
    run({ op: 'bikClose' });
  }

  return {
    get info() { return info; },
    // Only indexes are read while mounting. Pack contents stay in the host.
    async mount(files, profile) {
      if (mounting) throw new Error('Mount in progress');
      const packs = Array.from(files).filter(file => file.size > 0);
      close();
      const { sources, prefix } = run({
        op: 'bikSources', profile, names: packs.map(f => f.name),
      }).meta;
      mounting = true;
      archives = undefined;
      run({ op: 'reset' });
      try {
        for (const source of sources) {
          const file = packs[source];
          const bytes = await file.slice(0, Math.min(prefix, file.size)).arrayBuffer();
          run({ op: 'mount', source, base: 0, total: file.size, name: file.name.toLowerCase() },
              new Uint8Array(bytes));
        }
        archives = packs;
      } finally {
        mounting = false;
      }
    },
    async readAsset(name) {
      if (!archives || info) throw new Error('Mount packs and close the current movie first');
      const { source, offset, len, missing } = run({ op: 'get', name }).meta;
      if (missing) throw new Error('Movie not found');
      if (len > 64_000_000) throw new RangeError('Movie too large');
      const packs = archives;
      const bytes = await packs[source].slice(offset, offset + len).arrayBuffer();
      if (archives !== packs) throw new Error('Movie archives changed during read');
      if (bytes.byteLength !== len) throw new Error('Truncated movie');
      return bytes;
    },
    open(bytes, { audio = true } = {}) {
      if (mounting) throw new Error('Mount in progress');
      if (bytes instanceof ArrayBuffer) bytes = new Uint8Array(bytes);
      if (!(bytes instanceof Uint8Array)) throw new TypeError('Expected BIK bytes');
      if (bytes.length > 64_000_000) throw new RangeError('Movie too large');
      close();
      info = Object.freeze(run({ op: 'bikOpen', audio }, bytes).meta);
      return info;
    },
    seek(frame) {
      if (!info || !Number.isInteger(frame) || frame < 0 || frame >= info.frames) {
        throw new RangeError('Invalid movie frame');
      }
      run({ op: 'bikSeek', frame });
    },
    // Both views are borrowed until the next media call. Copy only to retain them.
    next(outputRate) {
      if (!info) throw new Error('Open a movie first');
      const { meta, data } = run({ op: 'bikNext', outputRate });
      const channels = info.channels && outputRate ? 2 : info.channels;
      if (meta.done) return null;
      const n = meta.rgbaBytes;
      const tail = data.length - n;
      if (n !== info.width * info.height * 4 || tail < 0 ||
          (channels ? tail % (2 * channels) : tail)) {
        throw new Error('Invalid movie frame length');
      }
      const rgba = new Uint8ClampedArray(data.buffer, data.byteOffset, n);
      // The variable-length JSON header can leave the PCM payload unaligned.
      const start = data.byteOffset + n;
      const pcm = start % 2 ? new Int16Array(data.slice(n).buffer)
                            : new Int16Array(data.buffer, start, tail / 2);
      return { index: meta.index, rgba, pcm };
    },
    close,
  };
}

function schedule(context, destination, pcm, due, sources) {
  const buffer = context.createBuffer(2, pcm.length / 2, context.sampleRate);
  for (let c = 0; c < 2; c++) {
    const out = buffer.getChannelData(c);
    for (let i = 0; i < out.length; i++) out[i] = pcm[i * 2 + c] / 32768;
  }
  const source = context.createBufferSource();
  source.buffer = buffer;
  source.connect(destination);
  source.onended = () => sources.delete(source);
  source.start(due);
  sources.add(source);
}

// Hold only the next picture. Schedule its samples on the same clock, then
// present it before asking Wasm for another frame. Keep the last picture for
// its full interval, including at loop boundaries.
export async function playMovie(movie, canvas, {
  audioContext, destination = audioContext?.destination, loop = false, signal,
} = {}) {
  const info = movie.info;
  if (!info) throw new Error('Open a movie first');
  const audio = info.channels && audioContext;
  const clock = audio ? () => audio.currentTime : () => performance.now() / 1000;
  const period = info.fpsDen / info.fpsNum;
  const sources = new Set();
  let request, abort;
  try {
    if (signal?.aborted) return false;
    if (audio && audio.state !== 'running') throw new Error('Start the audio context before playback');
    const ctx = canvas.getContext('2d');
    if (!ctx) throw new Error('Canvas 2D unavailable');
    canvas.width = info.width;
    canvas.height = info.height;
    let image;
    const rate = audio?.sampleRate;
    let due = -1;
    let nextSample = -1;

    function prepare() {
      let frame = movie.next(rate);
      if (!frame && loop) {
        movie.seek(0);
        frame = movie.next(rate);
      }
      if (audio) due = nextSample / rate;
      if (!frame) {
        image = undefined;
        return;
      }
      image = new ImageData(frame.rgba, info.width, info.height);
      const now = clock();
      if (!audio) {
        due = Math.max(due, now);
        return;
      }
      // Keep a continuous integer sample clock, including across fractional
      // frame durations. Re-anchor on first play or after a suspended tab.
      if (due < now) {
        nextSample = Math.ceil((now + 0.02) * rate);
        due = nextSample / rate;
      }
      if (frame.pcm.length) schedule(audio, destination, frame.pcm, due, sources);
      nextSample += frame.pcm.length / 2;
    }

    prepare();
    return await new Promise((resolve, reject) => {
      abort = () => resolve(false);
      signal?.addEventListener('abort', abort, { once: true });
      function tick() {
        try {
          if (movie.info !== info) return resolve(false);
          if (audio && audio.state === 'closed') throw new Error('Audio context closed');
          if (clock() >= due) {
            if (!image) return resolve(true);
            ctx.putImageData(image, 0, 0);
            if (!audio) due += period;
            prepare();
          }
          request = requestAnimationFrame(tick);
        } catch (error) {
          reject(error);
        }
      }
      tick();
    });
  } finally {
    if (abort) signal?.removeEventListener('abort', abort);
    if (request !== undefined) cancelAnimationFrame(request);
    for (const source of sources) source.stop();
    if (movie.info === info) movie.close();
  }
}
