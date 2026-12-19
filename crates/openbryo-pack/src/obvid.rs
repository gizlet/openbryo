//! Minimal pure-Rust handheld intro video container (`intro.obvid`).
//!
//! Layout (`OBVD0001`):
//! - Header: magic `[u8; 8]`, width `u16`, height `u16`, fps_num `u16`, fps_den `u16`,
//!   frame_count `u32`, pixel_format `u8` (`0` = RGB565 + zlib), audio_format `u8`
//!   (`0` = none, `1` = external relative audio path, `2` = embedded Ogg Vorbis, `3` = embedded WAV/MP3),
//!   audio_meta UTF-8 string (`u16` len + bytes), `audio_offset: u64`, `audio_len: u32`,
//!   `table_offset: u64`.
//! - Frame payload stream (each frame is zlib-compressed little-endian RGB565 pixels `w * h * 2`).
//! - Optional embedded audio bytes (`audio_offset..audio_offset+audio_len`).
//! - Frame index table at `table_offset`: `frame_count` entries of `(offset: u64, byte_len: u32)`.
//!
//! Streaming decode reads a single frame at a time with O(1) RAM (~150 KiB at 320×240) — ideal
//! for 1 GiB RK3326 handhelds with zero C/FFI runtime dependencies!

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use openbryo_formats::{FormatError, Result};

pub const OBVID_MAGIC: &[u8; 8] = b"OBVD0001";
pub const OBVID_PIXFMT_RGB565_ZLIB: u8 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObvidAudioKind {
    None = 0,
    ExternalPath = 1,
    EmbeddedOgg = 2,
    EmbeddedWav = 3,
}

impl ObvidAudioKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ExternalPath,
            2 => Self::EmbeddedOgg,
            3 => Self::EmbeddedWav,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObvidHeader {
    pub width: u16,
    pub height: u16,
    pub fps_num: u16,
    pub fps_den: u16,
    pub frame_count: u32,
    pub pixel_format: u8,
    pub audio_kind: ObvidAudioKind,
    pub audio_path: String,
    pub audio_offset: u64,
    pub audio_len: u32,
    pub table_offset: u64,
}

impl ObvidHeader {
    pub fn fps(&self) -> f32 {
        (self.fps_num.max(1) as f32) / (self.fps_den.max(1) as f32)
    }

