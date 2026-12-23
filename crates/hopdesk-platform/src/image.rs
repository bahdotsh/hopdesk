//! Pictures on the clipboard travel as PNG. Windows also keeps them as a
//! device-independent bitmap, which is what most programs there read.

/// Largest picture taken apart here, in pixels: 8K and some.
const MAX_PIXELS: usize = 40_000_000;

/// A PNG of `width` by `height` pixels of red, green, blue and alpha.
pub fn png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(rgba).ok()?;
    writer.finish().ok()?;
    Some(out)
}

/// The size and the pixels of a PNG.
pub fn pixels(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(
        png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    if (width as usize).checked_mul(height as usize)? > MAX_PIXELS {
        return None;
    }
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    data.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => data,
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|[gray, alpha]| [*gray, *gray, *gray, *alpha])
            .collect(),
        _ => return None,
    };
    Some((width, height, rgba))
}

const HEADER: usize = 40;

/// A PNG as a 32-bit CF_DIB, bottom row first. Programs that know nothing of
/// alpha would show clear parts black, so the picture is laid on white.
pub fn to_dib(png: &[u8]) -> Option<Vec<u8>> {
    let (width, height, rgba) = pixels(png)?;
    let mut out = Vec::with_capacity(HEADER + rgba.len());
    out.extend((HEADER as u32).to_le_bytes());
    out.extend(i32::try_from(width).ok()?.to_le_bytes());
    out.extend(i32::try_from(height).ok()?.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend([0; 24]); // BI_RGB, and nothing else to say
    for row in rgba.chunks_exact(width as usize * 4).rev() {
        for [r, g, b, a] in row.as_chunks::<4>().0 {
            let on_white = |c: &u8| {
                let (c, a) = (u32::from(*c), u32::from(*a));
                ((c * a + 255 * (255 - a) + 127) / 255) as u8
            };
            out.extend([on_white(b), on_white(g), on_white(r), 255]);
        }
    }
    Some(out)
}

/// A CF_DIB of 24 or 32 bits as a PNG.
pub fn from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    let header = u32_at(0)? as usize;
    let width = i32::try_from(u32_at(4)?).ok()? as usize;
    let height = u32_at(8)? as i32;
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32_at(16)?;
    let rows = height.unsigned_abs() as usize;
    if header < HEADER || width == 0 || rows == 0 || width.checked_mul(rows)? > MAX_PIXELS {
        return None;
    }
    // BI_BITFIELDS puts three masks after the short header. Only the usual
    // order is read; no program is known to write another.
    let masks = match (compression, header) {
        (0, _) => 0,
        (3, HEADER) if u32_at(HEADER)? == 0x00FF_0000 => 12,
        (3, h) if h > HEADER && u32_at(HEADER)? == 0x00FF_0000 => 0,
        _ => return None,
    };
    let bytes = match bits {
        24 | 32 => usize::from(bits / 8),
        _ => return None,
    };
    let stride = (width * bytes).next_multiple_of(4);
    let data = dib.get(header + masks..)?;
    if data.len() < stride * rows {
        return None;
    }
    let mut rgba = Vec::with_capacity(width * rows * 4);
    for y in 0..rows {
        let row = if height > 0 { rows - 1 - y } else { y };
        for pixel in data[row * stride..][..width * bytes].chunks_exact(bytes) {
            // The fourth byte is seldom an alpha that means anything.
            rgba.extend([pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    png(width as u32, rows as u32, &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_survives_the_trip_through_a_bitmap() {
        let rgba: Vec<u8> = (0..3 * 2 * 4).map(|i| if i % 4 == 3 { 255 } else { i * 9 }).collect();
        let first = png(3, 2, &rgba).unwrap();
        assert_eq!(pixels(&first).unwrap(), (3, 2, rgba.clone()));
        let back = from_dib(&to_dib(&first).unwrap()).unwrap();
        assert_eq!(pixels(&back).unwrap(), (3, 2, rgba));
    }

    #[test]
    fn clear_parts_become_white() {
        let dib = to_dib(&png(1, 1, &[9, 9, 9, 0]).unwrap()).unwrap();
        assert_eq!(dib[HEADER..], [255; 4]);
    }

    #[test]
    fn a_24_bit_bitmap_with_padded_rows_is_read() {
        let mut dib = Vec::new();
        for word in [40u32, 1, 2, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
            dib.extend(word.to_le_bytes());
        }
        dib.extend([3, 2, 1, 0, 6, 5, 4, 0]);
        let (w, h, rgba) = pixels(&from_dib(&dib).unwrap()).unwrap();
        assert_eq!((w, h, rgba), (1, 2, vec![4, 5, 6, 255, 1, 2, 3, 255]));
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [&[][..], &[0; 39], &[255; 200], b"\x89PNG"] {
            assert!(from_dib(bad).is_none() && to_dib(bad).is_none());
        }
    }
}
