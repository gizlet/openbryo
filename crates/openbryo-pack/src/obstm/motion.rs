//! Optional, length-delimited animation data inside one static mesh's zlib
//! payload. Older meshes (including SWAP-only payloads) have no such tail.

use crate::binio::{BinReader, BinWriter};
use crate::obanim::{read_kf_clip, write_kf_clip};
use openbryo_formats::math::Transform;
use openbryo_formats::nif::motion::{MotionBinding, MotionNode, ObjectRig};
use openbryo_formats::{FormatError, Result};
use openbryo_world::MeshBatch;
use std::sync::Arc;

const MAGIC: &[u8; 4] = b"ACT1";
const LIMIT: usize = 16 * 1024 * 1024;
const MAX_NODES: usize = 4096;
const MAX_CLIPS: usize = 64;

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid static controller metadata".into())
}

pub(super) fn write(w: &mut BinWriter, batches: &[MeshBatch]) -> Result<()> {
    let Some(binding) = batches
        .iter()
        .find_map(|batch| batch.material.motion.as_deref())
    else {
        return Ok(());
    };
    let rig = &binding.rig;
    if !(1..=MAX_NODES).contains(&rig.nodes.len()) || !(1..=MAX_CLIPS).contains(&rig.clips.len()) {
        return Err(invalid());
    }
    let mut data = BinWriter::new();
    data.write_u16(rig.nodes.len() as u16);
    for node in &rig.nodes {
        data.write_str(&node.name);
        data.write_u16(node.parent.unwrap_or(u16::MAX));
        data.write_transform(&node.bind);
    }
    data.write_u16(rig.clips.len() as u16);
    for clip in &rig.clips {
        write_kf_clip(&mut data, clip);
    }
    data.write_u32(batches.len() as u32);
    for batch in batches {
        if let Some(m) = &batch.material.motion {
            if !Arc::ptr_eq(&m.rig, rig) || m.node as usize >= rig.nodes.len() {
                return Err(invalid());
            }
            data.write_u16(m.node);
        } else {
            data.write_u16(u16::MAX);
        }
    }
    let payload = data.into_bytes();
    if payload.len() > LIMIT {
        return Err(invalid());
    }
    w.write_bytes(MAGIC);
    w.write_u32(payload.len() as u32);
    w.write_bytes(&payload);
    Ok(())
}

pub(super) fn read(tail: &[u8], batches: &mut [MeshBatch]) -> Result<()> {
    let Some(data) = tail.strip_prefix(MAGIC) else {
        return Ok(());
    };
    let mut header = BinReader::new(data);
    let size = header.read_u32()? as usize;
    if size > LIMIT || size != header.remaining() {
        return Err(invalid());
    }
    let mut r = BinReader::new(header.read_slice(size)?);
    let count = r.read_u16()? as usize;
    if !(1..=MAX_NODES).contains(&count) {
        return Err(invalid());
    }
    let mut nodes = Vec::with_capacity(count);
    for i in 0..count {
        let name = r.read_str()?;
        let p = r.read_u16()?;
        let parent = (p != u16::MAX).then_some(p);
        let bind = r.read_transform()?;
        if parent.is_some_and(|p| p as usize >= i)
            || !bind.scale.is_finite()
            || !bind
                .translation
                .to_array()
                .iter()
                .chain(&bind.rotation.m)
                .all(|v| v.is_finite())
        {
            return Err(invalid());
        }
        nodes.push(MotionNode { name, parent, bind });
    }
    let count = r.read_u16()? as usize;
    if !(1..=MAX_CLIPS).contains(&count) {
        return Err(invalid());
    }
    let mut clips = Vec::with_capacity(count);
    for _ in 0..count {
        // ACT1 uses the v23 clip layout, including sequence weight and text keys.
        let clip = read_kf_clip(&mut r, 23)?;
        if !clip.duration.is_finite() || !clip.frequency.is_finite() {
            return Err(invalid());
        }
        clips.push(clip);
    }
    if r.read_u32()? as usize != batches.len() || r.remaining() != 2 * batches.len() {
        return Err(invalid());
    }
    let rig = Arc::new(ObjectRig { nodes, clips });
    for batch in batches {
        let node = r.read_u16()?;
        if node == u16::MAX {
            continue;
        }
        if node as usize >= rig.nodes.len() {
            return Err(invalid());
        }
        batch.material.motion = Some(Box::new(MotionBinding {
            rig: rig.clone(),
            node,
            placement: Transform::IDENTITY,
        }));
    }
    Ok(())
}