    pub fn duration_secs(&self) -> f32 {
        (self.frame_count as f32) / self.fps().max(1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameEntry {
    offset: u64,
    byte_len: u32,
}

/// Convert packed RGB24 (`[r, g, b, ...]`) into little-endian RGB565 (`w * h * 2` bytes).
pub fn rgb24_to_rgb565_le(rgb24: &[u8], out_rgb565: &mut Vec<u8>) {
    let pixels = rgb24.len() / 3;
    out_rgb565.clear();
    out_rgb565.reserve(pixels * 2);
    for px in rgb24.chunks_exact(3) {
        let r5 = (px[0] as u16) >> 3;
        let g6 = (px[1] as u16) >> 2;
        let b5 = (px[2] as u16) >> 3;
        let v: u16 = (r5 << 11) | (g6 << 5) | b5;
        out_rgb565.extend_from_slice(&v.to_le_bytes());
    }
}

/// Convert packed RGBA8888 (`[r, g, b, a, ...]`) into little-endian RGB565 (`w * h * 2` bytes).
pub fn rgba_to_rgb565_le(rgba: &[u8], out_rgb565: &mut Vec<u8>) {
    let pixels = rgba.len() / 4;
    out_rgb565.clear();
    out_rgb565.reserve(pixels * 2);
    for px in rgba.chunks_exact(4) {
        let r5 = (px[0] as u16) >> 3;
        let g6 = (px[1] as u16) >> 2;
        let b5 = (px[2] as u16) >> 3;
        let v: u16 = (r5 << 11) | (g6 << 5) | b5;
        out_rgb565.extend_from_slice(&v.to_le_bytes());
    }
}

/// Expand little-endian RGB565 (`w * h * 2` bytes) into opaque RGBA8888 (`w * h * 4` bytes).
pub fn rgb565_le_to_rgba(rgb565: &[u8], out_rgba: &mut Vec<u8>) {
    let pixels = rgb565.len() / 2;
    out_rgba.clear();
    out_rgba.reserve(pixels * 4);
    for ch in rgb565.chunks_exact(2) {
        let v = u16::from_le_bytes([ch[0], ch[1]]);
        let r5 = ((v >> 11) & 0x1F) as u8;
        let g6 = ((v >> 5) & 0x3F) as u8;
        let b5 = (v & 0x1F) as u8;
        let r = (r5 << 3) | (r5 >> 2);
        let g = (g6 << 2) | (g6 >> 4);
        let b = (b5 << 3) | (b5 >> 2);
        out_rgba.extend_from_slice(&[r, g, b, 255]);
    }
}

/// Streaming pure-Rust `.obvid` encoder.
pub struct ObvidWriter<W: Write + Seek> {
    out: W,
    width: u16,
    height: u16,
    fps_num: u16,
    fps_den: u16,
    audio_kind: ObvidAudioKind,
    audio_path: String,
    frames: Vec<FrameEntry>,
    rgb565_scratch: Vec<u8>,
}

impl ObvidWriter<BufWriter<File>> {
    pub fn create<P: AsRef<Path>>(
        path: P,
        width: u16,
        height: u16,
        fps_num: u16,
        fps_den: u16,
        audio_kind: ObvidAudioKind,
        audio_path: String,
    ) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            fs::create_dir_all(parent)?;
        }
        let f = File::create(path.as_ref())?;
        Self::new(
            BufWriter::new(f),
            width,
            height,
            fps_num,
            fps_den,
            audio_kind,
            audio_path,
        )
    }
}

impl<W: Write + Seek> ObvidWriter<W> {
    pub fn new(
        mut out: W,
        width: u16,
        height: u16,
        fps_num: u16,
        fps_den: u16,
        audio_kind: ObvidAudioKind,
        audio_path: String,
    ) -> Result<Self> {
        let placeholder = ObvidHeader {
            width,
            height,
            fps_num: fps_num.max(1),
            fps_den: fps_den.max(1),
            frame_count: 0,
            pixel_format: OBVID_PIXFMT_RGB565_ZLIB,
            audio_kind,
            audio_path: audio_path.clone(),
            audio_offset: 0,
            audio_len: 0,
            table_offset: 0,
        };
        write_header(&mut out, &placeholder)?;
        Ok(Self {
            out,
            width,
            height,
            fps_num: fps_num.max(1),
            fps_den: fps_den.max(1),
            audio_kind,
            audio_path,
            frames: Vec::new(),
            rgb565_scratch: Vec::with_capacity((width as usize) * (height as usize) * 2),
        })
    }

    /// Encode one `width * height * 3` RGB24 frame.
    pub fn push_rgb24_frame(&mut self, rgb24: &[u8]) -> Result<()> {
        let expected = (self.width as usize) * (self.height as usize) * 3;
        if rgb24.len() != expected {
            return Err(FormatError::InvalidData(format!(
                "obvid RGB24 frame len {} != expected {expected}",
                rgb24.len()
            )));
        }
        rgb24_to_rgb565_le(rgb24, &mut self.rgb565_scratch);
        self.push_rgb565_le_internal()
    }

    /// Encode one `width * height * 4` RGBA8888 frame.
    pub fn push_rgba_frame(&mut self, rgba: &[u8]) -> Result<()> {
        let expected = (self.width as usize) * (self.height as usize) * 4;
        if rgba.len() != expected {
            return Err(FormatError::InvalidData(format!(
                "obvid RGBA frame len {} != expected {expected}",
                rgba.len()
            )));
        }
        rgba_to_rgb565_le(rgba, &mut self.rgb565_scratch);
        self.push_rgb565_le_internal()
    }

    fn push_rgb565_le_internal(&mut self) -> Result<()> {
        let offset = self.out.stream_position()?;
        let mut enc = ZlibEncoder::new(Vec::with_capacity(self.rgb565_scratch.len() / 2), Compression::fast());
        enc.write_all(&self.rgb565_scratch)?;
        let compressed = enc.finish()?;
        self.out.write_all(&compressed)?;
        self.frames.push(FrameEntry {
            offset,
            byte_len: compressed.len() as u32,
        });
        Ok(())
    }

