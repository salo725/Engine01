//! Minimal PNG writer (8-bit truecolor, no filtering, stored deflate
//! blocks): screenshots in a format every image viewer opens, without an
//! image library in the binary. Compression is skipped on purpose - a
//! 1080p screenshot is a few MiB, written in milliseconds.

/// Encode `rgb` (row by row, 3 bytes per pixel) as a PNG file.
pub fn encode(width: usize, height: usize, rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() + rgb.len() / 65535 * 5 + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit, truecolor, default filter
    chunk(&mut out, b"IHDR", &ihdr);

    // raw scanlines: a filter byte 0 (None) in front of every row
    let stride = width * 3;
    let mut raw = Vec::with_capacity((stride + 1) * height);
    for row in rgb.chunks(stride.max(1)) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    chunk(&mut out, b"IDAT", &zlib_stored(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// A zlib stream made of uncompressed (stored) blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 6);
    out.extend_from_slice(&[0x78, 0x01]); // CM=deflate, no preset dictionary
    let mut rest = data;
    loop {
        let n = rest.len().min(65535);
        let (block, tail) = rest.split_at(n);
        rest = tail;
        out.push(u8::from(rest.is_empty())); // BFINAL on the last block
        out.extend_from_slice(&(n as u16).to_le_bytes());
        out.extend_from_slice(&(!(n as u16)).to_le_bytes());
        out.extend_from_slice(block);
        if rest.is_empty() {
            break;
        }
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + u32::from(byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = Crc32::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&crc.value().to_be_bytes());
}

/// CRC-32 (PNG / zlib polynomial), table computed on first use.
struct Crc32 {
    value: u32,
}

impl Crc32 {
    fn new() -> Crc32 {
        Crc32 { value: 0xFFFF_FFFF }
    }

    fn update(&mut self, data: &[u8]) {
        for &byte in data {
            let mut c = (self.value ^ u32::from(byte)) & 0xFF;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            self.value = (self.value >> 8) ^ c;
        }
    }

    fn value(&self) -> u32 {
        self.value ^ 0xFFFF_FFFF
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_png_with_valid_checksums() {
        // 2x2 image: red, green / blue, white
        let rgb: [u8; 12] = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let png = encode(2, 2, &rgb);
        assert_eq!(&png[1..4], b"PNG");
        // IHDR
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(&png[16..24], &[0, 0, 0, 2, 0, 0, 0, 2]);
        // every chunk's CRC checks out
        let mut pos = 8;
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            let mut c = Crc32::new();
            c.update(kind);
            c.update(data);
            assert_eq!(c.value(), crc, "CRC of {}", String::from_utf8_lossy(kind));
            pos += 12 + len;
        }
        // known vector: the CRC-32 of "123456789" is 0xCBF43926
        let mut c = Crc32::new();
        c.update(b"123456789");
        assert_eq!(c.value(), 0xCBF4_3926);
        // known vector: the Adler-32 of "Wikipedia" is 0x11E60398
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn stored_blocks_cover_large_images() {
        let data = vec![7u8; 200_000];
        let z = zlib_stored(&data);
        // header + 4 blocks (5 bytes each; one block carries at most 65535
        // bytes) + payload + adler
        assert_eq!(z.len(), 2 + 4 * 5 + 200_000 + 4);
        assert_eq!(z[2], 0);
        assert_eq!(z[2 + 5 + 65535], 0);
        assert_eq!(z[2 + 2 * (5 + 65535)], 0);
        // the last block is flagged final and carries what is left over
        let last = 2 + 3 * (5 + 65535);
        assert_eq!(z[last], 1);
        let len = u16::from_le_bytes([z[last + 1], z[last + 2]]) as usize;
        assert_eq!(len, 200_000 - 3 * 65535);
    }
}
