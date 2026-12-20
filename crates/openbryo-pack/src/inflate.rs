/// Decode one zlib stream into the exact size already validated by its archive
/// reader. An OBC9 file may have an actor seek directory after the stream.
/// Keep the existing compressor so pack output and replay hashes stay stable.
pub(crate) fn inflate_exact(data: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; size];
    let (out, status) = zlib_rs::decompress_slice(&mut bytes, data, Default::default());
    (status == zlib_rs::ReturnCode::Ok && out.len() == size).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::inflate_exact;
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    #[test]
    fn sized_inflate_checks_stream_checksum_and_exact_size_before_trailing_metadata() {
        let payload: Vec<u8> = (0..100_000).map(|i| (i * 13) as u8).collect();
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&payload).unwrap();
        let mut compressed = encoder.finish().unwrap();
        let n = payload.len();
        assert!(inflate_exact(&compressed, n - 1).is_none());
        assert!(inflate_exact(&compressed, n + 1).is_none());
        assert!(inflate_exact(&compressed[..compressed.len() - 1], n).is_none());
        assert!(inflate_exact(&compressed, n).unwrap() == payload);
        let end = compressed.len();
        compressed.extend_from_slice(b"trailing directory");
        assert!(inflate_exact(&compressed, n).unwrap() == payload);
        compressed[end - 1] ^= 1;
        assert!(inflate_exact(&compressed, n).is_none());
    }
}