    /// Finalize embedded audio (if any), write the frame index table, and backfill header.
    /// Returns total file byte size.
    pub fn finish(mut self, embedded_audio: Option<&[u8]>) -> Result<u64> {
        let (audio_offset, audio_len) = if let Some(ab) = embedded_audio {
            if !ab.is_empty() {
                let off = self.out.stream_position()?;
                self.out.write_all(ab)?;
                (off, ab.len() as u32)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };

        let table_offset = self.out.stream_position()?;
        for fe in &self.frames {
            self.out.write_all(&fe.offset.to_le_bytes())?;
            self.out.write_all(&fe.byte_len.to_le_bytes())?;
        }
        let total_len = self.out.stream_position()?;

        self.out.seek(SeekFrom::Start(0))?;
        let final_hdr = ObvidHeader {
            width: self.width,
            height: self.height,
            fps_num: self.fps_num,
            fps_den: self.fps_den,
            frame_count: self.frames.len() as u32,
            pixel_format: OBVID_PIXFMT_RGB565_ZLIB,
            audio_kind: self.audio_kind,
            audio_path: self.audio_path,
            audio_offset,
            audio_len,
            table_offset,
        };
        write_header(&mut self.out, &final_hdr)?;
        self.out.flush()?;
        Ok(total_len)
    }
}

/// Streaming pure-Rust `.obvid` reader with O(1) frame seek and minimal memory footprint.
pub struct ObvidReader<R: Read + Seek> {
    src: R,
    header: ObvidHeader,
    frames: Vec<FrameEntry>,
    compressed_buf: Vec<u8>,
    rgb565_buf: Vec<u8>,
}

/// Bounded `Read + Seek` window into an open file, enabling zero-copy streaming of embedded
/// `.obvid` Ogg Vorbis audio without decoding or copying the entire track into RAM.
pub struct SubFile {
    file: BufReader<File>,
    start: u64,
    len: u64,
    pos: u64,
}

impl SubFile {
    pub fn open(path: &Path, start: u64, len: u64) -> std::io::Result<Self> {
        let f = File::open(path)?;
        let mut reader = BufReader::new(f);
        reader.seek(SeekFrom::Start(start))?;
        Ok(Self {
            file: reader,
            start,
            len,
            pos: 0,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Read for SubFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let max_read = (self.len - self.pos).min(buf.len() as u64) as usize;
        let n = self.file.read(&mut buf[..max_read])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SubFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let next: i64 = match pos {
            SeekFrom::Start(o) => o as i64,
            SeekFrom::End(o) => (self.len as i64).saturating_add(o),
            SeekFrom::Current(o) => (self.pos as i64).saturating_add(o),
        };
        if next < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start of SubFile",
            ));
        }
        let clamped = (next as u64).min(self.len);
        self.file.seek(SeekFrom::Start(self.start + clamped))?;
        self.pos = clamped;
        Ok(clamped)
    }
}

impl ObvidReader<BufReader<File>> {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let f = File::open(path.as_ref())?;
        Self::from_reader(BufReader::new(f))
    }

    /// Open a streaming bounded `SubFile` over the embedded audio payload of an `.obvid` file.
    pub fn open_embedded_audio_stream<P: AsRef<Path>>(
        path: P,
    ) -> Result<Option<(ObvidAudioKind, SubFile)>> {
        let path = path.as_ref();
        let mut f = BufReader::new(File::open(path)?);
        let hdr = read_header(&mut f)?;
        if hdr.audio_len == 0
            || !matches!(
                hdr.audio_kind,
                ObvidAudioKind::EmbeddedOgg | ObvidAudioKind::EmbeddedWav
            )
        {
            return Ok(None);
        }
        let sub = SubFile::open(path, hdr.audio_offset, hdr.audio_len as u64)?;
        Ok(Some((hdr.audio_kind, sub)))
    }
}

impl ObvidReader<Cursor<Vec<u8>>> {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        Self::from_reader(Cursor::new(bytes))
    }
}

