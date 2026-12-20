//! Compact binary pack (`anims.obanim`) for pre-decoded `.kf` skeletal animation clips.
//!
//! Eliminates runtime `.kf` BSA lookups and B-spline baking in standalone packed builds so
//! actors animate smoothly with zero `.bsa` files on handheld storage.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use openbryo_formats::kf::{BoneTrack, KfClip};
use openbryo_formats::math::Quat;
use openbryo_formats::{normalize_vfs_path, FormatError, Result};
use openbryo_world::actors::{AnimLibrary, ClipSource};

use crate::binio::{BinReader, BinWriter};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBANIM_MAGIC: &[u8; 8] = b"OBANM01\0";

/// Use the same file handle for indexing and for later reads, even if the path
/// is replaced. Hold the lock for the read only, never during decoding.
#[derive(Debug)]
struct ClipRange {
    file: Arc<Mutex<File>>,
    start: u64,
    len: usize,
    version: u32,
    decoded: OnceLock<Option<KfClip>>,
}

impl ClipSource for ClipRange {
    fn clip(&self) -> Option<&KfClip> {
        self.decoded
            .get_or_init(|| {
                let mut data = vec![0; self.len];
                {
                    let mut file = self.file.lock().ok()?;
                    file.seek(SeekFrom::Start(self.start)).ok()?;
                    file.read_exact(&mut data).ok()?;
                }
                let mut reader = BinReader::new(&data);
                let clip = read_kf_clip(&mut reader, self.version).ok()?;
                (reader.remaining() == 0).then_some(clip)
            })
            .as_ref()
    }
}

#[derive(Clone, Debug)]
enum Entry {
    Ready(Arc<KfClip>),
    Indexed(Arc<ClipRange>),
}

impl Entry {
    fn get(&self) -> Option<&KfClip> {
        match self {
            Self::Ready(c) => Some(c.as_ref()),
            Self::Indexed(c) => c.clip(),
        }
    }
}

/// The pack and all actor libraries share the same decoded clip allocation.
#[derive(Clone, Debug, Default)]
pub struct AnimPack {
    clips: HashMap<String, Entry>,
}

impl AnimPack {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        parse_directory(&data, Some(Arc::new(Mutex::new(file))))
    }

    pub fn from_entries(entries: Vec<(String, KfClip)>) -> Self {
        let mut clips = HashMap::with_capacity(entries.len());
        for (p, c) in entries {
            clips.insert(normalize_vfs_path(&p), Entry::Ready(Arc::new(c)));
        }
        Self { clips }
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn get(&self, vfs_path: &str) -> Option<&KfClip> {
        self.clips.get(&normalize_vfs_path(vfs_path))?.get()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &KfClip)> {
        self.clips
            .iter()
            .filter_map(|(k, v)| Some((k.as_str(), v.get()?)))
    }

    /// Seed an `AnimLibrary` with every pre-baked `.kf` clip in this pack.
    pub fn populate_library(&self, lib: &mut AnimLibrary) {
        for (path, clip) in &self.clips {
            match clip {
                Entry::Ready(source) => lib.insert_source(path.clone(), source.clone()),
                Entry::Indexed(source) => lib.insert_source(path.clone(), source.clone()),
            }
        }
    }
}

/// Encode `(vfs_path, KfClip)` entries into deterministic `anims.obanim` bytes.
pub fn encode_anim_pack(entries: &[(String, KfClip)]) -> Vec<u8> {
    let mut sorted: Vec<(&str, &KfClip)> = entries.iter().map(|(p, c)| (p.as_str(), c)).collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));

    let mut w = BinWriter::with_capacity(512 * 1024);
    w.write_bytes(OBANIM_MAGIC);
    w.write_u32(PACK_SCHEMA_VERSION);
    w.write_u32(sorted.len() as u32);

    for (path, clip) in sorted {
        w.write_str(path);
        write_kf_clip(&mut w, clip);
    }
    w.into_bytes()
}

pub fn write_anim_pack<P: AsRef<Path>>(path: P, entries: &[(String, KfClip)]) -> Result<usize> {
    let bytes = encode_anim_pack(entries);
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}

pub fn decode_anim_pack(bytes: &[u8]) -> Result<AnimPack> {
    parse_directory(bytes, None)
}

fn parse_directory(bytes: &[u8], file: Option<Arc<Mutex<File>>>) -> Result<AnimPack> {
    let mut r = BinReader::new(bytes);
    let magic = r.read_array::<8>()?;
    if &magic != OBANIM_MAGIC {
        return Err(FormatError::InvalidData("bad .obanim magic".into()));
    }
    let version = r.read_u32()?;
    if !is_supported_pack_schema_version(version) {
        return Err(FormatError::Unsupported(format!(
            "unsupported .obanim schema version {version}"
        )));
    }
    let count = r.read_u32()? as usize;
    let mut clips = HashMap::with_capacity(count.min(4096));
    for _ in 0..count {
        let path = normalize_vfs_path(&r.read_str()?);
        let entry = if let Some(f) = &file {
            let start = r.pos();
            skip_clip(&mut r, version)?;
            Entry::Indexed(Arc::new(ClipRange {
                file: f.clone(),
                start: start as u64,
                len: r.pos() - start,
                version,
                decoded: OnceLock::new(),
            }))
        } else {
            Entry::Ready(Arc::new(read_kf_clip(&mut r, version)?))
        };
        clips.insert(path, entry);
    }
    Ok(AnimPack { clips })
}

