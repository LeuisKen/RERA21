//! Palette-indexed sprite sheet reader with lazy per-frame decode.

const MAX_INPUT: usize = 16 * 1024 * 1024;
const MAX_DIM: usize = 8192;
const MAX_FRAMES: usize = 4096;
const MAX_FRAME_PIXELS: usize = 4 * 1024 * 1024;
const FILE_HEADER_LEN: usize = 8;
const FRAME_HEADER_LEN: usize = 24;

/// One decoded frame: crop origin plus row-major palette indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub x: i32,
    pub y: i32,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
struct FrameHeader {
    x: i32,
    y: i32,
    width: usize,
    height: usize,
    compression: u8,
    data_offset: usize,
    tint: [u8; 3],
}

/// Parsed sheet; pixel payloads are decoded on demand.
#[derive(Debug)]
pub struct Shp<'a> {
    pub width: usize,
    pub height: usize,
    data: &'a [u8],
    frames: Vec<FrameHeader>,
}

impl<'a> Shp<'a> {
    /// Validate the fixed header against the full archive entry without
    /// allocating the frame table or loading any pixel data.
    pub fn sheet_info(data: &[u8], file_len: usize) -> Result<(usize, usize, usize), String> {
        if file_len > MAX_INPUT {
            return Err("shp input too large".into());
        }
        if data.len() < FILE_HEADER_LEN {
            return Err("shp truncated header".into());
        }
        let magic = read_i16(data, 0)?;
        if magic != 0 {
            return Err("shp invalid magic".into());
        }
        let width = dim_from_i16(read_i16(data, 2)?, "width")?;
        let height = dim_from_i16(read_i16(data, 4)?, "height")?;
        let frame_count = dim_from_i16(read_i16(data, 6)?, "frame count")?;
        if frame_count > MAX_FRAMES {
            return Err("shp too many frames".into());
        }
        let headers_end = FILE_HEADER_LEN
            .checked_add(
                frame_count
                    .checked_mul(FRAME_HEADER_LEN)
                    .ok_or_else(|| "shp frame table overflow".to_string())?,
            )
            .ok_or_else(|| "shp frame table overflow".to_string())?;
        if file_len < headers_end {
            return Err("shp truncated frame table".into());
        }
        Ok((width, height, frame_count))
    }