impl<R: Read + Seek> ObvidReader<R> {
    pub fn from_reader(mut src: R) -> Result<Self> {
        let header = read_header(&mut src)?;
        if header.pixel_format != OBVID_PIXFMT_RGB565_ZLIB {
            return Err(FormatError::Unsupported(format!(
                "unsupported .obvid pixel format {}",
                header.pixel_format
            )));
        }
        src.seek(SeekFrom::Start(header.table_offset))?;
        let count = header.frame_count as usize;
        let mut frames = Vec::with_capacity(count);
        let mut entry_bytes = [0u8; 12];
        for _ in 0..count {
            src.read_exact(&mut entry_bytes)?;
            let offset = u64::from_le_bytes(entry_bytes[0..8].try_into().unwrap());
            let byte_len = u32::from_le_bytes(entry_bytes[8..12].try_into().unwrap());
            frames.push(FrameEntry { offset, byte_len });
        }
        let expected_rgb565 = (header.width as usize) * (header.height as usize) * 2;
        Ok(Self {
            src,
            header,
            frames,
            compressed_buf: Vec::new(),
            rgb565_buf: Vec::with_capacity(expected_rgb565),
        })
    }

    pub fn header(&self) -> &ObvidHeader {
        &self.header
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn fps(&self) -> f32 {
        self.header.fps()
    }

    pub fn duration_secs(&self) -> f32 {
        self.header.duration_secs()
    }

    /// Read embedded audio bytes if `audio_kind` is `EmbeddedOgg` or `EmbeddedWav`.
    pub fn read_embedded_audio(&mut self) -> Result<Option<Vec<u8>>> {
        if self.header.audio_len == 0
            || !matches!(
                self.header.audio_kind,
                ObvidAudioKind::EmbeddedOgg | ObvidAudioKind::EmbeddedWav
            )
        {
            return Ok(None);
        }
        self.src.seek(SeekFrom::Start(self.header.audio_offset))?;
        let mut buf = vec![0u8; self.header.audio_len as usize];
        self.src.read_exact(&mut buf)?;
        Ok(Some(buf))
    }

    /// Decode frame `frame_idx` directly into `out_rgba` (`width * height * 4` bytes, opaque RGBA8888).
    pub fn decode_frame_rgba(&mut self, frame_idx: usize, out_rgba: &mut Vec<u8>) -> Result<()> {
        let fe = *self.frames.get(frame_idx).ok_or_else(|| {
            FormatError::InvalidData(format!(
                "obvid frame index {frame_idx} out of range (len={})",
                self.frames.len()
            ))
        })?;
        self.src.seek(SeekFrom::Start(fe.offset))?;
        self.compressed_buf.resize(fe.byte_len as usize, 0);
        self.src.read_exact(&mut self.compressed_buf)?;

        self.rgb565_buf.clear();
        let mut dec = ZlibDecoder::new(self.compressed_buf.as_slice());
        dec.read_to_end(&mut self.rgb565_buf)?;

        let expected = (self.header.width as usize) * (self.header.height as usize) * 2;
        if self.rgb565_buf.len() != expected {
            return Err(FormatError::InvalidData(format!(
                "obvid decoded frame {} len {} != expected {expected}",
                frame_idx,
                self.rgb565_buf.len()
            )));
        }
        rgb565_le_to_rgba(&self.rgb565_buf, out_rgba);
        Ok(())
    }
}

fn write_header<W: Write>(w: &mut W, h: &ObvidHeader) -> Result<()> {
    w.write_all(OBVID_MAGIC)?;
    w.write_all(&h.width.to_le_bytes())?;
    w.write_all(&h.height.to_le_bytes())?;
    w.write_all(&h.fps_num.to_le_bytes())?;
    w.write_all(&h.fps_den.to_le_bytes())?;
    w.write_all(&h.frame_count.to_le_bytes())?;
    w.write_all(&[h.pixel_format, h.audio_kind as u8])?;
    let path_bytes = h.audio_path.as_bytes();
    let plen = path_bytes.len().min(u16::MAX as usize) as u16;
    w.write_all(&plen.to_le_bytes())?;
    w.write_all(&path_bytes[..plen as usize])?;
    w.write_all(&h.audio_offset.to_le_bytes())?;
    w.write_all(&h.audio_len.to_le_bytes())?;
    w.write_all(&h.table_offset.to_le_bytes())?;
    Ok(())
}

fn read_header<R: Read>(r: &mut R) -> Result<ObvidHeader> {
    let mut magic = [0u8; 8];
    r.read_exact(&mut magic)?;
    if &magic != OBVID_MAGIC {
        return Err(FormatError::InvalidData("bad .obvid magic".into()));
    }
    let mut fixed = [0u8; 16];
    r.read_exact(&mut fixed)?;
    let width = u16::from_le_bytes([fixed[0], fixed[1]]);
    let height = u16::from_le_bytes([fixed[2], fixed[3]]);
    let fps_num = u16::from_le_bytes([fixed[4], fixed[5]]);
    let fps_den = u16::from_le_bytes([fixed[6], fixed[7]]);
    let frame_count = u32::from_le_bytes([fixed[8], fixed[9], fixed[10], fixed[11]]);
    let pixel_format = fixed[12];
    let audio_kind = ObvidAudioKind::from_u8(fixed[13]);
    let plen = u16::from_le_bytes([fixed[14], fixed[15]]) as usize;

    let mut path_buf = vec![0u8; plen];
    r.read_exact(&mut path_buf)?;
    let audio_path = String::from_utf8_lossy(&path_buf).into_owned();

    let mut offsets = [0u8; 20];
    r.read_exact(&mut offsets)?;
    let audio_offset = u64::from_le_bytes(offsets[0..8].try_into().unwrap());
    let audio_len = u32::from_le_bytes(offsets[8..12].try_into().unwrap());
    let table_offset = u64::from_le_bytes(offsets[12..20].try_into().unwrap());

    if width == 0 || height == 0 {
        return Err(FormatError::InvalidData("zero .obvid dimensions".into()));
    }

    Ok(ObvidHeader {
        width,
        height,
        fps_num: fps_num.max(1),
        fps_den: fps_den.max(1),
        frame_count,
        pixel_format,
        audio_kind,
        audio_path,
        audio_offset,
        audio_len,
        table_offset,
    })
}

/// Host-side optional `openbryo pack` transcoder: if `input_video` exists (e.g. `Data/Video/FNVIntro.bik`)
/// and host `ffmpeg` is available on `PATH`, transcode into a compact `320×240 @ 12 fps` `.obvid`.
/// Returns `Ok(None)` gracefully when the source video or `ffmpeg` is absent.
pub fn try_transcode_intro_video(
    input_video: &Path,
    output_obvid: &Path,
    fallback_audio_rel: Option<&str>,
) -> Result<Option<u64>> {
    try_transcode_video_with_config(input_video, output_obvid, 320, 240, 12, fallback_audio_rel)
}

/// Returns `true` if `ffmpeg` is available on `PATH`.
pub fn is_ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Configurable host-side `.obvid` transcoder (`OBVD0001`, RGB565+zlib frames + optional embedded Ogg Vorbis).
pub fn try_transcode_video_with_config(
    input_video: &Path,
    output_obvid: &Path,
    width: u16,
    height: u16,
    fps: u16,
    fallback_audio_rel: Option<&str>,
) -> Result<Option<u64>> {
    if !input_video.is_file() || !is_ffmpeg_available() {
        return Ok(None);
    }

    let out_w = width.clamp(64, 640);
    let out_h = height.clamp(64, 480);
    let out_fps = fps.clamp(1, 30);

    // 1. Optional audio extraction into compact Ogg Vorbis (try libvorbis first, fall back to
    //    FFmpeg's built-in native vorbis encoder when libvorbis is absent).
    let run_ogg_encode = |extra_args: &[&str]| -> Option<Vec<u8>> {
        Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(input_video)
            .args(["-vn", "-ac", "2", "-ar", "22050"])
            .args(extra_args)
            .args(["-f", "ogg", "pipe:1"])
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success() && o.stdout.len() >= 16 && &o.stdout[0..4] == b"OggS")
            .map(|o| o.stdout)
    };
    let embedded_ogg = run_ogg_encode(&["-c:a", "libvorbis", "-q:a", "2"])
        .or_else(|| run_ogg_encode(&["-c:a", "vorbis", "-strict", "-2", "-b:a", "64k"]));

