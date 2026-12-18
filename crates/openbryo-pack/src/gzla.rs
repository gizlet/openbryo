//! Pure-Rust Gizlet OS Schema 4 `.gzla` split-asset pack writer, verifier, and extractor.
//!
//! Conforms strictly to `gizlet/os` `launcher/src/apps.rs` (`ASSET_META = "asset.json"`, Schema 1,
//! `CHECKSUMS` with `<sha256-lower>  <rel>\n` covering every regular file including `asset.json`,
//! `MAX_ASSETS = 8`, `MAX_ASSET_PACK_BYTES = 2 GiB`, `MAX_ENTRIES = 20_000`, non-ZIP64 Unix-mode
//! ZIP archives with `STORED` method 0 or `DEFLATED` method 8, and `assets-manifest.json` Schema 4
//! output). Zero external dependencies beyond `flate2` (already in the workspace).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;
use flate2::Crc;
use openbryo_formats::{FormatError, Result};

use crate::PACK_DIR_NAME;

/// Maximum number of companion `.gzla` asset packs in a Gizlet OS Schema 4/5 manifest.
pub const GZLA_MAX_ASSETS: usize = 8;
/// Maximum byte size of a single `.gzla` asset pack (`2 GiB`).
pub const GZLA_MAX_PART_BYTES: u64 = 2 << 30;
/// Maximum combined unpacked bytes across all `.gzla` packs in Schema 4 (`4 GiB`).
pub const GZLA_MAX_SPLIT_UNPACKED_BYTES: u64 = 4 << 30;
/// Maximum combined archive entry count across all `.gzla` packs.
pub const GZLA_MAX_ENTRIES: usize = 20_000;
/// Default split size budget (`1500 MiB`, comfortably below the 2 GiB single-file limit).
pub const GZLA_DEFAULT_MAX_PART_MB: u64 = 1500;
/// Root metadata schema version inside each `.gzla` archive (`asset.json`).
pub const GZLA_ASSET_META_SCHEMA: u32 = 1;
/// Default Gizlet reverse-DNS package identifier for `asset.json` / `assets-manifest.json`.
pub const GZLA_DEFAULT_APP_ID: &str = "io.gizlet.openbryo";

const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_FLAG_UTF8: u16 = 0x0800;
const ZIP_MODE_FILE: u32 = 0o100644;
const STREAM_BUF_BYTES: usize = 64 * 1024;
const ZIP_SAFETY_MARGIN: u64 = 4096;

/// Configuration for [`split_packed_assets`].
#[derive(Clone, Debug)]
pub struct SplitAssetsConfig {
    pub input_dir: PathBuf,
    pub output_dir: PathBuf,
    pub max_part_mb: u64,
    pub app_id: String,
    pub prefix: Option<String>,
    pub mount_root: String,
}

impl Default for SplitAssetsConfig {
    fn default() -> Self {
        Self {
            input_dir: PathBuf::new(),
            output_dir: PathBuf::new(),
            max_part_mb: GZLA_DEFAULT_MAX_PART_MB,
            app_id: GZLA_DEFAULT_APP_ID.to_string(),
            prefix: None,
            mount_root: "Data".to_string(),
        }
    }
}

/// Metadata for one emitted `.gzla` companion archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedGzlaPart {
    pub name: String,
    pub file_name: String,
    pub path: PathBuf,
    pub mount: String,
    pub size: u64,
    pub sha256: String,
    pub entry_count: usize,
    pub data_file_count: usize,
    pub unpacked_bytes: u64,
}

/// Summary returned by [`split_packed_assets`].
#[derive(Clone, Debug)]
pub struct SplitAssetsReport {
    pub app_id: String,
    pub manifest_path: PathBuf,
    pub parts: Vec<EmittedGzlaPart>,
    pub total_input_files: usize,
    pub total_input_bytes: u64,
    pub total_output_bytes: u64,
}

/// Summary returned by [`verify_gzla_archive`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GzlaVerifyReport {
    pub id: String,
    pub name: String,
    pub mount: String,
    pub size: u64,
    pub sha256: String,
    pub entry_count: usize,
    pub verified_files: usize,
    pub unpacked_bytes: u64,
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 (zero external dependencies)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming FIPS 180-4 SHA-256 hasher.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    pub fn finalize_hex(self) -> String {
        hex_lower(&self.finalize())
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

pub fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex_lower(&sha256_bytes(data))
}

fn hash_and_crc_file(path: &Path, buf: &mut [u8]) -> io::Result<(u64, u32, String)> {
    let mut file = File::open(path)?;
    let mut sha = Sha256::new();
    let mut crc = Crc::new();
    let mut total = 0u64;
    loop {
        let n = file.read(buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
        crc.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, crc.sum(), sha.finalize_hex()))
}

fn crc32_bytes(data: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    crc.sum()
}

// ============================================================================
// Validation helpers matching gizlet/os launcher/src/apps.rs
// ============================================================================

pub fn is_valid_gizlet_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('.').collect();
    id.len() <= 128
        && parts.len() >= 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        })
}

pub fn is_valid_asset_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=32).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
        && !name.contains("..")
}

