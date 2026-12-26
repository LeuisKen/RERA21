//! MIX archive reader: TD (no flags), RA flags, optional encrypted index.
//! RA checksum flag reserves a trailing 20-byte trailer as non-data; the trailer
//! bytes are not validated (presence is enforced by size only).

use base64::Engine;
use blowfish::Blowfish;
use blowfish::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
use num_bigint::BigUint;
use std::collections::HashMap;

const MAX_BYTES: usize = 1024 * 1024 * 1024;
const MAX_INDEX_BYTES: usize = 787_000;
const MAX_ENTRIES: usize = 65_535;
const CHECKSUM_LEN: usize = 20;
const FLAG_CHECKSUM: u32 = 0x0001_0000;
const FLAG_ENCRYPTED: u32 = 0x0002_0000;
const RA_FLAG_MASK: u32 = FLAG_CHECKSUM | FLAG_ENCRYPTED;
const ENCRYPTED_HEADER_START: usize = 84;
const KEY_BLOCK_LEN: usize = 80;
const ENTRY_SIZE: usize = 12;
const MODULUS_B64: &str = "AihRvNoIbTn85FZRYNZRcT+i6KpU+maCsEqr3Q5q+LDB5tH7Tz2qQ38V";

/// One index record. `offset` is an absolute byte position in the source buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    pub offset: usize,
    pub len: usize,
}

/// Zero-copy MIX view over borrowed archive bytes.
#[derive(Debug)]
pub struct Mix<'a> {
    data: &'a [u8],
    entries: Vec<Entry>,
    by_id: HashMap<u32, usize>,
}

/// Parse a MIX index from a file-header prefix and the archive's true length.
///
/// `prefix` is at most the first 787000 bytes of the file (or the whole file
/// when shorter). `total_len` is the real archive size and is used for
/// data-range and checksum-trailer checks — never treat `prefix.len()` as the
/// full file length. Duplicate ids keep the last record.
pub fn parse_index(prefix: &[u8], total_len: usize) -> Result<Vec<Entry>, String> {
    if total_len > MAX_BYTES {
        return Err("mix exceeds size limit".into());
    }
    let prefix = if prefix.len() > MAX_INDEX_BYTES {
        &prefix[..MAX_INDEX_BYTES]
    } else {
        prefix
    };
    if prefix.len() > total_len {
        return Err("mix prefix longer than total length".into());
    }
    if total_len < 4 || prefix.len() < 4 {
        return Err("mix truncated".into());
    }

    let flags = read_u32(prefix, 0)?;
    let has_ra = (flags & !RA_FLAG_MASK) == 0;
    let has_checksum = has_ra && (flags & FLAG_CHECKSUM) != 0;
    let data_end = data_end_for(total_len, has_checksum)?;

    let raw_entries = if has_ra && (flags & FLAG_ENCRYPTED) != 0 {
        let (data_start, owned) = decrypt_ra_index(prefix)?;
        let (_index_end, entries) = parse_entries(&owned, data_start, data_end)?;
        entries
    } else {
        let header_at = if has_ra { 4usize } else { 0usize };
        let index = prefix
            .get(header_at..)
            .ok_or_else(|| "mix truncated".to_string())?;
        let file_count = read_u16(index, 0)? as usize;
        if file_count > MAX_ENTRIES {
            return Err("mix entry count limit".into());
        }
        let index_len = 6usize
            .checked_add(
                file_count
                    .checked_mul(ENTRY_SIZE)
                    .ok_or_else(|| "mix index size overflow".to_string())?,
            )
            .ok_or_else(|| "mix index size overflow".to_string())?;
        let abs_data_start = header_at
            .checked_add(index_len)
            .ok_or_else(|| "mix data start overflow".to_string())?;
        if abs_data_start > MAX_INDEX_BYTES {
            return Err("mix index exceeds size limit".into());
        }
        if prefix.len() < abs_data_start {
            return Err("mix index truncated".into());
        }
        let (_end, entries) = parse_entries(index, abs_data_start, data_end)?;
        entries
    };

    let mut by_id = HashMap::with_capacity(raw_entries.len());
    let mut resolved = Vec::with_capacity(raw_entries.len());
    for entry in raw_entries {
        if let Some(&idx) = by_id.get(&entry.id) {
            resolved[idx] = entry;
        } else {
            by_id.insert(entry.id, resolved.len());
            resolved.push(entry);
        }
    }
    Ok(resolved)
}

