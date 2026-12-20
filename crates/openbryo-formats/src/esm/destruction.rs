//! Destruction header and damage stages on FNV base records.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DestructionProfile {
    pub health: i32,
    /// DEST bit 0 enables VATS targeting. Higher bits vary even on the master.
    pub flags: u8,
    pub stages: Vec<DestructionStage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DestructionStage {
    pub health_percent: u8,
    /// Zero-based DSTD index. Script stage zero means intact.
    pub index: u8,
    /// Mesh damage state, independent of the stage seen by scripts.
    pub damage_stage: u8,
    pub flags: u8,
    pub self_damage_per_second: i32,
    pub explosion_id: Option<u32>,
    pub debris_id: Option<u32>,
    pub debris_count: i32,
    pub replacement_model: Option<String>,
    pub model_data: Vec<u8>,
}

impl DestructionStage {
    pub const CAP_DAMAGE: u8 = 1;
    pub const DISABLE: u8 = 2;
    pub const DESTROY: u8 = 4;
}

impl DestructionProfile {
    /// Preserve empty headers and zero-HP corpses as metadata. Neither gives
    /// the runtime a health scale with usable damage transitions.
    pub fn is_valid(&self) -> bool {
        self.health >= 0
            && self.stages.len() <= u8::MAX as usize
            && self.stages.iter().enumerate().all(|(i, row)| {
                row.index as usize == i
                    && row.health_percent <= 100
                    && (i == 0 || self.stages[i - 1].health_percent > row.health_percent)
                    && row.self_damage_per_second >= 0
                    && row.debris_count >= 0
                    && row.explosion_id != Some(0)
                    && row.debris_id != Some(0)
            })
    }