fn is_valid_rel_posix(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains(['\\', '\0', ':'])
        && name
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub fn is_valid_asset_mount(mount: &str) -> bool {
    if mount.is_empty() {
        return true;
    }
    if mount.len() > 200 || mount.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    if !is_valid_rel_posix(mount) {
        return false;
    }
    let first = mount.split('/').next().unwrap_or("");
    !first.eq_ignore_ascii_case(".gizlet")
}

fn is_sha256_lower(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn join_mount(mount_root: &str, leaf: &str) -> String {
    let trimmed = mount_root.trim_matches('/');
    if trimmed.is_empty() {
        leaf.to_string()
    } else {
        format!("{trimmed}/{leaf}")
    }
}

// ============================================================================
// File collection & logical deterministic partitioning
// ============================================================================

#[derive(Clone, Debug)]
struct SourceFile {
    abs_path: PathBuf,
    rel_posix: String,
    size: u64,
}

fn collect_input_files(root: &Path) -> Result<Vec<SourceFile>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen_lower = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        let mut entries: Vec<PathBuf> = Vec::new();
        for ent in fs::read_dir(&dir)? {
            entries.push(ent?.path());
        }
        entries.sort();
        for path in entries {
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|e| FormatError::InvalidData(format!("strip_prefix failed: {e}")))?;
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if file_name == ".DS_Store" || rel_posix.starts_with(".gizlet/") || rel_posix == ".gizlet" {
                continue;
            }
            if file_name.eq_ignore_ascii_case("manifest.json")
                || rel_posix.eq_ignore_ascii_case("asset.json")
                || rel_posix.eq_ignore_ascii_case("CHECKSUMS")
            {
                return Err(FormatError::InvalidData(format!(
                    "input contains reserved Gizlet filename '{rel_posix}'"
                )));
            }
            if !is_valid_rel_posix(&rel_posix) {
                return Err(FormatError::InvalidData(format!(
                    "input path '{rel_posix}' is not a valid relative POSIX path for .gzla"
                )));
            }
            let low = rel_posix.to_lowercase();
            if !seen_lower.insert(low) {
                return Err(FormatError::InvalidData(format!(
                    "case-insensitive path collision on '{rel_posix}'"
                )));
            }
            out.push(SourceFile {
                abs_path: path,
                rel_posix,
                size: meta.len(),
            });
        }
    }
    out.sort_by(|a, b| a.rel_posix.cmp(&b.rel_posix));
    Ok(out)
}

#[derive(Clone, Debug)]
struct PlannedBucket {
    base_name: String,
    files: Vec<SourceFile>,
}

fn entry_zip_overhead(rel_posix: &str) -> u64 {
    let n = rel_posix.len() as u64;
    // Local header (30 + n) + CD header (46 + n) + CHECKSUMS line (64 + 2 + n + 1)
    30 + n + 46 + n + 67 + n
}

fn estimate_archive_bytes(files: &[SourceFile]) -> u64 {
    // Fixed overhead for asset.json (~128 B + headers) + CHECKSUMS headers + EOCD (22 B) + safety margin
    let mut total = 512 + ZIP_SAFETY_MARGIN;
    for f in files {
        total = total.saturating_add(f.size).saturating_add(entry_zip_overhead(&f.rel_posix));
    }
    total
}

fn shard_bucket(base_name: &str, mut files: Vec<SourceFile>, max_bytes: u64) -> Result<Vec<PlannedBucket>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    // Keep pack.json and index.obidx pinned to the first core shard for immediate boot discovery.
    let mut pinned = Vec::new();
    let mut rest = Vec::new();
    let pack_json = format!("{PACK_DIR_NAME}/pack.json");
    let index_obidx = format!("{PACK_DIR_NAME}/index.obidx");
    for f in files.drain(..) {
        if f.rel_posix == pack_json || f.rel_posix == index_obidx {
            pinned.push(f);
        } else {
            rest.push(f);
        }
    }
    // Sort `rest` by size descending (then path ascending) for tight deterministic first-fit-decreasing
    // when sharding is required; if everything fits in 1 shard, keep lexicographic order.
    let mut all_check = pinned.clone();
    all_check.extend(rest.iter().cloned());
    if estimate_archive_bytes(&all_check) <= max_bytes {
        all_check.sort_by(|a, b| a.rel_posix.cmp(&b.rel_posix));
        return Ok(vec![PlannedBucket {
            base_name: base_name.to_string(),
            files: all_check,
        }]);
    }

    let mut shards: Vec<Vec<SourceFile>> = Vec::new();
    if !pinned.is_empty() {
        if estimate_archive_bytes(&pinned) > max_bytes {
            return Err(FormatError::InvalidData(format!(
                "core metadata (pack.json + index.obidx) exceeds --max-part-mb budget ({} bytes > {max_bytes} bytes)",
                estimate_archive_bytes(&pinned)
            )));
        }
        shards.push(pinned);
    }

    rest.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.rel_posix.cmp(&b.rel_posix)));
    for f in rest {
        let single_est = estimate_archive_bytes(std::slice::from_ref(&f));
        if single_est > max_bytes {
            return Err(FormatError::InvalidData(format!(
                "file '{}' ({} bytes) exceeds --max-part-mb budget ({max_bytes} bytes)",
                f.rel_posix, f.size
            )));
        }
        let add_cost = f.size + entry_zip_overhead(&f.rel_posix);
        let mut placed = false;
        for shard in &mut shards {
            if estimate_archive_bytes(shard).saturating_add(add_cost) <= max_bytes {
                shard.push(f.clone());
                placed = true;
                break;
            }
        }
        if !placed {
            shards.push(vec![f]);
        }
    }

    for shard in &mut shards {
        shard.sort_by(|a, b| a.rel_posix.cmp(&b.rel_posix));
    }

    let mut out = Vec::with_capacity(shards.len());
    for (idx, shard) in shards.into_iter().enumerate() {
        let name = if base_name == "core" && idx == 0 {
            "core".to_string()
        } else if base_name == "core" {
            format!("core-{}", idx + 1)
        } else {
            format!("{base_name}-{}", idx + 1)
        };
        out.push(PlannedBucket {
            base_name: name,
            files: shard,
        });
    }
    Ok(out)
}

