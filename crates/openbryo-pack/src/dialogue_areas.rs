//! Optional, independently versioned dialogue PACK::PLD2 data. OBIDX still
//! carries PLDT and PTDT and the existing PKDD companion remains unchanged.
use crate::binio::{BinReader, BinWriter};
use flate2::Crc;
use openbryo_formats::esm::{EsmIndex, PackageLocation, PACK_TYPE_DIALOGUE};
use openbryo_formats::{FormatError, Result};
use std::{collections::HashMap, fs::File, io::Read, path::Path};

pub const FILE_NAME: &str = "dialogue_areas.bin";
const MAGIC: &[u8; 8] = b"OBPLA01\0";
const ROW: usize = 16;
const OVERHEAD: usize = 8 + 4 + 4 + 4;
const MAX_ROWS: usize = 65_536;

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid or mismatched dialogue_areas.bin".into())
}

// The first CRC binds each area to the OBIDX package, speaker location,
// target and distance. It is independent of translated text and PKDD.
fn bind(esm: &EsmIndex, id: u32, area: PackageLocation, crc: &mut Crc) -> Result<()> {
    let p = esm.packages.get(&id).ok_or_else(invalid)?;
    if id == 0
        || p.form_id != id
        || p.package_type != PACK_TYPE_DIALOGUE
        || !area.is_valid_dialogue_area()
    {
        return Err(invalid());
    }
    let target = area.loc_id;
    let known = match area.loc_type {
        // PLD2-only trigger references retain their owner in legacy OBIDX.
        // Their actual oriented bounds belong to the loaded scene.
        0 => {
            target == 0x14
                || esm.door_owners.contains_key(&target)
                || esm.persistent_actors.contains_key(&target)
        }
        1 => esm
            .interior_cells
            .iter()
            .chain(esm.worlds.iter().flat_map(|w| &w.cells))
            .any(|cell| cell.form_id == target),
        4 => {
            esm.base_objects.contains_key(&target)
                || esm.npcs.contains_key(&target)
                || esm.creatures.contains_key(&target)
                || esm.spells.contains_key(&target)
        }
        _ => true,
    };
    if !known {
        return Err(invalid());
    }
    for n in [
        id,
        p.flags,
        p.location.map_or(-1, |l| l.loc_type) as u32,
        p.location.map_or(0, |l| l.loc_id),
        p.location.map_or(0, |l| l.radius) as u32,
        p.target.map_or(-1, |t| t.target_type) as u32,
        p.target.map_or(0, |t| t.target_id),
        p.target.map_or(0, |t| t.count_or_dist) as u32,
    ] {
        crc.update(&n.to_le_bytes());
    }
    Ok(())
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(bytes);
    crc.sum()
}

pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let areas = &esm.dialogue_target_locations;
    if areas.len() > MAX_ROWS {
        return Err(invalid());
    }
    let mut ids: Vec<_> = areas.keys().copied().collect();
    ids.sort_unstable();
    let mut index = Crc::new();
    let mut w = BinWriter::with_capacity(OVERHEAD + ROW * ids.len());
    w.write_bytes(MAGIC);
    w.write_u32(ids.len() as u32);
    for id in ids {
        let area = areas[&id];
        bind(esm, id, area, &mut index)?;
        w.write_u32(id);
        w.write_i32(area.loc_type);
        w.write_u32(area.loc_id);
        w.write_i32(area.radius);
    }
    w.write_u32(index.sum());
    let mut bytes = w.into_bytes();
    // A standalone structural verifier can check the complete wire image.
    bytes.extend_from_slice(&checksum(&bytes).to_le_bytes());
    Ok(bytes)
}

/// Only a complete valid table replaces the current mapping. Absence on an
/// older installation leaves the target locations unavailable.
pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    let limit = OVERHEAD + ROW * esm.packages.len().min(MAX_ROWS);
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if !(OVERHEAD..=limit).contains(&bytes.len()) {
        return Err(invalid());
    }
    let mut r = BinReader::new(&bytes);
    if r.read_slice(8)? != MAGIC {
        return Err(invalid());
    }
    let count = r.read_u32()? as usize;
    if count > MAX_ROWS || bytes.len() != OVERHEAD + ROW * count {
        return Err(invalid());
    }
    let mut areas = HashMap::with_capacity(count);
    let mut previous = 0;
    let mut index = Crc::new();
    for _ in 0..count {
        let id = r.read_u32()?;
        if id <= previous {
            return Err(invalid());
        }
        previous = id;
        let area = PackageLocation {
            loc_type: r.read_i32()?,
            loc_id: r.read_u32()?,
            radius: r.read_i32()?,
        };
        bind(esm, id, area, &mut index)?;
        areas.insert(id, area);
    }
    if r.read_u32()? != index.sum() || r.read_u32()? != checksum(&bytes[..bytes.len() - 4]) {
        return Err(invalid());
    }
    esm.dialogue_target_locations = areas;
    Ok(())
}
