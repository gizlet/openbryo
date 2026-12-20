//! Optional FNV ACTI and activation IDLE metadata. Published OBIDX readers
//! require exact EOF, so the v35 index itself is unchanged.
use crate::{
    binio::{BinReader, BinWriter},
    obidx::{read_conditions, write_conditions},
};
use flate2::Crc;
use openbryo_formats::{
    esm::{ActivationData, Condition, EsmIndex},
    FormatError, Result,
};
use std::{io::Read, path::Path};

pub const FILE_NAME: &str = "activation.bin";
const MAGIC: &[u8; 8] = b"OBACT01\0";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_GUARDS: usize = 128;

fn invalid() -> FormatError {
    FormatError::InvalidData("invalid or mismatched activation.bin".into())
}

// Bind the companion to actual typed OBIDX forms. Localized FULL names do not
// change the identity of a device, water type or animation.
fn activator(esm: &EsmIndex, id: u32, water: Option<u32>, crc: &mut Crc) -> Result<()> {
    let a = esm.base_objects.get(&id).ok_or_else(invalid)?;
    if id == 0 || a.sig != *b"ACTI" || id != a.form_id {
        return Err(invalid());
    }
    crc.update(a.edid.as_bytes());
    crc.update(&[0]);
    crc.update(a.model.as_deref().unwrap_or_default().as_bytes());
    crc.update(&a.script_id.unwrap_or(0).to_le_bytes());
    if let Some(w) = water {
        let ty = esm.waters.get(&w).ok_or_else(invalid)?;
        if w == 0 || w != ty.form_id {
            return Err(invalid());
        }
        crc.update(ty.edid.as_bytes());
    }
    Ok(())
}

fn idle(esm: &EsmIndex, id: u32, rows: &[Condition], crc: &mut Crc) -> Result<()> {
    let i = esm.idles.get(&id).ok_or_else(invalid)?;
    if id == 0
        || id != i.form_id
        || rows.len() > MAX_GUARDS
        || rows.last().is_some_and(Condition::is_or)
        || rows.iter().any(|c| {
            c.operator >> 5 > 5
                || c.func_id == 0
                || c.run_on > 4
                || (c.run_on == 2 && c.reference == 0)
                || if c.use_global() {
                    c.comp_val.to_bits() == 0
                } else {
                    !c.comp_val.is_finite()
                }
        })
    {
        return Err(invalid());
    }
    crc.update(i.edid.as_bytes());
    crc.update(&[0]);
    crc.update(i.kf_path.as_deref().unwrap_or_default().as_bytes());
    crc.update(&[i.anim_flags, i.loop_min, i.loop_max]);
    crc.update(&i.parent_id.unwrap_or(0).to_le_bytes());
    crc.update(&i.prev_sibling_id.unwrap_or(0).to_le_bytes());
    Ok(())
}

pub fn encode(esm: &EsmIndex) -> Result<Vec<u8>> {
    let data = &esm.activation;
    // A broken link is unavailable. Never serialize it as a dry device.
    let mut bases: Vec<_> = data
        .activators
        .iter()
        .filter_map(|(&id, &link)| {
            (!link.is_some_and(|w| !esm.waters.contains_key(&w))).then_some((id, link))
        })
        .collect();
    bases.sort_unstable();
    let idles = data.water_idle_ids(&esm.idles);
    let mut crc = Crc::new();
    let mut w = BinWriter::new();
    w.write_bytes(MAGIC);
    w.write_u32(bases.len() as u32);
    w.write_u32(idles.len() as u32);
    for (id, water) in bases {
        activator(esm, id, water, &mut crc)?;
        w.write_u32(id);
        w.write_u32(water.unwrap_or(0));
    }
    for id in idles {
        let rows = &data.idle_conditions[&id];
        idle(esm, id, rows, &mut crc)?;
        w.write_u32(id);
        write_conditions(&mut w, rows);
    }
    let mut bytes = w.into_bytes();
    crc.update(&bytes);
    bytes.extend_from_slice(&crc.sum().to_le_bytes());
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    Ok(bytes)
}

fn decode(esm: &EsmIndex, bytes: &[u8]) -> Result<ActivationData> {
    let mut r = BinReader::new(bytes);
    if bytes.len() > MAX_BYTES || r.read_slice(8)? != MAGIC {
        return Err(invalid());
    }
    let bases = r.read_u32()? as usize;
    let idles = r.read_u32()? as usize;
    if bases > esm.base_objects.len()
        || bases > r.remaining() / 8
        || idles > esm.idles.len()
        || idles > (r.remaining() - bases * 8) / 8
    {
        return Err(invalid());
    }
    let mut data = ActivationData::default();
    let mut crc = Crc::new();
    let mut previous = 0;
    for _ in 0..bases {
        let id = r.read_u32()?;
        if id <= previous {
            return Err(invalid());
        }
        previous = id;
        let water = Some(r.read_u32()?).filter(|&id| id != 0);
        activator(esm, id, water, &mut crc)?;
        data.activators.insert(id, water);
    }
    let mut ids = Vec::new();
    for _ in 0..idles {
        let id = r.read_u32()?;
        // OBACT01 uses the v35 23-byte CTDA layout. Bound per-IDLE allocations
        // before the shared decoder reserves its result vector.
        let mut count = BinReader::new(&bytes[r.pos()..]);
        if count.read_u32()? as usize > MAX_GUARDS {
            return Err(invalid());
        }
        let rows = read_conditions(&mut r, 35)?;
        idle(esm, id, &rows, &mut crc)?;
        ids.push(id);
        data.idle_conditions.insert(id, rows);
    }
    crc.update(&bytes[..r.pos()]);
    if r.read_u32()? != crc.sum() || r.remaining() != 0 || ids != data.water_idle_ids(&esm.idles) {
        return Err(invalid());
    }
    Ok(data)
}

pub fn load(esm: &mut EsmIndex, path: &Path) -> Result<()> {
    esm.activation = ActivationData::default();
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    esm.activation = decode(esm, &bytes)?;
    Ok(())
}