    pub fn parse(data: &'a [u8]) -> Result<Self, String> {
        let (width, height, frame_count) = Self::sheet_info(data, data.len())?;
        let mut frames = Vec::with_capacity(frame_count);
        for index in 0..frame_count {
            let at = FILE_HEADER_LEN + index * FRAME_HEADER_LEN;
            frames.push(read_frame_header(data, at)?);
        }

        Ok(Self {
            width,
            height,
            data,
            frames,
        })
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Frame rectangle in sheet coordinates without touching the pixel payload.
    pub fn frame_bounds(&self, index: usize) -> Option<(i32, i32, usize, usize)> {
        self.frames
            .get(index)
            .map(|f| (f.x, f.y, f.width, f.height))
    }

    /// Colour that stands for the whole frame on a small map.
    pub fn frame_tint(&self, index: usize) -> Option<[u8; 3]> {
        self.frames.get(index).map(|f| f.tint)
    }

    pub fn frame(&self, index: usize) -> Result<Frame, String> {
        let header = self
            .frames
            .get(index)
            .copied()
            .ok_or_else(|| "shp frame index out of range".to_string())?;
        self.decode_frame(header)
    }

    fn decode_frame(&self, header: FrameHeader) -> Result<Frame, String> {
        let FrameHeader {
            x,
            y,
            width,
            height,
            compression,
            data_offset,
            ..
        } = header;

        if width == 0 || height == 0 {
            return Ok(Frame {
                x,
                y,
                width,
                height,
                pixels: Vec::new(),
            });
        }

        let pixel_count = width
            .checked_mul(height)
            .ok_or_else(|| "shp frame pixel count overflow".to_string())?;
        if pixel_count > MAX_FRAME_PIXELS {
            return Err("shp frame too large".into());
        }
        if data_offset > self.data.len() {
            return Err("shp frame data offset out of range".into());
        }

        let pixels = match compression {
            0 | 1 => decode_raw(self.data, data_offset, pixel_count)?,
            2 => decode_rows_raw(self.data, data_offset, width, height, pixel_count)?,
            3 => {
                let end = self.data_span_end(data_offset);
                let encoded = self
                    .data
                    .get(data_offset..end)
                    .ok_or_else(|| "shp format3 span out of range".to_string())?;
                decode_format3(encoded, width, height)?
            }
            _ => return Err("shp unsupported compression".into()),
        };

        Ok(Frame {
            x,
            y,
            width,
            height,
            pixels,
        })
    }

    /// End of the payload that starts at `start`, shared by same-offset frames.
    fn data_span_end(&self, start: usize) -> usize {
        let mut end = self.data.len();
        for frame in &self.frames {
            let offset = frame.data_offset;
            if offset > start && offset < end {
                end = offset;
            }
        }
        end
    }
}

fn read_frame_header(data: &[u8], at: usize) -> Result<FrameHeader, String> {
    let x = i32::from(read_i16(data, at)?);
    let y = i32::from(read_i16(data, at + 2)?);
    let width = dim_from_i16(read_i16(data, at + 4)?, "frame width")?;
    let height = dim_from_i16(read_i16(data, at + 6)?, "frame height")?;
    if width > MAX_DIM || height > MAX_DIM {
        return Err("shp frame dimension too large".into());
    }
    let compression = *data
        .get(at + 8)
        .ok_or_else(|| "shp truncated frame header".to_string())?;
    let tint = data
        .get(at + 12..at + 15)
        .and_then(|rgb| rgb.try_into().ok())
        .ok_or_else(|| "shp truncated frame header".to_string())?;
    let data_offset = read_i32(data, at + 20)?;
    if data_offset < 0 {
        return Err("shp negative frame data offset".into());
    }
    Ok(FrameHeader {
        x,
        y,
        width,
        height,
        compression,
        data_offset: data_offset as usize,
        tint,
    })
}

fn decode_raw(data: &[u8], offset: usize, pixel_count: usize) -> Result<Vec<u8>, String> {
    let end = offset
        .checked_add(pixel_count)
        .ok_or_else(|| "shp raw span overflow".to_string())?;
    let slice = data
        .get(offset..end)
        .ok_or_else(|| "shp truncated raw pixels".to_string())?;
    Ok(slice.to_vec())
}

fn decode_rows_raw(
    data: &[u8],
    mut offset: usize,
    width: usize,
    height: usize,
    pixel_count: usize,
) -> Result<Vec<u8>, String> {
    let mut pixels = vec![0u8; pixel_count];
    for row in 0..height {
        if offset
            .checked_add(2)
            .map(|end| end > data.len())
            .unwrap_or(true)
        {
            return Err("shp truncated row length".into());
        }
        let row_len = u16::from_le_bytes([data[offset], data[offset + 1]]) as usize;
        offset += 2;
        if row_len < 2 {
            return Err("shp invalid row length".into());
        }
        let payload = row_len - 2;
        let row_start_at = offset;
        let row_end = offset
            .checked_add(payload)
            .ok_or_else(|| "shp row payload overflow".to_string())?;
        if row_end > data.len() {
            return Err("shp truncated row payload".into());
        }
        // Scanlines carry exactly `width` bytes; reject oversize rows.
        if payload > width {
            return Err("shp row wider than frame".into());
        }
        // A short row keeps its transparent tail so the rows below it stay aligned.
        offset = row_end;
        let row_start = row * width;
        pixels[row_start..row_start + payload].copy_from_slice(&data[row_start_at..row_end]);
    }
    Ok(pixels)
}

fn decode_format3(input: &[u8], width: usize, height: usize) -> Result<Vec<u8>, String> {
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| "shp format3 size overflow".to_string())?;
    let mut output = vec![0u8; pixel_count];
    let mut input_offset = 0usize;
    let mut output_offset = 0usize;

    for _ in 0..height {
        if input_offset + 2 > input.len() {
            return Err("shp format3 truncated row header".into());
        }
        let row_len = u16::from_le_bytes([input[input_offset], input[input_offset + 1]]) as usize;
        input_offset += 2;
        if row_len < 2 {
            return Err("shp format3 invalid row length".into());
        }
        let mut row_bytes_left = row_len - 2;
        if input_offset
            .checked_add(row_bytes_left)
            .map(|end| end > input.len())
            .unwrap_or(true)
        {
            return Err("shp format3 truncated row".into());
        }

        let mut row_pixels = 0usize;
        while row_bytes_left > 0 {
            row_bytes_left -= 1;
            let value = input[input_offset];
            input_offset += 1;
            if value != 0 {
                if row_pixels >= width || output_offset >= output.len() {
                    return Err("shp format3 row overflow".into());
                }
                output[output_offset] = value;
                output_offset += 1;
                row_pixels += 1;
            } else {
                if row_bytes_left == 0 {
                    return Err("shp format3 truncated run".into());
                }
                row_bytes_left -= 1;
                let mut run = usize::from(input[input_offset]);
                input_offset += 1;
                if row_pixels
                    .checked_add(run)
                    .map(|end| end > width)
                    .unwrap_or(true)
                {
                    run = width.saturating_sub(row_pixels);
                }
                row_pixels = row_pixels.saturating_add(run);
                for _ in 0..run {
                    if output_offset >= output.len() {
                        return Err("shp format3 output overflow".into());
                    }
                    output[output_offset] = 0;
                    output_offset += 1;
                }
            }
        }
    }

