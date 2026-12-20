//! BSA v104 archive reader and layered Gamebryo Virtual File System (VFS).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use flate2::read::ZlibDecoder;

use crate::{normalize_vfs_path, FormatError, Result};

const BSA_MAGIC: &[u8; 4] = b"BSA\0";
const FLAG_INCLUDE_DIR_NAMES: u32 = 0x0001;
const FLAG_INCLUDE_FILE_NAMES: u32 = 0x0002;
const FLAG_DEFAULT_COMPRESSED: u32 = 0x0004;
const FLAG_EMBEDDED_FILENAMES: u32 = 0x0100;
const FILE_COMPRESS_TOGGLE: u32 = 1 << 30;
const FILE_SIZE_MASK: u32 = 0x3FFF_FFFF;

#[derive(Clone, Copy, Debug)]
struct BsaEntry {
    raw_size: u32,
    data_offset: u32,
}

/// An indexed BSA v104 archive backed by a read-only file handle.
pub struct BsaArchive {
    path: PathBuf,
    file: File,
    default_compressed: bool,
    embedded_filenames: bool,
    entries: HashMap<String, BsaEntry>,
}

impl BsaArchive {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path)?;

        let mut header = [0u8; 36];
        file.read_exact(&mut header)?;
        if &header[0..4] != BSA_MAGIC {
            return Err(FormatError::InvalidData(format!(
                "{}: bad BSA magic",
                path.display()
            )));
        }
        let version = u32_le(&header[4..8]);
        if version != 103 && version != 104 && version != 105 {
            return Err(FormatError::Unsupported(format!(
                "{}: unsupported BSA version {version}",
                path.display()
            )));
        }
        let folders_offset = u32_le(&header[8..12]) as usize;
        let archive_flags = u32_le(&header[12..16]);
        let folder_count = u32_le(&header[16..20]) as usize;
        let file_count = u32_le(&header[20..24]) as usize;
        let total_folder_name_len = u32_le(&header[24..28]) as usize;
        let total_file_name_len = u32_le(&header[28..32]) as usize;
        let _file_flags = u32_le(&header[32..36]);

        let include_dir_names = (archive_flags & FLAG_INCLUDE_DIR_NAMES) != 0;
        let include_file_names = (archive_flags & FLAG_INCLUDE_FILE_NAMES) != 0;
        let default_compressed = (archive_flags & FLAG_DEFAULT_COMPRESSED) != 0;
        let embedded_filenames = (archive_flags & FLAG_EMBEDDED_FILENAMES) != 0;

        // Read directory metadata block in one contiguous read for speed.
        // Layout: [folder records: folder_count*16] + [file record blocks] + [file names blob]
        let folder_records_len = folder_count * 16;
        let file_blocks_len = folder_count * usize::from(include_dir_names)
            + if include_dir_names {
                total_folder_name_len
            } else {
                0
            }
            + file_count * 16;
        let meta_end = folders_offset + folder_records_len + file_blocks_len + total_file_name_len;

        let mut meta = vec![0u8; meta_end];
        read_exact_at(&file, 0, &mut meta)?;

        // Parse folder records.
        let mut folders = Vec::with_capacity(folder_count);
        for i in 0..folder_count {
            let off = folders_offset + i * 16;
            if off + 16 > meta.len() {
                return Err(FormatError::InvalidData("BSA folder table truncated".into()));
            }
            let _hash = u64_le(&meta[off..off + 8]);
            let count = u32_le(&meta[off + 8..off + 12]) as usize;
            let offset = u32_le(&meta[off + 12..off + 16]) as usize;
            folders.push((count, offset));
        }

        // Parse file record blocks and track end of last block to locate file names blob.
        let mut raw_files: Vec<(String, BsaEntry)> = Vec::with_capacity(file_count);
        let mut max_block_end = folders_offset + folder_records_len;
        for (count, folder_offset) in folders {
            let mut pos = folder_offset.checked_sub(total_file_name_len).ok_or_else(|| {
                FormatError::InvalidData("BSA folder offset underflow".into())
            })?;
            let folder_name = if include_dir_names {
                if pos >= meta.len() {
                    return Err(FormatError::InvalidData("BSA folder name OOB".into()));
                }
                let name_len = meta[pos] as usize;
                pos += 1;
                if pos + name_len > meta.len() {
                    return Err(FormatError::InvalidData("BSA folder name truncated".into()));
                }
                let raw = &meta[pos..pos + name_len];
                pos += name_len;
                let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
                String::from_utf8_lossy(trimmed).into_owned()
            } else {
                String::new()
            };

            for _ in 0..count {
                if pos + 16 > meta.len() {
                    return Err(FormatError::InvalidData("BSA file record truncated".into()));
                }
                let _hash = u64_le(&meta[pos..pos + 8]);
                let raw_size = u32_le(&meta[pos + 8..pos + 12]);
                let data_offset = u32_le(&meta[pos + 12..pos + 16]);
                pos += 16;
                raw_files.push((
                    folder_name.clone(),
                    BsaEntry {
                        raw_size,
                        data_offset,
                    },
                ));
            }
            if pos > max_block_end {
                max_block_end = pos;
            }
        }

        // Parse NUL-separated file names blob in exact file order.
        let mut entries = HashMap::with_capacity(raw_files.len());
        if include_file_names {
            let names_blob_end = (max_block_end + total_file_name_len).min(meta.len());
            let names_blob = &meta[max_block_end..names_blob_end];
            let mut cursor = 0usize;
            for (folder_name, entry) in raw_files {
                let rel_end = names_blob[cursor..]
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(names_blob.len() - cursor);
                let fname = String::from_utf8_lossy(&names_blob[cursor..cursor + rel_end]);
                cursor = (cursor + rel_end + 1).min(names_blob.len());

                let full = if folder_name.is_empty() {
                    normalize_vfs_path(&fname)
                } else {
                    normalize_vfs_path(&format!("{folder_name}\\{fname}"))
                };
                entries.insert(full, entry);
            }
        }

        Ok(Self {
            path,
            file,
            default_compressed,
            embedded_filenames,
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

    pub fn contains(&self, norm_path: &str) -> bool {
        self.entries.contains_key(norm_path)
    }

    fn payload_location(&self, norm_path: &str) -> Result<(u64, usize, bool)> {
        let entry = self
            .entries
            .get(norm_path)
            .ok_or_else(|| FormatError::NotFound(norm_path.to_string()))?;

        let toggled = (entry.raw_size & FILE_COMPRESS_TOGGLE) != 0;
        let is_compressed = self.default_compressed ^ toggled;
        let mut stored_size = (entry.raw_size & FILE_SIZE_MASK) as usize;
        let mut offset = entry.data_offset as u64;

        if self.embedded_filenames {
            let mut len_buf = [0u8; 1];
            read_exact_at(&self.file, offset, &mut len_buf)?;
            let skip = 1usize + len_buf[0] as usize;
            offset += skip as u64;
            stored_size = stored_size.saturating_sub(skip);
        }

        Ok((offset, stored_size, is_compressed))
    }

    pub fn read_normalized(&self, norm_path: &str) -> Result<Vec<u8>> {
        let (offset, stored_size, is_compressed) = self.payload_location(norm_path)?;
        let mut payload = vec![0u8; stored_size];
        read_exact_at(&self.file, offset, &mut payload)?;

        if !is_compressed {
            return Ok(payload);
        }

        if payload.len() < 4 {
            return Err(FormatError::InvalidData(format!(
                "{}: compressed BSA entry '{norm_path}' shorter than 4 bytes",
                self.path.display()
            )));
        }
        let uncompressed_size = u32_le(&payload[0..4]) as usize;
        let mut decoder = ZlibDecoder::new(&payload[4..]);
        let mut out = Vec::with_capacity(uncompressed_size.min(64 * 1024 * 1024));
        decoder.read_to_end(&mut out)?;
        Ok(out)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }
}

/// Read-only indexed overlay archive mounted behind loose files & BSA archives in [`Vfs`]
/// (e.g. `.openbryo/sfx.obvox` packed SFX archive).
pub trait ExtraVfsArchive: Send + Sync {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn contains(&self, norm_path: &str) -> bool;
    fn read_normalized(&self, norm_path: &str) -> Result<Vec<u8>>;
    fn collect_matching(&self, norm_prefix: &str, ext_lower: &str, out: &mut Vec<String>);
}

/// Layered VFS: loose files in `Data/` > extra split-mount roots > `Update.bsa` > base `*.bsa` > extra archives.
pub struct Vfs {
    data_dir: PathBuf,
    loose_files: HashMap<String, PathBuf>,
    archives: Vec<BsaArchive>,
    extra_archives: Vec<Arc<dyn ExtraVfsArchive>>,
    fx_paths: OnceLock<Vec<String>>,
}

fn radio_mono_companion(norm: &str) -> Option<String> {
    let (dir, filename) = norm.rsplit_once('\\')?;
    if !dir.starts_with("sound\\songs\\") {
        return None;
    }
    let (stem, ext) = [".mp3", ".ogg"].iter().find_map(|ext| {
        filename.strip_suffix(ext).map(|stem| (stem, *ext))
    })?;
    if stem.is_empty() || stem.ends_with("_mono") {
        return None;
    }
    Some(format!("{dir}\\{stem}_mono{ext}"))
}

impl Vfs {
    /// Create an empty virtual filesystem (used for pre-index boot splash when loading only from a `TexturePack`).
    pub fn empty() -> Self {
        Self {
            data_dir: PathBuf::new(),
            loose_files: HashMap::new(),
            archives: Vec::new(),
            extra_archives: Vec::new(),
            fx_paths: OnceLock::new(),
        }
    }

    pub fn open<P: AsRef<Path>>(data_dir: P) -> Result<Self> {
        Self::open_with_extra_roots(data_dir, &[] as &[&Path])
    }

    /// Open `data_dir` plus split-mount shard roots (e.g. `Data/core/`, `Data/voices/`, `Data/music/`).
    /// 1-level subdirectories of `data_dir` matching any entry in `extra_roots` are skipped when
    /// scanning `data_dir` and indexed relative to their own root instead, preventing bogus keys
    /// such as `voices\sound\fx\...`. Top-level `*.bsa` files in each `extra_root` are also mounted.
    pub fn open_with_extra_roots<P: AsRef<Path>, Q: AsRef<Path>>(
        data_dir: P,
        extra_roots: &[Q],
    ) -> Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        if !data_dir.is_dir() {
            return Err(FormatError::NotFound(format!(
                "data directory does not exist: {}",
                data_dir.display()
            )));
        }

        let mut skip_top_dirs: HashSet<String> = HashSet::new();
        let mut unique_extras: Vec<PathBuf> = Vec::new();
        let mut seen_extra_paths: HashSet<PathBuf> = HashSet::new();
        for raw in extra_roots {
            let er = raw.as_ref();
            if er == data_dir.as_path() || !er.is_dir() {
                continue;
            }
            if let Ok(rel) = er.strip_prefix(&data_dir) {
                let mut comps = rel.components();
                if let (Some(first), None) = (comps.next(), comps.next()) {
                    if let Some(name) = first.as_os_str().to_str() {
                        skip_top_dirs.insert(name.to_ascii_lowercase());
                    }
                }
            }
            let owned = er.to_path_buf();
            if seen_extra_paths.insert(owned.clone()) {
                unique_extras.push(owned);
            }
        }

        // Index loose files recursively so case-insensitive lookups work on Linux & macOS.
        // Primary `data_dir` wins over split-mount shard roots on duplicate keys.
        let mut loose_files = HashMap::new();
        index_loose_dir(&data_dir, &data_dir, Some(&skip_top_dirs), &mut loose_files);
        for extra_root in &unique_extras {
            index_loose_dir(extra_root, extra_root, None, &mut loose_files);
        }

        // Discover BSA files in data_dir and each extra_root (Update.bsa first, then sorted).
        let mut update_bsas = Vec::new();
        let mut other_bsas = Vec::new();
        for root in std::iter::once(&data_dir).chain(unique_extras.iter()) {
            let Ok(rd) = fs::read_dir(root) else {
                continue;
            };
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let is_bsa = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("bsa"))
                    .unwrap_or(false);
                if !is_bsa {
                    continue;
                }
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if fname == "update.bsa" {
                    update_bsas.push(path);
                } else {
                    other_bsas.push(path);
                }
            }
        }
        other_bsas.sort();

        // Priority order: Update.bsa first, then other BSAs.
        let mut archives = Vec::new();
        for bsa_path in update_bsas.into_iter().chain(other_bsas.into_iter()) {
            match BsaArchive::open(&bsa_path) {
                Ok(bsa) => archives.push(bsa),
                Err(err) => {
                    eprintln!("warning: skipping BSA {}: {err}", bsa_path.display());
                }
            }
        }

        Ok(Self {
            data_dir,
            loose_files,
            archives,
            extra_archives: Vec::new(),
            fx_paths: OnceLock::new(),
        })
    }

    /// Mount an indexed read-only overlay archive (e.g. `.openbryo/sfx.obvox`) into this VFS.
    pub fn push_extra_archive(&mut self, archive: Arc<dyn ExtraVfsArchive>) {
        self.extra_archives.push(archive);
        self.fx_paths.take();
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn archive_count(&self) -> usize {
        self.archives.len()
    }

    /// Return the on-disk paths of all mounted `.bsa` archives in current priority order (index 0 = highest).
    pub fn archive_paths(&self) -> Vec<&Path> {
        self.archives.iter().map(|a| a.path.as_path()).collect()
    }

    /// Reorder mounted `.bsa` archives to match Bethesda plugin load order:
    /// 1. Loose files in `Data/` (always checked before `archives`)
    /// 2. Plugin-matched BSAs (`<stem>.bsa`, `<stem> - *.bsa`) for `loaded_plugins[1..]` in **reverse** load order
    /// 3. `Update.bsa`
    /// 4. Base `Fallout - *.bsa` (and slot-0 stem BSAs), with `Textures2` before `Textures`
    /// 5. Any remaining unmatched `.bsa` files sorted deterministically.
    pub fn prioritize_bsas_for_plugins(&mut self, loaded_plugins: &[String]) {
        if self.archives.len() <= 1 {
            return;
        }
        let stems: Vec<String> = loaded_plugins
            .iter()
            .map(|p| {
                let fname = Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(p);
                Path::new(fname)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(fname)
                    .to_ascii_lowercase()
            })
            .collect();

        let matches_stem = |bsa_stem: &str, plugin_stem: &str| -> bool {
            if plugin_stem.is_empty() {
                return false;
            }
            if bsa_stem == plugin_stem {
                return true;
            }
            if let Some(rest) = bsa_stem.strip_prefix(plugin_stem) {
                return rest.starts_with(" - ") || rest.starts_with('-') || rest.starts_with('_');
            }
            false
        };

        let key_for = |archive: &BsaArchive| -> (u8, usize, u8, String) {
            let fname = archive
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let bsa_stem = fname.strip_suffix(".bsa").unwrap_or(&fname);

            // Tier 0: overlay plugins (`loaded_plugins[1..]`), reverse load order (highest slot first).
            for slot in (1..stems.len()).rev() {
                if matches_stem(bsa_stem, &stems[slot]) {
                    let sub_rank = if bsa_stem.contains("textures2") {
                        0
                    } else if bsa_stem.contains("textures") {
                        1
                    } else if bsa_stem.contains("main") {
                        2
                    } else {
                        3
                    };
                    return (0, usize::MAX - slot, sub_rank, fname);
                }
            }

            // Tier 1: Update.bsa
            if fname == "update.bsa" {
                return (1, 0, 0, fname);
            }

            // Tier 2: Base Fallout / slot-0 BSAs (Textures2 before Textures).
            let is_base = fname.starts_with("fallout - ")
                || fname.starts_with("fallout-")
                || stems
                    .first()
                    .map(|s0| matches_stem(bsa_stem, s0))
                    .unwrap_or(false);
            if is_base {
                let sub_rank = if bsa_stem.contains("textures2") {
                    0
                } else if bsa_stem.contains("textures") {
                    1
                } else {
                    2
                };
                return (2, 0, sub_rank, fname);
            }

            // Tier 3: Other BSAs
            (3, 0, 0, fname)
        };

        self.archives.sort_by_cached_key(key_for);
    }

    pub fn total_archived_files(&self) -> usize {
        self.archives.iter().map(BsaArchive::len).sum::<usize>()
            + self.extra_archives.iter().map(|a| a.len()).sum::<usize>()
    }

    pub fn exists(&self, rel_path: &str) -> bool {
        let norm = normalize_vfs_path(rel_path);
        if self.loose_files.contains_key(&norm) {
            return true;
        }
        if self.archives.iter().any(|a| a.contains(&norm)) {
            return true;
        }
        self.extra_archives.iter().any(|a| a.contains(&norm))
    }

    /// Advertised payload size without loading/decompressing a clip. Used only for
    /// planning and budget checks. Extra archives may not expose this information.
    pub fn payload_size(&self, rel_path: &str) -> Option<u64> {
        let norm = normalize_vfs_path(rel_path);
        if let Some(path) = self.loose_files.get(&norm) {
            return fs::metadata(path).ok().map(|m| m.len());
        }
        let archive = self.archives.iter().find(|a| a.contains(&norm))?;
        let (offset, size, compressed) = archive.payload_location(&norm).ok()?;
        if !compressed {
            return Some(size as u64);
        }
        if size < 4 {
            return None;
        }
        let mut header = [0; 4];
        read_exact_at(&archive.file, offset, &mut header).ok()?;
        Some(u32::from_le_bytes(header) as u64)
    }

    pub fn read(&self, rel_path: &str) -> Result<Vec<u8>> {
        let norm = normalize_vfs_path(rel_path);
        if let Some(loose) = self.loose_files.get(&norm) {
            return Ok(fs::read(loose)?);
        }
        for archive in &self.archives {
            if archive.contains(&norm) {
                return archive.read_normalized(&norm);
            }
        }
        for archive in &self.extra_archives {
            if archive.contains(&norm) {
                return archive.read_normalized(&norm);
            }
        }
        Err(FormatError::NotFound(format!(
            "VFS file not found: {rel_path} (normalized: {norm})"
        )))
    }

    /// Resolve a master/plugin file directly inside `Data/` (case-insensitive).
    pub fn find_plugin(&self, name: &str) -> Option<PathBuf> {
        let norm = normalize_vfs_path(name);
        self.loose_files.get(&norm).cloned()
    }

    /// Find the first VFS path matching a normalized directory prefix and file extension (e.g. `".wav"`).
    /// Searches loose files first, then archives in priority order, sorted deterministically.
    pub fn find_first_with_prefix(&self, prefix: &str, ext: &str) -> Option<String> {
        let norm_prefix = normalize_vfs_path(prefix);
        let ext_lower = ext.to_ascii_lowercase();

        let mut loose_matches: Vec<&str> = self
            .loose_files
            .keys()
            .map(String::as_str)
            .filter(|k| k.starts_with(&norm_prefix) && k.ends_with(&ext_lower))
            .collect();
        if !loose_matches.is_empty() {
            loose_matches.sort_unstable();
            return Some(loose_matches[0].to_string());
        }

        for archive in &self.archives {
            let mut matches: Vec<&str> = archive
                .keys()
                .filter(|k| k.starts_with(&norm_prefix) && k.ends_with(&ext_lower))
                .collect();
            if !matches.is_empty() {
                matches.sort_unstable();
                return Some(matches[0].to_string());
            }
        }
        for archive in &self.extra_archives {
            let mut matches = Vec::new();
            archive.collect_matching(&norm_prefix, &ext_lower, &mut matches);
            if !matches.is_empty() {
                matches.sort_unstable();
                return Some(matches.swap_remove(0));
            }
        }
        None
    }

    /// Collect all VFS paths matching a normalized prefix and file extension (deduplicated & sorted).
    pub fn list_with_prefix(&self, prefix: &str, ext: &str) -> Vec<String> {
        let norm_prefix = normalize_vfs_path(prefix);
        let ext_lower = ext.to_ascii_lowercase();
        let mut seen = HashSet::new();
        for k in self.loose_files.keys() {
            if k.starts_with(&norm_prefix) && k.ends_with(&ext_lower) {
                seen.insert(k.clone());
            }
        }
        for archive in &self.archives {
            for k in archive.keys() {
                if k.starts_with(&norm_prefix) && k.ends_with(&ext_lower) {
                    seen.insert(k.to_string());
                }
            }
        }
        let mut extra_buf = Vec::new();
        for archive in &self.extra_archives {
            extra_buf.clear();
            archive.collect_matching(&norm_prefix, &ext_lower, &mut extra_buf);
            for k in extra_buf.drain(..) {
                seen.insert(k);
            }
        }
        let mut out: Vec<String> = seen.into_iter().collect();
        out.sort_unstable();
        out
    }

    /// Collect all VFS paths matching a normalized prefix and file extension (deduplicated & sorted).
    pub fn find_all_with_prefix(&self, prefix: &str, ext: &str) -> Vec<String> {
        self.list_with_prefix(prefix, ext)
    }

    /// SOUN records often name a WAV while the shipped asset is an Ogg with the
    /// same stem. Explicit filenames must never match a similarly named variant.
    /// Directory/prefix records use a sorted index shared by packing and playback.
    pub fn sound_variants(&self, spec: &str, limit: usize) -> Vec<String> {
        let norm = normalize_vfs_path(spec);
        if norm.is_empty() || limit == 0 {
            return Vec::new();
        }
        const EXTENSIONS: [&str; 3] = [".wav", ".ogg", ".mp3"];
        if let Some(stem) = EXTENSIONS.iter().find_map(|ext| norm.strip_suffix(ext)) {
            if self.exists(&norm) {
                return vec![norm];
            }
            if let Some(path) = EXTENSIONS
                .iter()
                .map(|ext| format!("{stem}{ext}"))
                .find(|path| self.exists(path))
            {
                return vec![path];
            }
            if let Some(path) = radio_mono_companion(&norm).filter(|path| self.exists(path)) {
                return vec![path];
            }
            return Vec::new();
        }
        let other;
        let paths = if norm.starts_with("sound\\fx\\") {
            self.fx_paths
                .get_or_init(|| self.list_with_prefix("sound\\fx\\", ""))
        } else {
            other = self.list_with_prefix(&norm, "");
            &other
        };
        let start = paths.partition_point(|s| s < &norm);
        let mut matches = Vec::new();
        for path in paths[start..].iter().take_while(|p| p.starts_with(&norm)) {
            if EXTENSIONS.iter().any(|ext| path.ends_with(ext)) {
                matches.push(path.clone());
                if matches.len() == limit {
                    break;
                }
            }
        }
        matches
    }

    /// Resolve a Fallout: New Vegas voice `.ogg` (or `.mp3`/`.wav` fallback) entry across all loaded
    /// plugins for `(voice_type_edid, info_form_id, resp_num)`.
    ///
    /// When `info_form_id` belongs to an overlay plugin slot `s = (info_form_id >> 24) > 0`,
    /// Bethesda stores DLC voices under `sound\voice\<plugins[s]>\<vt>\..._<local24:08x>_<resp>.<ext>`
    /// using the 24-bit local FormID (`info_form_id & 0x00FF_FFFF`), while retaining full-hex lookup
    /// as a fallback for loose overrides.
    pub fn find_voice_ogg_in_plugins(
        &self,
        plugins: &[String],
        voice_type_edid: &str,
        info_form_id: u32,
        resp_num: u8,
        exact_candidate: Option<&str>,
    ) -> Option<String> {
        self.find_voice_file(
            plugins,
            voice_type_edid,
            info_form_id,
            resp_num,
            exact_candidate,
            &["ogg", "mp3", "wav"],
        )
    }

    fn find_voice_file(
        &self,
        plugins: &[String],
        vt: &str,
        info_id: u32,
        response: u8,
        hint: Option<&str>,
        extensions: &[&str],
    ) -> Option<String> {
        let vt = vt.to_ascii_lowercase();
        let slot = (info_id >> 24) as usize;
        let local = info_id & 0x00ff_ffff;
        let hint = hint.map(normalize_vfs_path);
        let mut folders = Vec::new();
        // A local FormID only identifies a DLC line inside its owning plugin. Other
        // plugins can override it with an explicitly qualified full ID.
        for plugin in plugins
            .get(slot)
            .into_iter()
            .chain(plugins.iter().rev())
            .map(String::as_str)
            .chain(["falloutnv.esm"])
        {
            let name = Path::new(plugin)
                .file_name()?
                .to_str()?
                .to_ascii_lowercase();
            if !folders.contains(&name) {
                folders.push(name);
            }
        }
        for (i, plugin) in folders.iter().enumerate() {
            let prefix = format!("sound\\voice\\{plugin}\\{vt}\\");
            let owner = slot != 0 && i == 0 && plugins.get(slot).is_some();
            for id in owner.then_some(local).into_iter().chain([info_id]) {
                for ext in extensions {
                    let suffix = format!("_{id:08x}_{response}.{ext}");
                    if let Some(p) = &hint {
                        if p.starts_with(&prefix) && p.ends_with(&suffix) && self.exists(p) {
                            return Some(p.clone());
                        }
                    }
                    if let Some(path) = self.find_first_with_prefix(&prefix, &suffix) {
                        return Some(path);
                    }
                }
            }
        }
        None
    }

    /// Resolve a Fallout: New Vegas voice `.ogg` entry for `(voice_type_edid, info_form_id, resp_num)`.
    /// Tries the exact predicted path in O(1) first, then falls back to suffix match inside
    /// `sound\voice\falloutnv.esm\<vt_lower>\..._<info_hex8>_<resp>.ogg`.
    pub fn find_voice_ogg(
        &self,
        voice_type_edid: &str,
        info_form_id: u32,
        resp_num: u8,
        exact_candidate: Option<&str>,
    ) -> Option<String> {
        self.find_voice_ogg_in_plugins(&[], voice_type_edid, info_form_id, resp_num, exact_candidate)
    }

    /// Derive the paired `.lip` VFS path for a voice `.ogg` / `.wav` path, returning it if it exists.
    pub fn find_paired_lip(&self, voice_vfs_path: &str) -> Option<String> {
        let norm = normalize_vfs_path(voice_vfs_path);
        let stem = norm
            .strip_suffix(".ogg")
            .or_else(|| norm.strip_suffix(".wav"))
            .or_else(|| norm.strip_suffix(".mp3"))?;
        let lip = format!("{stem}.lip");
        if self.exists(&lip) {
            Some(lip)
        } else {
            None
        }
    }

    /// Resolve a paired `.lip` entry across all loaded plugins for `(voice_type_edid, info_form_id, resp_num)`.
    /// Mirrors [`Self::find_voice_ogg_in_plugins`] by searching the owning plugin's folder using the
    /// 24-bit local FormID (`info_form_id & 0x00FF_FFFF`) with full-hex fallback.
    pub fn find_voice_lip_in_plugins(
        &self,
        plugins: &[String],
        voice_type_edid: &str,
        info_form_id: u32,
        resp_num: u8,
        exact_voice_candidate: Option<&str>,
    ) -> Option<String> {
        let hint = exact_voice_candidate.and_then(|p| self.find_paired_lip(p));
        self.find_voice_file(
            plugins,
            voice_type_edid,
            info_form_id,
            resp_num,
            hint.as_deref(),
            &["lip"],
        )
    }

    /// Resolve a paired Fallout: New Vegas `.lip` entry for `(voice_type_edid, info_form_id, resp_num)`.
    pub fn find_voice_lip(
        &self,
        voice_type_edid: &str,
        info_form_id: u32,
        resp_num: u8,
        exact_voice_candidate: Option<&str>,
    ) -> Option<String> {
        self.find_voice_lip_in_plugins(
            &[],
            voice_type_edid,
            info_form_id,
            resp_num,
            exact_voice_candidate,
        )
    }

    /// Collect up to `limit` normalized VFS paths starting with `prefix` (case-insensitive)
    /// and ending with `suffix` (case-insensitive).
    pub fn collect_matching_paths(&self, prefix: &str, suffix: &str, limit: usize) -> Vec<String> {
        let pref = normalize_vfs_path(prefix);
        let suf = suffix.to_ascii_lowercase();
        let mut out = Vec::new();
        for k in self.loose_files.keys() {
            if k.starts_with(&pref) && k.ends_with(&suf) {
                out.push(k.clone());
                if out.len() >= limit {
                    return out;
                }
            }
        }
        for archive in &self.archives {
            for k in archive.keys() {
                if k.starts_with(&pref) && k.ends_with(&suf) {
                    out.push(k.to_string());
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
        for archive in &self.extra_archives {
            let mut extra_buf = Vec::new();
            archive.collect_matching(&pref, &suf, &mut extra_buf);
            for k in extra_buf {
                out.push(k);
                if out.len() >= limit {
                    return out;
                }
            }
        }
        out
    }

    /// Build a fast O(1) lookup table `(plugin_lower, voicetype_lower, local_info_id, resp_num) -> vfs_path`
    /// in a single scan over the given lowercase voice type folders (used by `openbryo pack`), keeping
    /// base-game and DLC voices distinct even when their 24-bit local FormIDs match.
    pub fn build_voice_lookup_map(
        &self,
        voice_types_lower: &std::collections::HashSet<String>,
    ) -> HashMap<(String, String, u32, u8), String> {
        let mut map: HashMap<_, (usize, &str)> = HashMap::new();
        if voice_types_lower.is_empty() {
            return HashMap::new();
        }
        let rank = |p: &str| {
            if p.ends_with(".ogg") {
                0
            } else if p.ends_with(".mp3") {
                1
            } else {
                2
            }
        };
        let loose = self.loose_files.keys().map(|k| (0, k.as_str()));
        let archived = self
            .archives
            .iter()
            .enumerate()
            .flat_map(|(i, archive)| archive.keys().map(move |k| (i + 1, k)));
        for (layer, k) in loose.chain(archived) {
            let Some(after_voice) = k.strip_prefix("sound\\voice\\") else {
                continue;
            };
            let Some((plugin, rest)) = after_voice.split_once('\\') else {
                continue;
            };
            let Some((vt, fname)) = rest.split_once('\\') else {
                continue;
            };
            if !voice_types_lower.contains(vt) {
                continue;
            }
            let Some(stem) = fname
                .strip_suffix(".ogg")
                .or_else(|| fname.strip_suffix(".mp3"))
                .or_else(|| fname.strip_suffix(".wav"))
            else {
                continue;
            };
            let Some((head, resp_str)) = stem.rsplit_once('_') else {
                continue;
            };
            let Ok(resp_num) = resp_str.parse::<u8>() else {
                continue;
            };
            let Some((_, hex8)) = head.rsplit_once('_') else {
                continue;
            };
            if hex8.len() != 8 {
                continue;
            }
            let Ok(raw_info_id) = u32::from_str_radix(hex8, 16) else {
                continue;
            };
            let local_id = raw_info_id & 0x00FF_FFFF;
            let key = (plugin.to_string(), vt.to_string(), local_id, resp_num);
            let best = map.entry(key).or_insert((layer, k));
            if (layer, rank(k), k) < (best.0, rank(best.1), best.1) {
                *best = (layer, k);
            }
        }
        map.into_iter()
            .map(|(key, (_, path))| (key, path.to_string()))
            .collect()
    }
}

fn index_loose_dir(
    root: &Path,
    dir: &Path,
    skip_top_dirs: Option<&HashSet<String>>,
    out: &mut HashMap<String, PathBuf>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let is_root = root == dir;
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name == ".openbryo" || name == ".gizlet" {
                    continue;
                }
                if is_root {
                    if let Some(skip) = skip_top_dirs {
                        if skip.contains(&name.to_ascii_lowercase()) {
                            continue;
                        }
                    }
                }
            }
            index_loose_dir(root, &path, None, out);
        } else if path.is_file() {
            if is_root {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if name.eq_ignore_ascii_case("asset.json")
                        || name.eq_ignore_ascii_case("CHECKSUMS")
                        || name == ".DS_Store"
                    {
                        continue;
                    }
                }
            }
            if let Ok(rel) = path.strip_prefix(root) {
                if let Some(s) = rel.to_str() {
                    out.entry(normalize_vfs_path(s)).or_insert(path);
                }
            }
        }
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    while !buf.is_empty() {
        let n = file.read_at(buf, offset)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF in BSA read_at",
            ));
        }
        offset += n as u64;
        buf = &mut buf[n..];
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom};
    let mut cloned = file.try_clone()?;
    cloned.seek(SeekFrom::Start(offset))?;
    cloned.read_exact(buf)
}