    pub fn is_damageable(&self) -> bool {
        self.health > 0
            && !self.stages.is_empty()
            && self.is_valid()
            && self.stages.iter().all(|s| s.flags & !7 == 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestructionPlacement {
    pub base_id: u32,
    pub linked_ref_id: Option<u32>,
}

/// A non-persistent, scriptless MSTT must also have collision in the loaded
/// scene. This table never supplies a remote DamageObject / script owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestructionStatic {
    pub base_id: u32,
    pub cell_id: u32,
}

impl EsmIndex {
    /// A mesh can be shared by breakable and unbreakable bases. Only accept
    /// the exact NAME, and never use a temporary placement to find a script.
    pub fn destruction_static_model(&self, id: u32, base: u32) -> Option<&str> {
        let object = self.base_objects.get(&base)?;
        if id == 0 || base == 0 || object.form_id != base || object.sig != *b"MSTT"
            || self.resolve_object_script(base).is_some() || self.door_owners.contains_key(&id)
            || self.persistent_actors.contains_key(&id) || self.base_objects.contains_key(&id)
        {
            return None;
        }
        object.model.as_deref().filter(|m| !m.is_empty())
    }

    pub(super) fn retain_destruction_statics(&mut self) {
        let mut placements = std::mem::take(&mut self.destruction_statics);
        placements.retain(|&id, r| {
            r.cell_id != 0 && self.destruction_static_model(id, r.base_id).is_some()
                && self.destruction_profile(r.base_id).is_some()
        });
        self.destruction_statics = placements;
    }

    /// Resolve model/animation inheritance only. A leveled template needs an
    /// actual resolved actor, so a missing or cyclic template stays unknown.
    pub fn destruction_profile(&self, mut base_id: u32) -> Option<&DestructionProfile> {
        for _ in 0..16 {
            let parent = self
                .npcs
                .get(&base_id)
                .map(|n| (n.stats.template_flags, n.template_id))
                .or_else(|| self.creatures.get(&base_id).map(|c| (c.stats.template_flags, c.template_id)));
            if let Some((flags, id)) = parent {
                if flags & TPLT_USE_MODEL_ANIM != 0 {
                    base_id = id?;
                    continue;
                }
            }
            return self.destruction.get(&base_id).filter(|p| p.is_damageable());
        }
        None
    }

    /// Base record signature used to check companion data against OBIDX.
    pub fn destruction_signature(&self, id: u32) -> Option<[u8; 4]> {
        if let Some(base) = self.base_objects.get(&id) {
            return Some(base.sig);
        }
        if self.npcs.contains_key(&id) {
            return Some(*b"NPC_");
        }
        if self.creatures.contains_key(&id) {
            return Some(*b"CREA");
        }
        if self.projectiles.contains_key(&id) {
            return Some(*b"PROJ");
        }
        if self.item_mods.contains_key(&id) {
            return Some(*b"IMOD");
        }
        if self.chips.contains_key(&id) {
            return Some(*b"CHIP");
        }
        None
    }
}

fn read_profile(body: &[u8], remapper: Option<&FormIdRemapper>) -> Option<DestructionProfile> {
    let mut fields = SubrecordIter::new(body);
    let (_, header) = fields.find(|(tag, _)| tag == b"DEST")?;
    if header.len() != 8 {
        return None;
    }
    let mut profile = DestructionProfile {
        health: i32_le(header),
        flags: header[5],
        stages: Vec::with_capacity(header[4] as usize),
    };
    let mut stage = None;
    for (tag, data) in fields {
        match &tag {
            b"DEST" => return None,
            b"DSTD" => {
                if data.len() != 20 || stage.is_some() || profile.stages.len() >= header[4] as usize {
                    return None;
                }
                stage = Some(DestructionStage {
                    health_percent: data[0],
                    index: data[1],
                    damage_stage: data[2],
                    flags: data[3],
                    self_damage_per_second: i32_le(&data[4..]),
                    explosion_id: remap_opt_nz(u32_le(&data[8..]), remapper),
                    debris_id: remap_opt_nz(u32_le(&data[12..]), remapper),
                    debris_count: i32_le(&data[16..]),
                    ..Default::default()
                });
            }
            b"DMDL" => stage.as_mut()?.replacement_model = Some(read_cstr(data)),
            b"DMDT" => stage.as_mut()?.model_data = data.to_vec(),
            b"DSTF" => profile.stages.push(stage.take()?),
            _ if stage.is_some() => return None,
            _ => {}
        }
    }
    (stage.is_none() && profile.stages.len() == header[4] as usize && profile.is_valid()).then_some(profile)
}

/// All FNV base classes declaring a Destructible component in xEdit, including
/// actor and projectile records outside the general mesh table.
pub(super) fn supports_destruction(sig: &[u8; 4]) -> bool {
    matches!(
        sig,
        b"ACTI"
            | b"ALCH"
            | b"AMMO"
            | b"ARMO"
            | b"BOOK"
            | b"CONT"
            | b"CREA"
            | b"DOOR"
            | b"FURN"
            | b"TACT"
            | b"TERM"
            | b"MSTT"
            | b"PROJ"
            | b"KEYM"
            | b"LIGH"
            | b"MISC"
            | b"NPC_"
            | b"TREE"
            | b"WEAP"
            | b"IMOD"
            | b"CHIP"
    )
}

pub(super) fn index_profiles(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    profiles: &mut HashMap<u32, DestructionProfile>,
) -> Result<()> {
    walk_records(buf, |sig, flags, id, raw| {
        if !supports_destruction(&sig) {
            return Ok(());
        }
        let id = remap_opt_id(id, remapper);
        if flags & REC_FLAG_DELETED != 0 {
            profiles.remove(&id);
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        if let Some(profile) = read_profile(&body, remapper) {
            profiles.insert(id, profile);
        } else if remapper.is_some()
            && SubrecordIter::new(&body).any(|(sig, _)| {
                // Localized partial overrides may contain only EDID/FULL/DESC.
                matches!(&sig, b"DEST" | b"DSTD" | b"DATA" | b"ACBS" | b"MODL" | b"OBND")
            })
        {
            profiles.remove(&id);
        }
        Ok(())
    })
}
