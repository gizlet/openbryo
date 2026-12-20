//! Optional standalone XTEL identities. Keeping these in a separate core file
//! lets an existing pack acquire exact activation scripts without rebaking cells.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use flate2::Crc;
use openbryo_formats::esm::{DoorPortalRecord, EsmIndex};
use openbryo_formats::{FormatError, Result};

use crate::binio::{BinReader, BinWriter};

pub const FILE_NAME: &str = "door_bases.bin";
const MAGIC: &[u8; 8] = b"OBDRB01\0";
const VERSION: u32 = 1;
const HEADER_AND_CRC: usize = 8 + 4 + 4 + 4;

fn invalid(reason: &str) -> FormatError {
    FormatError::InvalidData(format!("{FILE_NAME}: {reason}"))
}

fn portals(esm: &EsmIndex) -> Result<Vec<&DoorPortalRecord>> {
    let mut portals: Vec<_> = esm.door_portals.iter().collect();
    portals.sort_unstable_by_key(|p| p.door_ref_id);
    let mut last = 0;
    for p in &portals {
        if p.door_ref_id <= last || esm.door_owners.get(&p.door_ref_id) != Some(&p.source_owner) {
            return Err(invalid("invalid or duplicate placed portal"));
        }
        last = p.door_ref_id;
    }
    Ok(portals)
}

/// Include the paired destination in the checksum from the associated OBIDX.
/// The wire rows need only the exact placed ID and its DOOR base, in ID order.
fn validate_row(esm: &EsmIndex, portal: &DoorPortalRecord, base: u32, crc: &mut Crc) -> Result<()> {
    if base == 0 || !esm.base_objects.get(&base).is_some_and(|b| &b.sig == b"DOOR") {
        return Err(invalid(&format!("invalid base {base:#010x} for {:#010x}", portal.door_ref_id)));
    }
    for value in [portal.door_ref_id, base, portal.dest_door_ref_id] {
        crc.update(&value.to_le_bytes());
    }
    Ok(())
}

/// Encode from the fully merged source master and plugin metadata only.
pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let portals = portals(esm)?;
    if esm.door_bases.len() != portals.len() {
        return Err(invalid("expected one source base per XTEL portal"));
    }
    let mut w = BinWriter::with_capacity(HEADER_AND_CRC + 8 * portals.len());
    w.write_bytes(MAGIC);
    w.write_u32(VERSION);
    w.write_u32(portals.len() as u32);
    let mut crc = Crc::new();
    for p in portals {
        let base = *esm.door_bases.get(&p.door_ref_id).ok_or_else(|| invalid("missing reference"))?;
        validate_row(esm, p, base, &mut crc)?;
        w.write_u32(p.door_ref_id);
        w.write_u32(base);
    }
    w.write_u32(crc.sum());
    Ok(w.into_bytes())
}

/// A missing index is supported by the runtime. A present but mismatched one
/// must never apply a partial mapping or silently dispatch a guessed script.
pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    if fs::metadata(path)?.len() != (HEADER_AND_CRC + 8 * esm.door_portals.len()) as u64 {
        return Err(invalid("length differs from packed portal count"));
    }
    let bytes = fs::read(path)?;
    let mut r = BinReader::new(&bytes);
    if r.read_slice(8)? != MAGIC || r.read_u32()? != VERSION {
        return Err(invalid("bad magic or version"));
    }
    let count = r.read_u32()? as usize;
    if count != esm.door_portals.len() {
        return Err(invalid("portal count mismatch"));
    }
    let mut bases = HashMap::with_capacity(count);
    let mut crc = Crc::new();
    for p in portals(esm)? {
        let reference = r.read_u32()?;
        let base = r.read_u32()?;
        if reference != p.door_ref_id {
            return Err(invalid("placed reference set mismatch"));
        }
        validate_row(esm, p, base, &mut crc)?;
        bases.insert(reference, base);
    }
    if r.read_u32()? != crc.sum() || r.remaining() != 0 {
        return Err(invalid("portal checksum mismatch"));
    }
    esm.door_bases = bases;
    Ok(())
}