impl<'a> Mix<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let prefix_len = bytes.len().min(MAX_INDEX_BYTES);
        let entries = parse_index(&bytes[..prefix_len], bytes.len())?;
        let mut by_id = HashMap::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            by_id.insert(entry.id, i);
        }
        Ok(Self {
            data: bytes,
            entries,
            by_id,
        })
    }

    pub fn get(&self, name: &str) -> Option<&'a [u8]> {
        self.get_id(hash_filename(name))
    }

    pub fn get_id(&self, id: u32) -> Option<&'a [u8]> {
        let idx = *self.by_id.get(&id)?;
        let entry = self.entries.get(idx)?;
        let end = entry.offset.checked_add(entry.len)?;
        self.data.get(entry.offset..end)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

/// Westwood-style filename id (ASCII upper, pad, CRC32).
pub fn hash_filename(name: &str) -> u32 {
    let mut normalized: Vec<u8> = name
        .as_bytes()
        .iter()
        .map(|b| b.to_ascii_uppercase())
        .collect();
    let file_name_length = normalized.len();
    let blocks = file_name_length >> 2;
    if file_name_length & 3 != 0 {
        let rem = (file_name_length - (blocks << 2)) as u8;
        normalized.push(rem);
        let mut padding_length = 3 - (file_name_length & 3);
        while padding_length != 0 {
            padding_length -= 1;
            normalized.push(normalized[blocks << 2]);
        }
    }
    crc32fast::hash(&normalized)
}

fn data_end_for(len: usize, has_checksum: bool) -> Result<usize, String> {
    if !has_checksum {
        return Ok(len);
    }
    if len < CHECKSUM_LEN {
        return Err("mix checksum trailer truncated".into());
    }
    Ok(len - CHECKSUM_LEN)
}

fn pad_to_8(n: usize) -> usize {
    (8 - (n % 8)) % 8
}