#[inline]
fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    /// Build a synthetic BSA v104 archive in memory for round-trip testing.
    fn build_synthetic_bsa(
        default_compressed: bool,
        embedded_filenames: bool,
        files: &[(&str, &str, &[u8], bool)], // (folder, filename, data, toggle_compress)
    ) -> Vec<u8> {
        let mut folders: Vec<(&str, Vec<(&str, &[u8], bool)>)> = Vec::new();
        for &(folder, fname, data, toggle) in files {
            if let Some((_, list)) = folders.iter_mut().find(|(f, _)| *f == folder) {
                list.push((fname, data, toggle));
            } else {
                folders.push((folder, vec![(fname, data, toggle)]));
            }
        }

        let mut total_folder_name_len = 0u32;
        let mut total_file_name_len = 0u32;
        let mut file_count = 0u32;
        for (folder, list) in &folders {
            total_folder_name_len += folder.len() as u32 + 1; // NUL-terminated
            for (fname, _, _) in list {
                total_file_name_len += fname.len() as u32 + 1;
                file_count += 1;
            }
        }

        let mut aflags = FLAG_INCLUDE_DIR_NAMES | FLAG_INCLUDE_FILE_NAMES;
        if default_compressed {
            aflags |= FLAG_DEFAULT_COMPRESSED;
        }
        if embedded_filenames {
            aflags |= FLAG_EMBEDDED_FILENAMES;
        }

        let header_size = 36usize;
        let folder_records_size = folders.len() * 16;
        let mut file_block_offsets = Vec::new();
        let mut cur = header_size + folder_records_size;
        for (folder, list) in &folders {
            file_block_offsets.push(cur);
            cur += 1 + (folder.len() + 1) + list.len() * 16;
        }
        let file_names_offset = cur;
        let data_start = file_names_offset + total_file_name_len as usize;

        let mut data_blob = Vec::new();
        let mut record_entries: Vec<Vec<(u32, u32)>> = Vec::new();
        for (folder, list) in &folders {
            let mut entries = Vec::new();
            for &(fname, raw, toggle) in list {
                let data_offset = (data_start + data_blob.len()) as u32;
                let mut entry_bytes = Vec::new();
                if embedded_filenames {
                    let full = format!("{folder}\\{fname}");
                    entry_bytes.push(full.len() as u8);
                    entry_bytes.extend_from_slice(full.as_bytes());
                }
                let compressed = default_compressed ^ toggle;
                if compressed {
                    entry_bytes.extend_from_slice(&(raw.len() as u32).to_le_bytes());
                    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
                    enc.write_all(raw).unwrap();
                    entry_bytes.extend_from_slice(&enc.finish().unwrap());
                } else {
                    entry_bytes.extend_from_slice(raw);
                }
                let mut raw_size = entry_bytes.len() as u32;
                if toggle {
                    raw_size |= FILE_COMPRESS_TOGGLE;
                }
                data_blob.extend_from_slice(&entry_bytes);
                entries.push((raw_size, data_offset));
            }
            record_entries.push(entries);
        }

        let mut out = Vec::new();
        out.extend_from_slice(BSA_MAGIC);
        out.extend_from_slice(&104u32.to_le_bytes());
        out.extend_from_slice(&36u32.to_le_bytes());
        out.extend_from_slice(&aflags.to_le_bytes());
        out.extend_from_slice(&(folders.len() as u32).to_le_bytes());
        out.extend_from_slice(&file_count.to_le_bytes());
        out.extend_from_slice(&total_folder_name_len.to_le_bytes());
        out.extend_from_slice(&total_file_name_len.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());

        for (i, (_, list)) in folders.iter().enumerate() {
            out.extend_from_slice(&(i as u64).to_le_bytes()); // hash
            out.extend_from_slice(&(list.len() as u32).to_le_bytes());
            out.extend_from_slice(
                &((file_block_offsets[i] + total_file_name_len as usize) as u32).to_le_bytes(),
            );
        }

        for (i, (folder, _)) in folders.iter().enumerate() {
            out.push((folder.len() + 1) as u8);
            out.extend_from_slice(folder.as_bytes());
            out.push(0);
            for &(raw_size, data_offset) in &record_entries[i] {
                out.extend_from_slice(&0u64.to_le_bytes()); // hash
                out.extend_from_slice(&raw_size.to_le_bytes());
                out.extend_from_slice(&data_offset.to_le_bytes());
            }
        }

        for (_, list) in &folders {
            for &(fname, _, _) in list {
                out.extend_from_slice(fname.as_bytes());
                out.push(0);
            }
        }
        assert_eq!(out.len(), data_start);
        out.extend_from_slice(&data_blob);
        out
    }

    #[test]
    fn voice_lookup_keeps_plugin_local_ids_separate_and_prefers_ogg() {
        let mut vfs = Vfs::empty();
        let base = "sound\\voice\\base.esm\\speaker\\q_00000010_4";
        for ext in ["wav", "ogg", "lip"] {
            vfs.loose_files
                .insert(format!("{base}.{ext}"), PathBuf::new());
        }
        let plugins = ["base.esm".to_string(), "dlc.esm".to_string()];
        assert!(vfs
            .find_voice_ogg_in_plugins(&plugins, "Speaker", 0x01000010, 4, None)
            .is_none());
        assert!(vfs
            .find_voice_lip_in_plugins(&plugins, "Speaker", 0x01000010, 4, None)
            .is_none());
        let dlc = "sound\\voice\\dlc.esm\\speaker\\p_00000010_4.ogg";
        vfs.loose_files.insert(dlc.into(), PathBuf::new());
        assert_eq!(
            vfs.find_voice_ogg_in_plugins(&plugins, "Speaker", 0x01000010, 4, None)
                .as_deref(),
            Some(dlc)
        );
        assert_eq!(
            vfs.find_voice_ogg_in_plugins(&plugins, "Speaker", 16, 4, None),
            Some(format!("{base}.ogg"))
        );
        let map = vfs.build_voice_lookup_map(&HashSet::from(["speaker".into()]));
        assert_eq!(
            map[&("base.esm".into(), "speaker".into(), 16, 4)],
            format!("{base}.ogg")
        );
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn sound_lookup_resolves_the_exact_stem_and_limits_sorted_prefixes() {
        let mut vfs = Vfs::empty();
        for file in ["b.mp3", "a.ogg", "another.wav", "c.wav", "c.ogg", "bad.txt"] {
            vfs.loose_files
                .insert(format!("sound\\fx\\{file}"), PathBuf::new());
        }
        assert_eq!(
            vfs.sound_variants("Sound/FX/A.WAV", 1),
            ["sound\\fx\\a.ogg"]
        );
        assert_eq!(
            vfs.sound_variants("sound/fx/c.wav", 3),
            ["sound\\fx\\c.wav"]
        );
        assert_eq!(
            vfs.sound_variants("sound/fx/", 2),
            ["sound\\fx\\a.ogg", "sound\\fx\\another.wav"]
        );
        assert!(vfs.sound_variants("sound/fx/an.wav", 1).is_empty());
        assert!(vfs.sound_variants("", 1).is_empty());
    }

    #[test]
    fn sound_lookup_uses_only_a_named_radio_mono_companion() {
        let mut vfs = Vfs::empty();
        let mono = "sound\\songs\\radionv\\track_mono.mp3";
        vfs.loose_files.insert(mono.into(), PathBuf::new());
        assert_eq!(
            vfs.sound_variants("Sound/Songs/RadioNv/Track.MP3", 1),
            [mono]
        );

        let exact = "sound\\songs\\radionv\\track.mp3";
        vfs.loose_files.insert(exact.into(), PathBuf::new());
        assert_eq!(vfs.sound_variants(exact, 1), [exact]);

        let alt = "sound\\songs\\radionv\\alternate.ogg";
        let alt_mono = "sound\\songs\\radionv\\alternate_mono.mp3";
        vfs.loose_files.insert(alt.into(), PathBuf::new());
        vfs.loose_files.insert(alt_mono.into(), PathBuf::new());
        assert_eq!(
            vfs.sound_variants("sound\\songs\\radionv\\alternate.mp3", 1),
            [alt]
        );

        vfs.loose_files.insert(
            "sound\\songs\\radionv\\already_mono_mono.mp3".into(),
            PathBuf::new(),
        );
        assert!(vfs
            .sound_variants("sound\\songs\\radionv\\already_mono.mp3", 1)
            .is_empty());
        vfs.loose_files.insert(
            "sound\\songs\\radionv\\sibling_mono.mp3".into(),
            PathBuf::new(),
        );
        assert!(vfs
            .sound_variants("sound\\songs\\radionv\\missing.mp3", 1)
            .is_empty());
        vfs.loose_files.insert(
            "sound\\fx\\missing_mono.mp3".into(),
            PathBuf::new(),
        );
        assert!(vfs
            .sound_variants("sound\\fx\\missing.mp3", 1)
            .is_empty());
        vfs.loose_files.insert(
            "sound\\songs\\radionv\\wav_mono.wav".into(),
            PathBuf::new(),
        );
        assert!(vfs
            .sound_variants("sound\\songs\\radionv\\wav.wav", 1)
            .is_empty());
    }

    #[test]
    fn bsa_roundtrip_compressed_and_embedded_filenames() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_bsa_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("textures")).unwrap();

        let base_bsa = build_synthetic_bsa(
            true,
            true,
            &[
                ("textures\\test", "rock.dds", b"BASE_ROCK_PAYLOAD_123456", false),
                ("meshes\\test", "box.nif", b"RAW_UNCOMPRESSED_NIF", true),
            ],
        );
        fs::write(dir.join("Base.bsa"), base_bsa).unwrap();

        let update_bsa = build_synthetic_bsa(
            false,
            false,
            &[("textures\\test", "rock.dds", b"UPDATE_ROCK_PAYLOAD", false)],
        );
        fs::write(dir.join("Update.bsa"), update_bsa).unwrap();

        // Loose file overrides Update.bsa for loose_override.dds
        fs::write(dir.join("textures").join("loose.dds"), b"LOOSE_FILE").unwrap();

        let vfs = Vfs::open(&dir).unwrap();
        assert_eq!(vfs.archive_count(), 2);
        for path in [
            "textures/test/rock.dds",
            "meshes/test/box.nif",
            "textures/loose.dds",
        ] {
            assert_eq!(
                vfs.payload_size(path),
                Some(vfs.read(path).unwrap().len() as u64)
            );
        }
        // Update.bsa beats Base.bsa
        assert_eq!(
            vfs.read("TEXTURES/Test/Rock.DDS").unwrap(),
            b"UPDATE_ROCK_PAYLOAD"
        );
        // Per-file compression toggle inside default-compressed + embedded-filename BSA
        assert_eq!(
            vfs.read("meshes\\test\\box.nif").unwrap(),
            b"RAW_UNCOMPRESSED_NIF"
        );
        // Loose file works
        assert_eq!(vfs.read("textures\\loose.dds").unwrap(), b"LOOSE_FILE");

        let _ = fs::remove_dir_all(&dir);
    }
}
