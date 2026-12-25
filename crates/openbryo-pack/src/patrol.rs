//! Optional patrol actions and package flags for existing v35 indexes and cells.
//! The cell still owns every marker's position, XLKR and XPRD.

use crate::binio::{BinReader, BinWriter};
use flate2::Crc;
use openbryo_formats::esm::{CompiledScript, EsmIndex, PatrolAction, PatrolData, PACK_TYPE_PATROL};
use openbryo_formats::{FormatError, Result};
use std::collections::HashMap;
use std::path::Path;

pub const FILE_NAME: &str = "patrol.bin";
const MAGIC_V1: &[u8; 8] = b"OBPAT01\0";
const MAGIC: &[u8; 8] = b"OBPAT02\0";

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid or mismatched patrol.bin".into())
}

fn sorted<T>(map: &HashMap<u32, T>) -> Vec<(u32, &T)> {
    let mut rows: Vec<_> = map.iter().map(|(&id, row)| (id, row)).collect();
    rows.sort_unstable_by_key(|row| row.0);
    rows
}

// Bind the sidecar to its index's actual patrol packages and route seeds.
// Names and dialogue can vary across localizations of the same plugin set.
fn checksum(esm: &EsmIndex, payload: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(payload);
    let mut packs: Vec<_> = esm
        .packages
        .values()
        .filter(|p| p.package_type == PACK_TYPE_PATROL)
        .collect();
    packs.sort_unstable_by_key(|p| p.form_id);
    for pack in packs {
        crc.update(&pack.form_id.to_le_bytes());
        crc.update(&pack.location.map_or(-1, |l| l.loc_type).to_le_bytes());
        crc.update(&pack.location.map_or(0, |l| l.loc_id).to_le_bytes());
    }
    crc.sum()
}

/// Use the merged source master to supply the SCDA bytes and remapped SCRO/SCRV slots.
pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let mut w = BinWriter::new();
    w.write_bytes(MAGIC);
    let count = |n| u32::try_from(n).map_err(|_| invalid());
    w.write_u32(count(esm.patrol.repeatable.len())?);
    for (id, &repeat) in sorted(&esm.patrol.repeatable) {
        if id == 0
            || !esm
                .packages
                .get(&id)
                .is_some_and(|p| p.package_type == PACK_TYPE_PATROL)
        {
            return Err(invalid());
        }
        w.write_u32(id);
        w.write_u8(u8::from(repeat));
    }
    w.write_u32(count(esm.patrol.actor_links.len())?);
    for (id, &target) in sorted(&esm.patrol.actor_links) {
        if id == 0 || target == 0 {
            return Err(invalid());
        }
        w.write_u32(id);
        w.write_u32(target);
    }
    w.write_u32(count(esm.patrol.actions.len())?);
    for (id, action) in sorted(&esm.patrol.actions) {
        if id == 0
            || action == &PatrolAction::default()
            || action.idle == Some(0)
            || action.topic == Some(0)
        {
            return Err(invalid());
        }
        w.write_u32(id);
        w.write_u32(action.idle.unwrap_or(0));
        w.write_u32(action.topic.unwrap_or(0));
        if let Some(script) = &action.script {
            if script.bytecode.is_empty() {
                return Err(invalid());
            }
            w.write_u32(count(script.bytecode.len())?);
            w.write_bytes(&script.bytecode);
            w.write_u32(count(script.refs.len())?);
            for &reference in &script.refs {
                w.write_u32(reference);
            }
        } else {
            w.write_u32(0);
        }
    }
    w.write_u32(count(esm.patrol.marker_links.len())?);
    for (id, &target) in sorted(&esm.patrol.marker_links) {
        if id == 0 || target == 0 {
            return Err(invalid());
        }
        w.write_u32(id);
        w.write_u32(target);
    }
    let mut bytes = w.into_bytes();
    let crc = checksum(esm, &bytes);
    bytes.extend_from_slice(&crc.to_le_bytes());
    Ok(bytes)
}

fn decode(esm: &EsmIndex, bytes: &[u8]) -> Result<PatrolData> {
    let (payload, tail) = bytes.split_at(bytes.len().checked_sub(4).ok_or_else(invalid)?);
    if tail != checksum(esm, payload).to_le_bytes() {
        return Err(invalid());
    }
    let mut r = BinReader::new(payload);
    let magic = r.read_slice(8)?;
    let has_marker_links = if magic == MAGIC {
        true
    } else if magic == MAGIC_V1 {
        false
    } else {
        return Err(invalid());
    };
    let mut patrol = PatrolData::default();
    for _ in 0..r.read_u32()? {
        let id = r.read_u32()?;
        let flag = r.read_u8()?;
        if id == 0
            || flag > 1
            || !esm
                .packages
                .get(&id)
                .is_some_and(|p| p.package_type == PACK_TYPE_PATROL)
            || patrol.repeatable.insert(id, flag != 0).is_some()
        {
            return Err(invalid());
        }
    }
    for _ in 0..r.read_u32()? {
        let id = r.read_u32()?;
        let target = r.read_u32()?;
        if id == 0 || target == 0 || patrol.actor_links.insert(id, target).is_some() {
            return Err(invalid());
        }
    }
    for _ in 0..r.read_u32()? {
        let id = r.read_u32()?;
        let idle = Some(r.read_u32()?).filter(|&id| id != 0);
        let topic = Some(r.read_u32()?).filter(|&id| id != 0);
        let len = r.read_u32()? as usize;
        let script = if len == 0 {
            None
        } else {
            let bytecode = r.read_slice(len)?.to_vec();
            let slots = r.read_u32()? as usize;
            if slots > r.remaining() / 4 {
                return Err(invalid());
            }
            let refs = (0..slots)
                .map(|_| r.read_u32())
                .collect::<Result<Vec<_>>>()?;
            Some(CompiledScript { bytecode, refs })
        };
        let action = PatrolAction {
            idle,
            topic,
            script,
        };
        if id == 0
            || action == PatrolAction::default()
            || patrol.actions.insert(id, action).is_some()
        {
            return Err(invalid());
        }
    }
    if has_marker_links {
        for _ in 0..r.read_u32()? {
            let id = r.read_u32()?;
            let target = r.read_u32()?;
            if id == 0 || target == 0 || patrol.marker_links.insert(id, target).is_some() {
                return Err(invalid());
            }
        }
    }
    if r.remaining() != 0 {
        return Err(invalid());
    }
    Ok(patrol)
}

/// Commit only a verified, complete sidecar. Missing files are handled by PackedDataset.
pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    esm.patrol = decode(esm, &std::fs::read(path)?)?;
    Ok(())
}