fn read_u16(data: &[u8], off: usize) -> Result<u16, String> {
    let end = off
        .checked_add(2)
        .ok_or_else(|| "mix offset overflow".to_string())?;
    let b = data
        .get(off..end)
        .ok_or_else(|| "mix truncated".to_string())?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32, String> {
    let end = off
        .checked_add(4)
        .ok_or_else(|| "mix offset overflow".to_string())?;
    let b = data
        .get(off..end)
        .ok_or_else(|| "mix truncated".to_string())?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn rsa_modulus() -> Result<BigUint, String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(MODULUS_B64)
        .map_err(|_| "mix modulus decode failed".to_string())?;
    if raw.len() <= 2 {
        return Err("mix modulus too short".into());
    }
    Ok(BigUint::from_bytes_be(&raw[2..]))
}

fn decrypt_blowfish_key(encrypted: &[u8]) -> Result<[u8; 56], String> {
    if encrypted.len() != KEY_BLOCK_LEN {
        return Err("mix key block size".into());
    }
    let modulus = rsa_modulus()?;
    let exp = BigUint::from(65537u32);
    let mut low39 = [0u8; 78];
    for (part, chunk) in encrypted.as_chunks::<40>().0.iter().enumerate() {
        let cipher = BigUint::from_bytes_le(chunk);
        let plain = cipher.modpow(&exp, &modulus);
        let le = plain.to_bytes_le();
        let base = part * 39;
        for i in 0..39 {
            low39[base + i] = le.get(i).copied().unwrap_or(0);
        }
    }
    let mut key = [0u8; 56];
    key.copy_from_slice(&low39[..56]);
    Ok(key)
}

fn blowfish_decrypt(key: &[u8; 56], buf: &mut [u8]) -> Result<(), String> {
    if buf.len() % 8 != 0 {
        return Err("mix cipher buffer not 8-aligned".into());
    }
    if buf.len() > MAX_INDEX_BYTES {
        return Err("mix cipher buffer exceeds size limit".into());
    }
    let bf: Blowfish =
        Blowfish::new_from_slice(key).map_err(|_| "mix blowfish key rejected".to_string())?;
    for chunk in buf.as_chunks_mut::<8>().0 {
        let mut block = GenericArray::clone_from_slice(chunk);
        bf.decrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    Ok(())
}

fn decrypt_ra_index(prefix: &[u8]) -> Result<(usize, Vec<u8>), String> {
    let key_off = 4usize;
    let key_end = key_off
        .checked_add(KEY_BLOCK_LEN)
        .ok_or_else(|| "mix offset overflow".to_string())?;
    if prefix.len() < ENCRYPTED_HEADER_START + 8 {
        return Err("mix encrypted header truncated".into());
    }
    let key = decrypt_blowfish_key(
        prefix
            .get(key_off..key_end)
            .ok_or_else(|| "mix key truncated".to_string())?,
    )?;

    let mut head = prefix
        .get(ENCRYPTED_HEADER_START..ENCRYPTED_HEADER_START + 8)
        .ok_or_else(|| "mix encrypted prefix truncated".to_string())?
        .to_vec();
    blowfish_decrypt(&key, &mut head)?;
    let file_count = u16::from_le_bytes([head[0], head[1]]) as usize;
    if file_count > MAX_ENTRIES {
        return Err("mix entry count limit".into());
    }

    let index_byte_length = 6usize
        .checked_add(
            file_count
                .checked_mul(ENTRY_SIZE)
                .ok_or_else(|| "mix index size overflow".to_string())?,
        )
        .ok_or_else(|| "mix index size overflow".to_string())?;
    let mut enc_u32 = index_byte_length.div_ceil(4);
    if enc_u32 % 2 != 0 {
        enc_u32 += 1;
    }
    let enc_bytes = enc_u32
        .checked_mul(4usize)
        .ok_or_else(|| "mix encrypted index overflow".to_string())?;
    if enc_bytes > MAX_INDEX_BYTES {
        return Err("mix encrypted index exceeds size limit".into());
    }
    let enc_end = ENCRYPTED_HEADER_START
        .checked_add(enc_bytes)
        .ok_or_else(|| "mix offset overflow".to_string())?;
    if enc_end > MAX_INDEX_BYTES {
        return Err("mix index exceeds size limit".into());
    }
    if prefix.len() < enc_end {
        return Err("mix encrypted index truncated".into());
    }

    let mut decrypted = prefix
        .get(ENCRYPTED_HEADER_START..enc_end)
        .ok_or_else(|| "mix encrypted index truncated".to_string())?
        .to_vec();
    blowfish_decrypt(&key, &mut decrypted)?;
    if decrypted.len() < index_byte_length {
        return Err("mix decrypted index truncated".into());
    }
    decrypted.truncate(index_byte_length);

    let data_start = ENCRYPTED_HEADER_START
        .checked_add(index_byte_length)
        .and_then(|n| n.checked_add(pad_to_8(index_byte_length)))
        .ok_or_else(|| "mix data start overflow".to_string())?;
    Ok((data_start, decrypted))
}

/// Parse TD-style index. Entry offsets in the result are `data_start + relative`.
fn parse_entries(
    index: &[u8],
    data_start: usize,
    data_end: usize,
) -> Result<(usize, Vec<Entry>), String> {
    let file_count = read_u16(index, 0)? as usize;
    if file_count > MAX_ENTRIES {
        return Err("mix entry count limit".into());
    }
    let _data_size = read_u32(index, 2)?;
    let need = 6usize
        .checked_add(
            file_count
                .checked_mul(ENTRY_SIZE)
                .ok_or_else(|| "mix index size overflow".to_string())?,
        )
        .ok_or_else(|| "mix index size overflow".to_string())?;
    if index.len() < need {
        return Err("mix index truncated".into());
    }

    let mut entries = Vec::new();
    if file_count > 0 {
        entries
            .try_reserve(file_count)
            .map_err(|_| "mix entry alloc failed".to_string())?;
    }
    let mut pos = 6usize;
    for _ in 0..file_count {
        let id = read_u32(index, pos)?;
        let rel = read_u32(index, pos + 4)? as usize;
        let len = read_u32(index, pos + 8)? as usize;
        pos += ENTRY_SIZE;
        let offset = data_start
            .checked_add(rel)
            .ok_or_else(|| "mix entry offset overflow".to_string())?;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| "mix entry length overflow".to_string())?;
        if end > data_end {
            return Err("mix entry out of range".into());
        }
        entries.push(Entry { id, offset, len });
    }
    Ok((pos, entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blowfish::cipher::BlockEncrypt;

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn blowfish_encrypt(key: &[u8; 56], buf: &mut [u8]) {
        let bf: Blowfish = Blowfish::new_from_slice(key).expect("test key");
        for chunk in buf.as_chunks_mut::<8>().0 {
            let mut block = GenericArray::clone_from_slice(chunk);
            bf.encrypt_block(&mut block);
            chunk.copy_from_slice(&block);
        }
    }

    #[test]
    fn td_normal_roundtrip() {
        let name = "hi.txt";
        let id = hash_filename(name);
        let payload = b"payload-bytes";
        let mut bytes = Vec::new();
        push_u16(&mut bytes, 1);
        push_u32(&mut bytes, payload.len() as u32);
        push_u32(&mut bytes, id);
        push_u32(&mut bytes, 0);
        push_u32(&mut bytes, payload.len() as u32);
        bytes.extend_from_slice(payload);

        let mix = Mix::parse(&bytes).expect("td parse");
        assert_eq!(mix.entries().len(), 1);
        assert_eq!(mix.entries()[0].offset, 18);
        assert_eq!(mix.get(name), Some(payload.as_slice()));
        assert_eq!(mix.get_id(id), Some(payload.as_slice()));
    }

    #[test]
    fn ra_checksum_trailer_not_data_and_unvalidated() {
        let id = hash_filename("A.BIN");
        let payload = b"XY";
        let mut bytes = Vec::new();
        push_u32(&mut bytes, FLAG_CHECKSUM);
        push_u16(&mut bytes, 1);
        push_u32(&mut bytes, payload.len() as u32);
        push_u32(&mut bytes, id);
        push_u32(&mut bytes, 0);
        push_u32(&mut bytes, payload.len() as u32);
        bytes.extend_from_slice(payload);
        bytes.extend_from_slice(&[0xAB; CHECKSUM_LEN]); // trailer present, not checked

        let mix = Mix::parse(&bytes).expect("ra checksum parse");
        assert_eq!(mix.get_id(id), Some(payload.as_slice()));
        // Entry must not cover trailer.
        assert!(mix.entries()[0].offset + mix.entries()[0].len <= bytes.len() - CHECKSUM_LEN);
    }

    #[test]
    fn truncated_header_errors() {
        assert!(Mix::parse(&[]).is_err());
        assert!(Mix::parse(&[1, 2, 3]).is_err());
        let mut bytes = Vec::new();
        push_u16(&mut bytes, 2);
        push_u32(&mut bytes, 0);
        // only one of two entries
        push_u32(&mut bytes, 1);
        push_u32(&mut bytes, 0);
        push_u32(&mut bytes, 0);
        assert!(Mix::parse(&bytes).is_err());
    }

    #[test]
    fn abnormal_entry_past_end() {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, 1);
        push_u32(&mut bytes, 4);
        push_u32(&mut bytes, 0x1111);
        push_u32(&mut bytes, 0);
        push_u32(&mut bytes, 100); // claims 100 bytes, none present
        assert!(Mix::parse(&bytes).is_err());
    }

    #[test]
    fn duplicate_id_last_wins() {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, 2);
        push_u32(&mut bytes, 2);
        push_u32(&mut bytes, 0x42);
        push_u32(&mut bytes, 0);
        push_u32(&mut bytes, 1);
        push_u32(&mut bytes, 0x42);
        push_u32(&mut bytes, 1);
        push_u32(&mut bytes, 1);
        bytes.extend_from_slice(b"AB");
        let mix = Mix::parse(&bytes).expect("dup parse");
        assert_eq!(mix.entries().len(), 1);
        assert_eq!(mix.get_id(0x42), Some(b"B".as_slice()));
    }

    #[test]
    fn hash_filename_padding_and_case() {
        let a = hash_filename("abc");
        let b = hash_filename("ABC");
        assert_eq!(a, b);
        // length % 4 != 0 path must be stable
        assert_ne!(hash_filename("a"), hash_filename("ab"));
    }

    #[test]
    fn encrypted_index_roundtrip() {
        let id = hash_filename("E.DAT");
        let payload = b"secret";
        let key_block = [0x5Au8; KEY_BLOCK_LEN];
        let key = decrypt_blowfish_key(&key_block).expect("derive key");

        let file_count = 1u16;
        let index_byte_length = 6 + ENTRY_SIZE;
        let mut enc_u32 = index_byte_length.div_ceil(4);
        if enc_u32 % 2 != 0 {
            enc_u32 += 1;
        }
        let enc_bytes = enc_u32 * 4;
        let data_start = ENCRYPTED_HEADER_START + index_byte_length + pad_to_8(index_byte_length);

        let mut plain = vec![0u8; enc_bytes];
        plain[0..2].copy_from_slice(&file_count.to_le_bytes());
        plain[2..6].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        plain[6..10].copy_from_slice(&id.to_le_bytes());
        plain[10..14].copy_from_slice(&0u32.to_le_bytes());
        plain[14..18].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        blowfish_encrypt(&key, &mut plain);

        let mut bytes = Vec::new();
        push_u32(&mut bytes, FLAG_ENCRYPTED);
        bytes.extend_from_slice(&key_block);
        assert_eq!(bytes.len(), ENCRYPTED_HEADER_START);
        bytes.extend_from_slice(&plain);
        while bytes.len() < data_start {
            bytes.push(0);
        }
        bytes.extend_from_slice(payload);

        let mix = Mix::parse(&bytes).expect("encrypted parse");
        assert_eq!(mix.get("E.DAT"), Some(payload.as_slice()));
        assert_eq!(mix.entries()[0].offset, data_start);
    }

    #[test]
    fn encrypted_truncated_errors() {
        let mut bytes = Vec::new();
        push_u32(&mut bytes, FLAG_ENCRYPTED);
        bytes.extend_from_slice(&[0; 40]); // incomplete key + header
        assert!(Mix::parse(&bytes).is_err());
    }

    #[test]
    fn empty_ra_ten_byte_package() {
        let mut bytes = Vec::new();
        push_u32(&mut bytes, 0);
        push_u16(&mut bytes, 0);
        push_u32(&mut bytes, 0);
        assert_eq!(bytes.len(), 10);
        let mix = Mix::parse(&bytes).expect("empty ra");
        assert!(mix.entries().is_empty());
        let entries = parse_index(&bytes, 10).expect("empty index");
        assert!(entries.is_empty());
    }

    #[test]
    fn parse_index_prefix_not_full_length() {
        let id = hash_filename("x.bin");
        let payload = b"HELLO";
        let mut full = Vec::new();
        push_u16(&mut full, 1);
        push_u32(&mut full, payload.len() as u32);
        push_u32(&mut full, id);
        push_u32(&mut full, 0);
        push_u32(&mut full, payload.len() as u32);
        let header_len = full.len();
        full.extend_from_slice(payload);

        let entries = parse_index(&full[..header_len], full.len()).expect("prefix index");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].offset, header_len);
        assert_eq!(entries[0].len, payload.len());
        // Bounds use total_len; claiming payload past total_len must fail.
        assert!(parse_index(&full[..header_len], header_len).is_err());
    }

    #[test]
    fn parse_index_checksum_uses_total_len() {
        let id = hash_filename("C.BIN");
        let payload = b"ZZ";
        let mut header = Vec::new();
        push_u32(&mut header, FLAG_CHECKSUM);
        push_u16(&mut header, 1);
        push_u32(&mut header, payload.len() as u32);
        push_u32(&mut header, id);
        push_u32(&mut header, 0);
        push_u32(&mut header, payload.len() as u32);
        let total_len = header.len() + payload.len() + CHECKSUM_LEN;
        let entries = parse_index(&header, total_len).expect("checksum index");
        assert_eq!(entries[0].offset, header.len());
        assert_eq!(entries[0].len, payload.len());
        assert!(parse_index(&header, header.len() + payload.len()).is_err());
    }

    #[test]
    fn malicious_and_truncated_index() {
        assert!(parse_index(&[0, 0, 0, 0], 4).is_err());
        let mut claim = Vec::new();
        push_u16(&mut claim, 2);
        push_u32(&mut claim, 0);
        push_u32(&mut claim, 1);
        push_u32(&mut claim, 0);
        push_u32(&mut claim, 0);
        assert!(parse_index(&claim, 10_000).is_err());
        assert!(parse_index(&[0u8; 10], MAX_BYTES + 1).is_err());
        assert!(parse_index(&[0u8; 10], 204_527_696).is_ok());
        assert_eq!(MAX_INDEX_BYTES, 787_000);
    }
}