    let (audio_kind, audio_path) = if embedded_ogg.is_some() {
        (ObvidAudioKind::EmbeddedOgg, String::new())
    } else if let Some(rel) = fallback_audio_rel {
        (ObvidAudioKind::ExternalPath, rel.to_string())
    } else {
        (ObvidAudioKind::None, String::new())
    };

    // 2. Stream scaled RGB24 frames out of host ffmpeg straight into pure-Rust ObvidWriter
    let vf = format!(
        "scale={out_w}:{out_h}:force_original_aspect_ratio=decrease,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2"
    );
    let fps_str = out_fps.to_string();
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(input_video)
        .args([
            "-vf",
            &vf,
            "-r",
            &fps_str,
            "-an",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| FormatError::InvalidData("ffmpeg stdout pipe missing".into()))?;

    let mut writer = ObvidWriter::create(
        output_obvid,
        out_w,
        out_h,
        out_fps,
        1,
        audio_kind,
        audio_path,
    )?;

    let frame_bytes = (out_w as usize) * (out_h as usize) * 3;
    let mut frame_buf = vec![0u8; frame_bytes];
    let mut frames_written = 0usize;
    loop {
        match read_full_or_eof(&mut stdout, &mut frame_buf)? {
            true => {
                writer.push_rgb24_frame(&frame_buf)?;
                frames_written += 1;
            }
            false => break,
        }
    }
    let status = child.wait()?;
    if !status.success() || frames_written == 0 {
        let _ = fs::remove_file(output_obvid);
        return Ok(None);
    }

    let total = writer.finish(embedded_ogg.as_deref())?;
    Ok(Some(total))
}

fn read_full_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            return Ok(false);
        }
        filled += n;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obvid_writer_and_reader_roundtrip_synthetic_frames_and_audio() {
        let w = 32u16;
        let h = 24u16;
        let mut cursor = Cursor::new(Vec::new());

        let mut writer = ObvidWriter::new(
            &mut cursor,
            w,
            h,
            15,
            1,
            ObvidAudioKind::ExternalPath,
            "Music/Special/mus_endgameslideshow.mp3".to_string(),
        )
        .expect("create ObvidWriter");

        // Write 3 distinct synthetic RGBA frames
        let mut frames_in = Vec::new();
        for f in 0..3u8 {
            let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
            for y in 0..h {
                for x in 0..w {
                    let r = ((x as u16 * 8 + f as u16 * 40) & 0xF8) as u8;
                    let g = ((y as u16 * 10 + f as u16 * 32) & 0xFC) as u8;
                    let b = ((f as u16 * 80 + 16) & 0xF8) as u8;
                    rgba.extend_from_slice(&[r, g, b, 255]);
                }
            }
            writer.push_rgba_frame(&rgba).expect("push frame");
            frames_in.push(rgba);
        }

        let total_bytes = writer.finish(None).expect("finish obvid");
        let raw = cursor.into_inner();
        assert_eq!(total_bytes as usize, raw.len());

        let mut reader = ObvidReader::from_bytes(raw).expect("open ObvidReader");
        assert_eq!(reader.header().width, w);
        assert_eq!(reader.header().height, h);
        assert_eq!(reader.frame_count(), 3);
        assert!((reader.fps() - 15.0).abs() < 0.01);
        assert!((reader.duration_secs() - 0.2).abs() < 0.01);
        assert_eq!(reader.header().audio_kind, ObvidAudioKind::ExternalPath);
        assert_eq!(
            reader.header().audio_path,
            "Music/Special/mus_endgameslideshow.mp3"
        );

        let mut decoded = Vec::new();
        for (i, expected) in frames_in.iter().enumerate() {
            reader.decode_frame_rgba(i, &mut decoded).expect("decode frame");
            assert_eq!(decoded.len(), expected.len());
            // Verify RGB565 quantization preserves color accuracy within 8 levels per channel
            for px in 0..(w as usize * h as usize) {
                let o = px * 4;
                assert!((decoded[o] as i32 - expected[o] as i32).abs() <= 8);
                assert!((decoded[o + 1] as i32 - expected[o + 1] as i32).abs() <= 4);
                assert!((decoded[o + 2] as i32 - expected[o + 2] as i32).abs() <= 8);
                assert_eq!(decoded[o + 3], 255);
            }
        }
    }
}