// Legacy streams have no per-clip lengths. Walk variable-sized headers once,
// skipping fixed-stride samples without allocating any tracks or key arrays.
fn skip_clip(r: &mut BinReader<'_>, version: u32) -> Result<()> {
    r.read_str()?;
    r.read_slice(12)?;
    r.read_opt_str()?;
    if version >= 23 {
        r.read_f32()?;
        for _ in 0..r.read_u32()? {
            r.read_f32()?;
            r.read_str()?;
        }
    }
    for _ in 0..r.read_u32()? {
        r.read_str()?;
        if version >= 23 {
            r.read_u8()?;
        }
        if r.read_u8()? != 0 {
            r.read_slice(12)?;
        }
        if r.read_u8()? != 0 {
            r.read_slice(16)?;
        }
        r.read_opt_f32()?;
        for stride in [20, 16, 8] {
            let n = r.read_u32()? as usize;
            let bytes = n
                .checked_mul(stride)
                .ok_or_else(|| FormatError::InvalidData("animation key count overflow".into()))?;
            r.read_slice(bytes)?;
        }
    }
    Ok(())
}

pub(crate) fn write_kf_clip(w: &mut BinWriter, clip: &KfClip) {
    w.write_str(&clip.name);
    w.write_f32(clip.duration);
    w.write_u32(clip.cycle_type);
    w.write_f32(clip.frequency);
    w.write_opt_str(clip.accum_root.as_deref());
    // Pack v23+: sequence blend weight and NiTextKeyExtraData events.
    w.write_f32(clip.weight);
    w.write_u32(clip.text_keys.len() as u32);
    for (t, label) in &clip.text_keys {
        w.write_f32(*t);
        w.write_str(label);
    }

    let mut bone_names: Vec<&String> = clip.tracks.keys().collect();
    bone_names.sort_unstable();
    w.write_u32(bone_names.len() as u32);
    for bone in bone_names {
        let tr = &clip.tracks[bone];
        w.write_str(bone);
        w.write_u8(tr.priority);
        match tr.base_translation {
            Some(v) => {
                w.write_u8(1);
                w.write_vec3(v);
            }
            None => w.write_u8(0),
        }
        match tr.base_rotation {
            Some(q) => {
                w.write_u8(1);
                write_quat(w, q);
            }
            None => w.write_u8(0),
        }
        w.write_opt_f32(tr.base_scale);

        w.write_u32(tr.rot_keys.len() as u32);
        for &(t, q) in &tr.rot_keys {
            w.write_f32(t);
            write_quat(w, q);
        }

        w.write_u32(tr.trans_keys.len() as u32);
        for &(t, v) in &tr.trans_keys {
            w.write_f32(t);
            w.write_vec3(v);
        }

        w.write_u32(tr.scale_keys.len() as u32);
        for &(t, s) in &tr.scale_keys {
            w.write_f32(t);
            w.write_f32(s);
        }
    }
}

pub(crate) fn read_kf_clip(r: &mut BinReader<'_>, version: u32) -> Result<KfClip> {
    let name = r.read_str()?;
    let duration = r.read_f32()?;
    let cycle_type = r.read_u32()?;
    let frequency = r.read_f32()?;
    let accum_root = r.read_opt_str()?;
    let (weight, text_keys) = if version >= 23 {
        let wt = r.read_f32()?;
        let tkn = r.read_u32()? as usize;
        let mut tks = Vec::with_capacity(tkn.min(256));
        for _ in 0..tkn {
            tks.push((r.read_f32()?, r.read_str()?));
        }
        (if wt.is_finite() && wt > 0.0 { wt } else { 1.0 }, tks)
    } else {
        (1.0, Vec::new())
    };

    let tn = r.read_u32()? as usize;
    let mut tracks = HashMap::with_capacity(tn.min(1024));
    for _ in 0..tn {
        let bone = r.read_str()?;
        let priority = if version >= 23 { r.read_u8()? } else { 0 };
        let base_translation = if r.read_u8()? != 0 {
            Some(r.read_vec3()?)
        } else {
            None
        };
        let base_rotation = if r.read_u8()? != 0 {
            Some(read_quat(r)?)
        } else {
            None
        };
        let base_scale = r.read_opt_f32()?;

        let rn = r.read_u32()? as usize;
        if rn > r.remaining() / 20 {
            return Err(FormatError::InvalidData("truncated animation keys".into()));
        }
        let mut rot_keys = Vec::with_capacity(rn);
        for _ in 0..rn {
            rot_keys.push((r.read_f32()?, read_quat(r)?));
        }

        let trn = r.read_u32()? as usize;
        if trn > r.remaining() / 16 {
            return Err(FormatError::InvalidData("truncated animation keys".into()));
        }
        let mut trans_keys = Vec::with_capacity(trn);
        for _ in 0..trn {
            trans_keys.push((r.read_f32()?, r.read_vec3()?));
        }

        let sn = r.read_u32()? as usize;
        if sn > r.remaining() / 8 {
            return Err(FormatError::InvalidData("truncated animation keys".into()));
        }
        let mut scale_keys = Vec::with_capacity(sn);
        for _ in 0..sn {
            scale_keys.push((r.read_f32()?, r.read_f32()?));
        }

        tracks.insert(
            bone,
            BoneTrack {
                priority,
                base_translation,
                base_rotation,
                base_scale,
                rot_keys,
                trans_keys,
                scale_keys,
            },
        );
    }

    Ok(KfClip {
        name,
        duration,
        cycle_type,
        frequency,
        weight,
        accum_root,
        text_keys,
        tracks,
    })
}

