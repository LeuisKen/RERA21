// Dedicated worker only. Keep the file and request limits in sync with library.rs.
const MAX_FILES = 10_000;
const MAX_FILE = 1 << 30;
const MAX_READ = 64 << 20;
const MAX_SUBTITLE = 4 << 20;
const PAGE = 256 << 10;
const MAX_PAGES = 96;
const encoder = new TextEncoder();

function checkFile(file, maxSize) {
  if (!(file instanceof File) || /[\\/:\p{Cc}]/u.test(file.name)
      || encoder.encode(file.name).length > 2048) {
    throw Error('Expected a local file with a flat name');
  }
  if (!Number.isSafeInteger(file.size) || file.size <= 0 || file.size > maxSize) {
    throw RangeError('Invalid file size for ' + file.name);
  }
}

export function mountFiles(files, font) {
  if (!Array.isArray(files) || files.length > MAX_FILES) throw RangeError('Invalid file count');
  const mounted = new Map();
  let hasArchive = false;
  for (const file of files) {
    // A trimmed installation may contain empty MIX placeholders.
    if (file.size === 0) continue;
    const archive = /\.mix$/i.test(file.name);
    const caption = /^subtitle(md)?\.txt$/i.test(file.name);
    if (!archive && !caption && !/\.bik$/i.test(file.name)) continue;
    checkFile(file, caption ? MAX_SUBTITLE : MAX_FILE);
    if (mounted.has(file.name)) throw Error('Duplicate game file ' + file.name);
    mounted.set(file.name, file);
    hasArchive ||= archive;
  }
  if (!hasArchive) throw Error('Select local MIX files');
  if (font != null) {
    checkFile(font, MAX_READ);
    if (!/\.(ttf|ttc|otf|otc)$/i.test(font.name)) throw Error('Expected a TrueType or OpenType font');
  }
  if (typeof FileReaderSync !== 'function') throw Error('This worker requires FileReaderSync');
  const reader = new FileReaderSync();
  const pages = new Map();
  const list = JSON.stringify(Array.from(mounted, ([name, file]) => [name, file.size]));

  function read(file, start, length) {
    const buffer = reader.readAsArrayBuffer(file.slice(start, start + length));
    if (buffer.byteLength !== length) throw Error('Incomplete read of ' + file.name);
    return new Uint8Array(buffer);
  }

  globalThis.mixList = () => list;
  globalThis.fontData = () => font ? read(font, 0, font.size) : new Uint8Array();
  globalThis.mixRead = (name, offset, count) => {
    const file = mounted.get(name);
    if (!file) throw Error('Unknown game file ' + name);
    if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isSafeInteger(count)
        || count < 0 || count > MAX_READ || offset > file.size - count) {
      throw RangeError('Invalid read range for ' + name);
    }
    if (count === 0) return new Uint8Array();
    const start = offset - offset % PAGE;
    if (offset + count > start + PAGE) return read(file, offset, count);

    const key = name + ':' + start;
    let page = pages.get(key);
    if (!page) {
      page = read(file, start, Math.min(PAGE, file.size - start));
      if (pages.size >= MAX_PAGES) pages.delete(pages.keys().next().value);
      pages.set(key, page);
    }
    return page.slice(offset - start, offset - start + count);
  };
}
