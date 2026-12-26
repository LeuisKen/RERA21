use super::*;

fn push_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_name(buf: &mut Vec<u8>, name: &str) {
    let mut raw = [0u8; NAME_LEN];
    let bytes = name.as_bytes();
    assert!(bytes.len() <= NAME_LEN);
    raw[..bytes.len()].copy_from_slice(bytes);
    buf.extend_from_slice(&raw);
}

fn idx_with_entries(entries: &[(&str, u32, u32, u32, u32, u32)]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"GABA");
    push_i32(&mut buf, 2);
    push_i32(&mut buf, entries.len() as i32);
    for &(name, offset, length, sample_rate, flags, chunk_size) in entries {
        push_name(&mut buf, name);
        push_u32(&mut buf, offset);
        push_u32(&mut buf, length);
        push_u32(&mut buf, sample_rate);
        push_u32(&mut buf, flags);
        push_u32(&mut buf, chunk_size);
    }
    buf
}

#[test]
fn parse_idx_reads_gaba_v2_and_appends_wav() {
    let bytes = idx_with_entries(&[
        ("hello", 10, 20, 22050, 6, 0),
        ("stereo", 40, 8, 44100, 7, 0),
    ]);
    let entries = parse_idx(&bytes).expect("idx");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "hello.wav");
    assert_eq!(entries[0].offset, 10);
    assert_eq!(entries[0].length, 20);
    assert_eq!(entries[0].sample_rate, 22050);
    assert_eq!(entries[0].flags, 6);
    assert_eq!(entries[0].chunk_size, 0);
    assert_eq!(entries[1].name, "stereo.wav");
    assert_eq!(entries[1].flags, 7);
}

#[test]
fn parse_idx_rejects_bad_magic_version_truncation_and_overflow() {
    assert!(parse_idx(b"XXXX").unwrap_err().contains("truncated"));
    let mut bad_magic = idx_with_entries(&[]);
    bad_magic[0] = b'X';
    assert!(parse_idx(&bad_magic).unwrap_err().contains("magic"));

    let mut bad_ver = Vec::new();
    bad_ver.extend_from_slice(b"GABA");
    push_i32(&mut bad_ver, 1);
    push_i32(&mut bad_ver, 0);
    assert!(parse_idx(&bad_ver).unwrap_err().contains("version"));

    let mut truncated = idx_with_entries(&[("a", 0, 1, 22050, 6, 0)]);
    truncated.truncate(IDX_HEADER_LEN + 10);
    assert!(parse_idx(&truncated).unwrap_err().contains("truncated"));

    let overflow = idx_with_entries(&[("big", u32::MAX, 1, 22050, 6, 0)]);
    assert!(parse_idx(&overflow).unwrap_err().contains("overflow"));

    let mut neg = Vec::new();
    neg.extend_from_slice(b"GABA");
    push_i32(&mut neg, 2);
    push_i32(&mut neg, -1);
    assert!(parse_idx(&neg).unwrap_err().contains("negative"));
}

#[test]
fn decode_pcm_mono_and_stereo_raw() {
    let mono = decode_pcm(&[0x34, 0x12, 0x78, 0x56], 6, 0).expect("mono pcm");
    assert_eq!(mono, vec![0x1234, 0x5678]);

    let stereo =
        decode_pcm(&[0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00], 7, 0).expect("stereo");
    assert_eq!(stereo, vec![1, 2, 3, 4]);

    assert!(decode_pcm(&[0x00], 6, 0).unwrap_err().contains("truncated"));
    assert!(decode_pcm(&[], 0, 0).unwrap_err().contains("unsupported"));
}

#[test]
fn decode_adpcm_synthetic_predictor_mono_chunk() {
    // step_index 0 -> step 7; nibble 0 changes predictor by 0, so all samples stay at predictor.
    let mut block = vec![0u8; 512];
    block[0] = 0xE8;
    block[1] = 0x03; // predictor 1000
    block[2] = 0; // step index
    block[3] = 0;
    let samples = decode_pcm(&block, 12, 512).expect("adpcm mono");
    assert_eq!(samples.len(), 1017);
    assert!(samples.iter().all(|&s| s == 1000));
}