    Ok(output)
}

fn dim_from_i16(value: i16, label: &str) -> Result<usize, String> {
    if value < 0 {
        return Err(format!("shp negative {label}"));
    }
    let value = value as usize;
    if value > MAX_DIM && label != "frame count" {
        return Err(format!("shp {label} too large"));
    }
    Ok(value)
}

fn read_i16(data: &[u8], at: usize) -> Result<i16, String> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| "shp truncated i16".to_string())?;
    Ok(i16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_i32(data: &[u8], at: usize) -> Result<i32, String> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| "shp truncated i32".to_string())?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_i16(buf: &mut Vec<u8>, value: i16) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn put_i32(buf: &mut Vec<u8>, value: i32) {
        buf.extend_from_slice(&value.to_le_bytes());
    }

    fn push_frame_header(
        buf: &mut Vec<u8>,
        x: i16,
        y: i16,
        width: i16,
        height: i16,
        compression: u8,
        data_offset: i32,
    ) {
        put_i16(buf, x);
        put_i16(buf, y);
        put_i16(buf, width);
        put_i16(buf, height);
        buf.push(compression);
        buf.extend_from_slice(&[0, 0, 0]);
        put_i32(buf, 0);
        put_i32(buf, 0);
        put_i32(buf, data_offset);
    }

    fn file_header(buf: &mut Vec<u8>, width: i16, height: i16, frames: i16) {
        put_i16(buf, 0);
        put_i16(buf, width);
        put_i16(buf, height);
        put_i16(buf, frames);
    }

    #[test]
    fn metadata_only_reads_validate_declared_frame_table_extent() {
        let mut header = Vec::new();
        file_header(&mut header, 64, 48, 58);
        let len = header.len() + 58 * FRAME_HEADER_LEN;
        assert_eq!(Shp::sheet_info(&header, len).unwrap(), (64, 48, 58));
        assert!(Shp::sheet_info(&header, len - 1).is_err());
        assert!(Shp::sheet_info(&header[..7], len).is_err());
        assert!(Shp::parse(&header).is_err());
    }

    #[test]
    fn frame_tint_is_read_without_decoding_pixels() {
        let mut bytes = Vec::new();
        file_header(&mut bytes, 4, 4, 1);
        // The payload offset points beyond the file.
        push_frame_header(&mut bytes, 0, 0, 2, 2, 1, 9999);
        bytes[FILE_HEADER_LEN + 12..FILE_HEADER_LEN + 15].copy_from_slice(&[90, 80, 70]);
        let shp = Shp::parse(&bytes).expect("parse");
        assert_eq!(shp.frame_tint(0), Some([90, 80, 70]));
        assert_eq!(shp.frame_tint(1), None);
    }

    #[test]
    fn parses_raw_frame_and_crop_origin() {
        let mut bytes = Vec::new();
        file_header(&mut bytes, 4, 4, 1);
        let data_at = (FILE_HEADER_LEN + FRAME_HEADER_LEN) as i32;
        push_frame_header(&mut bytes, -2, 3, 2, 2, 1, data_at);
        bytes.extend_from_slice(&[10, 11, 12, 13]);

        let shp = Shp::parse(&bytes).expect("parse");
        assert_eq!(shp.width, 4);
        assert_eq!(shp.height, 4);
        assert_eq!(shp.frame_count(), 1);
        let frame = shp.frame(0).expect("frame");
        assert_eq!(frame.x, -2);
        assert_eq!(frame.y, 3);
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 2);
        assert_eq!(frame.pixels, vec![10, 11, 12, 13]);
    }

    #[test]
    fn decodes_row_length_and_format3_and_empty() {
        let mut bytes = Vec::new();
        file_header(&mut bytes, 8, 8, 3);
        let header_end = FILE_HEADER_LEN + 3 * FRAME_HEADER_LEN;

        // Frame 0: compression 2, 2x2, two rows of width 2.
        let f0 = header_end as i32;
        push_frame_header(&mut bytes, 0, 0, 2, 2, 2, f0);
        // Frame 1: empty.
        push_frame_header(&mut bytes, 1, 1, 0, 0, 0, 0);
        // Frame 2: format3 2x1 with one opaque pixel and one transparent run.
        // Placeholder offset; patched after payloads are known.
        let f2_slot = bytes.len();
        push_frame_header(&mut bytes, 0, 0, 2, 1, 3, 0);

        assert_eq!(bytes.len(), header_end);

        // compression 2 payload
        put_i16(&mut bytes, 4); // 2 + 2 payload
        bytes.extend_from_slice(&[1, 2]);
        put_i16(&mut bytes, 4);
        bytes.extend_from_slice(&[3, 4]);

        let f2 = bytes.len() as i32;
        // format3: row length 2+3, pixels: 9, then 0,1 (one transparent)
        put_i16(&mut bytes, 5);
        bytes.extend_from_slice(&[9, 0, 1]);

        // patch frame 2 offset
        let offset_at = f2_slot + 20;
        bytes[offset_at..offset_at + 4].copy_from_slice(&f2.to_le_bytes());

        let shp = Shp::parse(&bytes).expect("parse");
        assert_eq!(shp.frame(0).unwrap().pixels, vec![1, 2, 3, 4]);
        let empty = shp.frame(1).unwrap();
        assert_eq!(empty.width, 0);
        assert_eq!(empty.height, 0);
        assert!(empty.pixels.is_empty());
        assert_eq!(shp.frame(2).unwrap().pixels, vec![9, 0]);
    }

    #[test]
    fn short_scanline_keeps_rows_aligned() {
        // 4x2 frame whose first row carries only two bytes: row 1 must still land
        // at pixels 4..8 instead of sliding up behind the short row.
        let mut bytes = Vec::new();
        file_header(&mut bytes, 4, 2, 1);
        let data_at = (FILE_HEADER_LEN + FRAME_HEADER_LEN) as i32;
        push_frame_header(&mut bytes, 0, 0, 4, 2, 2, data_at);
        put_i16(&mut bytes, 4);
        bytes.extend_from_slice(&[10, 11]);
        put_i16(&mut bytes, 6);
        bytes.extend_from_slice(&[1, 2, 3, 4]);

        let shp = Shp::parse(&bytes).expect("parse");
        assert_eq!(shp.frame(0).unwrap().pixels, vec![10, 11, 0, 0, 1, 2, 3, 4]);

        // A row longer than the frame width is still rejected.
        let mut wide = Vec::new();
        file_header(&mut wide, 2, 1, 1);
        push_frame_header(&mut wide, 0, 0, 2, 1, 2, data_at);
        put_i16(&mut wide, 5);
        wide.extend_from_slice(&[1, 2, 3]);
        assert!(Shp::parse(&wide).unwrap().frame(0).is_err());
    }

    #[test]
    fn reuses_same_data_offset_for_format3() {
        let mut bytes = Vec::new();
        file_header(&mut bytes, 4, 4, 2);
        let header_end = FILE_HEADER_LEN + 2 * FRAME_HEADER_LEN;
        let shared = header_end as i32;
        push_frame_header(&mut bytes, 0, 0, 2, 1, 3, shared);
        push_frame_header(&mut bytes, 5, 6, 2, 1, 3, shared);
        put_i16(&mut bytes, 5);
        bytes.extend_from_slice(&[7, 0, 1]);

        let shp = Shp::parse(&bytes).expect("parse");
        let a = shp.frame(0).unwrap();
        let b = shp.frame(1).unwrap();
        assert_eq!(a.pixels, b.pixels);
        assert_eq!(a.pixels, vec![7, 0]);
        assert_eq!(b.x, 5);
        assert_eq!(b.y, 6);
    }

    #[test]
    fn rejects_truncated_and_invalid_inputs() {
        assert!(Shp::parse(&[]).is_err());
        assert!(Shp::parse(&[1, 0, 0, 0, 0, 0, 0, 0]).is_err());

        let mut truncated = Vec::new();
        file_header(&mut truncated, 2, 2, 1);
        // incomplete frame header
        truncated.extend_from_slice(&[0u8; 8]);
        assert!(Shp::parse(&truncated).is_err());

        let mut short_pixels = Vec::new();
        file_header(&mut short_pixels, 2, 2, 1);
        let data_at = (FILE_HEADER_LEN + FRAME_HEADER_LEN) as i32;
        push_frame_header(&mut short_pixels, 0, 0, 2, 2, 0, data_at);
        short_pixels.extend_from_slice(&[1, 2]); // need 4
        let shp = Shp::parse(&short_pixels).expect("headers ok");
        assert!(shp.frame(0).is_err());
        assert!(shp.frame(1).is_err());
    }
}