#[inline]
fn write_quat(w: &mut BinWriter, q: Quat) {
    w.write_f32(q.w);
    w.write_f32(q.x);
    w.write_f32(q.y);
    w.write_f32(q.z);
}

#[inline]
fn read_quat(r: &mut BinReader<'_>) -> Result<Quat> {
    Ok(Quat::new(
        r.read_f32()?,
        r.read_f32()?,
        r.read_f32()?,
        r.read_f32()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::math::Vec3;

    #[test]
    fn obanim_roundtrip_preserves_kf_clip_and_sampling() {
        let mut tracks = HashMap::new();
        tracks.insert(
            "bip01 spine".to_string(),
            BoneTrack {
                priority: 15,
                base_translation: Some(Vec3::new(0.0, 0.0, 10.0)),
                base_rotation: Some(Quat::IDENTITY),
                base_scale: Some(1.0),
                rot_keys: vec![
                    (0.0, Quat::IDENTITY),
                    (1.0, Quat::from_euler_xyz(0.0, 0.0, 0.5)),
                ],
                trans_keys: vec![
                    (0.0, Vec3::new(0.0, 0.0, 10.0)),
                    (1.0, Vec3::new(0.0, 0.0, 12.0)),
                ],
                scale_keys: vec![(0.0, 1.0), (1.0, 1.05)],
            },
        );
        let clip = KfClip {
            name: "Idle".into(),
            duration: 1.0,
            cycle_type: 0,
            frequency: 1.0,
            weight: 0.75,
            accum_root: Some("bip01".into()),
            text_keys: vec![(0.0, "start".into()), (0.5, "FootLeft".into())],
            tracks,
        };
        let bytes = encode_anim_pack(&[(
            "meshes\\characters\\_male\\locomotion\\mtidle.kf".into(),
            clip.clone(),
        )]);
        let file = std::env::temp_dir().join(format!("anim-{}-test.obanim", std::process::id()));
        let mut handle = fs::File::create_new(&file).unwrap();
        std::io::Write::write_all(&mut handle, &bytes).unwrap();
        drop(handle);
        let lazy = AnimPack::open(&file).unwrap();
        let mut library = AnimLibrary::new();
        lazy.populate_library(&mut library);
        let key = lazy.clips.keys().next().unwrap();
        let Entry::Indexed(slot) = &lazy.clips[key] else {
            panic!("expected an indexed clip")
        };
        assert!(slot.decoded.get().is_none());
        let shared = library.peek_by_key(key).unwrap();
        assert!(std::ptr::eq(shared, lazy.get(key).unwrap()));
        assert_eq!(shared.text_keys, clip.text_keys);
        assert_eq!(shared.tracks.len(), clip.tracks.len());
        assert!(parse_directory(&bytes[..bytes.len() - 1], Some(slot.file.clone())).is_err());
        drop(library);
        drop(lazy);
        fs::remove_file(file).unwrap();
        let dec = decode_anim_pack(&bytes).unwrap();
        assert_eq!(dec.len(), 1);
        let got = dec
            .get("meshes/characters/_male/locomotion/mtidle.kf")
            .unwrap();
        assert_eq!(got.name, "Idle");
        assert_eq!(got.accum_root.as_deref(), Some("bip01"));
        let s0 = clip.sample_bone("Bip01 Spine", 0.5).unwrap();
        let s1 = got.sample_bone("Bip01 Spine", 0.5).unwrap();
        assert!((s0.translation.unwrap().z - s1.translation.unwrap().z).abs() < 1e-5);
        assert!((s0.rotation.unwrap().dot(s1.rotation.unwrap()).abs() - 1.0).abs() < 1e-5);
    }
}
