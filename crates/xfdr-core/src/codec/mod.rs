//! Decompressors used by file systems.

mod lznt1;
mod lzo;

use std::io::Read;

use crate::entry::Codec;

/// Unpacks into exactly `size` bytes. Damaged input gives whatever could be
/// decoded, padded with zeros, and `false`.
pub fn unpack(codec: Codec, input: &[u8], size: usize, sector: u32) -> (Vec<u8>, bool) {
    let mut out = Vec::with_capacity(size);
    let ok = match codec {
        Codec::Lznt1 => lznt1::decompress(input, &mut out, size),
        Codec::Lzo => lzo::btrfs(input, &mut out, size, sector.max(512) as usize),
        Codec::Zlib => flate2::read::ZlibDecoder::new(input).take(size as u64).read_to_end(&mut out).is_ok(),
        Codec::Zstd => match ruzstd::decoding::StreamingDecoder::new(input) {
            Ok(d) => d.take(size as u64).read_to_end(&mut out).is_ok(),
            Err(_) => false,
        },
    };
    out.truncate(size);
    let ok = ok && !out.is_empty();
    out.resize(size, 0);
    (out, ok)
}