#[test]
fn decode_adpcm_stereo_interleaved_and_trailing_short_block() {
    // One full stereo group after headers: chunk 16 bytes.
    let mut block = vec![0u8; 16];
    block[0] = 0x10;
    block[1] = 0x00; // left predictor 16
    block[2] = 0;
    block[3] = 0;
    block[4] = 0x20;
    block[5] = 0x00; // right predictor 32
    block[6] = 0;
    block[7] = 0;
    // bytes 8..12 left nibbles 0, 12..16 right nibbles 0
    let samples = decode_pcm(&block, 13, 16).expect("adpcm stereo");
    // 1 predictor frame + 8 data frames, interleaved
    assert_eq!(samples.len(), 18);
    assert_eq!(samples[0], 16);
    assert_eq!(samples[1], 32);
    for frame in 1..9 {
        assert_eq!(samples[frame * 2], 16, "left frame {frame}");
        assert_eq!(samples[frame * 2 + 1], 32, "right frame {frame}");
    }

    // Two chunks: full 16 then truncated header+body (only predictors).
    let mut bytes = block.clone();
    bytes.extend_from_slice(&[0x11, 0x00, 0, 0, 0x22, 0x00, 0, 0]); // 8-byte short block
    let samples = decode_pcm(&bytes, 13, 16).expect("trailing");
    assert_eq!(samples.len(), 18 + 2);
    assert_eq!(samples[18], 0x11);
    assert_eq!(samples[19], 0x22);
}

#[test]
fn decode_adpcm_rejects_truncated_header_and_bad_step() {
    assert!(
        decode_pcm(&[0, 0, 0], 12, 512)
            .unwrap_err()
            .contains("truncated")
    );
    let mut block = vec![0u8; 8];
    block[2] = 89;
    assert!(decode_pcm(&block, 12, 512).unwrap_err().contains("step"));
    assert!(decode_pcm(&[], 12, 2).unwrap_err().contains("chunk"));
}

#[test]
fn decode_adpcm_nibble_moves_predictor() {
    // step_index 0, nibble 4 => diff=7, predictor 0->7, step_index->2 (step=9);
    // high nibble 0 still adds 9>>3=1, so next sample is 8.
    let mut block = vec![0u8; 6];
    block[0] = 0;
    block[1] = 0;
    block[2] = 0;
    block[3] = 0;
    block[4] = 0x04; // low nibble 4, high nibble 0
    block[5] = 0x00;
    let samples = decode_pcm(&block, 12, 6).expect("nibble");
    // predictor, after low nibble 4, after high 0, after next byte's two zeros
    assert_eq!(samples[0], 0);
    assert_eq!(samples[1], 7);
    assert_eq!(samples[2], 8);
}

fn push_u16(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_chunk(buf: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
    buf.extend_from_slice(id);
    push_u32(buf, data.len() as u32);
    buf.extend_from_slice(data);
    if data.len() % 2 == 1 {
        buf.push(0);
    }
}

fn wrap_riff(chunks: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"RIFF");
    push_u32(&mut buf, (4 + chunks.len()) as u32);
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(chunks);
    buf
}

fn pcm16_fmt(channels: u16, sample_rate: u32) -> Vec<u8> {
    let mut fmt = Vec::new();
    push_u16(&mut fmt, WAVE_FMT_PCM);
    push_u16(&mut fmt, channels);
    push_u32(&mut fmt, sample_rate);
    let block = u32::from(channels) * 2;
    push_u32(&mut fmt, sample_rate * block);
    push_u16(&mut fmt, block as u16);
    push_u16(&mut fmt, 16);
    fmt
}

fn ima_fmt(channels: u16, sample_rate: u32, block_align: u16, samples_per_block: u16) -> Vec<u8> {
    let mut fmt = Vec::new();
    push_u16(&mut fmt, WAVE_FMT_IMA_ADPCM);
    push_u16(&mut fmt, channels);
    push_u32(&mut fmt, sample_rate);
    let spb = u32::from(samples_per_block).max(1);
    push_u32(
        &mut fmt,
        sample_rate.saturating_mul(u32::from(block_align)) / spb,
    );
    push_u16(&mut fmt, block_align);
    push_u16(&mut fmt, 4);
    push_u16(&mut fmt, 2); // cbSize
    push_u16(&mut fmt, samples_per_block);
    fmt
}

#[test]
fn decode_wav_pcm16_mono_and_stereo() {
    let mut body = Vec::new();
    push_chunk(&mut body, b"fmt ", &pcm16_fmt(1, 22050));
    push_chunk(&mut body, b"data", &[0x34, 0x12, 0x78, 0x56]);
    let (rate, ch, samples) = decode_wav(&wrap_riff(&body)).expect("pcm mono");
    assert_eq!((rate, ch, samples), (22050, 1, vec![0x1234, 0x5678]));

    let mut stereo = Vec::new();
    push_chunk(&mut stereo, b"fmt ", &pcm16_fmt(2, 44100));
    push_chunk(
        &mut stereo,
        b"data",
        &[0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00],
    );
    let (rate, ch, samples) = decode_wav(&wrap_riff(&stereo)).expect("pcm stereo");
    assert_eq!((rate, ch, samples), (44100, 2, vec![1, 2, 3, 4]));
}

