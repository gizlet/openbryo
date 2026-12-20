//! Optional random access to a single actor in an OBC9 cell.
//!
//! The cell remains one conventional zlib stream. Full flushes at actor boundaries
//! let us read a single deflate segment. The directory follows the zlib trailer,
//! so sequential readers still see exactly the original cell, including the v23
//! equipment/death tail. Only the small amount of data from that tail is repeated.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use game_kit_pack::gzla::crc32_bytes;

use super::{read_actor, ActorInstance, BinReader, BinWriter, OBCELL_ZLIB_MAGIC};

const MAGIC: &[u8; 8] = b"OBSEEK1\0";
const ROW: usize = 32;
const FOOTER: usize = 16;
const MAX_ENTRIES: usize = 4096;
const MAX_BLOCK: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Key {
    Reference(u32),
    Base(u32),
}

impl Key {
    pub(super) fn matches(self, reference: u32, base: u32) -> bool {
        match self {
            Self::Reference(id) => reference == id,
            Self::Base(id) => base == id,
        }
    }
}

// A compression backend may fill its output before completing a flush. In that
// case the caller can always write a normal, unindexed OBC9 cell instead.
fn block(z: &mut Compress, data: &[u8], out: &mut Vec<u8>, flush: FlushCompress) -> Option<()> {
    let end = z.total_in() + data.len() as u64;
    out.reserve(data.len() + data.len() / 16 + 256);
    let status = z.compress_vec(data, out, flush).ok()?;
    if z.total_in() != end || out.len() == out.capacity() {
        return None;
    }
    match flush {
        FlushCompress::Finish if status == Status::StreamEnd => Some(()),
        FlushCompress::Full if status == Status::Ok && out.ends_with(&[0, 0, 255, 255]) => Some(()),
        _ => None,
    }
}

pub(super) fn encode(
    raw: &[u8],
    spans: &[Range<usize>],
    actors: &[ActorInstance],
) -> Option<Vec<u8>> {
    if actors.is_empty() || actors.len() != spans.len() || actors.len() > MAX_ENTRIES {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    out.extend_from_slice(OBCELL_ZLIB_MAGIC);
    out.extend_from_slice(&u32::try_from(raw.len()).ok()?.to_le_bytes());
    let mut z = Compress::new(Compression::default(), true);
    block(
        &mut z,
        &raw[..spans[0].start],
        &mut out,
        FlushCompress::Full,
    )?;
    let mut rows = BinWriter::with_capacity(actors.len() * ROW);
    let mut end = spans[0].start;
    for (actor, span) in actors.iter().zip(spans) {
        if span.start != end || span.len() > MAX_BLOCK {
            return None;
        }
        end = span.end;
        let data = &raw[span.clone()];
        let start = out.len();
        block(&mut z, data, &mut out, FlushCompress::Full)?;
        rows.write_u32(actor.form_id);
        rows.write_u32(actor.base_id);
        rows.write_u32(actor.equipped_weapon_id.unwrap_or_default());
        rows.write_u32(
            u32::from(actor.initially_dead) | (u32::from(actor.equipped_weapon_id.is_some()) << 1),
        );
        rows.write_u32(u32::try_from(start).ok()?);
        rows.write_u32(u32::try_from(out.len() - start).ok()?);
        rows.write_u32(u32::try_from(data.len()).ok()?);
        rows.write_u32(crc32_bytes(data));
    }
    block(&mut z, &raw[end..], &mut out, FlushCompress::Finish)?;
    out.extend_from_slice(rows.as_bytes());
    out.extend_from_slice(&crc32_bytes(rows.as_bytes()).to_le_bytes());
    out.extend_from_slice(&(actors.len() as u32).to_le_bytes());
    out.extend_from_slice(MAGIC);
    Some(out)
}

/// Missing, damaged, or unsupported optional directories fall back to sequential
/// decoding. Never trust a row until the payload and its two IDs agree with it.
pub(super) fn lookup(file: &mut (impl Read + Seek), key: Key) -> Option<ActorInstance> {
    let end = file.seek(SeekFrom::End(-(FOOTER as i64))).ok()?;
    let mut footer = [0; FOOTER];
    file.read_exact(&mut footer).ok()?;
    if &footer[8..] != MAGIC {
        return None;
    }
    let mut info = BinReader::new(&footer);
    let crc = info.read_u32().ok()?;
    let count = info.read_u32().ok()? as usize;
    if !(1..=MAX_ENTRIES).contains(&count) {
        return None;
    }
    let dir_offset = end.checked_sub((count * ROW) as u64)?;
    file.seek(SeekFrom::Start(dir_offset)).ok()?;
    let mut rows = vec![0; count * ROW];
    file.read_exact(&mut rows).ok()?;
    if crc32_bytes(&rows) != crc {
        return None;
    }
    for row in rows.chunks_exact(ROW) {
        let mut r = BinReader::new(row);
        let reference = r.read_u32().ok()?;
        let base = r.read_u32().ok()?;
        if !key.matches(reference, base) {
            continue;
        }
        let weapon = r.read_u32().ok()?;
        let flags = r.read_u32().ok()?;
        let offset = u64::from(r.read_u32().ok()?);
        let compressed = r.read_u32().ok()? as usize;
        let size = r.read_u32().ok()? as usize;
        let checksum = r.read_u32().ok()?;
        if offset < 8
            || offset + compressed as u64 > dir_offset
            || flags & !3 != 0
            || !(1..=MAX_BLOCK).contains(&size)
            || !(1..=MAX_BLOCK).contains(&compressed)
        {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut data = vec![0; compressed];
        file.read_exact(&mut data).ok()?;
        // A full flush is byte-aligned and resets the dictionary. Supply a final
        // empty fixed-Huffman block to terminate this independent raw stream.
        data.extend_from_slice(&[0x03, 0x00]);
        let mut raw = Vec::with_capacity(size + 1);
        let mut inflate = Decompress::new(false);
        let status = inflate
            .decompress_vec(&data, &mut raw, FlushDecompress::Finish)
            .ok()?;
        if status != Status::StreamEnd || raw.len() != size || crc32_bytes(&raw) != checksum {
            return None;
        }
        let mut reader = BinReader::new(&raw);
        let mut actor = read_actor(&mut reader, true).ok()?;
        if actor.form_id != reference || actor.base_id != base || reader.remaining() != 0 {
            return None;
        }
        actor.initially_dead = flags & 1 != 0;
        actor.equipped_weapon_id = (flags & 2 != 0).then_some(weapon);
        return Some(actor);
    }
    None
}