fn coalesce_buckets_if_needed(mut buckets: Vec<PlannedBucket>, max_bytes: u64) -> Vec<PlannedBucket> {
    while buckets.len() > GZLA_MAX_ASSETS {
        let mut best_pair: Option<(usize, usize, u64)> = None;
        for i in 0..buckets.len() {
            for j in (i + 1)..buckets.len() {
                let mut merged = Vec::with_capacity(buckets[i].files.len() + buckets[j].files.len());
                merged.extend(buckets[i].files.iter().cloned());
                merged.extend(buckets[j].files.iter().cloned());
                let est = estimate_archive_bytes(&merged);
                if est <= max_bytes && best_pair.is_none_or(|(_, _, b)| est < b) {
                    best_pair = Some((i, j, est));
                }
            }
        }
        let Some((i, j, _)) = best_pair else {
            break;
        };
        let right = buckets.remove(j);
        buckets[i].files.extend(right.files);
        buckets[i].files.sort_by(|a, b| a.rel_posix.cmp(&b.rel_posix));
    }
    buckets
}

fn partition_files(files: Vec<SourceFile>, max_bytes: u64) -> Result<Vec<PlannedBucket>> {
    let cells_prefix = format!("{PACK_DIR_NAME}/cells/");
    let vox_path = format!("{PACK_DIR_NAME}/voices.obvox");
    let lip_path = format!("{PACK_DIR_NAME}/voices.oblip");

    let mut core = Vec::new();
    let mut voices = Vec::new();
    let mut music = Vec::new();
    let mut cells = Vec::new();

    for f in files {
        let low = f.rel_posix.to_ascii_lowercase();
        if f.rel_posix.starts_with(&cells_prefix) {
            cells.push(f);
        } else if f.rel_posix == vox_path
            || f.rel_posix == lip_path
            || low.starts_with("sound/")
        {
            voices.push(f);
        } else if low.starts_with("music/") {
            music.push(f);
        } else {
            core.push(f);
        }
    }

    let mut buckets = Vec::new();
    buckets.extend(shard_bucket("core", core, max_bytes)?);
    buckets.extend(shard_bucket("voices", voices, max_bytes)?);
    buckets.extend(shard_bucket("music", music, max_bytes)?);
    buckets.extend(shard_bucket("cells", cells, max_bytes)?);

    // Ensure unique valid names and fit within Gizlet's MAX_ASSETS = 8 cap.
    buckets = coalesce_buckets_if_needed(buckets, max_bytes);
    if buckets.len() > GZLA_MAX_ASSETS {
        return Err(FormatError::InvalidData(format!(
            "dataset split into {} .gzla parts at max_part_mb={}, exceeding Gizlet OS Schema 4 limit of {GZLA_MAX_ASSETS}; increase --max-part-mb",
            buckets.len(),
            max_bytes / (1024 * 1024)
        )));
    }
    let mut used_names = BTreeSet::new();
    for (idx, b) in buckets.iter_mut().enumerate() {
        if !used_names.insert(b.base_name.clone()) {
            let mut candidate = format!("part-{}", idx + 1);
            let mut k = idx + 2;
            while !used_names.insert(candidate.clone()) {
                candidate = format!("part-{k}");
                k += 1;
            }
            b.base_name = candidate;
        }
    }
    Ok(buckets)
}

// ============================================================================
// Streaming non-ZIP64 STORED ZIP writer
// ============================================================================

