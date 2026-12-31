use base64::{Engine, engine::general_purpose::STANDARD};
use lzokay::compress::{Dict, compress_no_alloc, compress_worst_size};
use std::fmt::Write;

const BLOCK: usize = 8192;

fn section(out: &mut String, name: &str, data: &[u8]) {
    write!(out, "\r\n[{name}]\r\n").unwrap();
    let encoded = STANDARD.encode(data);
    out.reserve(encoded.len());
    for (i, line) in encoded.as_bytes().chunks(70).enumerate() {
        write!(out, "{}={}\r\n", i + 1, std::str::from_utf8(line).unwrap()).unwrap();
    }
}

pub(super) fn lzo(
    out: &mut String,
    name: &str,
    data: &[u8],
    dict: &mut Dict,
) -> Result<(), String> {
    let mut packed = Vec::new();
    let mut scratch = [0; compress_worst_size(BLOCK)];
    for raw in data.chunks(BLOCK) {
        let n =
            compress_no_alloc(raw, &mut scratch, dict).map_err(|_| "map LZO compression failed")?;
        packed.extend_from_slice(&(n as u16).to_le_bytes());
        packed.extend_from_slice(&(raw.len() as u16).to_le_bytes());
        packed.extend_from_slice(&scratch[..n]);
    }
    section(out, name, &packed);
    Ok(())
}

pub(super) fn plane(out: &mut String, name: &str, data: &[u8]) {
    let mut packed = Vec::new();
    for raw in data.chunks(BLOCK) {
        let start = packed.len();
        packed.extend_from_slice(&[0; 2]);
        packed.extend_from_slice(&(raw.len() as u16).to_le_bytes());
        format80(raw, &mut packed);
        let size = packed.len() - start - 4;
        packed[start..start + 2].copy_from_slice(&(size as u16).to_le_bytes());
    }
    section(out, name, &packed);
}

/// Sparse planes consist mostly of empty-cell runs. Encode them as fills,
/// batching the intervening cells into literal spans of up to 63 bytes.
fn format80(mut data: &[u8], out: &mut Vec<u8>) {
    let mut literals = 0;
    while let Some(&value) = data.first() {
        let count = data.iter().take_while(|&&n| n == value).count();
        if count >= 4 {
            out.push(0xfe);
            out.extend_from_slice(&(count as u16).to_le_bytes());
            out.push(value);
            literals = 0;
        } else {
            for _ in 0..count {
                if literals == 0 {
                    out.push(0x80);
                }
                let control = out.len() - 1 - literals;
                out[control] += 1;
                out.push(value);
                literals = (literals + 1) % 63;
            }
        }
        data = &data[count..];
    }
    out.push(0x80);
}
