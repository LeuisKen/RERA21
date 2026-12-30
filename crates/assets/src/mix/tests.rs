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
    if !enc_u32.is_multiple_of(2) {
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