struct HashingWriter<W: Write> {
    inner: W,
    sha: Sha256,
    written: u64,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            sha: Sha256::new(),
            written: 0,
        }
    }

    fn finish(mut self) -> io::Result<(u64, String)> {
        self.inner.flush()?;
        Ok((self.written, self.sha.finalize_hex()))
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.sha.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct CdRecord {
    name: String,
    flags: u16,
    crc32: u32,
    size: u32,
    offset: u32,
}

fn write_local_header<W: Write>(
    w: &mut W,
    name: &str,
    flags: u16,
    crc32: u32,
    size: u32,
) -> io::Result<()> {
    let nb = name.as_bytes();
    let mut hdr = [0u8; 30];
    hdr[0..4].copy_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
    hdr[4..6].copy_from_slice(&20u16.to_le_bytes());
    hdr[6..8].copy_from_slice(&flags.to_le_bytes());
    // method 0 (STORED), mod_time 0, mod_date 0
    hdr[14..18].copy_from_slice(&crc32.to_le_bytes());
    hdr[18..22].copy_from_slice(&size.to_le_bytes());
    hdr[22..26].copy_from_slice(&size.to_le_bytes());
    hdr[26..28].copy_from_slice(&(nb.len() as u16).to_le_bytes());
    w.write_all(&hdr)?;
    w.write_all(nb)
}

fn write_gzla_part(
    out_path: &Path,
    app_id: &str,
    part_name: &str,
    mount: &str,
    files: &[SourceFile],
    io_buf: &mut [u8],
) -> Result<(u64, String, usize, u64)> {
    let meta_json = if mount.is_empty() {
        format!(
            "{{\"schema\":{GZLA_ASSET_META_SCHEMA},\"id\":\"{}\",\"name\":\"{}\"}}",
            json_escape(app_id),
            json_escape(part_name)
        )
    } else {
        format!(
            "{{\"schema\":{GZLA_ASSET_META_SCHEMA},\"id\":\"{}\",\"name\":\"{}\",\"mount\":\"{}\"}}",
            json_escape(app_id),
            json_escape(part_name),
            json_escape(mount)
        )
    };
    let meta_bytes = meta_json.as_bytes();
    let meta_sha = sha256_hex(meta_bytes);
    let meta_crc = crc32_bytes(meta_bytes);

    // Pass 1: hash & CRC-32 every source file deterministically so CHECKSUMS and local headers are exact.
    let mut prepared: Vec<(&SourceFile, u32, String)> = Vec::with_capacity(files.len());
    let mut checksums = String::with_capacity((files.len() + 1) * 96);
    let _ = writeln!(&mut checksums, "{meta_sha}  asset.json");
    let mut unpacked_bytes = meta_bytes.len() as u64;
    for f in files {
        let (sz, crc, sha) = hash_and_crc_file(&f.abs_path, io_buf)?;
        if sz != f.size {
            return Err(FormatError::InvalidData(format!(
                "file '{}' changed size during packing ({} -> {})",
                f.abs_path.display(),
                f.size,
                sz
            )));
        }
        if sz > u32::MAX as u64 {
            return Err(FormatError::InvalidData(format!(
                "file '{}' exceeds non-ZIP64 4 GiB limit",
                f.rel_posix
            )));
        }
        let _ = writeln!(&mut checksums, "{sha}  {}", f.rel_posix);
        unpacked_bytes = unpacked_bytes.saturating_add(sz);
        prepared.push((f, crc, sha));
    }
    let checksums_bytes = checksums.as_bytes();
    let checksums_crc = crc32_bytes(checksums_bytes);
    unpacked_bytes = unpacked_bytes.saturating_add(checksums_bytes.len() as u64);

    let entry_count = files.len() + 2;
    if entry_count > u16::MAX as usize || entry_count > GZLA_MAX_ENTRIES {
        return Err(FormatError::InvalidData(format!(
            ".gzla part '{part_name}' has {entry_count} entries (max {GZLA_MAX_ENTRIES})"
        )));
    }

    // Pass 2: stream non-ZIP64 STORED archive while computing final .gzla SHA-256.
    let file = File::create(out_path)?;
    let mut w = HashingWriter::new(BufWriter::with_capacity(STREAM_BUF_BYTES, file));
    let mut cd: Vec<CdRecord> = Vec::with_capacity(entry_count);

    let push_mem = |w: &mut HashingWriter<BufWriter<File>>,
                    cd: &mut Vec<CdRecord>,
                    name: &str,
                    data: &[u8],
                    crc: u32|
     -> Result<()> {
        let offset = u32::try_from(w.written)
            .map_err(|_| FormatError::InvalidData("ZIP offset overflow (non-ZIP64)".into()))?;
        let size = u32::try_from(data.len())
            .map_err(|_| FormatError::InvalidData("ZIP entry size overflow".into()))?;
        let flags = if name.is_ascii() { 0 } else { ZIP_FLAG_UTF8 };
        write_local_header(w, name, flags, crc, size)?;
        w.write_all(data)?;
        cd.push(CdRecord {
            name: name.to_string(),
            flags,
            crc32: crc,
            size,
            offset,
        });
        Ok(())
    };

    push_mem(&mut w, &mut cd, "asset.json", meta_bytes, meta_crc)?;
    for (f, crc, _) in &prepared {
        let offset = u32::try_from(w.written)
            .map_err(|_| FormatError::InvalidData("ZIP offset overflow (non-ZIP64)".into()))?;
        let size = f.size as u32;
        let flags = if f.rel_posix.is_ascii() { 0 } else { ZIP_FLAG_UTF8 };
        write_local_header(&mut w, &f.rel_posix, flags, *crc, size)?;
        let mut src = BufReader::with_capacity(STREAM_BUF_BYTES, File::open(&f.abs_path)?);
        let mut copied = 0u64;
        loop {
            let n = src.read(io_buf)?;
            if n == 0 {
                break;
            }
            w.write_all(&io_buf[..n])?;
            copied += n as u64;
        }
        if copied != f.size {
            return Err(FormatError::InvalidData(format!(
                "short read while copying '{}'",
                f.abs_path.display()
            )));
        }
        cd.push(CdRecord {
            name: f.rel_posix.clone(),
            flags,
            crc32: *crc,
            size,
            offset,
        });
    }
    push_mem(&mut w, &mut cd, "CHECKSUMS", checksums_bytes, checksums_crc)?;

    let cd_offset = u32::try_from(w.written)
        .map_err(|_| FormatError::InvalidData("ZIP central directory offset overflow".into()))?;
    for rec in &cd {
        let nb = rec.name.as_bytes();
        let mut ch = [0u8; 46];
        ch[0..4].copy_from_slice(&ZIP_CD_SIG.to_le_bytes());
        ch[4..6].copy_from_slice(&0x0314u16.to_le_bytes()); // Unix, PKZIP 2.0
        ch[6..8].copy_from_slice(&20u16.to_le_bytes());
        ch[8..10].copy_from_slice(&rec.flags.to_le_bytes());
        ch[16..20].copy_from_slice(&rec.crc32.to_le_bytes());
        ch[20..24].copy_from_slice(&rec.size.to_le_bytes());
        ch[24..28].copy_from_slice(&rec.size.to_le_bytes());
        ch[28..30].copy_from_slice(&(nb.len() as u16).to_le_bytes());
        ch[38..42].copy_from_slice(&(ZIP_MODE_FILE << 16).to_le_bytes());
        ch[42..46].copy_from_slice(&rec.offset.to_le_bytes());
        w.write_all(&ch)?;
        w.write_all(nb)?;
    }
    let cd_size = u32::try_from(w.written - cd_offset as u64)
        .map_err(|_| FormatError::InvalidData("ZIP central directory size overflow".into()))?;

    let mut eocd = [0u8; 22];
    eocd[0..4].copy_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    eocd[8..10].copy_from_slice(&(cd.len() as u16).to_le_bytes());
    eocd[10..12].copy_from_slice(&(cd.len() as u16).to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    w.write_all(&eocd)?;

    let (total_bytes, archive_sha) = w.finish()?;
    Ok((total_bytes, archive_sha, entry_count, unpacked_bytes))
}

/// Split a packed `openbryo` dataset directory into deterministic Gizlet OS Schema 4 `.gzla`
/// companion archives plus `assets-manifest.json`.
pub fn split_packed_assets(cfg: &SplitAssetsConfig) -> Result<SplitAssetsReport> {
    if !is_valid_gizlet_id(&cfg.app_id) {
        return Err(FormatError::InvalidData(format!(
            "invalid Gizlet app id '{}'",
            cfg.app_id
        )));
    }
    let mount_root = cfg.mount_root.trim_matches('/');
    if !mount_root.is_empty() && !is_valid_asset_mount(mount_root) {
        return Err(FormatError::InvalidData(format!(
            "invalid mount root '{}'",
            cfg.mount_root
        )));
    }
    if cfg.max_part_mb == 0 {
        return Err(FormatError::InvalidData("--max-part-mb must be >= 1".into()));
    }
    let max_part_bytes = cfg
        .max_part_mb
        .saturating_mul(1024 * 1024)
        .min(GZLA_MAX_PART_BYTES);

    let files = collect_input_files(&cfg.input_dir)?;
    if files.is_empty() {
        return Err(FormatError::InvalidData(format!(
            "no files found in '{}'",
            cfg.input_dir.display()
        )));
    }
    let total_input_files = files.len();
    let total_input_bytes: u64 = files.iter().map(|f| f.size).sum();

    let buckets = partition_files(files, max_part_bytes)?;
    fs::create_dir_all(&cfg.output_dir)?;

    let prefix = cfg
        .prefix
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}-assets", cfg.app_id));

    let mut io_buf = vec![0u8; STREAM_BUF_BYTES];
    let mut parts = Vec::with_capacity(buckets.len());
    let mut total_entries = 0usize;
    let mut total_unpacked = 0u64;
    let mut total_output_bytes = 0u64;

    for bucket in buckets {
        if !is_valid_asset_name(&bucket.base_name) {
            return Err(FormatError::InvalidData(format!(
                "generated invalid asset name '{}'",
                bucket.base_name
            )));
        }
        let mount = join_mount(mount_root, &bucket.base_name);
        if !is_valid_asset_mount(&mount) {
            return Err(FormatError::InvalidData(format!(
                "generated invalid mount '{mount}'"
            )));
        }
        let file_name = format!("{prefix}-{}.gzla", bucket.base_name);
        let out_path = cfg.output_dir.join(&file_name);
        let (size, sha256, entry_count, unpacked_bytes) =
            write_gzla_part(&out_path, &cfg.app_id, &bucket.base_name, &mount, &bucket.files, &mut io_buf)?;
        if size > max_part_bytes || size > GZLA_MAX_PART_BYTES {
            let _ = fs::remove_file(&out_path);
            return Err(FormatError::InvalidData(format!(
                "emitted '{file_name}' is {size} bytes, exceeding budget {max_part_bytes} bytes"
            )));
        }
        total_entries += entry_count;
        total_unpacked = total_unpacked.saturating_add(unpacked_bytes);
        total_output_bytes = total_output_bytes.saturating_add(size);
        parts.push(EmittedGzlaPart {
            name: bucket.base_name,
            file_name,
            path: out_path,
            mount,
            size,
            sha256,
            entry_count,
            data_file_count: bucket.files.len(),
            unpacked_bytes,
        });
    }

    if total_entries > GZLA_MAX_ENTRIES {
        return Err(FormatError::InvalidData(format!(
            "combined .gzla entry count {total_entries} exceeds Gizlet limit {GZLA_MAX_ENTRIES}"
        )));
    }
    if total_unpacked > GZLA_MAX_SPLIT_UNPACKED_BYTES {
        return Err(FormatError::InvalidData(format!(
            "combined unpacked size {total_unpacked} bytes exceeds Gizlet Schema 4 limit {GZLA_MAX_SPLIT_UNPACKED_BYTES} bytes"
        )));
    }

    let manifest_path = cfg.output_dir.join("assets-manifest.json");
    let mut json = String::with_capacity(256 + parts.len() * 256);
    let _ = writeln!(&mut json, "{{");
    let _ = writeln!(&mut json, "  \"schema\": 4,");
    let _ = writeln!(&mut json, "  \"id\": \"{}\",", json_escape(&cfg.app_id));
    let _ = writeln!(&mut json, "  \"assets\": [");
    for (i, p) in parts.iter().enumerate() {
        let comma = if i + 1 < parts.len() { "," } else { "" };
        let _ = writeln!(
            &mut json,
            "    {{\"name\": \"{}\", \"mount\": \"{}\", \"size\": {}, \"sha256\": \"{}\"}}{comma}",
            json_escape(&p.name),
            json_escape(&p.mount),
            p.size,
            p.sha256
        );
    }
    let _ = writeln!(&mut json, "  ],");
    let _ = writeln!(&mut json, "  \"parts\": [");
    for (i, p) in parts.iter().enumerate() {
        let comma = if i + 1 < parts.len() { "," } else { "" };
        let _ = writeln!(
            &mut json,
            "    {{\"name\": \"{}\", \"file\": \"{}\", \"mount\": \"{}\", \"size\": {}, \"sha256\": \"{}\", \"entries\": {}, \"unpacked_bytes\": {}}}{comma}",
            json_escape(&p.name),
            json_escape(&p.file_name),
            json_escape(&p.mount),
            p.size,
            p.sha256,
            p.entry_count,
            p.unpacked_bytes
        );
    }
    let _ = writeln!(&mut json, "  ]");
    let _ = writeln!(&mut json, "}}");
    fs::write(&manifest_path, json)?;

    Ok(SplitAssetsReport {
        app_id: cfg.app_id.clone(),
        manifest_path,
        parts,
        total_input_files,
        total_input_bytes,
        total_output_bytes,
    })
}

// ============================================================================
// Pure-Rust .gzla verifier & extractor (for tests & self-checks)
// ============================================================================

struct ZipEntryMeta {
    name: String,
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_offset: u64,
}

fn read_zip_directory(file: &mut File, file_len: u64) -> Result<Vec<ZipEntryMeta>> {
    if file_len < 22 {
        return Err(FormatError::InvalidData("ZIP too short".into()));
    }
    let tail_len = file_len.min(22 + 65535) as usize;
    let mut tail = vec![0u8; tail_len];
    file.seek(SeekFrom::Start(file_len - tail_len as u64))?;
    file.read_exact(&mut tail)?;
    let eocd_pos = (0..=tail_len - 22)
        .rev()
        .find(|&i| u32::from_le_bytes(tail[i..i + 4].try_into().unwrap()) == ZIP_EOCD_SIG)
        .ok_or_else(|| FormatError::InvalidData("missing ZIP EOCD".into()))?;
    let eocd = &tail[eocd_pos..];
    let total_entries = u16::from_le_bytes(eocd[10..12].try_into().unwrap()) as usize;
    let cd_size = u32::from_le_bytes(eocd[12..16].try_into().unwrap()) as u64;
    let cd_offset = u32::from_le_bytes(eocd[16..20].try_into().unwrap()) as u64;
    if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        return Err(FormatError::InvalidData("ZIP64 is forbidden in .gzla".into()));
    }
    if cd_offset + cd_size > file_len {
        return Err(FormatError::InvalidData("ZIP central directory out of bounds".into()));
    }
    let mut cd = vec![0u8; cd_size as usize];
    file.seek(SeekFrom::Start(cd_offset))?;
    file.read_exact(&mut cd)?;
    let mut pos = 0usize;
    let mut out = Vec::with_capacity(total_entries);
    for _ in 0..total_entries {
        if pos + 46 > cd.len() {
            return Err(FormatError::InvalidData("truncated ZIP central directory".into()));
        }
        if u32::from_le_bytes(cd[pos..pos + 4].try_into().unwrap()) != ZIP_CD_SIG {
            return Err(FormatError::InvalidData("bad ZIP CD signature".into()));
        }
        let flags = u16::from_le_bytes(cd[pos + 8..pos + 10].try_into().unwrap());
        let method = u16::from_le_bytes(cd[pos + 10..pos + 12].try_into().unwrap());
        if (flags & 0x41) != 0 {
            return Err(FormatError::InvalidData("encrypted ZIP entry forbidden".into()));
        }
        if method != 0 && method != 8 {
            return Err(FormatError::InvalidData(format!("unsupported ZIP method {method}")));
        }
        let crc32 = u32::from_le_bytes(cd[pos + 16..pos + 20].try_into().unwrap());
        let comp = u32::from_le_bytes(cd[pos + 20..pos + 24].try_into().unwrap()) as u64;
        let uncomp = u32::from_le_bytes(cd[pos + 24..pos + 28].try_into().unwrap()) as u64;
        let name_len = u16::from_le_bytes(cd[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(cd[pos + 30..pos + 32].try_into().unwrap()) as usize;
        let comment_len = u16::from_le_bytes(cd[pos + 32..pos + 34].try_into().unwrap()) as usize;
        let local_offset = u32::from_le_bytes(cd[pos + 42..pos + 46].try_into().unwrap()) as u64;
        let name_end = pos + 46 + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            return Err(FormatError::InvalidData("truncated ZIP CD entry".into()));
        }
        let name_bytes = &cd[pos + 46..name_end];
        let name = if (flags & ZIP_FLAG_UTF8) != 0 {
            std::str::from_utf8(name_bytes)
                .map_err(|_| FormatError::InvalidData("non-UTF8 ZIP name".into()))?
                .to_string()
        } else {
            if !name_bytes.is_ascii() {
                return Err(FormatError::InvalidData("non-ASCII ZIP name without UTF-8 flag".into()));
            }
            std::str::from_utf8(name_bytes).unwrap().to_string()
        };
        if !is_valid_rel_posix(&name) {
            return Err(FormatError::InvalidData(format!("invalid ZIP entry path '{name}'")));
        }
        out.push(ZipEntryMeta {
            name,
            method,
            crc32,
            compressed_size: comp,
            uncompressed_size: uncomp,
            local_offset,
        });
        pos = name_end + extra_len + comment_len;
    }
    Ok(out)
}

fn read_zip_entry_bytes(file: &mut File, e: &ZipEntryMeta) -> Result<Vec<u8>> {
    let mut lh = [0u8; 30];
    file.seek(SeekFrom::Start(e.local_offset))?;
    file.read_exact(&mut lh)?;
    if u32::from_le_bytes(lh[0..4].try_into().unwrap()) != ZIP_LOCAL_SIG {
        return Err(FormatError::InvalidData("bad ZIP local header signature".into()));
    }
    let nlen = u16::from_le_bytes(lh[26..28].try_into().unwrap()) as usize;
    let elen = u16::from_le_bytes(lh[28..30].try_into().unwrap()) as i64;
    let mut lname = vec![0u8; nlen];
    file.read_exact(&mut lname)?;
    if lname.as_slice() != e.name.as_bytes() {
        return Err(FormatError::InvalidData("ZIP local name mismatch".into()));
    }
    file.seek(SeekFrom::Current(elen))?;
    let mut out = Vec::with_capacity(e.uncompressed_size.min(16 * 1024 * 1024) as usize);
    let take = file.take(e.compressed_size);
    if e.method == 8 {
        DeflateDecoder::new(take).read_to_end(&mut out)?;
    } else {
        take.take(e.uncompressed_size + 1).read_to_end(&mut out)?;
    }
    if out.len() as u64 != e.uncompressed_size {
        return Err(FormatError::InvalidData(format!("ZIP entry '{}' size mismatch", e.name)));
    }
    if crc32_bytes(&out) != e.crc32 {
        return Err(FormatError::InvalidData(format!("ZIP entry '{}' CRC-32 mismatch", e.name)));
    }
    Ok(out)
}

fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = json[idx + needle.len()..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(chars.next()?);
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

/// Strictly verify a `.gzla` archive's ZIP structure, `asset.json` (Schema 1), CRC-32s,
/// and 1:1 `CHECKSUMS` SHA-256 coverage (streaming so large archives stay low-RAM).
pub fn verify_gzla_archive(path: &Path) -> Result<GzlaVerifyReport> {
    let mut io_buf = vec![0u8; STREAM_BUF_BYTES];
    let (file_len, _, archive_sha) = hash_and_crc_file(path, &mut io_buf)?;
    let mut file = File::open(path)?;
    let entries = read_zip_directory(&mut file, file_len)?;

    let mut seen_lower = BTreeSet::new();
    for e in &entries {
        if !seen_lower.insert(e.name.to_lowercase()) {
            return Err(FormatError::InvalidData(format!("duplicate ZIP entry '{}'", e.name)));
        }
    }

    let meta_entry = entries
        .iter()
        .find(|e| e.name == "asset.json")
        .ok_or_else(|| FormatError::InvalidData("missing asset.json".into()))?;
    let meta_bytes = read_zip_entry_bytes(&mut file, meta_entry)?;
    let meta_str = std::str::from_utf8(&meta_bytes)
        .map_err(|_| FormatError::InvalidData("asset.json is not UTF-8".into()))?;
    if !meta_str.contains("\"schema\":1") && !meta_str.contains("\"schema\": 1") {
        return Err(FormatError::InvalidData("asset.json must declare schema 1".into()));
    }
    let id = extract_json_string_field(meta_str, "id")
        .ok_or_else(|| FormatError::InvalidData("asset.json missing id".into()))?;
    let name = extract_json_string_field(meta_str, "name")
        .ok_or_else(|| FormatError::InvalidData("asset.json missing name".into()))?;
    let mount = extract_json_string_field(meta_str, "mount").unwrap_or_default();
    if !is_valid_gizlet_id(&id) || !is_valid_asset_name(&name) || !is_valid_asset_mount(&mount) {
        return Err(FormatError::InvalidData("asset.json failed field validation".into()));
    }

    let sums_entry = entries
        .iter()
        .find(|e| e.name == "CHECKSUMS")
        .ok_or_else(|| FormatError::InvalidData("missing CHECKSUMS".into()))?;
    let sums_bytes = read_zip_entry_bytes(&mut file, sums_entry)?;
    let sums_str = std::str::from_utf8(&sums_bytes)
        .map_err(|_| FormatError::InvalidData("CHECKSUMS is not UTF-8".into()))?;
    let mut expected: BTreeMap<String, String> = BTreeMap::new();
    for line in sums_str.lines().filter(|l| !l.trim().is_empty()) {
        let Some((digest, rel)) = line.split_once("  ") else {
            return Err(FormatError::InvalidData(format!("malformed CHECKSUMS line '{line}'")));
        };
        if !is_sha256_lower(digest) {
            return Err(FormatError::InvalidData(format!("invalid SHA-256 '{digest}'")));
        }
        if expected.insert(rel.to_string(), digest.to_string()).is_some() {
            return Err(FormatError::InvalidData(format!("duplicate CHECKSUMS entry '{rel}'")));
        }
    }

    let mut verified_files = 0usize;
    let mut unpacked_bytes = 0u64;
    for e in &entries {
        unpacked_bytes = unpacked_bytes.saturating_add(e.uncompressed_size);
        if e.name == "CHECKSUMS" {
            continue;
        }
        let Some(exp_sha) = expected.remove(&e.name) else {
            return Err(FormatError::InvalidData(format!("'{}' missing from CHECKSUMS", e.name)));
        };
        let mut lh = [0u8; 30];
        file.seek(SeekFrom::Start(e.local_offset))?;
        file.read_exact(&mut lh)?;
        if u32::from_le_bytes(lh[0..4].try_into().unwrap()) != ZIP_LOCAL_SIG {
            return Err(FormatError::InvalidData("bad local header".into()));
        }
        let nlen = u16::from_le_bytes(lh[26..28].try_into().unwrap()) as i64;
        let elen = u16::from_le_bytes(lh[28..30].try_into().unwrap()) as i64;
        file.seek(SeekFrom::Current(nlen + elen))?;

        let mut sha = Sha256::new();
        let mut crc = Crc::new();
        let mut read_total = 0u64;
        let mut reader: Box<dyn Read> = if e.method == 8 {
            Box::new(DeflateDecoder::new((&mut file).take(e.compressed_size)))
        } else {
            Box::new((&mut file).take(e.compressed_size))
        };
        loop {
            let n = reader.read(&mut io_buf)?;
            if n == 0 {
                break;
            }
            sha.update(&io_buf[..n]);
            crc.update(&io_buf[..n]);
            read_total += n as u64;
        }
        if read_total != e.uncompressed_size || crc.sum() != e.crc32 || sha.finalize_hex() != exp_sha {
            return Err(FormatError::InvalidData(format!(
                "integrity mismatch on .gzla entry '{}'",
                e.name
            )));
        }
        verified_files += 1;
    }
    if !expected.is_empty() {
        return Err(FormatError::InvalidData(format!(
            "CHECKSUMS references missing entry '{}'",
            expected.keys().next().unwrap()
        )));
    }

    Ok(GzlaVerifyReport {
        id,
        name,
        mount,
        size: file_len,
        sha256: archive_sha,
        entry_count: entries.len(),
        verified_files,
        unpacked_bytes,
    })
}

/// Extract all data entries (excluding `asset.json` and `CHECKSUMS`) from `gzla_path` into
/// `app_root/<mount>/...` matching `gizlet/os` `unpack_asset_pack`.
pub fn extract_gzla_into_app_root(gzla_path: &Path, app_root: &Path) -> Result<usize> {
    let report = verify_gzla_archive(gzla_path)?;
    let mut file = File::open(gzla_path)?;
    let file_len = file.metadata()?.len();
    let entries = read_zip_directory(&mut file, file_len)?;
    let mount_dir = if report.mount.is_empty() {
        app_root.to_path_buf()
    } else {
        app_root.join(&report.mount)
    };
    fs::create_dir_all(&mount_dir)?;
    let mut io_buf = vec![0u8; STREAM_BUF_BYTES];
    let mut extracted = 0usize;
    for e in &entries {
        if e.name == "asset.json" || e.name == "CHECKSUMS" {
            continue;
        }
        let dst_path = mount_dir.join(&e.name);
        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut lh = [0u8; 30];
        file.seek(SeekFrom::Start(e.local_offset))?;
        file.read_exact(&mut lh)?;
        let nlen = u16::from_le_bytes(lh[26..28].try_into().unwrap()) as i64;
        let elen = u16::from_le_bytes(lh[28..30].try_into().unwrap()) as i64;
        file.seek(SeekFrom::Current(nlen + elen))?;
        let mut out = BufWriter::with_capacity(STREAM_BUF_BYTES, File::create(&dst_path)?);
        let mut reader: Box<dyn Read> = if e.method == 8 {
            Box::new(DeflateDecoder::new((&mut file).take(e.compressed_size)))
        } else {
            Box::new((&mut file).take(e.compressed_size))
        };
        loop {
            let n = reader.read(&mut io_buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&io_buf[..n])?;
        }
        out.flush()?;
        extracted += 1;
    }
    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // Streaming chunked update matches one-shot.
        let mut h = Sha256::new();
        let msg = b"a".repeat(1_000_000);
        for ch in msg.chunks(131) {
            h.update(ch);
        }
        assert_eq!(
            h.finalize_hex(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn split_verify_and_extract_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "openbryo-gzla-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let in_dir = tmp.join("in");
        let out_dir = tmp.join("out");
        let app_root = tmp.join("app");
        fs::create_dir_all(in_dir.join(".openbryo/cells")).unwrap();
        fs::create_dir_all(in_dir.join("Music/Base")).unwrap();
        fs::create_dir_all(in_dir.join("Sound/fx")).unwrap();
        fs::write(in_dir.join(".openbryo/pack.json"), b"{\"version\":19}").unwrap();
        fs::write(in_dir.join(".openbryo/index.obidx"), vec![0x11u8; 300_000]).unwrap();
        fs::write(in_dir.join(".openbryo/textures.obtex"), vec![0x22u8; 500_000]).unwrap();
        fs::write(in_dir.join(".openbryo/cells/c1.obcell"), vec![0x33u8; 600_000]).unwrap();
        fs::write(in_dir.join(".openbryo/cells/c2.obcell"), vec![0x44u8; 600_000]).unwrap();
        fs::write(in_dir.join("Music/Base/t1.mp3"), vec![0x55u8; 100_000]).unwrap();
        fs::write(in_dir.join("Sound/fx/s1.wav"), vec![0x66u8; 100_000]).unwrap();

        let rep = split_packed_assets(&SplitAssetsConfig {
            input_dir: in_dir.clone(),
            output_dir: out_dir.clone(),
            max_part_mb: 1,
            app_id: "io.gizlet.openbryo".into(),
            prefix: Some("openbryo-test".into()),
            mount_root: "Data".into(),
        })
        .unwrap();

        assert!(rep.parts.len() <= GZLA_MAX_ASSETS);
        assert!(rep.parts.len() >= 4, "expected core/voices/music/cells shards, got {}", rep.parts.len());
        let mut mounts = BTreeSet::new();
        for p in &rep.parts {
            assert!(p.size <= 1024 * 1024, "part {} exceeded 1 MiB: {}", p.file_name, p.size);
            assert!(mounts.insert(p.mount.clone()), "duplicate mount {}", p.mount);
            let vr = verify_gzla_archive(&p.path).unwrap();
            assert_eq!(vr.id, "io.gizlet.openbryo");
            assert_eq!(vr.name, p.name);
            assert_eq!(vr.mount, p.mount);
            assert_eq!(vr.sha256, p.sha256);
            assert_eq!(vr.size, p.size);
            extract_gzla_into_app_root(&p.path, &app_root).unwrap();
        }
        assert!(rep.manifest_path.is_file());
        let manifest_text = fs::read_to_string(&rep.manifest_path).unwrap();
        assert!(manifest_text.contains("\"schema\": 4"));
        assert!(app_root.join("Data/core/.openbryo/pack.json").is_file());
        assert!(app_root.join("Data/music/Music/Base/t1.mp3").is_file());
        assert!(app_root.join("Data/voices/Sound/fx/s1.wav").is_file());

        let _ = fs::remove_dir_all(&tmp);
    }
}