#[test]
fn decode_wav_ima_ignores_trailing_chunk_and_clips_fact() {
    // Matches real speech shape: codec 17 / mono / 22050 / align 512 / spb 1017.
    let mut block = vec![0u8; 512];
    block[0] = 0xE8;
    block[1] = 0x03; // predictor 1000
    block[2] = 0;
    block[3] = 0;
    let mut data = Vec::new();
    data.extend_from_slice(&block);
    data.extend_from_slice(&block); // two full blocks → 2034 samples before fact

    let mut body = Vec::new();
    push_chunk(&mut body, b"fmt ", &ima_fmt(1, 22050, 512, 1017));
    push_chunk(&mut body, b"fact", &1000u32.to_le_bytes());
    push_chunk(&mut body, b"data", &data);
    push_chunk(&mut body, b"JUNK", b"x"); // odd-sized trailing junk after data
    // Bytes past the RIFF size must not be decoded as audio either.
    let mut bytes = wrap_riff(&body);
    bytes.extend_from_slice(b"OUTSIDE");

    let (rate, ch, samples) = decode_wav(&bytes).expect("ima wav");
    assert_eq!(rate, 22050);
    assert_eq!(ch, 1);
    assert_eq!(samples.len(), 1000);
    assert!(samples.iter().all(|&s| s == 1000));
}

#[test]
fn decode_wav_odd_chunk_alignment_and_stereo_adpcm() {
    let mut body = Vec::new();
    // Odd-sized LIST-like prefix before fmt; pad byte must be skipped.
    push_chunk(&mut body, b"LIST", b"abc"); // len 3 → pad
    push_chunk(&mut body, b"fmt ", &pcm16_fmt(1, 8000));
    push_chunk(&mut body, b"data", &[0x00, 0x10]);
    let (rate, ch, samples) = decode_wav(&wrap_riff(&body)).expect("odd align");
    assert_eq!((rate, ch, samples), (8000, 1, vec![0x1000]));

    // Stereo IMA: blockAlign 1024 → samplesPerBlock 1017.
    let mut block = vec![0u8; 1024];
    block[0] = 0x10;
    block[1] = 0x00; // L predictor 16
    block[2] = 0;
    block[3] = 0;
    block[4] = 0x20;
    block[5] = 0x00; // R predictor 32
    block[6] = 0;
    block[7] = 0;
    let mut stereo = Vec::new();
    push_chunk(&mut stereo, b"fmt ", &ima_fmt(2, 22050, 1024, 1017));
    push_chunk(&mut stereo, b"data", &block);
    let (rate, ch, samples) = decode_wav(&wrap_riff(&stereo)).expect("stereo ima");
    assert_eq!(rate, 22050);
    assert_eq!(ch, 2);
    assert_eq!(samples[0], 16);
    assert_eq!(samples[1], 32);
    assert_eq!(samples.len(), 1017 * 2);
}

#[test]
fn decode_wav_rejects_truncation_illegal_format_and_bad_adpcm_fmt() {
    assert!(decode_wav(b"RIFF").unwrap_err().contains("truncated"));
    assert!(decode_wav(b"XXXXWAVE????").unwrap_err().contains("riff"));

    let mut bad_fmt = Vec::new();
    let mut fmt = pcm16_fmt(1, 22050);
    fmt[0] = 99; // illegal format tag
    fmt[1] = 0;
    push_chunk(&mut bad_fmt, b"fmt ", &fmt);
    push_chunk(&mut bad_fmt, b"data", &[0, 0]);
    assert!(
        decode_wav(&wrap_riff(&bad_fmt))
            .unwrap_err()
            .contains("format")
    );

    let mut short_data = Vec::new();
    push_chunk(&mut short_data, b"fmt ", &pcm16_fmt(1, 22050));
    short_data.extend_from_slice(b"data");
    push_u32(&mut short_data, 8); // claims 8 payload bytes
    short_data.extend_from_slice(&[1, 2, 3, 4]); // only 4 present
    assert!(
        decode_wav(&wrap_riff(&short_data))
            .unwrap_err()
            .contains("truncated")
    );

    let mut bad_spb = Vec::new();
    push_chunk(&mut bad_spb, b"fmt ", &ima_fmt(1, 22050, 512, 100)); // wrong spb
    push_chunk(&mut bad_spb, b"data", &vec![0u8; 512]);
    assert!(
        decode_wav(&wrap_riff(&bad_spb))
            .unwrap_err()
            .contains("samplesPerBlock")
    );

    let mut no_data = Vec::new();
    push_chunk(&mut no_data, b"fmt ", &pcm16_fmt(1, 22050));
    assert!(
        decode_wav(&wrap_riff(&no_data))
            .unwrap_err()
            .contains("missing data")
    );

    let mut pcm_odd = Vec::new();
    push_chunk(&mut pcm_odd, b"fmt ", &pcm16_fmt(1, 22050));
    push_chunk(&mut pcm_odd, b"data", &[0x00]); // not frame aligned
    assert!(
        decode_wav(&wrap_riff(&pcm_odd))
            .unwrap_err()
            .contains("truncated")
    );
}
