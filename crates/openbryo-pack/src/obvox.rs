//! O(1) indexed voice-acting audio archive (`voices.obvox`).
//!
//! File layout (little-endian):
//! - Header (24 bytes):
//!   - `magic: [u8; 8]` = `b"OBVOX01\0"`
//!   - `version: u32`
//!   - `entry_count: u32`
//!   - `table_offset: u64`
//! - Payload region: contiguous raw encoded voice payloads (8-byte aligned, typically Ogg Vorbis)
//! - Sorted directory table at `table_offset`:
//!   - `key: str` (`"{voice_type_lower}:{info_id:08x}:{response_num}"`)
//!   - `offset: u64`
//!   - `byte_len: u32`
//!   - `format: u8` (`0 = OggVorbis`, `1 = Wav`, `2 = Mp3`)

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use openbryo_formats::bsa::ExtraVfsArchive;
use openbryo_formats::{FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBVOX_MAGIC: &[u8; 8] = b"OBVOX01\0";
const OBLIP_MAGIC: &[u8; 8] = b"OBLIP01\0";
const HEADER_SIZE: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum VoiceFormat {
    OggVorbis = 0,
    Wav = 1,
    Mp3 = 2,
}

impl VoiceFormat {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::OggVorbis),
            1 => Some(Self::Wav),
            2 => Some(Self::Mp3),
            _ => None,
        }
    }

    pub fn from_path(path: &str) -> Self {
        let low = path.to_ascii_lowercase();
        if low.ends_with(".wav") {
            Self::Wav
        } else if low.ends_with(".mp3") {
            Self::Mp3
        } else {
            Self::OggVorbis
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VoiceEntryMeta {
    pub offset: u64,
    pub byte_len: u32,
    pub format: VoiceFormat,
}

/// Legacy INFO metadata stores one TRDT sound ID for the entire response list.
/// It is safe to use only when a unique page and its authored number agree.
pub fn response_sound(info: &openbryo_formats::esm::DialogueInfo) -> Option<(u8, u32)> {
    if info.responses.len() != 1 {
        return None;
    }
    let number = match info.response_numbers.as_slice() {
        [] | [0] => 1,
        &[number] => number,
        _ => return None,
    };
    Some((number, info.response_sound_id.filter(|&id| id != 0)?))
}

/// Recognize a complete zero-frame Vorbis stream, never merely a short or
/// silent recording. A decoder may accept EOF after the headers alone, so also
/// require an audio packet and an explicit final page with granule position 0.
pub fn is_empty_vorbis(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    let mut sequence = 0u32;
    let mut packets = 0usize;
    while rest.len() >= 27 {
        let header = &rest[..27];
        let flags = header[5];
        if &header[..5] != b"OggS\0"
            || (flags & 2 != 0) != (sequence == 0)
            || header[14..18] != bytes[14..18]
            || header[18..22] != sequence.to_le_bytes()
        {
            return false;
        }
        let data_start = 27 + usize::from(header[26]);
        let Some(lacing) = rest.get(27..data_start) else {
            return false;
        };
        let size: usize = lacing.iter().map(|&n| usize::from(n)).sum();
        let Some(next) = rest.get(data_start + size..) else {
            return false;
        };
        packets += lacing.iter().filter(|&&n| n < 255).count();
        if flags & 4 != 0 {
            return next.is_empty()
                && packets >= 4
                && lacing.last().is_some_and(|&n| n < 255)
                && header[6..14] == [0; 8]
                && game_kit_host::audio::decode_ogg_vorbis(bytes)
                    .is_ok_and(|clip| clip.samples.is_empty());
        }
        rest = next;
        sequence = sequence.wrapping_add(1);
    }
    false
}

/// Build the canonical lookup key stored in `voices.obvox`.
pub fn make_voice_pack_key(voice_type: &str, info_id: u32, response_num: u8) -> String {
    format!(
        "{}:{:08x}:{}",
        voice_type.trim().to_ascii_lowercase(),
        info_id,
        response_num.max(1)
    )
}

/// Streaming writer for `voices.obvox` (and `.openbryo/sfx.obvox`), keeping only compact entry
/// metadata in RAM while payloads flush straight to disk through a buffered writer.
pub struct VoicePackWriter {
    writer: BufWriter<File>,
    cur_offset: u64,
    entries: Vec<(String, VoiceEntryMeta)>,
    seen: HashSet<String>,
}

impl VoicePackWriter {
    pub fn create<P: AsRef<Path>>(path: P) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path.as_ref())?;
        let mut writer = BufWriter::with_capacity(256 * 1024, file);
        writer.write_all(&[0u8; HEADER_SIZE])?;
        Ok(Self {
            writer,
            cur_offset: HEADER_SIZE as u64,
            entries: Vec::new(),
            seen: HashSet::new(),
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current written payload+header bytes on disk (excluding the trailing directory table).
    pub fn payload_bytes(&self) -> u64 {
        self.cur_offset
    }

    /// Append `(key, format, payload)` if `key` (trimmed, lowercased) has not already been written.
    /// Returns `Ok(true)` if written, `Ok(false)` if skipped as duplicate.
    pub fn push(&mut self, key: &str, format: VoiceFormat, payload: &[u8]) -> Result<bool> {
        let norm = key.trim().to_ascii_lowercase();
        if !self.seen.insert(norm.clone()) {
            return Ok(false);
        }
        let pad = ((8 - (self.cur_offset % 8)) % 8) as usize;
        if pad > 0 {
            self.writer.write_all(&[0u8; 8][..pad])?;
            self.cur_offset += pad as u64;
        }
        let offset = self.cur_offset;
        self.writer.write_all(payload)?;
        self.cur_offset += payload.len() as u64;
        self.entries.push((
            norm,
            VoiceEntryMeta {
                offset,
                byte_len: payload.len() as u32,
                format,
            },
        ));
        Ok(true)
    }

    /// Write the sorted directory table, patch the 24-byte header, and return `(count, total_bytes)`.
    pub fn finish(mut self) -> Result<(usize, u64)> {
        self.entries.sort_by(|a, b| a.0.cmp(&b.0));
        let count = self.entries.len();
        let table_offset = self.cur_offset;
        let mut table = BinWriter::with_capacity(count.saturating_mul(48).min(8 * 1024 * 1024));
        for (key, meta) in &self.entries {
            table.write_str(key);
            table.write_u64(meta.offset);
            table.write_u32(meta.byte_len);
            table.write_u8(meta.format as u8);
            if table.as_bytes().len() >= 1024 * 1024 {
                self.writer.write_all(table.as_bytes())?;
                self.cur_offset += table.as_bytes().len() as u64;
                table = BinWriter::with_capacity(1024 * 1024);
            }
        }
        let rem = table.as_bytes();
        if !rem.is_empty() {
            self.writer.write_all(rem)?;
            self.cur_offset += rem.len() as u64;
        }
        self.writer.flush()?;
        let mut file = self.writer.into_inner().map_err(|e| e.into_error())?;

        let mut hdr = BinWriter::with_capacity(HEADER_SIZE);
        hdr.write_bytes(OBVOX_MAGIC);
        hdr.write_u32(PACK_SCHEMA_VERSION);
        hdr.write_u32(count as u32);
        hdr.write_u64(table_offset);
        write_all_at(&mut file, 0, hdr.as_bytes())?;

        Ok((count, self.cur_offset))
    }
}

/// Write a collection of `(canonical_key, VoiceFormat, raw_audio_bytes)` into `voices.obvox`.
/// Returns total written file bytes.
pub fn write_voice_pack<P: AsRef<Path>>(
    path: P,
    mut entries: Vec<(String, VoiceFormat, Vec<u8>)>,
) -> Result<usize> {
    for (k, _, _) in &mut entries {
        *k = k.trim().to_ascii_lowercase();
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);

    let mut w = VoicePackWriter::create(path)?;
    for (key, fmt, payload) in &entries {
        w.push(key, *fmt, payload)?;
    }
    let (_, total_size) = w.finish()?;
    Ok(total_size as usize)
}

/// Thread-safe O(1) random-access reader for one or more sharded `.obvox` archives.
pub struct VoicePack {
    path: PathBuf,
    files: Vec<File>,
    entries: HashMap<String, (usize, VoiceEntryMeta)>,
}

impl VoicePack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_many(&[path.as_ref().to_path_buf()])
    }

    /// Open and merge multiple `.obvox` shards (`voices.obvox`, `voices.2.obvox`, `voices-1.obvox`, ...).
    /// Earlier shards take precedence on duplicate keys.
    pub fn open_many<P: AsRef<Path>>(paths: &[P]) -> Result<Self> {
        let Some(first) = paths.first() else {
            return Err(FormatError::InvalidData("empty .obvox path list".into()));
        };
        let primary_path = first.as_ref().to_path_buf();
        let mut files = Vec::with_capacity(paths.len());
        let mut entries = HashMap::new();

        for p in paths {
            let path = p.as_ref();
            let file = File::open(path)?;
            let file_len = file.metadata()?.len();
            if file_len < HEADER_SIZE as u64 {
                return Err(FormatError::InvalidData("truncated .obvox header".into()));
            }

            let mut hdr = [0u8; HEADER_SIZE];
            read_exact_at(&file, 0, &mut hdr)?;
            let mut hr = BinReader::new(&hdr);
            let magic = hr.read_array::<8>()?;
            if &magic != OBVOX_MAGIC {
                return Err(FormatError::InvalidData("bad .obvox magic".into()));
            }
            let version = hr.read_u32()?;
            if !is_supported_pack_schema_version(version) {
                return Err(FormatError::Unsupported(format!(
                    "unsupported .obvox schema version {version}"
                )));
            }
            let entry_count = hr.read_u32()? as usize;
            let table_offset = hr.read_u64()?;
            if table_offset < HEADER_SIZE as u64 || table_offset > file_len {
                return Err(FormatError::InvalidData(
                    "invalid .obvox table offset".into(),
                ));
            }

            let table_len = (file_len - table_offset) as usize;
            let mut table_buf = vec![0u8; table_len];
            read_exact_at(&file, table_offset, &mut table_buf)?;

            let file_idx = files.len();
            files.push(file);

            let mut tr = BinReader::new(&table_buf);
            entries.reserve(entry_count);
            for _ in 0..entry_count {
                let key = tr.read_str()?;
                let offset = tr.read_u64()?;
                let byte_len = tr.read_u32()?;
                let fmt_raw = tr.read_u8()?;
                let format = VoiceFormat::from_u8(fmt_raw).ok_or_else(|| {
                    FormatError::InvalidData(format!("invalid VoiceFormat tag {fmt_raw}"))
                })?;
                entries.entry(key).or_insert((
                    file_idx,
                    VoiceEntryMeta {
                        offset,
                        byte_len,
                        format,
                    },
                ));
            }
        }

        Ok(Self {
            path: primary_path,
            files,
            entries,
        })
    }

    pub fn shard_count(&self) -> usize {
        self.files.len()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(&key.trim().to_ascii_lowercase())
    }

    pub fn contains_voice(&self, voice_type: &str, info_id: u32, response_num: u8) -> bool {
        let key = make_voice_pack_key(voice_type, info_id, response_num);
        self.entries.contains_key(&key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn read_key(&self, key: &str) -> Result<Option<(VoiceFormat, Vec<u8>)>> {
        let norm = key.trim().to_ascii_lowercase();
        let Some(&(file_idx, meta)) = self.entries.get(&norm) else {
            return Ok(None);
        };
        let mut buf = vec![0u8; meta.byte_len as usize];
        read_exact_at(&self.files[file_idx], meta.offset, &mut buf)?;
        Ok(Some((meta.format, buf)))
    }

    pub fn read_voice(
        &self,
        voice_type: &str,
        info_id: u32,
        response_num: u8,
    ) -> Result<Option<(VoiceFormat, Vec<u8>)>> {
        let key = make_voice_pack_key(voice_type, info_id, response_num);
        self.read_key(&key)
    }
}

impl ExtraVfsArchive for VoicePack {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn contains(&self, norm_path: &str) -> bool {
        self.entries.contains_key(norm_path)
    }

    fn read_normalized(&self, norm_path: &str) -> Result<Vec<u8>> {
        let Some(&(file_idx, meta)) = self.entries.get(norm_path) else {
            return Err(FormatError::NotFound(norm_path.to_string()));
        };
        let mut buf = vec![0u8; meta.byte_len as usize];
        read_exact_at(&self.files[file_idx], meta.offset, &mut buf)?;
        Ok(buf)
    }

    fn collect_matching(&self, norm_prefix: &str, ext_lower: &str, out: &mut Vec<String>) {
        for k in self.entries.keys() {
            if k.starts_with(norm_prefix) && k.ends_with(ext_lower) {
                out.push(k.clone());
            }
        }
    }
}

/// Optional O(1) indexed compact lip-sync archive (`voices.oblip`, optionally sharded).
///
/// Uses the same 24-byte header + aligned payload + sorted directory table layout as
/// `voices.obvox`, storing compact 20 Hz `OLIP` curves from `openbryo_formats::lip::LipTrack`.
pub struct LipPack {
    path: PathBuf,
    files: Vec<File>,
    entries: HashMap<String, (usize, u64, u32)>,
}

/// Streaming writer for `voices.oblip`, flushing compact `OLIP` payloads straight to disk.
pub struct LipPackWriter {
    writer: BufWriter<File>,
    cur_offset: u64,
    entries: Vec<(String, u64, u32)>,
    seen: HashSet<String>,
}

impl LipPackWriter {
    pub fn create<P: AsRef<Path>>(path: P) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(path.as_ref())?;
        let mut writer = BufWriter::with_capacity(128 * 1024, file);
        writer.write_all(&[0u8; HEADER_SIZE])?;
        Ok(Self {
            writer,
            cur_offset: HEADER_SIZE as u64,
            entries: Vec::new(),
            seen: HashSet::new(),
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn payload_bytes(&self) -> u64 {
        self.cur_offset
    }

    pub fn push(&mut self, key: &str, payload: &[u8]) -> Result<bool> {
        let norm = key.trim().to_ascii_lowercase();
        if !self.seen.insert(norm.clone()) {
            return Ok(false);
        }
        let pad = ((4 - (self.cur_offset % 4)) % 4) as usize;
        if pad > 0 {
            self.writer.write_all(&[0u8; 4][..pad])?;
            self.cur_offset += pad as u64;
        }
        let offset = self.cur_offset;
        self.writer.write_all(payload)?;
        self.cur_offset += payload.len() as u64;
        self.entries.push((norm, offset, payload.len() as u32));
        Ok(true)
    }

    pub fn finish(mut self) -> Result<(usize, u64)> {
        self.entries.sort_by(|a, b| a.0.cmp(&b.0));
        let count = self.entries.len();
        let table_offset = self.cur_offset;
        let mut table = BinWriter::with_capacity(count.saturating_mul(44).min(8 * 1024 * 1024));
        for (key, offset, byte_len) in &self.entries {
            table.write_str(key);
            table.write_u64(*offset);
            table.write_u32(*byte_len);
            if table.as_bytes().len() >= 1024 * 1024 {
                self.writer.write_all(table.as_bytes())?;
                self.cur_offset += table.as_bytes().len() as u64;
                table = BinWriter::with_capacity(1024 * 1024);
            }
        }
        let rem = table.as_bytes();
        if !rem.is_empty() {
            self.writer.write_all(rem)?;
            self.cur_offset += rem.len() as u64;
        }
        self.writer.flush()?;
        let mut file = self.writer.into_inner().map_err(|e| e.into_error())?;

        let mut hdr = BinWriter::with_capacity(HEADER_SIZE);
        hdr.write_bytes(OBLIP_MAGIC);
        hdr.write_u32(PACK_SCHEMA_VERSION);
        hdr.write_u32(count as u32);
        hdr.write_u64(table_offset);
        write_all_at(&mut file, 0, hdr.as_bytes())?;

        Ok((count, self.cur_offset))
    }
}

/// Write `(canonical_voice_key, compact_olip_bytes)` entries into `voices.oblip`.
pub fn write_lip_pack<P: AsRef<Path>>(
    path: P,
    mut entries: Vec<(String, Vec<u8>)>,
) -> Result<usize> {
    for (k, _) in &mut entries {
        *k = k.trim().to_ascii_lowercase();
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);

    let mut w = LipPackWriter::create(path)?;
    for (key, payload) in &entries {
        w.push(key, payload)?;
    }
    let (_, total_size) = w.finish()?;
    Ok(total_size as usize)
}

impl LipPack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_many(&[path.as_ref().to_path_buf()])
    }

    pub fn open_many<P: AsRef<Path>>(paths: &[P]) -> Result<Self> {
        let Some(first) = paths.first() else {
            return Err(FormatError::InvalidData("empty .oblip path list".into()));
        };
        let primary_path = first.as_ref().to_path_buf();
        let mut files = Vec::with_capacity(paths.len());
        let mut entries = HashMap::new();
        for p in paths {
            let file = File::open(p.as_ref())?;
            let file_len = file.metadata()?.len();
            if file_len < HEADER_SIZE as u64 {
                return Err(FormatError::InvalidData("truncated .oblip header".into()));
            }
            let mut hdr = [0u8; HEADER_SIZE];
            read_exact_at(&file, 0, &mut hdr)?;
            let mut hr = BinReader::new(&hdr);
            let magic = hr.read_array::<8>()?;
            if &magic != OBLIP_MAGIC {
                return Err(FormatError::InvalidData("bad .oblip magic".into()));
            }
            let version = hr.read_u32()?;
            if !is_supported_pack_schema_version(version) {
                return Err(FormatError::Unsupported(format!(
                    "unsupported .oblip schema version {version}"
                )));
            }
            let entry_count = hr.read_u32()? as usize;
            let table_offset = hr.read_u64()?;
            if table_offset < HEADER_SIZE as u64 || table_offset > file_len {
                return Err(FormatError::InvalidData("invalid .oblip table offset".into()));
            }
            let table_len = (file_len - table_offset) as usize;
            let mut table_buf = vec![0u8; table_len];
            read_exact_at(&file, table_offset, &mut table_buf)?;
            let file_idx = files.len();
            files.push(file);
            let mut tr = BinReader::new(&table_buf);
            entries.reserve(entry_count);
            for _ in 0..entry_count {
                let key = tr.read_str()?;
                let offset = tr.read_u64()?;
                let byte_len = tr.read_u32()?;
                entries.entry(key).or_insert((file_idx, offset, byte_len));
            }
        }
        Ok(Self {
            path: primary_path,
            files,
            entries,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn read_lip(
        &self,
        voice_type: &str,
        info_id: u32,
        response_num: u8,
    ) -> Result<Option<openbryo_formats::lip::LipTrack>> {
        let key = make_voice_pack_key(voice_type, info_id, response_num);
        let Some(&(file_idx, offset, byte_len)) = self.entries.get(&key) else {
            return Ok(None);
        };
        let mut buf = vec![0u8; byte_len as usize];
        read_exact_at(&self.files[file_idx], offset, &mut buf)?;
        Ok(Some(openbryo_formats::lip::LipTrack::decode_compact(&buf)?))
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            return Err(FormatError::InvalidData("unexpected EOF in .obvox".into()));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = file.try_clone()?;
    f.seek(SeekFrom::Start(offset))?;
    f.read_exact(buf)?;
    Ok(())
}

#[cfg(unix)]
fn write_all_at(file: &mut File, mut offset: u64, mut buf: &[u8]) -> Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.write_at(buf, offset)?;
        offset += n as u64;
        buf = &buf[n..];
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_all_at(file: &mut File, offset: u64, buf: &[u8]) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(buf)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obvox_roundtrip_reads_entries_by_voice_key() {
        let tmp = std::env::temp_dir().join(format!(
            "openbryo_obvox_test_{}.obvox",
            std::process::id()
        ));
        let k1 = make_voice_pack_key("MaleUniqueDocMitchell", 0x0010_4c1d, 1);
        let k2 = make_voice_pack_key("FemaleAdult01Default", 0x0010_4e99, 2);
        let p1 = b"OggS_fake_doc_voice_payload_12345".to_vec();
        let p2 = b"RIFF_fake_wav_payload".to_vec();

        let written = write_voice_pack(
            &tmp,
            vec![
                (k1.clone(), VoiceFormat::OggVorbis, p1.clone()),
                (k2.clone(), VoiceFormat::Wav, p2.clone()),
            ],
        )
        .expect("write_voice_pack");
        assert!(written > HEADER_SIZE);

        let pack = VoicePack::open(&tmp).expect("open VoicePack");
        assert_eq!(pack.len(), 2);
        assert!(pack.contains_voice("maleuniquedocmitchell", 0x0010_4c1d, 1));
        assert!(!pack.contains_voice("maleuniquedocmitchell", 0x0010_4c1d, 2));

        let (f1, b1) = pack
            .read_voice("MaleUniqueDocMitchell", 0x0010_4c1d, 1)
            .unwrap()
            .unwrap();
        assert_eq!(f1, VoiceFormat::OggVorbis);
        assert_eq!(b1, p1);

        let (f2, b2) = pack
            .read_voice("FemaleAdult01Default", 0x0010_4e99, 2)
            .unwrap()
            .unwrap();
        assert_eq!(f2, VoiceFormat::Wav);
        assert_eq!(b2, p2);

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn oblip_roundtrip_reads_compact_lip_track() {
        use openbryo_formats::lip::{LipFrame, LipTrack};
        let tmp = std::env::temp_dir().join(format!(
            "openbryo_oblip_test_{}.oblip",
            std::process::id()
        ));
        let track = LipTrack {
            duration: 0.5,
            start_offset_s: 0.0,
            samples: vec![
                LipFrame { time_s: 0.0, jaw_open: 0.0, dominant_viseme: 2, ..Default::default() },
                LipFrame { time_s: 0.25, jaw_open: 0.85, lip_round: 0.4, dominant_viseme: 0, ..Default::default() },
                LipFrame { time_s: 0.5, jaw_open: 0.1, dominant_viseme: 2, ..Default::default() },
            ],
        };
        let key = make_voice_pack_key("MaleUniqueDocMitchell", 0x0012_6ebc, 1);
        let written = write_lip_pack(&tmp, vec![(key, track.encode_compact())]).unwrap();
        assert!(written > HEADER_SIZE);
        let pack = LipPack::open(&tmp).unwrap();
        assert_eq!(pack.len(), 1);
        let loaded = pack
            .read_lip("maleuniquedocmitchell", 0x0012_6ebc, 1)
            .unwrap()
            .unwrap();
        assert!((loaded.duration - 0.5).abs() < 0.01);
        assert!(loaded.sample(0.25).jaw_open > 0.75);
        assert!(pack.read_lip("maleuniquedocmitchell", 0x0012_6ebc, 2).unwrap().is_none());
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn obvox_streaming_sharded_and_extra_vfs_archive() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_obvox_shard_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("voices.obvox");
        let p2 = dir.join("voices.2.obvox");
        let mut w1 = VoicePackWriter::create(&p1).unwrap();
        assert!(w1.push("sound\\fx\\ui\\ok.wav", VoiceFormat::Wav, b"WAV1").unwrap());
        assert!(!w1.push("SOUND\\FX\\UI\\OK.WAV", VoiceFormat::Wav, b"DUP").unwrap());
        assert_eq!(w1.finish().unwrap().0, 1);

        let mut w2 = VoicePackWriter::create(&p2).unwrap();
        assert!(w2.push("sound\\fx\\ui\\cancel.wav", VoiceFormat::Wav, b"WAV2").unwrap());
        assert_eq!(w2.finish().unwrap().0, 1);

        let merged = VoicePack::open_many(&[&p1, &p2]).unwrap();
        assert_eq!(merged.shard_count(), 2);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged.read_key("sound\\fx\\ui\\ok.wav").unwrap().unwrap().1, b"WAV1");
        assert_eq!(merged.read_key("sound\\fx\\ui\\cancel.wav").unwrap().unwrap().1, b"WAV2");
        assert!(merged.contains("sound\\fx\\ui\\ok.wav"));
        let mut hits = Vec::new();
        merged.collect_matching("sound\\fx\\ui\\", ".wav", &mut hits);
        assert_eq!(hits.len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
