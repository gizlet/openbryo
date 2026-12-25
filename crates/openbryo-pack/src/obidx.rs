//! Deterministic binary encoder/decoder for `index.obidx` (full `EsmIndex` + `DialogueDatabase`).
//!
//! Eliminates the sequential 234 MiB `FalloutNV.esm` scan and lazy `DIAL` parse at startup,
//! loading all indexed records and dialogue lines in a single contiguous read (< 25 ms).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use openbryo_formats::esm::{
    ActorBaseStats, AddnRecord, AlchRecord, AlocRecord, AltTexture, AmmoEffectRecord, AmmoRecord, AnioRecord,
    ArmorRecord, AspcRecord, AvifRecord, BaseObject, BodyPartEntry, BptdRecord, ByteSpan,
    CamsRecord, CcrdRecord, CdckRecord, CellLighting, CellMeta, ChalRecord, ChipRecord, ClasRecord,
    ClmtRecord, CmnyRecord, CompiledScript, Condition, ContRecord, CpthRecord, CreaRecord,
    CsnoRecord, CstyRecord, DebrModelEntry, DebrRecord, DefaultObjectsRecord, DialogueDatabase,
    DialogueInfo, DialogueTopic, DoorOwner, DoorPortalRecord, EcznRecord, EfshRecord, EnchRecord,
    EsmIndex, ExplRecord, EyesRecord, FactionReaction, FactionRecord, FormListRecord, GlobalRecord,
    GmstRecord, GmstValue, GrasRecord, HairRecord, HeadPartRecord, IdleMarkerRecord, IdleRecord,
    ImadColorKey, ImadFloatKey, ImadRecord, ImgsRecord, ImodRecord, ImpactDecalData, IngrRecord,
    IpctRecord, IpdsRecord, LandTexture, LeveledCreatureRecord, LeveledItemRecord,
    LeveledNpcEntry, LeveledNpcRecord, LgtmRecord, LightRecord, LoadingScreenRecord, LsctRecord,
    MagicEffectRecord, MapMarkerRecord, MessageRecord, MicnRecord, MiscRecord, MsetRecord,
    MuscRecord, NaviConnInfo, NaviMeshInfo, NaviRecord, NeedStageRecord, NoteRecord, NpcRecord,
    PackageLocation, PackageRecord, PackageSchedule, PackageTarget, PerkEffectEntry, PerkEntryKind,
    PerkRecord, PersistentActorMeta, ProjRecord, PwatRecord, QuestObjective, QuestRecord,
    QuestStage, QuestStageEntry, RaceGenderParts, RaceRecord, RadioTransmitter, RcctRecord, RcpeRecord, RegionArea,
    RegionSoundEntry, RegionWeatherEntry, RegnRecord, ReputationRecord, RgdlRecord, ScriptRecord,
    ScriptVar, SoundRecord, SpellEffectEntry, SpellRecord, TactRecord, TerminalMenuItem,
    TerminalRecord, TextureSet, WatrRecord, WeaponCombatData, WeaponRecord, WorldMeta, WthrColorSlots, WthrRecord,
    CELL_REF_COUNT_UNKNOWN,
};
use openbryo_formats::{FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::{is_supported_pack_schema_version, PACK_SCHEMA_VERSION};

const OBIDX_MAGIC: &[u8; 8] = b"OBIDX01\0";
// Optional suffix. Original v33 readers stop after RACE flags, and packs
// produced before this extension have no remaining bytes at that point.
const EMOTION_MAGIC: &[u8; 8] = b"OBEMO01\0";
// Optional suffix for MapMarker XLKR fast-travel heading coordinates.
const LANDING_MAGIC: &[u8; 8] = b"OBLND01\0";

/// Encode an `EsmIndex` (including its full `DialogueDatabase`) into `index.obidx` bytes.
pub fn encode_esm_index(esm: &EsmIndex) -> Vec<u8> {
    let dialogue = esm.dialogue();
    let mut w = BinWriter::with_capacity(16 * 1024 * 1024);

    w.write_bytes(OBIDX_MAGIC);
    w.write_u32(PACK_SCHEMA_VERSION);
    write_opt_span(&mut w, esm.dial_grup());

    // 1. Base objects
    let base_keys = sorted_keys(&esm.base_objects);
    w.write_u32(base_keys.len() as u32);
    for k in base_keys {
        let b = &esm.base_objects[&k];
        w.write_u32(b.form_id);
        w.write_bytes(&b.sig);
        w.write_str(&b.edid);
        w.write_str(&b.full_name);
        w.write_str(&b.desc);
        w.write_opt_str(b.model.as_deref());
        write_alt_textures(&mut w, &b.alt_textures);
        w.write_opt_u32(b.open_sound_id);
        w.write_opt_u32(b.close_sound_id);
        w.write_opt_u32(b.script_id);
        w.write_u32(b.furn_marker_flags);
    }

    // 2. Sounds
    let keys = sorted_keys(&esm.sounds);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.sounds[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.filename);
        // Pack v24+: SNDD/SNDX 12-byte metadata
        w.write_u8(r.min_atten_dist);
        w.write_u8(r.max_atten_dist);
        w.write_u8(r.freq_adj as u8);
        w.write_u16(r.flags);
        w.write_u16(r.static_atten_cb as u16);
        w.write_u8(r.stop_time);
        w.write_u8(r.start_time);
    }

    // 3. Lights
    let keys = sorted_keys(&esm.lights);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.lights[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_f32(r.radius);
        w.write_f32x3(r.color);
        w.write_u32(r.flags);
        w.write_f32(r.falloff);
        w.write_f32(r.fade);
    }

    // 4. NPCs
    let keys = sorted_keys(&esm.npcs);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.npcs[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_bool(r.is_female);
        w.write_u32(r.acbs_flags);
        w.write_i16(r.level);
        w.write_i32(r.base_health);
        w.write_u8(r.aggression);
        w.write_u32(r.services);
        w.write_opt_u32(r.race_id);
        w.write_opt_u32(r.template_id);
        w.write_opt_u32(r.voice_type_id);
        w.write_opt_u32(r.hair_id);
        match r.hair_color {
            Some(c) => {
                w.write_u8(1);
                w.write_bytes(&c);
            }
            None => w.write_u8(0),
        }
        w.write_opt_u32(r.eyes_id);
        write_u32_vec(&mut w, &r.head_parts);
        w.write_opt_str(r.skeleton_model.as_deref());
        write_u32_vec(&mut w, &r.inventory);
        write_u32_i32_vec(&mut w, &r.item_counts);
        w.write_u32(r.factions.len() as u32);
        for &(fid, rank) in &r.factions {
            w.write_u32(fid);
            w.write_u8(rank as u8);
        }
        write_u32_vec(&mut w, &r.packages);
        w.write_opt_u32(r.script_id);
        w.write_opt_u32(r.combat_style_id);
        // Pack v21+: `NPC_::CNAM`
        w.write_opt_u32(r.class_id);
        // Pack v23+: `NPC_` `StartsDead` record flag
        w.write_u8(u8::from(r.starts_dead));
        // Pack v25+: `NPC_` effective Repair skill (`DNAM` base[7] + offset[7])
        w.write_u8(r.repair_skill);
        // Pack v28+: quantized FaceGen morph weights (`FGGS`/`FGGA`/`FGTS`) with 1-byte bitmask
        let fg_mask = u8::from(r.fggs.is_some())
            | (u8::from(r.fgga.is_some()) << 1)
            | (u8::from(r.fgts.is_some()) << 2);
        w.write_u8(fg_mask);
        if let Some(arr) = r.fggs.as_ref() {
            write_quantized_fg(&mut w, arr);
        }
        if let Some(arr) = r.fgga.as_ref() {
            write_quantized_fg(&mut w, arr);
        }
        if let Some(arr) = r.fgts.as_ref() {
            write_quantized_fg(&mut w, arr);
        }
    }

    // 5. Creatures
    let keys = sorted_keys(&esm.creatures);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.creatures[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_opt_str(r.skeleton_model.as_deref());
        w.write_u32(r.model_parts.len() as u32);
        for p in &r.model_parts {
            w.write_str(p);
        }
        w.write_opt_u32(r.template_id);
        w.write_opt_u32(r.voice_type_id);
        w.write_f32(r.base_scale);
        w.write_u32(r.acbs_flags);
        w.write_i16(r.level);
        w.write_u16(r.health);
        w.write_i16(r.attack_damage);
        w.write_u8(r.aggression);
        write_u32_i32_vec(&mut w, &r.inventory);
        w.write_u32(r.factions.len() as u32);
        for &(fid, rank) in &r.factions {
            w.write_u32(fid);
            w.write_u8(rank as u8);
        }
        write_u32_vec(&mut w, &r.packages);
        w.write_opt_u32(r.script_id);
        w.write_opt_u32(r.combat_style_id);
        w.write_opt_u32(r.body_part_data_id);
        // Pack v23+: `CREA::KFFZ`, `CSCR`, `StartsDead`
        w.write_u32(r.kffz.len() as u32);
        for f in &r.kffz {
            w.write_str(f);
        }
        w.write_opt_u32(r.cscr);
        w.write_u8(u8::from(r.starts_dead));
    }

    // 6. Races
    let keys = sorted_keys(&esm.races);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.races[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        write_race_parts(&mut w, &r.male);
        write_race_parts(&mut w, &r.female);
    }

    // 7. Armors (ARMO + ARMA)
    let keys = sorted_keys(&esm.armors);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.armors[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_u32(r.biped_flags);
        w.write_opt_str(r.male_model.as_deref());
        w.write_opt_str(r.female_model.as_deref());
        w.write_opt_str(r.world_model.as_deref());
        write_alt_textures(&mut w, &r.male_alt_textures);
        write_alt_textures(&mut w, &r.female_alt_textures);
        w.write_i32(r.value);
        w.write_i32(r.health);
        w.write_f32(r.weight);
        w.write_i16(r.ar);
        w.write_f32(r.dt);
        w.write_opt_u32(r.enchantment_id);
        w.write_opt_u32(r.repair_list_id);
        w.write_opt_u32(r.script_id);
        // Pack v26+: `ARMO::BIPL` biped model list FormID (ARMA gloves/addons)
        w.write_opt_u32(r.biped_model_list_id);
    }

    // 8. Weapons
    let keys = sorted_keys(&esm.weapons);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.weapons[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_opt_str(r.model.as_deref());
        w.write_opt_u32(r.ammo_id);
        w.write_i32(r.value);
        w.write_i32(r.health);
        w.write_f32(r.weight);
        w.write_u16(r.base_damage);
        w.write_u8(r.clip_size);
        w.write_u32(r.anim_type);
        w.write_f32(r.anim_mult);
        w.write_f32(r.reach);
        w.write_f32(r.min_spread);
        w.write_f32(r.spread);
        w.write_opt_u32(r.fire_sound_id);
        w.write_opt_u32(r.dry_fire_sound_id);
        w.write_opt_u32(r.equip_sound_id);
        w.write_opt_u32(r.projectile_id);
        w.write_opt_u32(r.enchantment_id);
        w.write_opt_u32(r.repair_list_id);
        w.write_i16(r.crit_damage);
        w.write_f32(r.crit_mult);
        for i in 0..3 {
            w.write_opt_u32(r.mod_ids[i]);
            w.write_u32(r.mod_effects[i].0);
            w.write_f32(r.mod_effects[i].1);
        }
        // Pack v21+: `WEAP::INAM`
        w.write_opt_u32(r.impact_data_set_id);
        // Pack v23+: `WEAP::WNAM`, `DNAM` reload/attack/fire_rate, `EAMT`
        w.write_opt_u32(r.first_person_model_id);
        w.write_u8(r.reload_anim);
        w.write_u8(r.attack_anim);
        w.write_f32(r.fire_rate);
        match r.embedded_ammo {
            Some(v) => {
                w.write_u8(1);
                w.write_u16(v);
            }
            None => w.write_u8(0),
        }
    }

    // 9. Alchs
    let keys = sorted_keys(&esm.alchs);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.alchs[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_opt_str(r.model.as_deref());
        w.write_f32(r.weight);
        w.write_i32(r.value);
        w.write_f32(r.heal_hp);
        w.write_f32(r.rad_delta);
        w.write_u32(r.enit_flags);
        w.write_opt_u32(r.addiction_id);
        w.write_f32(r.addiction_chance);
        w.write_opt_u32(r.withdrawal_effect_id);
    }

    // 10. Ammos
    let keys = sorted_keys(&esm.ammos);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.ammos[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_str(&r.short_name);
        w.write_opt_str(r.model.as_deref());
        w.write_f32(r.speed);
        w.write_u8(r.flags);
        w.write_i32(r.value);
        w.write_u8(r.clip_rounds);
        w.write_str(&r.abbr);
        w.write_f32(r.weight);
        w.write_u32(r.proj_per_shot);
        write_u32_vec(&mut w, &r.ammo_effect_ids);
    }

    // 11. Miscs
    let keys = sorted_keys(&esm.miscs);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.miscs[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_opt_str(r.model.as_deref());
        w.write_i32(r.value);
        w.write_f32(r.weight);
    }

    // 12. Containers
    let keys = sorted_keys(&esm.containers);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.containers[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_opt_str(r.model.as_deref());
        write_u32_i32_vec(&mut w, &r.items);
        w.write_opt_u32(r.open_sound_id);
        w.write_u8(r.flags);
    }

    // 13. FormLists
    let keys = sorted_keys(&esm.form_lists);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.form_lists[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        write_u32_vec(&mut w, &r.entries);
    }

    // 14. Hairs
    let keys = sorted_keys(&esm.hairs);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.hairs[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_opt_str(r.model.as_deref());
        w.write_opt_str(r.texture.as_deref());
    }

    // 15. HeadParts
    let keys = sorted_keys(&esm.head_parts);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.head_parts[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_opt_str(r.model.as_deref());
    }

    // 16. Eyes
    let keys = sorted_keys(&esm.eyes);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.eyes[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_opt_str(r.texture.as_deref());
    }

    // 17. Leveled items
    let keys = sorted_keys(&esm.leveled_items);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.leveled_items[&k];
        w.write_u32(r.form_id);
        write_u32_vec(&mut w, &r.entries);
        write_u16_vec(&mut w, &r.entry_levels);
    }

    // 18. Leveled creatures
    let keys = sorted_keys(&esm.leveled_creatures);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.leveled_creatures[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        write_u32_vec(&mut w, &r.entries);
        write_u16_vec(&mut w, &r.entry_levels);
    }

    // 19. Quests
    let keys = sorted_keys(&esm.quests);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.quests[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_u8(r.flags);
        w.write_u8(r.priority);
        w.write_opt_u32(r.script_id);
        write_conditions(&mut w, &r.conditions);
        w.write_u32(r.stages.len() as u32);
        for st in &r.stages {
            w.write_i16(st.index);
            w.write_u32(st.entries.len() as u32);
            for entry in &st.entries {
                w.write_str(&entry.log_entry);
                w.write_u8(entry.flags);
                write_conditions(&mut w, &entry.conditions);
                w.write_u32(entry.result_scripts.len() as u32);
                for rs in &entry.result_scripts {
                    w.write_u32(rs.bytecode.len() as u32);
                    w.write_bytes(&rs.bytecode);
                    write_u32_vec(&mut w, &rs.refs);
                }
            }
        }
        w.write_u32(r.objectives.len() as u32);
        for obj in &r.objectives {
            w.write_i32(obj.index);
            w.write_str(&obj.text);
            write_u32_vec(&mut w, &obj.target_refs);
            w.write_u32(obj.target_conditions.len() as u32);
            for (tref, conds) in &obj.target_conditions {
                w.write_u32(*tref);
                write_conditions(&mut w, conds);
            }
        }
    }

    // 19b. Globals
    let keys = sorted_keys(&esm.globals);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.globals[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_u8(r.value_type);
        w.write_f32(r.value);
    }

    // 19c. Scripts
    let keys = sorted_keys(&esm.scripts);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.scripts[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_u32(r.script_type);
        w.write_u32(r.ref_count);
        w.write_u32(r.compiled_size);
        w.write_u32(r.var_count);
        w.write_u32(r.bytecode.len() as u32);
        w.write_bytes(&r.bytecode);
        w.write_u32(r.vars.len() as u32);
        for v in &r.vars {
            w.write_u32(v.index);
            w.write_u8(v.var_type);
            w.write_str(&v.name);
        }
        write_u32_vec(&mut w, &r.refs);
    }

    // 20. TextureSets
    let keys = sorted_keys(&esm.texture_sets);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.texture_sets[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_opt_str(r.diffuse.as_deref());
        // Pack v27+: TX01..TX05 normal/env_mask/glow/height/env_map paths
        w.write_opt_str(r.normal_map.as_deref());
        w.write_opt_str(r.env_mask.as_deref());
        w.write_opt_str(r.glow_map.as_deref());
        w.write_opt_str(r.height_map.as_deref());
        w.write_opt_str(r.env_map.as_deref());
    }

    // 21. LandTextures
    let keys = sorted_keys(&esm.land_textures);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.land_textures[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_opt_u32(r.txst_id);
        w.write_opt_str(r.icon_fallback.as_deref());
        // Pack v21+: `LTEX::HNAM` 3-byte Havok material
        w.write_u8(r.havok_material);
        w.write_u8(r.friction);
        w.write_u8(r.restitution);
        // Pack v28+: `LTEX::GNAM` grass FormIDs
        write_u32_vec(&mut w, &r.grass_ids);
    }

    // 22. Interior cells
    w.write_u32(esm.interior_cells.len() as u32);
    for c in &esm.interior_cells {
        write_cell_meta(&mut w, c);
    }

    // 23. Worlds
    w.write_u32(esm.worlds.len() as u32);
    for world in &esm.worlds {
        w.write_u32(world.form_id);
        w.write_str(&world.edid);
        w.write_str(&world.full_name);
        w.write_opt_u32(world.music_type_id);
        // Pack v18+: full WRLD parent/climate/image-space/water/flags/bounds/ONAM metadata
        w.write_opt_u32(world.parent_world_id);
        w.write_u16(world.parent_use_flags);
        w.write_opt_u32(world.climate_id);
        w.write_opt_u32(world.image_space_id);
        w.write_opt_u32(world.water_id);
        w.write_u8(world.flags);
        match world.object_bounds_min {
            Some([x, y]) => {
                w.write_u8(1);
                w.write_f32(x);
                w.write_f32(y);
            }
            None => w.write_u8(0),
        }
        match world.object_bounds_max {
            Some([x, y]) => {
                w.write_u8(1);
                w.write_f32(x);
                w.write_f32(y);
            }
            None => w.write_u8(0),
        }
        w.write_f32(world.parent_map_scale);
        w.write_f32(world.parent_map_offset[0]);
        w.write_f32(world.parent_map_offset[1]);
        // Pack v21+: `WRLD::DNAM` / `NAM3` / `NAM4`
        w.write_opt_f32(world.default_land_height);
        w.write_opt_f32(world.default_water_height);
        w.write_opt_u32(world.lod_water_id);
        w.write_opt_f32(world.lod_water_height);
        write_opt_span(&mut w, world.persistent_grup);
        w.write_u32(world.cells.len() as u32);
        for c in &world.cells {
            write_cell_meta(&mut w, c);
        }
    }

    // 24. Door owners
    let keys = sorted_keys(&esm.door_owners);
    w.write_u32(keys.len() as u32);
    for k in keys {
        w.write_u32(k);
        match esm.door_owners[&k] {
            DoorOwner::Interior { cell_idx } => {
                w.write_u8(0);
                w.write_u32(cell_idx as u32);
            }
            DoorOwner::World { world_idx } => {
                w.write_u8(1);
                w.write_u32(world_idx as u32);
            }
        }
    }

    // 25. Full DialogueDatabase
    write_dialogue_db(&mut w, dialogue);

    // 26. VoiceTypes (`VTYP`)
    let vtyp_keys = sorted_keys(&esm.voice_types);
    w.write_u32(vtyp_keys.len() as u32);
    for k in vtyp_keys {
        w.write_u32(k);
        w.write_str(&esm.voice_types[&k]);
    }

    // 27. Loading Screens (`LSCR`)
    w.write_u32(esm.loading_screens.len() as u32);
    for ls in &esm.loading_screens {
        w.write_u32(ls.form_id);
        w.write_str(&ls.edid);
        w.write_str(&ls.icon);
        w.write_str(&ls.desc);
    }

    // 28. Terminals (`TERM`)
    let term_keys = sorted_keys(&esm.terminals);
    w.write_u32(term_keys.len() as u32);
    for k in term_keys {
        let t = &esm.terminals[&k];
        w.write_u32(t.form_id);
        w.write_str(&t.edid);
        w.write_str(&t.full_name);
        w.write_str(&t.desc);
        w.write_u8(t.difficulty);
        w.write_u8(t.flags);
        w.write_u32(t.items.len() as u32);
        for it in &t.items {
            w.write_str(&it.label);
            w.write_str(&it.result_text);
            w.write_opt_u32(it.note_id);
            // Pack v25+: `ANAM` flags, `INAM` item/note id, `TNAM` sub-menu id, `SCDA` bytecode
            w.write_u8(it.flags);
            w.write_opt_u32(it.item_id);
            w.write_opt_u32(it.sub_menu_id);
            w.write_u32(it.result_script.len() as u32);
            w.write_bytes(&it.result_script);
            write_u32_vec(&mut w, &it.result_refs);
            write_conditions(&mut w, &it.conditions);
        }
    }

    // 29. Factions (`FACT`)
    let fact_keys = sorted_keys(&esm.factions);
    w.write_u32(fact_keys.len() as u32);
    for k in fact_keys {
        w.write_u32(k);
        w.write_str(&esm.factions[&k]);
    }

    // 30. Radiant AI Packages (`PACK`)
    let pack_keys = sorted_keys(&esm.packages);
    w.write_u32(pack_keys.len() as u32);
    for k in pack_keys {
        let p = &esm.packages[&k];
        w.write_u32(p.form_id);
        w.write_str(&p.edid);
        w.write_u32(p.flags);
        w.write_u8(p.package_type);
        w.write_u8(p.schedule.month as u8);
        w.write_u8(p.schedule.day_of_week as u8);
        w.write_u8(p.schedule.date);
        w.write_u8(p.schedule.hour as u8);
        w.write_u8(p.schedule.duration);
        match p.location {
            Some(loc) => {
                w.write_u8(1);
                w.write_i32(loc.loc_type);
                w.write_u32(loc.loc_id);
                w.write_i32(loc.radius);
            }
            None => w.write_u8(0),
        }
        match p.target {
            Some(tgt) => {
                w.write_u8(1);
                w.write_i32(tgt.target_type);
                w.write_u32(tgt.target_id);
                w.write_i32(tgt.count_or_dist);
            }
            None => w.write_u8(0),
        }
        write_conditions(&mut w, &p.conditions);
        write_opt_compiled_script(&mut w, p.on_begin_script.as_ref());
        write_opt_compiled_script(&mut w, p.on_end_script.as_ref());
        write_opt_compiled_script(&mut w, p.on_change_script.as_ref());
    }

    // 31. Messages (`MESG`)
    let mesg_keys = sorted_keys(&esm.messages);
    w.write_u32(mesg_keys.len() as u32);
    for k in mesg_keys {
        let m = &esm.messages[&k];
        w.write_u32(m.form_id);
        w.write_str(&m.edid);
        w.write_str(&m.title);
        w.write_str(&m.desc);
        w.write_u32(m.flags);
        w.write_opt_u32(m.icon_id);
        w.write_u32(m.display_time);
        w.write_u32(m.buttons.len() as u32);
        for (index, b) in m.buttons.iter().enumerate() {
            w.write_str(b);
            write_conditions(&mut w, m.button_conditions.get(index).map(Vec::as_slice).unwrap_or(&[]));
        }
    }

    // 32. Faction Reputations (`REPU`)
    let repu_keys = sorted_keys(&esm.reputations);
    w.write_u32(repu_keys.len() as u32);
    for k in repu_keys {
        let rep = &esm.reputations[&k];
        w.write_u32(rep.form_id);
        w.write_str(&rep.edid);
        w.write_str(&rep.full_name);
        w.write_str(&rep.icon);
        w.write_f32(rep.positive_threshold);
        w.write_f32(rep.negative_threshold);
    }

    // 33. ImageSpace Modifiers (`IMAD`)
    let imad_keys = sorted_keys(&esm.imads);
    w.write_u32(imad_keys.len() as u32);
    for k in imad_keys {
        let im = &esm.imads[&k];
        w.write_u32(im.form_id);
        w.write_str(&im.edid);
        w.write_bool(im.animatable);
        w.write_f32(im.duration);
        w.write_bool(im.is_blackout);
        write_imad_color_keys(&mut w, &im.fade_keys);
        write_imad_color_keys(&mut w, &im.tint_keys);
        write_imad_float_keys(&mut w, &im.blur_keys);
        write_imad_float_keys(&mut w, &im.wobble_keys);
        write_imad_float_keys(&mut w, &im.radial_keys);
    }

    // 34. ImageSpaces (`IMGS`)
    let imgs_keys = sorted_keys(&esm.imgs);
    w.write_u32(imgs_keys.len() as u32);
    for k in imgs_keys {
        let im = &esm.imgs[&k];
        w.write_u32(im.form_id);
        w.write_str(&im.edid);
        w.write_f32(im.saturation);
        w.write_f32(im.brightness);
        w.write_f32(im.contrast);
        w.write_f32(im.tint_amount);
        w.write_f32x3(im.tint_color);
    }

    // 35. Idle Animations (`IDLE`)
    let idle_keys = sorted_keys(&esm.idles);
    w.write_u32(idle_keys.len() as u32);
    for k in idle_keys {
        let id = &esm.idles[&k];
        w.write_u32(id.form_id);
        w.write_str(&id.edid);
        w.write_opt_str(id.kf_path.as_deref());
        w.write_u8(id.anim_flags);
        w.write_u8(id.loop_min);
        w.write_u8(id.loop_max);
        w.write_opt_u32(id.parent_id);
        w.write_opt_u32(id.prev_sibling_id);
    }

    // 36. Music Types (`MUSC`)
    let musc_keys = sorted_keys(&esm.musics);
    w.write_u32(musc_keys.len() as u32);
    for k in musc_keys {
        let m = &esm.musics[&k];
        w.write_u32(m.form_id);
        w.write_str(&m.edid);
        w.write_str(&m.filename);
    }

    // 37. Persistent ref positions (for QSTA compass, PACK targets & MoveTo resolution)
    let ppos_keys = sorted_keys(&esm.persistent_positions);
    w.write_u32(ppos_keys.len() as u32);
    for k in ppos_keys {
        w.write_u32(k);
        w.write_f32x3(esm.persistent_positions[&k]);
    }

    // 38. Magic Effects (`MGEF`)
    let mgef_keys = sorted_keys(&esm.magic_effects);
    w.write_u32(mgef_keys.len() as u32);
    for k in mgef_keys {
        let m = &esm.magic_effects[&k];
        w.write_u32(m.form_id);
        w.write_str(&m.edid);
        w.write_str(&m.full_name);
        w.write_u32(m.flags);
        w.write_f32(m.base_cost);
        w.write_u32(m.associated_item);
        w.write_u32(m.archetype);
        w.write_i32(m.actor_value);
        w.write_opt_u32(m.script_id);
    }

    // 39. Spells (`SPEL`)
    let spel_keys = sorted_keys(&esm.spells);
    w.write_u32(spel_keys.len() as u32);
    for k in spel_keys {
        let s = &esm.spells[&k];
        w.write_u32(s.form_id);
        w.write_str(&s.edid);
        w.write_str(&s.full_name);
        w.write_u32(s.effects.len() as u32);
        for ef in &s.effects {
            w.write_u32(ef.mgef_id);
            w.write_f32(ef.magnitude);
            w.write_u32(ef.area);
            w.write_u32(ef.duration);
            w.write_i32(ef.actor_value);
        }
    }

    // 40. Alchemy scripted/effect lists (`ALCH` `EFID`/`EFIT`)
    let alch_ef_keys = sorted_keys(&esm.alch_effects);
    w.write_u32(alch_ef_keys.len() as u32);
    for k in alch_ef_keys {
        let list = &esm.alch_effects[&k];
        w.write_u32(k);
        w.write_u32(list.len() as u32);
        for ef in list {
            w.write_u32(ef.mgef_id);
            w.write_f32(ef.magnitude);
            w.write_u32(ef.area);
            w.write_u32(ef.duration);
            w.write_i32(ef.actor_value);
        }
    }

    // 41. Cross-cell `XTEL` Door Portals (`CellPortalGraph`)
    w.write_u32(esm.door_portals.len() as u32);
    for dp in &esm.door_portals {
        w.write_u32(dp.door_ref_id);
        match dp.source_owner {
            DoorOwner::Interior { cell_idx } => {
                w.write_u8(0);
                w.write_u32(cell_idx as u32);
            }
            DoorOwner::World { world_idx } => {
                w.write_u8(1);
                w.write_u32(world_idx as u32);
            }
        }
        w.write_f32x3(dp.source_pos);
        w.write_u32(dp.dest_door_ref_id);
        w.write_f32x3(dp.dest_pos);
        w.write_f32x3(dp.dest_rot);
        w.write_u32(dp.flags);
    }

    // 42. Persistent Actor Metadata (`ACHR`/`ACRE`)
    let pa_keys = sorted_keys(&esm.persistent_actors);
    w.write_u32(pa_keys.len() as u32);
    for k in pa_keys {
        let pa = &esm.persistent_actors[&k];
        w.write_u32(pa.ref_id);
        w.write_u32(pa.base_id);
        w.write_bool(pa.is_creature);
        w.write_str(&pa.edid);
        match pa.home_owner {
            DoorOwner::Interior { cell_idx } => {
                w.write_u8(0);
                w.write_u32(cell_idx as u32);
            }
            DoorOwner::World { world_idx } => {
                w.write_u8(1);
                w.write_u32(world_idx as u32);
            }
        }
        w.write_f32x3(pa.home_pos);
        w.write_f32(pa.home_rot_z);
    }

    // 43. GMST (Game Settings)
    let keys = sorted_keys(&esm.gmsts);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let g = &esm.gmsts[&k];
        w.write_u32(g.form_id);
        w.write_str(&g.edid);
        match &g.value {
            GmstValue::Float(v) => {
                w.write_u8(0);
                w.write_f32(*v);
            }
            GmstValue::Int(v) => {
                w.write_u8(1);
                w.write_i32(*v);
            }
            GmstValue::Str(s) => {
                w.write_u8(2);
                w.write_str(s);
            }
        }
    }

    // 44. PERK
    let keys = sorted_keys(&esm.perks);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let p = &esm.perks[&k];
        w.write_u32(p.form_id);
        w.write_str(&p.edid);
        w.write_str(&p.full_name);
        w.write_str(&p.desc);
        w.write_bool(p.is_trait);
        w.write_u8(p.min_level);
        w.write_u8(p.num_ranks);
        w.write_bool(p.is_playable);
        w.write_bool(p.is_hidden);
        write_conditions(&mut w, &p.conditions);
        w.write_u32(p.entries.len() as u32);
        for e in &p.entries {
            w.write_u8(e.rank);
            w.write_u8(e.priority);
            match e.kind {
                PerkEntryKind::Quest { quest_id, stage } => {
                    w.write_u8(0);
                    w.write_u32(quest_id);
                    w.write_u8(stage);
                }
                PerkEntryKind::Ability { spell_id } => {
                    w.write_u8(1);
                    w.write_u32(spell_id);
                }
                PerkEntryKind::EntryPoint {
                    entry_point,
                    function,
                    value,
                } => {
                    w.write_u8(2);
                    w.write_u8(entry_point);
                    w.write_u8(function);
                    w.write_f32(value);
                }
            }
            write_conditions(&mut w, &e.conditions);
        }
    }

    // 45. ENCH
    let keys = sorted_keys(&esm.enchantments);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let e = &esm.enchantments[&k];
        w.write_u32(e.form_id);
        w.write_str(&e.edid);
        w.write_str(&e.full_name);
        w.write_u32(e.ench_type);
        w.write_u32(e.effects.len() as u32);
        for ef in &e.effects {
            w.write_u32(ef.mgef_id);
            w.write_f32(ef.magnitude);
            w.write_u32(ef.area);
            w.write_u32(ef.duration);
            w.write_i32(ef.actor_value);
        }
    }

    // 46. PROJ
    let keys = sorted_keys(&esm.projectiles);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let p = &esm.projectiles[&k];
        w.write_u32(p.form_id);
        w.write_str(&p.edid);
        w.write_str(&p.full_name);
        w.write_u16(p.flags);
        w.write_u16(p.proj_type);
        w.write_f32(p.gravity);
        w.write_f32(p.speed);
        w.write_f32(p.range);
        w.write_opt_u32(p.light_id);
        w.write_opt_u32(p.explosion_id);
        w.write_f32(p.impact_force);
        w.write_f32(p.explosion_proximity);
        w.write_f32(p.explosion_timer);
    }

    // 47. EXPL
    let keys = sorted_keys(&esm.explosions);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let e = &esm.explosions[&k];
        w.write_u32(e.form_id);
        w.write_str(&e.edid);
        w.write_str(&e.full_name);
        w.write_f32(e.force);
        w.write_f32(e.damage);
        w.write_f32(e.radius);
        w.write_opt_u32(e.light_id);
        w.write_opt_u32(e.sound_id);
        w.write_u32(e.flags);
        w.write_f32(e.is_radius);
    }

    // 48. BPTD
    let keys = sorted_keys(&esm.body_part_datas);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let b = &esm.body_part_datas[&k];
        w.write_u32(b.form_id);
        w.write_str(&b.edid);
        w.write_opt_str(b.model.as_deref());
        w.write_u32(b.parts.len() as u32);
        for p in &b.parts {
            w.write_str(&p.name);
            w.write_str(&p.node_name);
            w.write_str(&p.vats_target);
            w.write_str(&p.ik_data_start);
            w.write_f32(p.damage_mult);
            w.write_u8(p.flags);
            w.write_u8(p.part_type);
            w.write_u8(p.health_percent);
            w.write_u8(p.actor_value);
            w.write_u8(p.to_hit_chance);
            // Pack v29+: full 84-byte BPND dismemberment/gore fields + NAM1/NAM4
            w.write_u8(p.explodable_chance);
            w.write_u16(p.explodable_debris_count);
            w.write_opt_u32(p.explodable_debris_id);
            w.write_opt_u32(p.explodable_explosion_id);
            w.write_f32(p.tracking_max_angle);
            w.write_f32(p.explodable_debris_scale);
            w.write_i32(p.severable_debris_count);
            w.write_opt_u32(p.severable_debris_id);
            w.write_opt_u32(p.severable_explosion_id);
            w.write_f32(p.severable_debris_scale);
            w.write_f32x3(p.gore_translate);
            w.write_f32x3(p.gore_rotate);
            w.write_opt_u32(p.severable_impact_dataset_id);
            w.write_opt_u32(p.explodable_impact_dataset_id);
            w.write_u8(p.severable_decal_count);
            w.write_u8(p.explodable_decal_count);
            w.write_f32(p.limb_replacement_scale);
            w.write_opt_str(p.replacement_model.as_deref());
            w.write_str(&p.gore_target_bone);
        }
        w.write_opt_u32(b.ragdoll_id);
    }

    // 49. CSTY
    let keys = sorted_keys(&esm.combat_styles);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let c = &esm.combat_styles[&k];
        w.write_u32(c.form_id);
        w.write_str(&c.edid);
        w.write_u8(c.dodge_chance);
        w.write_u8(c.lr_chance);
        w.write_f32(c.strafe_mult);
        w.write_f32(c.ranged_mult);
        w.write_f32(c.cover_search_radius);
        w.write_f32(c.take_cover_chance);
    }

    // 50. RCCT
    let keys = sorted_keys(&esm.recipe_categories);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.recipe_categories[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_u8(r.flags);
    }

    // 51. RCPE
    let keys = sorted_keys(&esm.recipes);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.recipes[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        w.write_str(&r.full_name);
        w.write_i32(r.skill_av);
        w.write_u32(r.skill_level);
        w.write_u32(r.category_id);
        w.write_u32(r.subcategory_id);
        write_conditions(&mut w, &r.conditions);
        w.write_u32(r.inputs.len() as u32);
        for &(id, qty) in &r.inputs {
            w.write_u32(id);
            w.write_u32(qty);
        }
        w.write_u32(r.outputs.len() as u32);
        for &(id, qty) in &r.outputs {
            w.write_u32(id);
            w.write_u32(qty);
        }
    }

    // 52. IMOD
    let keys = sorted_keys(&esm.item_mods);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let m = &esm.item_mods[&k];
        w.write_u32(m.form_id);
        w.write_str(&m.edid);
        w.write_str(&m.full_name);
        w.write_str(&m.desc);
        w.write_i32(m.value);
        w.write_f32(m.weight);
    }

    // 53. WTHR
    let write_wthr_slots = |w: &mut BinWriter, s: WthrColorSlots| {
        w.write_bytes(&s.sunrise);
        w.write_bytes(&s.day);
        w.write_bytes(&s.sunset);
        w.write_bytes(&s.night);
    };
    let keys = sorted_keys(&esm.weathers);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let wt = &esm.weathers[&k];
        w.write_u32(wt.form_id);
        w.write_str(&wt.edid);
        write_wthr_slots(&mut w, wt.sky_upper);
        write_wthr_slots(&mut w, wt.fog);
        write_wthr_slots(&mut w, wt.clouds_lower);
        write_wthr_slots(&mut w, wt.ambient);
        write_wthr_slots(&mut w, wt.sunlight);
        write_wthr_slots(&mut w, wt.sun);
        write_wthr_slots(&mut w, wt.stars);
        write_wthr_slots(&mut w, wt.sky_lower);
        write_wthr_slots(&mut w, wt.horizon);
        write_wthr_slots(&mut w, wt.clouds_upper);
        w.write_f32(wt.fog_day_near);
        w.write_f32(wt.fog_day_far);
        w.write_f32(wt.fog_night_near);
        w.write_f32(wt.fog_night_far);
        w.write_u8(wt.wind_speed);
        w.write_u8(wt.cloud_speed);
        w.write_u8(wt.trans_delta);
        w.write_u8(wt.sun_glare);
        w.write_u8(wt.sun_damage);
        w.write_u8(wt.precip_flags);
    }

    // 54. CLMT
    let keys = sorted_keys(&esm.climates);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let c = &esm.climates[&k];
        w.write_u32(c.form_id);
        w.write_str(&c.edid);
        w.write_u32(c.weather_chances.len() as u32);
        for &(wid, chance) in &c.weather_chances {
            w.write_u32(wid);
            w.write_u32(chance);
        }
        w.write_u8(c.sunrise_begin);
        w.write_u8(c.sunrise_end);
        w.write_u8(c.sunset_begin);
        w.write_u8(c.sunset_end);
        w.write_u8(c.volatility);
    }

    // 55. LVLN
    let keys = sorted_keys(&esm.leveled_npcs);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let lv = &esm.leveled_npcs[&k];
        w.write_u32(lv.form_id);
        w.write_str(&lv.edid);
        w.write_u8(lv.flags);
        w.write_u32(lv.entries.len() as u32);
        for e in &lv.entries {
            w.write_u16(e.level);
            w.write_u32(e.npc_id);
            w.write_u16(e.count);
        }
    }

    // 56. Route A Phase 4: Persistent Worldspace Map Markers (`REFR` `XMRK`/`FULL`/`FNAM`/`TNAM`)
    w.write_u32(esm.map_markers.len() as u32);
    for mm in &esm.map_markers {
        w.write_u32(mm.form_id);
        w.write_str(&mm.edid);
        w.write_str(&mm.full_name);
        w.write_u32(mm.world_id);
        w.write_str(&mm.world_edid);
        w.write_f32x3(mm.pos);
        w.write_f32(mm.rot_z);
        w.write_u8(mm.flags);
        w.write_u16(mm.marker_type);
    }

    // 57. Engine Stage 2 (Pack v14): `AMEF` Ammo Effects
    let keys = sorted_keys(&esm.ammo_effects);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let ae = &esm.ammo_effects[&k];
        w.write_u32(ae.form_id);
        w.write_str(&ae.edid);
        w.write_str(&ae.full_name);
        w.write_u32(ae.type_code);
        w.write_u32(ae.operation);
        w.write_f32(ae.value);
    }

    // 58. Engine Stage 2 (Pack v14): Full `FACT` records (`FULL` + flags + `XNAM` reactions)
    let keys = sorted_keys(&esm.faction_records);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let f = &esm.faction_records[&k];
        w.write_u32(f.form_id);
        w.write_str(&f.edid);
        w.write_str(&f.full_name);
        w.write_u32(f.flags);
        w.write_u32(f.reactions.len() as u32);
        for rx in &f.reactions {
            w.write_u32(rx.faction_id);
            w.write_i32(rx.modifier);
            w.write_u32(rx.group_combat_reaction);
        }
    }

    // 59. Engine Stage 4 (Pack v16): `CSNO` Casino Data
    let keys = sorted_keys(&esm.casinos);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let c = &esm.casinos[&k];
        w.write_u32(c.form_id);
        w.write_str(&c.edid);
        w.write_str(&c.full_name);
        w.write_f32(c.decks_shuffle_percent);
        w.write_f32(c.blackjack_payout_ratio);
        for &stop in &c.slot_reel_stops {
            w.write_u32(stop);
        }
        w.write_u32(c.number_of_decks);
        w.write_u32(c.max_winnings);
        w.write_opt_u32(c.chip_form_id);
        w.write_opt_u32(c.winnings_quest_id);
        w.write_u32(c.flags);
    }

    // 60. Engine Stage 4 (Pack v16): `CCRD` Caravan Cards
    let keys = sorted_keys(&esm.caravan_cards);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let card = &esm.caravan_cards[&k];
        w.write_u32(card.form_id);
        w.write_str(&card.edid);
        w.write_str(&card.full_name);
        w.write_u8(card.suit);
        w.write_u8(card.value);
        w.write_u32(card.cap_value);
    }

    // 61. Engine Stage 4 (Pack v16): `CDCK` Caravan Decks
    let keys = sorted_keys(&esm.caravan_decks);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let deck = &esm.caravan_decks[&k];
        w.write_u32(deck.form_id);
        w.write_str(&deck.edid);
        w.write_str(&deck.full_name);
        w.write_u32(deck.card_ids.len() as u32);
        for &cid in &deck.card_ids {
            w.write_u32(cid);
        }
        w.write_u32(deck.declared_count);
    }

    // 62. Engine Stage 4 (Pack v16): `CMNY` Currencies
    let keys = sorted_keys(&esm.currencies);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let cur = &esm.currencies[&k];
        w.write_u32(cur.form_id);
        w.write_str(&cur.edid);
        w.write_str(&cur.full_name);
        w.write_u32(cur.cap_value);
    }

    // 63. Engine Phase B3 (Pack v19): `XESP` enable-parent links & `InitiallyDisabled` ref IDs
    let keys = sorted_keys(&esm.enable_parents);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let (parent_id, opposite) = esm.enable_parents[&k];
        w.write_u32(k);
        w.write_u32(parent_id);
        w.write_bool(opposite);
    }
    let mut init_dis: Vec<u32> = esm.initially_disabled_refs.iter().copied().collect();
    init_dis.sort_unstable();
    write_u32_vec(&mut w, &init_dis);

    // 64..75. Milestone M7a (Pack v21): 12 core ESM record tables
    // 64. `REGN` Regions
    let keys = sorted_keys(&esm.regions);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let rg = &esm.regions[&k];
        w.write_u32(rg.form_id);
        w.write_str(&rg.edid);
        w.write_bytes(&rg.map_color);
        w.write_opt_u32(rg.world_id);
        w.write_str(&rg.icon);
        w.write_u32(rg.areas.len() as u32);
        for a in &rg.areas {
            w.write_u32(a.edge_falloff);
            w.write_u32(a.vertices.len() as u32);
            for &(x, y) in &a.vertices {
                w.write_f32(x);
                w.write_f32(y);
            }
        }
        w.write_str(&rg.map_name);
        w.write_u8(rg.map_name_priority);
        w.write_u32(rg.weathers.len() as u32);
        for we in &rg.weathers {
            w.write_u32(we.weather_id);
            w.write_u32(we.chance);
            w.write_opt_u32(we.global_id);
            w.write_u8(we.priority);
            w.write_u8(we.flags);
        }
        w.write_u8(rg.weather_priority);
        w.write_u32(rg.sounds.len() as u32);
        for se in &rg.sounds {
            w.write_u32(se.sound_id);
            w.write_u32(se.flags);
            w.write_u32(se.chance);
            w.write_u8(se.priority);
        }
        w.write_u8(rg.sound_priority);
        w.write_opt_u32(rg.inc_music_id);
        w.write_opt_u32(rg.battle_music_id);
        write_u32_vec(&mut w, &rg.imposter_refs);
        w.write_u32(rg.object_count);
        w.write_u8(rg.priority);
    }

    // 65. `NAVI` Navigation Mesh Info Map
    match esm.navmesh_info.as_ref() {
        Some(nv) => {
            w.write_u8(1);
            w.write_u32(nv.version);
            w.write_u32(nv.infos.len() as u32);
            for info in &nv.infos {
                w.write_u32(info.flags);
                w.write_u32(info.navmesh_id);
                w.write_u32(info.location_id);
                w.write_i16(info.grid_x);
                w.write_i16(info.grid_y);
                w.write_f32x3(info.pos);
            }
            w.write_u32(nv.conns.len() as u32);
            for cn in &nv.conns {
                w.write_u32(cn.navmesh_id);
                write_u32_vec(&mut w, &cn.connected);
                write_u32_vec(&mut w, &cn.preferred);
                write_u32_vec(&mut w, &cn.doors);
            }
        }
        None => w.write_u8(0),
    }

    // 66. `LGTM` Lighting Templates
    let keys = sorted_keys(&esm.lighting_templates);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let lt = &esm.lighting_templates[&k];
        w.write_u32(lt.form_id);
        w.write_str(&lt.edid);
        write_cell_lighting_full(&mut w, lt.lighting);
    }

    // 67. `WATR` Water Types
    let keys = sorted_keys(&esm.waters);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let wt = &esm.waters[&k];
        w.write_u32(wt.form_id);
        w.write_str(&wt.edid);
        w.write_str(&wt.full_name);
        w.write_str(&wt.noise_tex);
        w.write_u8(wt.opacity);
        w.write_u8(wt.flags);
        w.write_u8(wt.material);
        w.write_opt_u32(wt.ambient_sound_id);
        w.write_opt_u32(wt.actor_effect_id);
        for v in wt.variant_ids {
            w.write_opt_u32(v);
        }
        w.write_u16(wt.damage_per_sec);
        w.write_bytes(&wt.shallow_color);
        w.write_bytes(&wt.deep_color);
        w.write_bytes(&wt.reflection_color);
        w.write_f32(wt.fog_near);
        w.write_f32(wt.fog_far);
    }

    // 68. `PWAT` Placeable Waters
    let keys = sorted_keys(&esm.placeable_waters);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let pw = &esm.placeable_waters[&k];
        w.write_u32(pw.form_id);
        w.write_str(&pw.edid);
        for b in pw.obnd {
            w.write_i16(b);
        }
        w.write_opt_str(pw.model.as_deref());
        w.write_u32(pw.flags);
        w.write_opt_u32(pw.water_id);
    }

    // 69. `CHAL` Challenges
    let keys = sorted_keys(&esm.challenges);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let ch = &esm.challenges[&k];
        w.write_u32(ch.form_id);
        w.write_str(&ch.edid);
        w.write_str(&ch.full_name);
        w.write_str(&ch.desc);
        w.write_opt_u32(ch.script_id);
        w.write_u32(ch.chal_type);
        w.write_u32(ch.threshold);
        w.write_u32(ch.flags);
        w.write_u32(ch.interval);
        w.write_u16(ch.value1);
        w.write_u16(ch.value2);
        w.write_u32(ch.value3);
        w.write_opt_u32(ch.dep_form_id);
        w.write_opt_u32(ch.dep_form2_id);
    }

    // 70. `CHIP` Casino Chips
    let keys = sorted_keys(&esm.chips);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let cp = &esm.chips[&k];
        w.write_u32(cp.form_id);
        w.write_str(&cp.edid);
        w.write_str(&cp.full_name);
        for b in cp.obnd {
            w.write_i16(b);
        }
        w.write_opt_str(cp.model.as_deref());
        w.write_str(&cp.icon);
    }

    // 71. `CLAS` NPC Classes
    let keys = sorted_keys(&esm.classes);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let cl = &esm.classes[&k];
        w.write_u32(cl.form_id);
        w.write_str(&cl.edid);
        w.write_str(&cl.full_name);
        w.write_str(&cl.desc);
        for ts in cl.tag_skills {
            w.write_i32(ts);
        }
        w.write_u32(cl.flags);
        w.write_u32(cl.services);
        w.write_i8(cl.teaches);
        w.write_u8(cl.max_training_level);
        w.write_bytes(&cl.attributes);
    }

    // 72. `AVIF` Actor Value Infos
    let keys = sorted_keys(&esm.actor_value_infos);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let av = &esm.actor_value_infos[&k];
        w.write_u32(av.form_id);
        w.write_str(&av.edid);
        w.write_str(&av.full_name);
        w.write_str(&av.desc);
        w.write_str(&av.abbreviation);
        w.write_str(&av.icon);
    }

    // 73. `MICN` Menu Icons
    let keys = sorted_keys(&esm.menu_icons);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let mi = &esm.menu_icons[&k];
        w.write_u32(mi.form_id);
        w.write_str(&mi.edid);
        w.write_str(&mi.icon);
    }

    // 74. `IPCT` Impacts
    let keys = sorted_keys(&esm.impacts);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let ip = &esm.impacts[&k];
        w.write_u32(ip.form_id);
        w.write_str(&ip.edid);
        w.write_opt_str(ip.model.as_deref());
        w.write_f32(ip.effect_duration);
        w.write_u32(ip.effect_orientation);
        w.write_f32(ip.angle_threshold);
        w.write_f32(ip.placement_radius);
        w.write_u32(ip.sound_level);
        w.write_u32(ip.flags);
        match ip.decal {
            Some(d) => {
                w.write_u8(1);
                w.write_f32(d.min_width);
                w.write_f32(d.max_width);
                w.write_f32(d.min_height);
                w.write_f32(d.max_height);
                w.write_f32(d.depth);
                w.write_f32(d.shininess);
                w.write_f32(d.parallax_scale);
                w.write_u8(d.parallax_passes);
                w.write_u8(d.flags);
                w.write_bytes(&d.color);
            }
            None => w.write_u8(0),
        }
        w.write_opt_u32(ip.texture_set_id);
        w.write_opt_u32(ip.sound_id);
        w.write_opt_u32(ip.sound2_id);
    }

    // 75. `IPDS` Impact Data Sets
    let keys = sorted_keys(&esm.impact_data_sets);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let ds = &esm.impact_data_sets[&k];
        w.write_u32(ds.form_id);
        w.write_str(&ds.edid);
        for slot in ds.impact_ids {
            w.write_opt_u32(slot);
        }
    }

    // 76. `RGDL` Ragdolls (Pack v23+)
    let keys = sorted_keys(&esm.ragdolls);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let rg = &esm.ragdolls[&k];
        w.write_u32(rg.form_id);
        w.write_str(&rg.edid);
        w.write_u32(rg.version);
        w.write_u32(rg.num_bones);
        w.write_u32(rg.unused_data);
        w.write_u8(rg.feedback_type);
        w.write_u8(rg.foot_ik);
        w.write_u8(rg.look_ik);
        w.write_u8(rg.grab_ik);
        w.write_u8(rg.match_pose);
        w.write_u8(rg.unused_byte);
        w.write_opt_u32(rg.actor_base_id);
        w.write_opt_u32(rg.body_part_data_id);
        w.write_u32(rg.feedback_data.len() as u32);
        for &v in &rg.feedback_data {
            w.write_f32(v);
        }
        w.write_u32(rg.pose_matching_data.len() as u32);
        for &v in &rg.pose_matching_data {
            w.write_f32(v);
        }
        w.write_u32(rg.dynamic_bone_bytes.len() as u32);
        w.write_bytes(&rg.dynamic_bone_bytes);
        w.write_opt_str(rg.death_pose_path.as_deref());
    }

    // 77. `IDLM` Idle Markers (Pack v23+)
    let keys = sorted_keys(&esm.idle_markers);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let im = &esm.idle_markers[&k];
        w.write_u32(im.form_id);
        w.write_str(&im.edid);
        w.write_u8(im.flags);
        w.write_f32(im.idle_timer);
        write_u32_vec(&mut w, &im.idle_ids);
    }

    // 78. `TACT` Talking Activators & persistent `XRDO` radio transmitters (Pack v24+)
    let keys = sorted_keys(&esm.talking_activators);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let t = &esm.talking_activators[&k];
        w.write_u32(t.form_id);
        w.write_str(&t.edid);
        w.write_str(&t.name);
        w.write_opt_str(t.model.as_deref());
        w.write_opt_u32(t.voice_type_id);
        w.write_opt_u32(t.loop_sound_id);
        w.write_opt_u32(t.radio_template_id);
        w.write_opt_u32(t.script_id);
    }
    w.write_u32(esm.radio_transmitters.len() as u32);
    for rt in &esm.radio_transmitters {
        w.write_u32(rt.refr_id);
        w.write_u32(rt.base_id);
        w.write_u32(rt.world_or_cell_id);
        w.write_f32x3(rt.pos);
        w.write_f32(rt.radius);
        w.write_u8(rt.broadcast_type);
        w.write_f32(rt.static_pct);
        w.write_str(&rt.name);
        w.write_opt_u32(rt.voice_type_id);
        w.write_bool(rt.initially_disabled);
    }

    // 79. `NOTE` Notes (Pack v25+)
    let note_keys = sorted_keys(&esm.notes);
    w.write_u32(note_keys.len() as u32);
    for k in note_keys {
        let note = &esm.notes[&k];
        w.write_u32(note.form_id);
        w.write_str(&note.edid);
        w.write_str(&note.full_name);
        w.write_u8(note.note_type);
        w.write_str(&note.text);
        w.write_opt_u32(note.tnam_form_id);
    }

    // 80. `EFSH` Effect Shaders (Pack v27+)
    let efsh_keys = sorted_keys(&esm.effect_shaders);
    w.write_u32(efsh_keys.len() as u32);
    for k in efsh_keys {
        let ef = &esm.effect_shaders[&k];
        w.write_u32(ef.form_id);
        w.write_str(&ef.edid);
        w.write_u32(ef.flags);
        w.write_bytes(&ef.fill_color);
        w.write_f32(ef.fill_alpha_ratio);
        w.write_bytes(&ef.edge_color);
        w.write_f32(ef.edge_alpha_ratio);
        w.write_f32(ef.edge_falloff);
        w.write_f32(ef.pulse_freq);
    }

    // 81. `GRAS` Procedural Grass (Pack v28+)
    let gras_keys = sorted_keys(&esm.grasses);
    w.write_u32(gras_keys.len() as u32);
    for k in gras_keys {
        let g = &esm.grasses[&k];
        w.write_u32(g.form_id);
        w.write_str(&g.edid);
        w.write_opt_str(g.model.as_deref());
        w.write_u8(g.density);
        w.write_u8(g.min_slope);
        w.write_u8(g.max_slope);
        w.write_u16(g.units_from_water);
        w.write_u32(g.units_from_water_type);
        w.write_f32(g.position_range);
        w.write_f32(g.height_range);
        w.write_f32(g.color_range);
        w.write_f32(g.wave_period);
        w.write_u8(g.flags);
    }

    // 82. `CAMS` Camera Shots (Pack v28+)
    let cams_keys = sorted_keys(&esm.camera_shots);
    w.write_u32(cams_keys.len() as u32);
    for k in cams_keys {
        let c = &esm.camera_shots[&k];
        w.write_u32(c.form_id);
        w.write_str(&c.edid);
        w.write_u32(c.action);
        w.write_u32(c.location);
        w.write_u32(c.target);
        w.write_u32(c.flags);
        w.write_f32(c.player_time_mult);
        w.write_f32(c.target_time_mult);
        w.write_f32(c.global_time_mult);
        w.write_f32(c.max_time);
        w.write_f32(c.min_time);
        w.write_f32(c.target_pct_between_actors);
    }

    // 83. `CPTH` Camera Paths (Pack v28+)
    let cpth_keys = sorted_keys(&esm.camera_paths);
    w.write_u32(cpth_keys.len() as u32);
    for k in cpth_keys {
        let cp = &esm.camera_paths[&k];
        w.write_u32(cp.form_id);
        w.write_str(&cp.edid);
        write_conditions(&mut w, &cp.conditions);
        w.write_u8(cp.camera_zoom);
        write_u32_vec(&mut w, &cp.shot_ids);
    }

    // 84. `ADDN` Addon Nodes (Pack v28+)
    let addn_keys = sorted_keys(&esm.addon_nodes);
    w.write_u32(addn_keys.len() as u32);
    for k in addn_keys {
        let a = &esm.addon_nodes[&k];
        w.write_u32(a.form_id);
        w.write_str(&a.edid);
        w.write_opt_str(a.model.as_deref());
        w.write_i32(a.node_index);
        w.write_opt_u32(a.sound_id);
        w.write_u16(a.master_particle_cap);
        w.write_u16(a.flags);
    }

    // 85. `LSCT` Loading Screen Types (Pack v28+)
    let lsct_keys = sorted_keys(&esm.loading_screen_types);
    w.write_u32(lsct_keys.len() as u32);
    for k in lsct_keys {
        let l = &esm.loading_screen_types[&k];
        w.write_u32(l.form_id);
        w.write_str(&l.edid);
        w.write_u32(l.screen_type);
        w.write_u32(l.data_len);
    }

    // 86. Loaded plugin list (Pack v29+)
    w.write_u32(esm.loaded_plugins.len() as u32);
    for p in &esm.loaded_plugins {
        w.write_str(p);
    }

    // 87..90. `HUNG` / `DEHY` / `SLPD` / `RADS` need stage tables (Pack v29+)
    write_need_stage_table(&mut w, &esm.hunger_stages);
    write_need_stage_table(&mut w, &esm.dehydration_stages);
    write_need_stage_table(&mut w, &esm.sleep_stages);
    write_need_stage_table(&mut w, &esm.radiation_stages);

    // 91. `ECZN` Encounter Zones (Pack v29+)
    let eczn_keys = sorted_keys(&esm.encounter_zones);
    w.write_u32(eczn_keys.len() as u32);
    for k in eczn_keys {
        let ez = &esm.encounter_zones[&k];
        w.write_u32(ez.form_id);
        w.write_str(&ez.edid);
        w.write_opt_u32(ez.owner_id);
        w.write_u8(ez.rank as u8);
        w.write_u8(ez.min_level as u8);
        w.write_u8(ez.flags);
    }

    // 92. `DOBJ` Default Objects singleton (Pack v29+)
    match &esm.default_objects {
        Some(dobj) => {
            w.write_u8(1);
            w.write_u32(dobj.form_id);
            w.write_str(&dobj.edid);
            write_u32_vec(&mut w, &dobj.slots);
        }
        None => w.write_u8(0),
    }

    // 93. `DEBR` Debris chunks (Pack v29+)
    let debr_keys = sorted_keys(&esm.debris);
    w.write_u32(debr_keys.len() as u32);
    for k in debr_keys {
        let db = &esm.debris[&k];
        w.write_u32(db.form_id);
        w.write_str(&db.edid);
        w.write_u32(db.models.len() as u32);
        for m in &db.models {
            w.write_u8(m.pct);
            w.write_str(&m.model);
            w.write_bool(m.has_collision);
        }
    }

    // 94. `MSET` Media Sets (Pack v29+)
    let mset_keys = sorted_keys(&esm.media_sets);
    w.write_u32(mset_keys.len() as u32);
    for k in mset_keys {
        let ms = &esm.media_sets[&k];
        w.write_u32(ms.form_id);
        w.write_str(&ms.edid);
        w.write_str(&ms.full_name);
        w.write_u32(ms.set_type);
        for t in &ms.tracks {
            w.write_opt_str(t.as_deref());
        }
        for &db in &ms.track_db {
            w.write_f32(db);
        }
        w.write_u8(ms.flags);
        w.write_f32(ms.min_time);
        w.write_f32(ms.max_time);
        w.write_f32(ms.fade_time);
        w.write_opt_u32(ms.intro_sound_id);
        w.write_opt_u32(ms.outro_sound_id);
    }

    // 95. `ALOC` Media Location Controllers (Pack v29+)
    let aloc_keys = sorted_keys(&esm.media_location_controllers);
    w.write_u32(aloc_keys.len() as u32);
    for k in aloc_keys {
        let al = &esm.media_location_controllers[&k];
        w.write_u32(al.form_id);
        w.write_str(&al.edid);
        w.write_str(&al.full_name);
        w.write_u32(al.flags);
        write_u32_vec(&mut w, &al.neutral_sets);
        write_u32_vec(&mut w, &al.ally_sets);
        write_u32_vec(&mut w, &al.friend_sets);
        write_u32_vec(&mut w, &al.enemy_sets);
        write_u32_vec(&mut w, &al.location_sets);
        write_u32_vec(&mut w, &al.battle_sets);
        write_u32_vec(&mut w, &al.conditional_factions);
    }

    // 96. `ASPC` Acoustic Spaces (Pack v29+)
    let aspc_keys = sorted_keys(&esm.acoustic_spaces);
    w.write_u32(aspc_keys.len() as u32);
    for k in aspc_keys {
        let sp = &esm.acoustic_spaces[&k];
        w.write_u32(sp.form_id);
        w.write_str(&sp.edid);
        w.write_opt_u32(sp.dawn_sound_id);
        w.write_opt_u32(sp.afternoon_sound_id);
        w.write_opt_u32(sp.dusk_sound_id);
        w.write_opt_u32(sp.night_sound_id);
        w.write_opt_u32(sp.walla_sound_id);
        w.write_u32(sp.walla_trigger_count);
        w.write_opt_u32(sp.region_id);
        w.write_u32(sp.env_type);
        w.write_bool(sp.is_interior);
    }

    // 97. `ANIO` Animated Objects (Pack v29+)
    let anio_keys = sorted_keys(&esm.anim_objects);
    w.write_u32(anio_keys.len() as u32);
    for k in anio_keys {
        let an = &esm.anim_objects[&k];
        w.write_u32(an.form_id);
        w.write_str(&an.edid);
        w.write_opt_str(an.model.as_deref());
        w.write_opt_u32(an.idle_id);
    }

    // 98. `INGR` Ingredients (Pack v29+)
    let ingr_keys = sorted_keys(&esm.ingredients);
    w.write_u32(ingr_keys.len() as u32);
    for k in ingr_keys {
        let ig = &esm.ingredients[&k];
        w.write_u32(ig.form_id);
        w.write_str(&ig.edid);
        w.write_str(&ig.full_name);
        w.write_opt_str(ig.model.as_deref());
        w.write_f32(ig.weight);
        w.write_u32(ig.value);
        w.write_u8(ig.flags);
        w.write_u32(ig.effects.len() as u32);
        for ef in &ig.effects {
            w.write_u32(ef.mgef_id);
            w.write_f32(ef.magnitude);
            w.write_u32(ef.area);
            w.write_u32(ef.duration);
            w.write_i32(ef.actor_value);
        }
    }

    // 99. Milestone M12 (Pack v32): actor base stats, `WEAP` combat data, `LVLI` counts/flags,
    //     `ACHR::XMRC` merchant chests.
    write_m12_extension(&mut w, esm);

    // Preserve both known values of RACE child status. Absent means unknown.
    w.write_u32(esm.race_is_child.len() as u32);
    for id in sorted_keys(&esm.race_is_child) {
        w.write_u32(id);
        w.write_u8(u8::from(esm.race_is_child[&id]));
    }
    // v34: leave the existing NPC_/CREA and cell layouts intact. Store direct
    // links, not resolved drops, so template overrides and LVLI remain live.
    w.write_u32(esm.actor_death_items.len() as u32);
    for actor in sorted_keys(&esm.actor_death_items) {
        w.write_u32(actor);
        w.write_u32(esm.actor_death_items[&actor]);
    }
    if !dialogue.emotions.is_empty() {
        w.write_bytes(EMOTION_MAGIC);
        w.write_u32(dialogue.emotions.len() as u32);
        for (&(id, number), emotion) in &dialogue.emotions {
            w.write_u32(id);
            w.write_u8(number);
            w.write_u8(emotion.kind);
            w.write_i32(emotion.value);
            w.write_u8(u8::from(emotion.use_animation));
        }
    }
    let mut landings: Vec<(u32, [f32; 3], Option<f32>)> = esm
        .map_markers
        .iter()
        .filter_map(|mm| mm.travel_pos.map(|p| (mm.form_id, p, mm.travel_rot_z)))
        .collect();
    if !landings.is_empty() {
        landings.sort_by_key(|&(id, _, _)| id);
        w.write_bytes(LANDING_MAGIC);
        w.write_u32(landings.len() as u32);
        for (id, pos, rot_z) in landings {
            w.write_u32(id);
            w.write_f32x3(pos);
            w.write_u8(u8::from(rot_z.is_some()));
            w.write_f32(rot_z.unwrap_or(0.0));
        }
    }
    w.into_bytes()
}

fn write_actor_stats(w: &mut BinWriter, s: &ActorBaseStats) {
    w.write_bytes(&s.special);
    w.write_bytes(&s.skills);
    w.write_u16(s.fatigue);
    w.write_u16(s.barter_gold);
    w.write_u16(s.calc_min_level);
    w.write_u16(s.calc_max_level);
    w.write_u16(s.speed_mult);
    w.write_f32(s.karma);
    w.write_i16(s.disposition_base);
    w.write_u16(s.template_flags);
    w.write_bytes(&[
        s.confidence,
        s.energy,
        s.responsibility,
        s.mood,
        s.assistance,
        s.aggro_radius_behavior,
    ]);
    w.write_i32(s.aggro_radius);
    w.write_bytes(&[s.creature_type, s.combat_skill, s.magic_skill, s.stealth_skill]);
}

fn read_actor_stats(r: &mut BinReader<'_>) -> Result<ActorBaseStats> {
    let special = r.read_array::<7>()?;
    let skills = r.read_array::<14>()?;
    let fatigue = r.read_u16()?;
    let barter_gold = r.read_u16()?;
    let calc_min_level = r.read_u16()?;
    let calc_max_level = r.read_u16()?;
    let speed_mult = r.read_u16()?;
    let karma = r.read_f32()?;
    let disposition_base = r.read_i16()?;
    let template_flags = r.read_u16()?;
    let ai = r.read_array::<6>()?;
    let aggro_radius = r.read_i32()?;
    let ct = r.read_array::<4>()?;
    Ok(ActorBaseStats {
        parsed: true,
        special,
        skills,
        fatigue,
        barter_gold,
        calc_min_level,
        calc_max_level,
        speed_mult,
        karma,
        disposition_base,
        template_flags,
        confidence: ai[0],
        energy: ai[1],
        responsibility: ai[2],
        mood: ai[3],
        assistance: ai[4],
        aggro_radius_behavior: ai[5],
        aggro_radius,
        creature_type: ct[0],
        combat_skill: ct[1],
        magic_skill: ct[2],
        stealth_skill: ct[3],
    })
}

fn write_m12_extension(w: &mut BinWriter, esm: &EsmIndex) {
    let npc_keys: Vec<u32> = sorted_keys(&esm.npcs)
        .into_iter()
        .filter(|k| esm.npcs[k].stats.parsed)
        .collect();
    w.write_u32(npc_keys.len() as u32);
    for k in npc_keys {
        w.write_u32(k);
        write_actor_stats(w, &esm.npcs[&k].stats);
    }
    let crea_keys: Vec<u32> = sorted_keys(&esm.creatures)
        .into_iter()
        .filter(|k| esm.creatures[k].stats.parsed)
        .collect();
    w.write_u32(crea_keys.len() as u32);
    for k in crea_keys {
        w.write_u32(k);
        write_actor_stats(w, &esm.creatures[&k].stats);
    }
    let weap_keys: Vec<u32> = sorted_keys(&esm.weapons)
        .into_iter()
        .filter(|k| esm.weapons[k].combat.parsed)
        .collect();
    w.write_u32(weap_keys.len() as u32);
    for k in weap_keys {
        let c = &esm.weapons[&k].combat;
        w.write_u32(k);
        w.write_bytes(&[c.flags1, c.ammo_use, c.vats_to_hit, c.projectile_count]);
        w.write_f32(c.min_range);
        w.write_f32(c.max_range);
        w.write_u32(c.flags2);
        w.write_f32(c.anim_attack_mult);
        w.write_f32(c.auto_fire_rate);
        w.write_f32(c.ap_override);
        w.write_f32(c.anim_reload_time);
        w.write_i32(c.skill_av);
        w.write_f32(c.limb_damage_mult);
        w.write_i32(c.resist_av);
        w.write_f32(c.semi_auto_delay_min);
        w.write_f32(c.semi_auto_delay_max);
        w.write_u32(c.strength_req);
        w.write_u32(c.skill_req);
    }
    let lvli_keys = sorted_keys(&esm.leveled_items);
    w.write_u32(lvli_keys.len() as u32);
    for k in lvli_keys {
        let l = &esm.leveled_items[&k];
        w.write_u32(k);
        w.write_u8(l.flags);
        w.write_u8(l.chance_none);
        w.write_u32(l.entry_counts.len() as u32);
        for &c in &l.entry_counts {
            w.write_u16(c);
        }
    }
    let mut mc: Vec<(u32, (u32, u32))> = esm.merchant_containers.iter().map(|(&a, &b)| (a, b)).collect();
    mc.sort_unstable();
    w.write_u32(mc.len() as u32);
    for (actor, (chest, base)) in mc {
        w.write_u32(actor);
        w.write_u32(chest);
        w.write_u32(base);
    }
}

/// Decoded Pack v32 M12 extension block.
#[derive(Default)]
struct M12Extension {
    npc_stats: Vec<(u32, ActorBaseStats)>,
    crea_stats: Vec<(u32, ActorBaseStats)>,
    weapon_combat: Vec<(u32, WeaponCombatData)>,
    lvli_extra: Vec<(u32, u8, u8, Vec<u16>)>,
    merchant_containers: HashMap<u32, (u32, u32)>,
}

fn read_m12_extension(r: &mut BinReader<'_>) -> Result<M12Extension> {
    let mut ext = M12Extension::default();
    let n = r.read_u32()? as usize;
    for _ in 0..n {
        let k = r.read_u32()?;
        ext.npc_stats.push((k, read_actor_stats(r)?));
    }
    let n = r.read_u32()? as usize;
    for _ in 0..n {
        let k = r.read_u32()?;
        ext.crea_stats.push((k, read_actor_stats(r)?));
    }
    let n = r.read_u32()? as usize;
    for _ in 0..n {
        let k = r.read_u32()?;
        let b = r.read_array::<4>()?;
        let c = WeaponCombatData {
            parsed: true,
            flags1: b[0],
            ammo_use: b[1],
            vats_to_hit: b[2],
            projectile_count: b[3],
            min_range: r.read_f32()?,
            max_range: r.read_f32()?,
            flags2: r.read_u32()?,
            anim_attack_mult: r.read_f32()?,
            auto_fire_rate: r.read_f32()?,
            ap_override: r.read_f32()?,
            anim_reload_time: r.read_f32()?,
            skill_av: r.read_i32()?,
            limb_damage_mult: r.read_f32()?,
            resist_av: r.read_i32()?,
            semi_auto_delay_min: r.read_f32()?,
            semi_auto_delay_max: r.read_f32()?,
            strength_req: r.read_u32()?,
            skill_req: r.read_u32()?,
        };
        ext.weapon_combat.push((k, c));
    }
    let n = r.read_u32()? as usize;
    for _ in 0..n {
        let k = r.read_u32()?;
        let flags = r.read_u8()?;
        let chance_none = r.read_u8()?;
        let cn = r.read_u32()? as usize;
        let mut counts = Vec::with_capacity(cn.min(4096));
        for _ in 0..cn {
            counts.push(r.read_u16()?);
        }
        ext.lvli_extra.push((k, flags, chance_none, counts));
    }
    let n = r.read_u32()? as usize;
    for _ in 0..n {
        let a = r.read_u32()?;
        let c = r.read_u32()?;
        let b = r.read_u32()?;
        ext.merchant_containers.insert(a, (c, b));
    }
    Ok(ext)
}

/// Write `index.obidx` to disk.
pub fn write_esm_index_file<P: AsRef<Path>>(esm: &EsmIndex, path: P) -> Result<usize> {
    let bytes = encode_esm_index(esm);
    if let Some(parent) = path.as_ref().parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path.as_ref(), &bytes)?;
    Ok(bytes.len())
}

/// Decode `index.obidx` bytes into an `EsmIndex` with pre-populated `DialogueDatabase`.
pub fn decode_esm_index(bytes: &[u8], fallback_esm_path: PathBuf) -> Result<EsmIndex> {
    let mut r = BinReader::new(bytes);
    let magic = r.read_array::<8>()?;
    if &magic != OBIDX_MAGIC {
        return Err(FormatError::InvalidData("bad .obidx magic".into()));
    }
    let version = r.read_u32()?;
    if !is_supported_pack_schema_version(version) {
        return Err(FormatError::Unsupported(format!(
            "unsupported .obidx schema version {version}"
        )));
    }
    let dial_grup = read_opt_span(&mut r)?;

    // 1. Base objects
    let n = r.read_u32()? as usize;
    let mut base_objects = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let sig = r.read_array::<4>()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let desc = r.read_str()?;
        let model = r.read_opt_str()?;
        let alt_textures = read_alt_textures(&mut r)?;
        let open_sound_id = r.read_opt_u32()?;
        let close_sound_id = r.read_opt_u32()?;
        let script_id = r.read_opt_u32()?;
        let furn_marker_flags = r.read_u32()?;
        base_objects.insert(
            form_id,
            BaseObject {
                form_id,
                sig,
                edid,
                full_name,
                desc,
                model,
                alt_textures,
                open_sound_id,
                close_sound_id,
                script_id,
                furn_marker_flags,
            },
        );
    }

    // 2. Sounds
    let n = r.read_u32()? as usize;
    let mut sounds = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let filename = r.read_str()?;
        let (min_atten_dist, max_atten_dist, freq_adj, flags, static_atten_cb, stop_time, start_time) =
            if version >= 24 {
                (
                    r.read_u8()?,
                    r.read_u8()?,
                    r.read_u8()? as i8,
                    r.read_u16()?,
                    r.read_u16()? as i16,
                    r.read_u8()?,
                    r.read_u8()?,
                )
            } else {
                (0, 0, 0, 0, 0, 0, 0)
            };
        sounds.insert(
            form_id,
            SoundRecord {
                form_id,
                edid,
                filename,
                min_atten_dist,
                max_atten_dist,
                freq_adj,
                flags,
                static_atten_cb,
                stop_time,
                start_time,
            },
        );
    }

    // 3. Lights
    let n = r.read_u32()? as usize;
    let mut lights = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let radius = r.read_f32()?;
        let color = r.read_f32x3()?;
        let flags = r.read_u32()?;
        let falloff = r.read_f32()?;
        let fade = r.read_f32()?;
        lights.insert(
            form_id,
            LightRecord {
                form_id,
                edid,
                radius,
                color,
                flags,
                falloff,
                fade,
            },
        );
    }

    // 4. NPCs
    let n = r.read_u32()? as usize;
    let mut npcs = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let is_female = r.read_bool()?;
        let acbs_flags = if version >= 19 {
            r.read_u32()?
        } else if is_female {
            openbryo_formats::esm::ACBS_FLAG_FEMALE
        } else {
            0
        };
        let level = r.read_i16()?;
        let base_health = r.read_i32()?;
        let aggression = r.read_u8()?;
        let services = r.read_u32()?;
        let race_id = r.read_opt_u32()?;
        let template_id = r.read_opt_u32()?;
        let voice_type_id = r.read_opt_u32()?;
        let hair_id = r.read_opt_u32()?;
        let hair_color = if r.read_u8()? != 0 {
            Some(r.read_array::<3>()?)
        } else {
            None
        };
        let eyes_id = r.read_opt_u32()?;
        let head_parts = read_u32_vec(&mut r)?;
        let skeleton_model = r.read_opt_str()?;
        let inventory = read_u32_vec(&mut r)?;
        let item_counts = read_u32_i32_vec(&mut r)?;
        let fn_len = r.read_u32()? as usize;
        let mut factions = Vec::with_capacity(fn_len);
        for _ in 0..fn_len {
            let fid = r.read_u32()?;
            let rank = r.read_u8()? as i8;
            factions.push((fid, rank));
        }
        let packages = read_u32_vec(&mut r)?;
        let script_id = r.read_opt_u32()?;
        let combat_style_id = r.read_opt_u32()?;
        let class_id = if version >= 21 { r.read_opt_u32()? } else { None };
        let starts_dead = if version >= 23 { r.read_u8()? != 0 } else { false };
        let repair_skill = if version >= 25 { r.read_u8()? } else { 0 };
        let (fggs, fgga, fgts) = if version >= 28 {
            let fg_mask = r.read_u8()?;
            let fggs = if (fg_mask & 1) != 0 {
                Some(read_quantized_fg::<50>(&mut r)?)
            } else {
                None
            };
            let fgga = if (fg_mask & 2) != 0 {
                Some(read_quantized_fg::<30>(&mut r)?)
            } else {
                None
            };
            let fgts = if (fg_mask & 4) != 0 {
                Some(read_quantized_fg::<50>(&mut r)?)
            } else {
                None
            };
            (fggs, fgga, fgts)
        } else {
            (None, None, None)
        };
        npcs.insert(
            form_id,
            NpcRecord {
                form_id,
                edid,
                full_name,
                is_female,
                acbs_flags,
                level,
                base_health,
                aggression,
                services,
                race_id,
                template_id,
                voice_type_id,
                hair_id,
                hair_color,
                eyes_id,
                head_parts,
                skeleton_model,
                inventory,
                item_counts,
                factions,
                packages,
                script_id,
                combat_style_id,
                class_id,
                starts_dead,
                repair_skill,
                fggs,
                fgga,
                fgts,
                stats: Default::default(),
            },
        );
    }

    // 5. Creatures
    let n = r.read_u32()? as usize;
    let mut creatures = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let skeleton_model = r.read_opt_str()?;
        let mp_len = r.read_u32()? as usize;
        let mut model_parts = Vec::with_capacity(mp_len);
        for _ in 0..mp_len {
            model_parts.push(r.read_str()?);
        }
        let template_id = r.read_opt_u32()?;
        let voice_type_id = r.read_opt_u32()?;
        let base_scale = r.read_f32()?;
        let acbs_flags = if version >= 19 { r.read_u32()? } else { 0 };
        let level = r.read_i16()?;
        let health = r.read_u16()?;
        let attack_damage = r.read_i16()?;
        let aggression = r.read_u8()?;
        let inventory = read_u32_i32_vec(&mut r)?;
        let fn_len = r.read_u32()? as usize;
        let mut factions = Vec::with_capacity(fn_len);
        for _ in 0..fn_len {
            let fid = r.read_u32()?;
            let rank = r.read_u8()? as i8;
            factions.push((fid, rank));
        }
        let packages = read_u32_vec(&mut r)?;
        let script_id = r.read_opt_u32()?;
        let combat_style_id = r.read_opt_u32()?;
        let body_part_data_id = r.read_opt_u32()?;
        let (kffz, cscr, starts_dead) = if version >= 23 {
            let kn = r.read_u32()? as usize;
            let mut kv = Vec::with_capacity(kn.min(256));
            for _ in 0..kn {
                kv.push(r.read_str()?);
            }
            let cs = r.read_opt_u32()?;
            let sd = r.read_u8()? != 0;
            (kv, cs, sd)
        } else {
            (Vec::new(), None, false)
        };
        creatures.insert(
            form_id,
            CreaRecord {
                form_id,
                edid,
                full_name,
                skeleton_model,
                model_parts,
                template_id,
                voice_type_id,
                base_scale,
                acbs_flags,
                level,
                health,
                attack_damage,
                aggression,
                inventory,
                factions,
                packages,
                script_id,
                combat_style_id,
                body_part_data_id,
                kffz,
                cscr,
                starts_dead,
                stats: Default::default(),
            },
        );
    }

    // 6. Races
    let n = r.read_u32()? as usize;
    let mut races = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let male = read_race_parts(&mut r)?;
        let female = read_race_parts(&mut r)?;
        races.insert(
            form_id,
            RaceRecord {
                form_id,
                edid,
                male,
                female,
            },
        );
    }

    // 7. Armors
    let n = r.read_u32()? as usize;
    let mut armors = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let biped_flags = r.read_u32()?;
        let male_model = r.read_opt_str()?;
        let female_model = r.read_opt_str()?;
        let world_model = r.read_opt_str()?;
        let male_alt_textures = read_alt_textures(&mut r)?;
        let female_alt_textures = read_alt_textures(&mut r)?;
        let value = r.read_i32()?;
        let health = r.read_i32()?;
        let weight = r.read_f32()?;
        let ar = r.read_i16()?;
        let dt = r.read_f32()?;
        let enchantment_id = r.read_opt_u32()?;
        let repair_list_id = r.read_opt_u32()?;
        let script_id = if version >= 14 {
            r.read_opt_u32()?
        } else {
            base_objects.get(&form_id).and_then(|b| b.script_id)
        };
        let biped_model_list_id = if version >= 26 {
            r.read_opt_u32()?
        } else {
            None
        };
        armors.insert(
            form_id,
            ArmorRecord {
                form_id,
                edid,
                full_name,
                biped_flags,
                male_model,
                female_model,
                world_model,
                male_alt_textures,
                female_alt_textures,
                value,
                health,
                weight,
                ar,
                dt,
                enchantment_id,
                repair_list_id,
                script_id,
                biped_model_list_id,
            },
        );
    }

    // 8. Weapons
    let n = r.read_u32()? as usize;
    let mut weapons = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let model = r.read_opt_str()?;
        let ammo_id = r.read_opt_u32()?;
        let value = r.read_i32()?;
        let health = r.read_i32()?;
        let weight = r.read_f32()?;
        let base_damage = r.read_u16()?;
        let clip_size = r.read_u8()?;
        let anim_type = r.read_u32()?;
        let anim_mult = r.read_f32()?;
        let reach = r.read_f32()?;
        let min_spread = r.read_f32()?;
        let spread = r.read_f32()?;
        let fire_sound_id = r.read_opt_u32()?;
        let dry_fire_sound_id = r.read_opt_u32()?;
        let equip_sound_id = r.read_opt_u32()?;
        let projectile_id = r.read_opt_u32()?;
        let enchantment_id = r.read_opt_u32()?;
        let repair_list_id = r.read_opt_u32()?;
        let crit_damage = r.read_i16()?;
        let crit_mult = r.read_f32()?;
        let mut mod_ids = [None; 3];
        let mut mod_effects = [(0u32, 0.0f32); 3];
        if version >= 14 {
            for i in 0..3 {
                mod_ids[i] = r.read_opt_u32()?;
                let code = r.read_u32()?;
                let val = r.read_f32()?;
                mod_effects[i] = (code, val);
            }
        }
        let impact_data_set_id = if version >= 21 { r.read_opt_u32()? } else { None };
        let (first_person_model_id, reload_anim, attack_anim, fire_rate, embedded_ammo) =
            if version >= 23 {
                let fp = r.read_opt_u32()?;
                let ra = r.read_u8()?;
                let aa = r.read_u8()?;
                let fr = r.read_f32()?;
                let ea = if r.read_u8()? != 0 {
                    Some(r.read_u16()?)
                } else {
                    None
                };
                (fp, ra, aa, fr, ea)
            } else {
                (None, 0, 255, 0.0, None)
            };
        weapons.insert(
            form_id,
            WeaponRecord {
                form_id,
                edid,
                full_name,
                model,
                ammo_id,
                value,
                health,
                weight,
                base_damage,
                clip_size,
                anim_type,
                anim_mult,
                reach,
                min_spread,
                spread,
                fire_sound_id,
                dry_fire_sound_id,
                equip_sound_id,
                projectile_id,
                enchantment_id,
                repair_list_id,
                crit_damage,
                crit_mult,
                mod_ids,
                mod_effects,
                impact_data_set_id,
                first_person_model_id,
                reload_anim,
                attack_anim,
                fire_rate,
                embedded_ammo,
                combat: Default::default(),
            },
        );
    }

    // 9. Alchs
    let n = r.read_u32()? as usize;
    let mut alchs = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let model = r.read_opt_str()?;
        let weight = r.read_f32()?;
        let value = r.read_i32()?;
        let heal_hp = r.read_f32()?;
        let rad_delta = r.read_f32()?;
        let enit_flags = r.read_u32()?;
        let addiction_id = r.read_opt_u32()?;
        let addiction_chance = r.read_f32()?;
        let withdrawal_effect_id = r.read_opt_u32()?;
        alchs.insert(
            form_id,
            AlchRecord {
                form_id,
                edid,
                full_name,
                model,
                weight,
                value,
                heal_hp,
                rad_delta,
                enit_flags,
                addiction_id,
                addiction_chance,
                withdrawal_effect_id,
            },
        );
    }

    // 10. Ammos
    let n = r.read_u32()? as usize;
    let mut ammos = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let short_name = r.read_str()?;
        let model = r.read_opt_str()?;
        let speed = r.read_f32()?;
        let flags = r.read_u8()?;
        let value = r.read_i32()?;
        let clip_rounds = r.read_u8()?;
        let (abbr, weight, proj_per_shot, ammo_effect_ids) = if version >= 14 {
            (
                r.read_str()?,
                r.read_f32()?,
                r.read_u32()?,
                read_u32_vec(&mut r)?,
            )
        } else {
            (String::new(), 0.0, 0, Vec::new())
        };
        ammos.insert(
            form_id,
            AmmoRecord {
                form_id,
                edid,
                full_name,
                short_name,
                abbr,
                model,
                speed,
                flags,
                value,
                clip_rounds,
                weight,
                proj_per_shot,
                ammo_effect_ids,
            },
        );
    }

    // 11. Miscs
    let n = r.read_u32()? as usize;
    let mut miscs = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let model = r.read_opt_str()?;
        let value = r.read_i32()?;
        let weight = r.read_f32()?;
        miscs.insert(
            form_id,
            MiscRecord {
                form_id,
                edid,
                full_name,
                model,
                value,
                weight,
            },
        );
    }

    // 12. Containers
    let n = r.read_u32()? as usize;
    let mut containers = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let model = r.read_opt_str()?;
        let items = read_u32_i32_vec(&mut r)?;
        let open_sound_id = r.read_opt_u32()?;
        let flags = if version >= 19 { r.read_u8()? } else { 0 };
        containers.insert(
            form_id,
            ContRecord {
                form_id,
                edid,
                full_name,
                model,
                items,
                open_sound_id,
                flags,
            },
        );
    }

    // 13. FormLists
    let n = r.read_u32()? as usize;
    let mut form_lists = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let entries = read_u32_vec(&mut r)?;
        form_lists.insert(
            form_id,
            FormListRecord {
                form_id,
                edid,
                entries,
            },
        );
    }

    // 14. Hairs
    let n = r.read_u32()? as usize;
    let mut hairs = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let model = r.read_opt_str()?;
        let texture = r.read_opt_str()?;
        hairs.insert(
            form_id,
            HairRecord {
                form_id,
                edid,
                model,
                texture,
            },
        );
    }

    // 15. HeadParts
    let n = r.read_u32()? as usize;
    let mut head_parts = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let model = r.read_opt_str()?;
        head_parts.insert(
            form_id,
            HeadPartRecord {
                form_id,
                edid,
                model,
            },
        );
    }

    // 16. Eyes
    let n = r.read_u32()? as usize;
    let mut eyes = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let texture = r.read_opt_str()?;
        eyes.insert(
            form_id,
            EyesRecord {
                form_id,
                edid,
                texture,
            },
        );
    }

    // 17. Leveled items
    let n = r.read_u32()? as usize;
    let mut leveled_items = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let entries = read_u32_vec(&mut r)?;
        let entry_levels = if version >= 29 {
            read_u16_vec(&mut r)?
        } else {
            Vec::new()
        };
        leveled_items.insert(
            form_id,
            LeveledItemRecord {
                form_id,
                entries,
                entry_levels,
                entry_counts: Vec::new(),
                flags: 0,
                chance_none: 0,
            },
        );
    }

    // 18. Leveled creatures
    let n = r.read_u32()? as usize;
    let mut leveled_creatures = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let entries = read_u32_vec(&mut r)?;
        let entry_levels = if version >= 29 {
            read_u16_vec(&mut r)?
        } else {
            Vec::new()
        };
        leveled_creatures.insert(
            form_id,
            LeveledCreatureRecord {
                form_id,
                edid,
                entries,
                entry_levels,
            },
        );
    }

    // 19. Quests
    let n = r.read_u32()? as usize;
    let mut quests = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let flags = r.read_u8()?;
        let priority = r.read_u8()?;
        let script_id = r.read_opt_u32()?;
        let conditions = if version >= 35 { read_conditions(&mut r, version)? } else { Vec::new() };
        let sn = r.read_u32()? as usize;
        let mut stages = Vec::with_capacity(sn);
        for _ in 0..sn {
            let index = r.read_i16()?;
            // Before v35 the index stored one flattened, unconditional row.
            let count = if version >= 35 { r.read_u32()? as usize } else { 1 };
            if version >= 35 && count > r.remaining() / 13 {
                return Err(FormatError::InvalidData("invalid QSDT entry count".into()));
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let log_entry = r.read_str()?;
                let flags = if version >= 20 { r.read_u8()? } else { 0 };
                let conditions = if version >= 35 { read_conditions(&mut r, version)? } else { Vec::new() };
                let rsn = r.read_u32()? as usize;
                if rsn > r.remaining() / 8 {
                    return Err(FormatError::InvalidData("invalid quest result count".into()));
                }
                let mut result_scripts = Vec::with_capacity(rsn);
                for _ in 0..rsn {
                    let bcl = r.read_u32()? as usize;
                    let bytecode = r.read_slice(bcl)?.to_vec();
                    let refs = read_u32_vec(&mut r)?;
                    result_scripts.push(CompiledScript { bytecode, refs });
                }
                entries.push(QuestStageEntry { log_entry, flags, conditions, result_scripts });
            }
            stages.push(QuestStage { index, entries });
        }
        let on = r.read_u32()? as usize;
        let mut objectives = Vec::with_capacity(on);
        for _ in 0..on {
            let index = r.read_i32()?;
            let text = r.read_str()?;
            let target_refs = read_u32_vec(&mut r)?;
            let tcn = r.read_u32()? as usize;
            let mut target_conditions = Vec::with_capacity(tcn);
            for _ in 0..tcn {
                let tref = r.read_u32()?;
                let conds = read_conditions(&mut r, version)?;
                target_conditions.push((tref, conds));
            }
            objectives.push(QuestObjective {
                index,
                text,
                target_refs,
                target_conditions,
            });
        }
        quests.insert(
            form_id,
            QuestRecord {
                form_id,
                edid,
                full_name,
                flags,
                priority,
                script_id,
                conditions,
                stages,
                objectives,
            },
        );
    }

    // 19b. Globals
    let n = r.read_u32()? as usize;
    let mut globals = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let value_type = r.read_u8()?;
        let value = r.read_f32()?;
        globals.insert(
            form_id,
            GlobalRecord {
                form_id,
                edid,
                value_type,
                value,
            },
        );
    }

    // 19c. Scripts
    let n = r.read_u32()? as usize;
    let mut scripts = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let script_type = r.read_u32()?;
        let ref_count = r.read_u32()?;
        let compiled_size = r.read_u32()?;
        let var_count = r.read_u32()?;
        let bc_len = r.read_u32()? as usize;
        let bytecode = r.read_slice(bc_len)?.to_vec();
        let vn = r.read_u32()? as usize;
        let mut vars = Vec::with_capacity(vn);
        for _ in 0..vn {
            vars.push(ScriptVar {
                index: r.read_u32()?,
                var_type: r.read_u8()?,
                name: r.read_str()?,
            });
        }
        let refs = read_u32_vec(&mut r)?;
        scripts.insert(
            form_id,
            ScriptRecord {
                form_id,
                edid,
                script_type,
                ref_count,
                compiled_size,
                var_count,
                bytecode,
                vars,
                refs,
            },
        );
    }

    // 20. TextureSets
    let n = r.read_u32()? as usize;
    let mut texture_sets = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let diffuse = r.read_opt_str()?;
        let (normal_map, env_mask, glow_map, height_map, env_map) = if version >= 27 {
            (
                r.read_opt_str()?,
                r.read_opt_str()?,
                r.read_opt_str()?,
                r.read_opt_str()?,
                r.read_opt_str()?,
            )
        } else {
            (None, None, None, None, None)
        };
        texture_sets.insert(
            form_id,
            TextureSet {
                form_id,
                edid,
                diffuse,
                normal_map,
                env_mask,
                glow_map,
                height_map,
                env_map,
            },
        );
    }

    // 21. LandTextures
    let n = r.read_u32()? as usize;
    let mut land_textures = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let txst_id = r.read_opt_u32()?;
        let icon_fallback = r.read_opt_str()?;
        let (havok_material, friction, restitution) = if version >= 21 {
            (r.read_u8()?, r.read_u8()?, r.read_u8()?)
        } else {
            (0, 0, 0)
        };
        let grass_ids = if version >= 28 {
            read_u32_vec(&mut r)?
        } else {
            Vec::new()
        };
        land_textures.insert(
            form_id,
            LandTexture {
                form_id,
                edid,
                txst_id,
                icon_fallback,
                havok_material,
                friction,
                restitution,
                grass_ids,
            },
        );
    }

    // 22. Interior cells
    let n = r.read_u32()? as usize;
    let mut interior_cells = Vec::with_capacity(n);
    for _ in 0..n {
        interior_cells.push(read_cell_meta(&mut r, version)?);
    }

    // 23. Worlds
    let n = r.read_u32()? as usize;
    let mut worlds = Vec::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let music_type_id = if version >= 15 {
            r.read_opt_u32()?
        } else {
            None
        };
        let (
            parent_world_id,
            parent_use_flags,
            climate_id,
            image_space_id,
            water_id,
            flags,
            object_bounds_min,
            object_bounds_max,
            parent_map_scale,
            parent_map_offset,
        ) = if version >= 18 {
            let pw = r.read_opt_u32()?;
            let pf = r.read_u16()?;
            let cl = r.read_opt_u32()?;
            let im = r.read_opt_u32()?;
            let wa = r.read_opt_u32()?;
            let fl = r.read_u8()?;
            let bmin = if r.read_u8()? != 0 {
                Some([r.read_f32()?, r.read_f32()?])
            } else {
                None
            };
            let bmax = if r.read_u8()? != 0 {
                Some([r.read_f32()?, r.read_f32()?])
            } else {
                None
            };
            let pscale = r.read_f32()?;
            let poff = [r.read_f32()?, r.read_f32()?];
            (pw, pf, cl, im, wa, fl, bmin, bmax, pscale, poff)
        } else {
            (None, 0, None, None, None, 0, None, None, 1.0, [0.0, 0.0])
        };
        let (default_land_height, default_water_height, lod_water_id, lod_water_height) =
            if version >= 21 {
                (
                    r.read_opt_f32()?,
                    r.read_opt_f32()?,
                    r.read_opt_u32()?,
                    r.read_opt_f32()?,
                )
            } else {
                (None, None, None, None)
            };
        let persistent_grup = read_opt_span(&mut r)?;
        let cn = r.read_u32()? as usize;
        let mut cells = Vec::with_capacity(cn);
        let mut grid_index = HashMap::with_capacity(cn);
        for idx in 0..cn {
            let cm = read_cell_meta(&mut r, version)?;
            if let Some(g) = cm.grid {
                grid_index.insert(g, idx);
            }
            cells.push(cm);
        }
        worlds.push(WorldMeta {
            form_id,
            edid,
            full_name,
            music_type_id,
            parent_world_id,
            parent_use_flags,
            climate_id,
            image_space_id,
            water_id,
            flags,
            object_bounds_min,
            object_bounds_max,
            parent_map_scale,
            parent_map_offset,
            default_land_height,
            default_water_height,
            lod_water_id,
            lod_water_height,
            persistent_grup,
            overlay_persistent_grups: Vec::new(),
            cells,
            grid_index,
        });
    }

    // 24. Door owners
    let n = r.read_u32()? as usize;
    let mut door_owners = HashMap::with_capacity(n);
    for _ in 0..n {
        let k = r.read_u32()?;
        let kind = r.read_u8()?;
        let idx = r.read_u32()? as usize;
        let owner = match kind {
            0 => DoorOwner::Interior { cell_idx: idx },
            1 => DoorOwner::World { world_idx: idx },
            _ => {
                return Err(FormatError::InvalidData(format!(
                    "invalid DoorOwner tag {kind}"
                )));
            }
        };
        door_owners.insert(k, owner);
    }

    // 25. DialogueDatabase
    let mut dialogue = read_dialogue_db(&mut r, version)?;

    // 26. VoiceTypes (`VTYP`)
    let vn = r.read_u32()? as usize;
    let mut voice_types = HashMap::with_capacity(vn);
    for _ in 0..vn {
        let fid = r.read_u32()?;
        let edid = r.read_str()?;
        voice_types.insert(fid, edid);
    }

    // 27. Loading Screens (`LSCR`)
    let lsn = r.read_u32()? as usize;
    let mut loading_screens = Vec::with_capacity(lsn);
    for _ in 0..lsn {
        loading_screens.push(LoadingScreenRecord {
            form_id: r.read_u32()?,
            edid: r.read_str()?,
            icon: r.read_str()?,
            desc: r.read_str()?,
        });
    }

    // 28. Terminals (`TERM`)
    let tn = r.read_u32()? as usize;
    let mut terminals = HashMap::with_capacity(tn);
    for _ in 0..tn {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let desc = r.read_str()?;
        let difficulty = r.read_u8()?;
        let flags = r.read_u8()?;
        let inum = r.read_u32()? as usize;
        let mut items = Vec::with_capacity(inum);
        for _ in 0..inum {
            let label = r.read_str()?;
            let result_text = r.read_str()?;
            let note_id = r.read_opt_u32()?;
            let (item_flags, item_id, sub_menu_id, result_script) = if version >= 25 {
                let f = r.read_u8()?;
                let iid = r.read_opt_u32()?;
                let sub = r.read_opt_u32()?;
                let slen = r.read_u32()? as usize;
                let sbytes = r.read_slice(slen)?.to_vec();
                (f, iid, sub, sbytes)
            } else {
                (0, None, None, Vec::new())
            };
            // Through v32 only the instruction bytes were stored, with no operand table.
            let (result_refs, conditions) = if version >= 33 {
                (read_u32_vec(&mut r)?, read_conditions(&mut r, version)?)
            } else {
                (Vec::new(), Vec::new())
            };
            items.push(TerminalMenuItem {
                label,
                result_text,
                note_id,
                flags: item_flags,
                item_id,
                sub_menu_id,
                result_script,
                result_refs,
                conditions,
            });
        }
        terminals.insert(
            form_id,
            TerminalRecord {
                form_id,
                edid,
                full_name,
                desc,
                difficulty,
                flags,
                items,
            },
        );
    }

    // 29. Factions (`FACT`)
    let fac_n = r.read_u32()? as usize;
    let mut factions = HashMap::with_capacity(fac_n);
    for _ in 0..fac_n {
        let fid = r.read_u32()?;
        let edid = r.read_str()?;
        factions.insert(fid, edid);
    }

    // 30. Radiant AI Packages (`PACK`)
    let pk_n = r.read_u32()? as usize;
    let mut packages = HashMap::with_capacity(pk_n);
    for _ in 0..pk_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let flags = r.read_u32()?;
        let package_type = r.read_u8()?;
        let schedule = PackageSchedule {
            month: r.read_u8()? as i8,
            day_of_week: r.read_u8()? as i8,
            date: r.read_u8()?,
            hour: r.read_u8()? as i8,
            duration: r.read_u8()?,
        };
        let location = if r.read_u8()? != 0 {
            Some(PackageLocation {
                loc_type: r.read_i32()?,
                loc_id: r.read_u32()?,
                radius: r.read_i32()?,
            })
        } else {
            None
        };
        let target = if r.read_u8()? != 0 {
            Some(PackageTarget {
                target_type: r.read_i32()?,
                target_id: r.read_u32()?,
                count_or_dist: r.read_i32()?,
            })
        } else {
            None
        };
        let conditions = read_conditions(&mut r, version)?;
        let on_begin_script = read_opt_compiled_script(&mut r)?;
        let on_end_script = read_opt_compiled_script(&mut r)?;
        let on_change_script = read_opt_compiled_script(&mut r)?;
        packages.insert(
            form_id,
            PackageRecord {
                form_id,
                edid,
                flags,
                package_type,
                schedule,
                location,
                target,
                conditions,
                on_begin_script,
                on_end_script,
                on_change_script,
            },
        );
    }

    // 31. Messages (`MESG`)
    let mg_n = r.read_u32()? as usize;
    let mut messages = HashMap::with_capacity(mg_n);
    for _ in 0..mg_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let title = r.read_str()?;
        let desc = r.read_str()?;
        let flags = r.read_u32()?;
        let icon_id = r.read_opt_u32()?;
        let display_time = r.read_u32()?;
        let bn = r.read_u32()? as usize;
        let mut buttons = Vec::with_capacity(bn);
        let mut button_conditions = Vec::with_capacity(bn);
        for _ in 0..bn {
            buttons.push(r.read_str()?);
            button_conditions.push(if version >= 33 { read_conditions(&mut r, version)? } else { Vec::new() });
        }
        messages.insert(
            form_id,
            MessageRecord {
                form_id,
                edid,
                title,
                desc,
                flags,
                buttons,
                button_conditions,
                icon_id,
                display_time,
            },
        );
    }

    // 32. Faction Reputations (`REPU`)
    let rep_n = r.read_u32()? as usize;
    let mut reputations = HashMap::with_capacity(rep_n);
    for _ in 0..rep_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let icon = r.read_str()?;
        let positive_threshold = r.read_f32()?;
        let negative_threshold = r.read_f32()?;
        reputations.insert(
            form_id,
            ReputationRecord {
                form_id,
                edid,
                full_name,
                icon,
                positive_threshold,
                negative_threshold,
            },
        );
    }

    // 33. ImageSpace Modifiers (`IMAD`)
    let imad_n = r.read_u32()? as usize;
    let mut imads = HashMap::with_capacity(imad_n);
    for _ in 0..imad_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let animatable = r.read_bool()?;
        let duration = r.read_f32()?;
        let is_blackout = r.read_bool()?;
        let fade_keys = read_imad_color_keys(&mut r)?;
        let tint_keys = read_imad_color_keys(&mut r)?;
        let blur_keys = read_imad_float_keys(&mut r)?;
        let wobble_keys = read_imad_float_keys(&mut r)?;
        let radial_keys = read_imad_float_keys(&mut r)?;
        imads.insert(
            form_id,
            ImadRecord {
                form_id,
                edid,
                animatable,
                duration,
                fade_keys,
                tint_keys,
                blur_keys,
                wobble_keys,
                radial_keys,
                is_blackout,
            },
        );
    }

    // 34. ImageSpaces (`IMGS`)
    let imgs_n = r.read_u32()? as usize;
    let mut imgs = HashMap::with_capacity(imgs_n);
    for _ in 0..imgs_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let saturation = r.read_f32()?;
        let brightness = r.read_f32()?;
        let contrast = r.read_f32()?;
        let tint_amount = r.read_f32()?;
        let tint_color = r.read_f32x3()?;
        imgs.insert(
            form_id,
            ImgsRecord {
                form_id,
                edid,
                saturation,
                brightness,
                contrast,
                tint_amount,
                tint_color,
            },
        );
    }

    // 35. Idle Animations (`IDLE`)
    let idle_n = r.read_u32()? as usize;
    let mut idles = HashMap::with_capacity(idle_n);
    for _ in 0..idle_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let kf_path = r.read_opt_str()?;
        let anim_flags = r.read_u8()?;
        let loop_min = r.read_u8()?;
        let loop_max = r.read_u8()?;
        let parent_id = r.read_opt_u32()?;
        let prev_sibling_id = r.read_opt_u32()?;
        idles.insert(
            form_id,
            IdleRecord {
                form_id,
                edid,
                kf_path,
                anim_flags,
                loop_min,
                loop_max,
                parent_id,
                prev_sibling_id,
            },
        );
    }

    // 36. Music Types (`MUSC`)
    let musc_n = r.read_u32()? as usize;
    let mut musics = HashMap::with_capacity(musc_n);
    for _ in 0..musc_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let filename = r.read_str()?;
        musics.insert(
            form_id,
            MuscRecord {
                form_id,
                edid,
                filename,
            },
        );
    }

    // 37. Persistent ref positions
    let ppos_n = r.read_u32()? as usize;
    let mut persistent_positions = HashMap::with_capacity(ppos_n);
    for _ in 0..ppos_n {
        let fid = r.read_u32()?;
        let pos = r.read_f32x3()?;
        persistent_positions.insert(fid, pos);
    }

    // 38. Magic Effects (`MGEF`)
    let mgef_n = r.read_u32()? as usize;
    let mut magic_effects = HashMap::with_capacity(mgef_n);
    for _ in 0..mgef_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let flags = r.read_u32()?;
        let base_cost = r.read_f32()?;
        let associated_item = r.read_u32()?;
        let archetype = r.read_u32()?;
        let actor_value = r.read_i32()?;
        let script_id = r.read_opt_u32()?;
        magic_effects.insert(
            form_id,
            MagicEffectRecord {
                form_id,
                edid,
                full_name,
                flags,
                base_cost,
                associated_item,
                archetype,
                actor_value,
                script_id,
            },
        );
    }

    // 39. Spells (`SPEL`)
    let spel_n = r.read_u32()? as usize;
    let mut spells = HashMap::with_capacity(spel_n);
    for _ in 0..spel_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let en = r.read_u32()? as usize;
        let mut effects = Vec::with_capacity(en);
        for _ in 0..en {
            effects.push(SpellEffectEntry {
                mgef_id: r.read_u32()?,
                magnitude: r.read_f32()?,
                area: r.read_u32()?,
                duration: r.read_u32()?,
                actor_value: r.read_i32()?,
            });
        }
        spells.insert(
            form_id,
            SpellRecord {
                form_id,
                edid,
                full_name,
                effects,
            },
        );
    }

    // 40. Alchemy effect lists (`ALCH`)
    let alch_ef_n = r.read_u32()? as usize;
    let mut alch_effects = HashMap::with_capacity(alch_ef_n);
    for _ in 0..alch_ef_n {
        let form_id = r.read_u32()?;
        let en = r.read_u32()? as usize;
        let mut effects = Vec::with_capacity(en);
        for _ in 0..en {
            effects.push(SpellEffectEntry {
                mgef_id: r.read_u32()?,
                magnitude: r.read_f32()?,
                area: r.read_u32()?,
                duration: r.read_u32()?,
                actor_value: r.read_i32()?,
            });
        }
        alch_effects.insert(form_id, effects);
    }

    // 41. Cross-cell `XTEL` Door Portals
    let dp_n = r.read_u32()? as usize;
    let mut door_portals = Vec::with_capacity(dp_n);
    for _ in 0..dp_n {
        let door_ref_id = r.read_u32()?;
        let kind = r.read_u8()?;
        let idx = r.read_u32()? as usize;
        let source_owner = if kind == 0 {
            DoorOwner::Interior { cell_idx: idx }
        } else {
            DoorOwner::World { world_idx: idx }
        };
        let source_pos = r.read_f32x3()?;
        let dest_door_ref_id = r.read_u32()?;
        let dest_pos = r.read_f32x3()?;
        let dest_rot = r.read_f32x3()?;
        let flags = r.read_u32()?;
        door_portals.push(DoorPortalRecord {
            door_ref_id,
            source_owner,
            source_pos,
            dest_door_ref_id,
            dest_pos,
            dest_rot,
            flags,
        });
    }

    // 42. Persistent Actor Metadata
    let pa_n = r.read_u32()? as usize;
    let mut persistent_actors = HashMap::with_capacity(pa_n);
    for _ in 0..pa_n {
        let ref_id = r.read_u32()?;
        let base_id = r.read_u32()?;
        let is_creature = r.read_bool()?;
        let edid = r.read_str()?;
        let kind = r.read_u8()?;
        let idx = r.read_u32()? as usize;
        let home_owner = if kind == 0 {
            DoorOwner::Interior { cell_idx: idx }
        } else {
            DoorOwner::World { world_idx: idx }
        };
        let home_pos = r.read_f32x3()?;
        let home_rot_z = r.read_f32()?;
        persistent_actors.insert(
            ref_id,
            PersistentActorMeta {
                ref_id,
                base_id,
                is_creature,
                edid,
                home_owner,
                home_pos,
                home_rot_z,
            },
        );
    }

    // 43. GMST
    let gmst_n = r.read_u32()? as usize;
    let mut gmsts = HashMap::with_capacity(gmst_n);
    for _ in 0..gmst_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let tag = r.read_u8()?;
        let value = match tag {
            0 => GmstValue::Float(r.read_f32()?),
            1 => GmstValue::Int(r.read_i32()?),
            _ => GmstValue::Str(r.read_str()?),
        };
        gmsts.insert(form_id, GmstRecord { form_id, edid, value });
    }

    // 44. PERK
    let perk_n = r.read_u32()? as usize;
    let mut perks = HashMap::with_capacity(perk_n);
    for _ in 0..perk_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let desc = r.read_str()?;
        let is_trait = r.read_bool()?;
        let min_level = r.read_u8()?;
        let num_ranks = r.read_u8()?;
        let is_playable = r.read_bool()?;
        let is_hidden = r.read_bool()?;
        let conditions = read_conditions(&mut r, version)?;
        let en = r.read_u32()? as usize;
        let mut entries = Vec::with_capacity(en);
        for _ in 0..en {
            let rank = r.read_u8()?;
            let priority = r.read_u8()?;
            let kind = match r.read_u8()? {
                0 => PerkEntryKind::Quest {
                    quest_id: r.read_u32()?,
                    stage: r.read_u8()?,
                },
                1 => PerkEntryKind::Ability {
                    spell_id: r.read_u32()?,
                },
                _ => PerkEntryKind::EntryPoint {
                    entry_point: r.read_u8()?,
                    function: r.read_u8()?,
                    value: r.read_f32()?,
                },
            };
            let econds = read_conditions(&mut r, version)?;
            entries.push(PerkEffectEntry {
                rank,
                priority,
                kind,
                conditions: econds,
            });
        }
        perks.insert(
            form_id,
            PerkRecord {
                form_id,
                edid,
                full_name,
                desc,
                is_trait,
                min_level,
                num_ranks,
                is_playable,
                is_hidden,
                conditions,
                entries,
            },
        );
    }

    // 45. ENCH
    let ench_n = r.read_u32()? as usize;
    let mut enchantments = HashMap::with_capacity(ench_n);
    for _ in 0..ench_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let ench_type = r.read_u32()?;
        let en = r.read_u32()? as usize;
        let mut effects = Vec::with_capacity(en);
        for _ in 0..en {
            effects.push(SpellEffectEntry {
                mgef_id: r.read_u32()?,
                magnitude: r.read_f32()?,
                area: r.read_u32()?,
                duration: r.read_u32()?,
                actor_value: r.read_i32()?,
            });
        }
        enchantments.insert(
            form_id,
            EnchRecord {
                form_id,
                edid,
                full_name,
                ench_type,
                effects,
            },
        );
    }

    // 46. PROJ
    let proj_n = r.read_u32()? as usize;
    let mut projectiles = HashMap::with_capacity(proj_n);
    for _ in 0..proj_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let flags = r.read_u16()?;
        let proj_type = r.read_u16()?;
        let gravity = r.read_f32()?;
        let speed = r.read_f32()?;
        let range = r.read_f32()?;
        let light_id = r.read_opt_u32()?;
        let explosion_id = r.read_opt_u32()?;
        let impact_force = r.read_f32()?;
        let (explosion_proximity, explosion_timer) = if version >= 15 {
            (r.read_f32()?, r.read_f32()?)
        } else {
            (0.0, 0.0)
        };
        projectiles.insert(
            form_id,
            ProjRecord {
                form_id,
                edid,
                full_name,
                flags,
                proj_type,
                gravity,
                speed,
                range,
                light_id,
                explosion_id,
                impact_force,
                explosion_proximity,
                explosion_timer,
            },
        );
    }

    // 47. EXPL
    let expl_n = r.read_u32()? as usize;
    let mut explosions = HashMap::with_capacity(expl_n);
    for _ in 0..expl_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let force = r.read_f32()?;
        let damage = r.read_f32()?;
        let radius = r.read_f32()?;
        let light_id = r.read_opt_u32()?;
        let sound_id = r.read_opt_u32()?;
        let flags = r.read_u32()?;
        let is_radius = r.read_f32()?;
        explosions.insert(
            form_id,
            ExplRecord {
                form_id,
                edid,
                full_name,
                force,
                damage,
                radius,
                light_id,
                sound_id,
                flags,
                is_radius,
            },
        );
    }

    // 48. BPTD
    let bptd_n = r.read_u32()? as usize;
    let mut body_part_datas = HashMap::with_capacity(bptd_n);
    for _ in 0..bptd_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let model = r.read_opt_str()?;
        let pn = r.read_u32()? as usize;
        let mut parts = Vec::with_capacity(pn);
        for _ in 0..pn {
            let name = r.read_str()?;
            let node_name = r.read_str()?;
            let vats_target = r.read_str()?;
            let ik_data_start = r.read_str()?;
            let damage_mult = r.read_f32()?;
            let flags = r.read_u8()?;
            let part_type = r.read_u8()?;
            let health_percent = r.read_u8()?;
            let actor_value = r.read_u8()?;
            let to_hit_chance = r.read_u8()?;
            let entry = if version >= 29 {
                BodyPartEntry {
                    name,
                    node_name,
                    vats_target,
                    ik_data_start,
                    damage_mult,
                    flags,
                    part_type,
                    health_percent,
                    actor_value,
                    to_hit_chance,
                    explodable_chance: r.read_u8()?,
                    explodable_debris_count: r.read_u16()?,
                    explodable_debris_id: r.read_opt_u32()?,
                    explodable_explosion_id: r.read_opt_u32()?,
                    tracking_max_angle: r.read_f32()?,
                    explodable_debris_scale: r.read_f32()?,
                    severable_debris_count: r.read_i32()?,
                    severable_debris_id: r.read_opt_u32()?,
                    severable_explosion_id: r.read_opt_u32()?,
                    severable_debris_scale: r.read_f32()?,
                    gore_translate: r.read_f32x3()?,
                    gore_rotate: r.read_f32x3()?,
                    severable_impact_dataset_id: r.read_opt_u32()?,
                    explodable_impact_dataset_id: r.read_opt_u32()?,
                    severable_decal_count: r.read_u8()?,
                    explodable_decal_count: r.read_u8()?,
                    limb_replacement_scale: r.read_f32()?,
                    replacement_model: r.read_opt_str()?,
                    gore_target_bone: r.read_str()?,
                }
            } else {
                BodyPartEntry {
                    name,
                    node_name,
                    vats_target,
                    ik_data_start,
                    damage_mult,
                    flags,
                    part_type,
                    health_percent,
                    actor_value,
                    to_hit_chance,
                    ..BodyPartEntry::default()
                }
            };
            parts.push(entry);
        }
        let ragdoll_id = if version >= 29 {
            r.read_opt_u32()?
        } else {
            None
        };
        body_part_datas.insert(
            form_id,
            BptdRecord {
                form_id,
                edid,
                model,
                parts,
                ragdoll_id,
            },
        );
    }

    // 49. CSTY
    let csty_n = r.read_u32()? as usize;
    let mut combat_styles = HashMap::with_capacity(csty_n);
    for _ in 0..csty_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let dodge_chance = r.read_u8()?;
        let lr_chance = r.read_u8()?;
        let strafe_mult = r.read_f32()?;
        let ranged_mult = r.read_f32()?;
        let cover_search_radius = r.read_f32()?;
        let take_cover_chance = r.read_f32()?;
        combat_styles.insert(
            form_id,
            CstyRecord {
                form_id,
                edid,
                dodge_chance,
                lr_chance,
                strafe_mult,
                ranged_mult,
                cover_search_radius,
                take_cover_chance,
            },
        );
    }

    // 50. RCCT
    let rcct_n = r.read_u32()? as usize;
    let mut recipe_categories = HashMap::with_capacity(rcct_n);
    for _ in 0..rcct_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let flags = r.read_u8()?;
        recipe_categories.insert(
            form_id,
            RcctRecord {
                form_id,
                edid,
                full_name,
                flags,
            },
        );
    }

    // 51. RCPE
    let rcpe_n = r.read_u32()? as usize;
    let mut recipes = HashMap::with_capacity(rcpe_n);
    for _ in 0..rcpe_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let skill_av = r.read_i32()?;
        let skill_level = r.read_u32()?;
        let category_id = r.read_u32()?;
        let subcategory_id = r.read_u32()?;
        let conditions = read_conditions(&mut r, version)?;
        let in_n = r.read_u32()? as usize;
        let mut inputs = Vec::with_capacity(in_n);
        for _ in 0..in_n {
            inputs.push((r.read_u32()?, r.read_u32()?));
        }
        let out_n = r.read_u32()? as usize;
        let mut outputs = Vec::with_capacity(out_n);
        for _ in 0..out_n {
            outputs.push((r.read_u32()?, r.read_u32()?));
        }
        recipes.insert(
            form_id,
            RcpeRecord {
                form_id,
                edid,
                full_name,
                skill_av,
                skill_level,
                category_id,
                subcategory_id,
                conditions,
                inputs,
                outputs,
            },
        );
    }

    // 52. IMOD
    let imod_n = r.read_u32()? as usize;
    let mut item_mods = HashMap::with_capacity(imod_n);
    for _ in 0..imod_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let desc = r.read_str()?;
        let value = r.read_i32()?;
        let weight = r.read_f32()?;
        item_mods.insert(
            form_id,
            ImodRecord {
                form_id,
                edid,
                full_name,
                desc,
                value,
                weight,
            },
        );
    }

    // 53. WTHR
    let read_wthr_slots = |r: &mut BinReader<'_>| -> Result<WthrColorSlots> {
        Ok(WthrColorSlots {
            sunrise: r.read_array::<4>()?,
            day: r.read_array::<4>()?,
            sunset: r.read_array::<4>()?,
            night: r.read_array::<4>()?,
        })
    };
    let wthr_n = r.read_u32()? as usize;
    let mut weathers = HashMap::with_capacity(wthr_n);
    for _ in 0..wthr_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let sky_upper = read_wthr_slots(&mut r)?;
        let fog = read_wthr_slots(&mut r)?;
        let clouds_lower = read_wthr_slots(&mut r)?;
        let ambient = read_wthr_slots(&mut r)?;
        let sunlight = read_wthr_slots(&mut r)?;
        let sun = read_wthr_slots(&mut r)?;
        let stars = read_wthr_slots(&mut r)?;
        let sky_lower = read_wthr_slots(&mut r)?;
        let horizon = read_wthr_slots(&mut r)?;
        let clouds_upper = read_wthr_slots(&mut r)?;
        let fog_day_near = r.read_f32()?;
        let fog_day_far = r.read_f32()?;
        let fog_night_near = r.read_f32()?;
        let fog_night_far = r.read_f32()?;
        let wind_speed = r.read_u8()?;
        let cloud_speed = r.read_u8()?;
        let trans_delta = r.read_u8()?;
        let sun_glare = r.read_u8()?;
        let sun_damage = r.read_u8()?;
        let precip_flags = r.read_u8()?;
        weathers.insert(
            form_id,
            WthrRecord {
                form_id,
                edid,
                sky_upper,
                fog,
                clouds_lower,
                ambient,
                sunlight,
                sun,
                stars,
                sky_lower,
                horizon,
                clouds_upper,
                fog_day_near,
                fog_day_far,
                fog_night_near,
                fog_night_far,
                wind_speed,
                cloud_speed,
                trans_delta,
                sun_glare,
                sun_damage,
                precip_flags,
            },
        );
    }

    // 54. CLMT
    let clmt_n = r.read_u32()? as usize;
    let mut climates = HashMap::with_capacity(clmt_n);
    for _ in 0..clmt_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let wn = r.read_u32()? as usize;
        let mut weather_chances = Vec::with_capacity(wn);
        for _ in 0..wn {
            weather_chances.push((r.read_u32()?, r.read_u32()?));
        }
        let sunrise_begin = r.read_u8()?;
        let sunrise_end = r.read_u8()?;
        let sunset_begin = r.read_u8()?;
        let sunset_end = r.read_u8()?;
        let volatility = r.read_u8()?;
        climates.insert(
            form_id,
            ClmtRecord {
                form_id,
                edid,
                weather_chances,
                sunrise_begin,
                sunrise_end,
                sunset_begin,
                sunset_end,
                volatility,
            },
        );
    }

    // 55. LVLN
    let lvln_n = r.read_u32()? as usize;
    let mut leveled_npcs = HashMap::with_capacity(lvln_n);
    for _ in 0..lvln_n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let flags = r.read_u8()?;
        let en = r.read_u32()? as usize;
        let mut entries = Vec::with_capacity(en);
        for _ in 0..en {
            entries.push(LeveledNpcEntry {
                level: r.read_u16()?,
                npc_id: r.read_u32()?,
                count: r.read_u16()?,
            });
        }
        leveled_npcs.insert(
            form_id,
            LeveledNpcRecord {
                form_id,
                edid,
                flags,
                entries,
            },
        );
    }

    // 56. Route A Phase 4: Persistent Worldspace Map Markers (`REFR` `XMRK`)
    let mm_n = r.read_u32()? as usize;
    let mut map_markers = Vec::with_capacity(mm_n);
    for _ in 0..mm_n {
        map_markers.push(MapMarkerRecord {
            form_id: r.read_u32()?,
            edid: r.read_str()?,
            full_name: r.read_str()?,
            world_id: r.read_u32()?,
            world_edid: r.read_str()?,
            pos: r.read_f32x3()?,
            rot_z: r.read_f32()?,
            travel_pos: None,
            travel_rot_z: None,
            flags: r.read_u8()?,
            marker_type: r.read_u16()?,
        });
    }

    // 57. Engine Stage 2 (Pack v14): `AMEF` Ammo Effects
    let mut ammo_effects = HashMap::new();
    let mut faction_records = HashMap::new();
    if version >= 14 {
        let amef_n = r.read_u32()? as usize;
        ammo_effects.reserve(amef_n);
        for _ in 0..amef_n {
            let form_id = r.read_u32()?;
            ammo_effects.insert(
                form_id,
                AmmoEffectRecord {
                    form_id,
                    edid: r.read_str()?,
                    full_name: r.read_str()?,
                    type_code: r.read_u32()?,
                    operation: r.read_u32()?,
                    value: r.read_f32()?,
                },
            );
        }

        // 58. Engine Stage 2 (Pack v14): Full `FACT` records
        let fac_n = r.read_u32()? as usize;
        faction_records.reserve(fac_n);
        for _ in 0..fac_n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let full_name = r.read_str()?;
            let flags = r.read_u32()?;
            let rn = r.read_u32()? as usize;
            let mut reactions = Vec::with_capacity(rn);
            for _ in 0..rn {
                reactions.push(FactionReaction {
                    faction_id: r.read_u32()?,
                    modifier: r.read_i32()?,
                    group_combat_reaction: r.read_u32()?,
                });
            }
            faction_records.insert(
                form_id,
                FactionRecord {
                    form_id,
                    edid,
                    full_name,
                    flags,
                    reactions,
                },
            );
        }
    }

    // 59..62. Engine Stage 4 (Pack v16): `CSNO`, `CCRD`, `CDCK`, `CMNY`
    let mut casinos = HashMap::new();
    let mut caravan_cards = HashMap::new();
    let mut caravan_decks = HashMap::new();
    let mut currencies = HashMap::new();
    if version >= 16 {
        let csno_n = r.read_u32()? as usize;
        casinos.reserve(csno_n);
        for _ in 0..csno_n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let full_name = r.read_str()?;
            let decks_shuffle_percent = r.read_f32()?;
            let blackjack_payout_ratio = r.read_f32()?;
            let mut slot_reel_stops = [0u32; 7];
            for slot in &mut slot_reel_stops {
                *slot = r.read_u32()?;
            }
            let number_of_decks = r.read_u32()?;
            let max_winnings = r.read_u32()?;
            let chip_form_id = r.read_opt_u32()?;
            let winnings_quest_id = r.read_opt_u32()?;
            let flags = r.read_u32()?;
            casinos.insert(
                form_id,
                CsnoRecord {
                    form_id,
                    edid,
                    full_name,
                    decks_shuffle_percent,
                    blackjack_payout_ratio,
                    slot_reel_stops,
                    number_of_decks,
                    max_winnings,
                    chip_form_id,
                    winnings_quest_id,
                    flags,
                },
            );
        }

        let ccrd_n = r.read_u32()? as usize;
        caravan_cards.reserve(ccrd_n);
        for _ in 0..ccrd_n {
            let form_id = r.read_u32()?;
            caravan_cards.insert(
                form_id,
                CcrdRecord {
                    form_id,
                    edid: r.read_str()?,
                    full_name: r.read_str()?,
                    suit: r.read_u8()?,
                    value: r.read_u8()?,
                    cap_value: r.read_u32()?,
                },
            );
        }

        let cdck_n = r.read_u32()? as usize;
        caravan_decks.reserve(cdck_n);
        for _ in 0..cdck_n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let full_name = r.read_str()?;
            let cn = r.read_u32()? as usize;
            let mut card_ids = Vec::with_capacity(cn);
            for _ in 0..cn {
                card_ids.push(r.read_u32()?);
            }
            let declared_count = r.read_u32()?;
            caravan_decks.insert(
                form_id,
                CdckRecord {
                    form_id,
                    edid,
                    full_name,
                    card_ids,
                    declared_count,
                },
            );
        }

        let cmny_n = r.read_u32()? as usize;
        currencies.reserve(cmny_n);
        for _ in 0..cmny_n {
            let form_id = r.read_u32()?;
            currencies.insert(
                form_id,
                CmnyRecord {
                    form_id,
                    edid: r.read_str()?,
                    full_name: r.read_str()?,
                    cap_value: r.read_u32()?,
                },
            );
        }
    }

    let mut enable_parents = HashMap::new();
    let mut initially_disabled_refs = HashSet::new();
    if version >= 19 {
        let ep_n = r.read_u32()? as usize;
        enable_parents.reserve(ep_n);
        for _ in 0..ep_n {
            let child = r.read_u32()?;
            let parent = r.read_u32()?;
            let opposite = r.read_bool()?;
            enable_parents.insert(child, (parent, opposite));
        }
        let id_vec = read_u32_vec(&mut r)?;
        initially_disabled_refs.extend(id_vec);
    }

    let mut regions = HashMap::new();
    let mut navmesh_info = None;
    let mut lighting_templates = HashMap::new();
    let mut waters = HashMap::new();
    let mut placeable_waters = HashMap::new();
    let mut challenges = HashMap::new();
    let mut chips = HashMap::new();
    let mut classes = HashMap::new();
    let mut actor_value_infos = HashMap::new();
    let mut menu_icons = HashMap::new();
    let mut impacts = HashMap::new();
    let mut impact_data_sets = HashMap::new();
    if version >= 21 {
        let n = r.read_u32()? as usize;
        regions.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let map_color = r.read_array::<4>()?;
            let world_id = r.read_opt_u32()?;
            let icon = r.read_str()?;
            let an = r.read_u32()? as usize;
            let mut areas = Vec::with_capacity(an);
            for _ in 0..an {
                let edge_falloff = r.read_u32()?;
                let vn = r.read_u32()? as usize;
                let mut vertices = Vec::with_capacity(vn);
                for _ in 0..vn {
                    vertices.push((r.read_f32()?, r.read_f32()?));
                }
                areas.push(RegionArea { edge_falloff, vertices });
            }
            let map_name = r.read_str()?;
            let map_name_priority = r.read_u8()?;
            let wn = r.read_u32()? as usize;
            let mut weathers = Vec::with_capacity(wn);
            for _ in 0..wn {
                weathers.push(RegionWeatherEntry {
                    weather_id: r.read_u32()?,
                    chance: r.read_u32()?,
                    global_id: r.read_opt_u32()?,
                    priority: r.read_u8()?,
                    flags: r.read_u8()?,
                });
            }
            let weather_priority = r.read_u8()?;
            let sn = r.read_u32()? as usize;
            let mut sounds = Vec::with_capacity(sn);
            for _ in 0..sn {
                sounds.push(RegionSoundEntry {
                    sound_id: r.read_u32()?,
                    flags: r.read_u32()?,
                    chance: r.read_u32()?,
                    priority: r.read_u8()?,
                });
            }
            let sound_priority = r.read_u8()?;
            let inc_music_id = r.read_opt_u32()?;
            let battle_music_id = r.read_opt_u32()?;
            let imposter_refs = read_u32_vec(&mut r)?;
            let object_count = r.read_u32()?;
            let priority = r.read_u8()?;
            regions.insert(
                form_id,
                RegnRecord {
                    form_id,
                    edid,
                    map_color,
                    world_id,
                    icon,
                    areas,
                    map_name,
                    map_name_priority,
                    weathers,
                    weather_priority,
                    sounds,
                    sound_priority,
                    inc_music_id,
                    battle_music_id,
                    imposter_refs,
                    object_count,
                    priority,
                },
            );
        }

        if r.read_u8()? != 0 {
            let nv_ver = r.read_u32()?;
            let in_n = r.read_u32()? as usize;
            let mut infos = Vec::with_capacity(in_n);
            for _ in 0..in_n {
                let flags = r.read_u32()?;
                let navmesh_id = r.read_u32()?;
                let location_id = r.read_u32()?;
                let grid_x = r.read_i16()?;
                let grid_y = r.read_i16()?;
                let pos = r.read_f32x3()?;
                infos.push(NaviMeshInfo {
                    flags,
                    navmesh_id,
                    location_id,
                    grid_x,
                    grid_y,
                    pos,
                    has_island: (flags & 0x20) != 0,
                });
            }
            let cn_n = r.read_u32()? as usize;
            let mut conns = Vec::with_capacity(cn_n);
            for _ in 0..cn_n {
                let navmesh_id = r.read_u32()?;
                let connected = read_u32_vec(&mut r)?;
                let preferred = read_u32_vec(&mut r)?;
                let doors = read_u32_vec(&mut r)?;
                conns.push(NaviConnInfo {
                    navmesh_id,
                    connected,
                    preferred,
                    doors,
                });
            }
            navmesh_info = Some(NaviRecord {
                version: nv_ver,
                infos,
                conns,
            });
        }

        let n = r.read_u32()? as usize;
        lighting_templates.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let lighting = read_cell_lighting_full(&mut r)?;
            lighting_templates.insert(form_id, LgtmRecord { form_id, edid, lighting });
        }

        let n = r.read_u32()? as usize;
        waters.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            waters.insert(
                form_id,
                WatrRecord {
                    form_id,
                    edid: r.read_str()?,
                    full_name: r.read_str()?,
                    noise_tex: r.read_str()?,
                    opacity: r.read_u8()?,
                    flags: r.read_u8()?,
                    material: r.read_u8()?,
                    ambient_sound_id: r.read_opt_u32()?,
                    actor_effect_id: r.read_opt_u32()?,
                    variant_ids: [r.read_opt_u32()?, r.read_opt_u32()?, r.read_opt_u32()?],
                    damage_per_sec: r.read_u16()?,
                    shallow_color: r.read_array::<4>()?,
                    deep_color: r.read_array::<4>()?,
                    reflection_color: r.read_array::<4>()?,
                    fog_near: r.read_f32()?,
                    fog_far: r.read_f32()?,
                },
            );
        }

        let n = r.read_u32()? as usize;
        placeable_waters.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let obnd = [
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
            ];
            let model = r.read_opt_str()?;
            let flags = r.read_u32()?;
            let water_id = r.read_opt_u32()?;
            placeable_waters.insert(
                form_id,
                PwatRecord {
                    form_id,
                    edid,
                    obnd,
                    model,
                    flags,
                    water_id,
                },
            );
        }

        let n = r.read_u32()? as usize;
        challenges.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            challenges.insert(
                form_id,
                ChalRecord {
                    form_id,
                    edid: r.read_str()?,
                    full_name: r.read_str()?,
                    desc: r.read_str()?,
                    script_id: r.read_opt_u32()?,
                    chal_type: r.read_u32()?,
                    threshold: r.read_u32()?,
                    flags: r.read_u32()?,
                    interval: r.read_u32()?,
                    value1: r.read_u16()?,
                    value2: r.read_u16()?,
                    value3: r.read_u32()?,
                    dep_form_id: r.read_opt_u32()?,
                    dep_form2_id: r.read_opt_u32()?,
                },
            );
        }

        let n = r.read_u32()? as usize;
        chips.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let full_name = r.read_str()?;
            let obnd = [
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
                r.read_i16()?,
            ];
            let model = r.read_opt_str()?;
            let icon = r.read_str()?;
            chips.insert(
                form_id,
                ChipRecord {
                    form_id,
                    edid,
                    full_name,
                    obnd,
                    model,
                    icon,
                },
            );
        }

        let n = r.read_u32()? as usize;
        classes.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let full_name = r.read_str()?;
            let desc = r.read_str()?;
            let tag_skills = [r.read_i32()?, r.read_i32()?, r.read_i32()?, r.read_i32()?];
            let flags = r.read_u32()?;
            let services = r.read_u32()?;
            let teaches = r.read_i8()?;
            let max_training_level = r.read_u8()?;
            let attributes = r.read_array::<7>()?;
            classes.insert(
                form_id,
                ClasRecord {
                    form_id,
                    edid,
                    full_name,
                    desc,
                    tag_skills,
                    flags,
                    services,
                    teaches,
                    max_training_level,
                    attributes,
                },
            );
        }

        let n = r.read_u32()? as usize;
        actor_value_infos.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            actor_value_infos.insert(
                form_id,
                AvifRecord {
                    form_id,
                    edid: r.read_str()?,
                    full_name: r.read_str()?,
                    desc: r.read_str()?,
                    abbreviation: r.read_str()?,
                    icon: r.read_str()?,
                },
            );
        }

        let n = r.read_u32()? as usize;
        menu_icons.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            menu_icons.insert(
                form_id,
                MicnRecord {
                    form_id,
                    edid: r.read_str()?,
                    icon: r.read_str()?,
                },
            );
        }

        let n = r.read_u32()? as usize;
        impacts.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let model = r.read_opt_str()?;
            let effect_duration = r.read_f32()?;
            let effect_orientation = r.read_u32()?;
            let angle_threshold = r.read_f32()?;
            let placement_radius = r.read_f32()?;
            let sound_level = r.read_u32()?;
            let flags = r.read_u32()?;
            let decal = if r.read_u8()? != 0 {
                Some(ImpactDecalData {
                    min_width: r.read_f32()?,
                    max_width: r.read_f32()?,
                    min_height: r.read_f32()?,
                    max_height: r.read_f32()?,
                    depth: r.read_f32()?,
                    shininess: r.read_f32()?,
                    parallax_scale: r.read_f32()?,
                    parallax_passes: r.read_u8()?,
                    flags: r.read_u8()?,
                    color: r.read_array::<4>()?,
                })
            } else {
                None
            };
            let texture_set_id = r.read_opt_u32()?;
            let sound_id = r.read_opt_u32()?;
            let sound2_id = r.read_opt_u32()?;
            impacts.insert(
                form_id,
                IpctRecord {
                    form_id,
                    edid,
                    model,
                    effect_duration,
                    effect_orientation,
                    angle_threshold,
                    placement_radius,
                    sound_level,
                    flags,
                    decal,
                    texture_set_id,
                    sound_id,
                    sound2_id,
                },
            );
        }

        let n = r.read_u32()? as usize;
        impact_data_sets.reserve(n);
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let mut impact_ids = [None; 12];
            for slot in &mut impact_ids {
                *slot = r.read_opt_u32()?;
            }
            impact_data_sets.insert(
                form_id,
                IpdsRecord {
                    form_id,
                    edid,
                    impact_ids,
                },
            );
        }
    }

    let mut ragdolls = HashMap::new();
    let mut idle_markers = HashMap::new();
    if version >= 23 {
        let n = r.read_u32()? as usize;
        ragdolls.reserve(n.min(256));
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let ver = r.read_u32()?;
            let num_bones = r.read_u32()?;
            let unused_data = r.read_u32()?;
            let feedback_type = r.read_u8()?;
            let foot_ik = r.read_u8()?;
            let look_ik = r.read_u8()?;
            let grab_ik = r.read_u8()?;
            let match_pose = r.read_u8()?;
            let unused_byte = r.read_u8()?;
            let actor_base_id = r.read_opt_u32()?;
            let body_part_data_id = r.read_opt_u32()?;
            let fn_len = r.read_u32()? as usize;
            let mut feedback_data = Vec::with_capacity(fn_len.min(64));
            for _ in 0..fn_len {
                feedback_data.push(r.read_f32()?);
            }
            let pn_len = r.read_u32()? as usize;
            let mut pose_matching_data = Vec::with_capacity(pn_len.min(64));
            for _ in 0..pn_len {
                pose_matching_data.push(r.read_f32()?);
            }
            let bn_len = r.read_u32()? as usize;
            let dynamic_bone_bytes = r.read_slice(bn_len)?.to_vec();
            let death_pose_path = r.read_opt_str()?;
            ragdolls.insert(
                form_id,
                RgdlRecord {
                    form_id,
                    edid,
                    version: ver,
                    num_bones,
                    unused_data,
                    feedback_type,
                    foot_ik,
                    look_ik,
                    grab_ik,
                    match_pose,
                    unused_byte,
                    actor_base_id,
                    body_part_data_id,
                    feedback_data,
                    pose_matching_data,
                    dynamic_bone_bytes,
                    death_pose_path,
                },
            );
        }
        let n = r.read_u32()? as usize;
        idle_markers.reserve(n.min(4096));
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let flags = r.read_u8()?;
            let idle_timer = r.read_f32()?;
            let idle_ids = read_u32_vec(&mut r)?;
            idle_markers.insert(
                form_id,
                IdleMarkerRecord {
                    form_id,
                    edid,
                    flags,
                    idle_timer,
                    idle_ids,
                },
            );
        }
    }

    let mut talking_activators = HashMap::new();
    let mut radio_transmitters = Vec::new();
    if version >= 24 && r.remaining() >= 4 {
        let n = r.read_u32()? as usize;
        talking_activators.reserve(n.min(1024));
        for _ in 0..n {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let name = r.read_str()?;
            let model = r.read_opt_str()?;
            let voice_type_id = r.read_opt_u32()?;
            let loop_sound_id = r.read_opt_u32()?;
            let radio_template_id = r.read_opt_u32()?;
            let script_id = r.read_opt_u32()?;
            talking_activators.insert(
                form_id,
                TactRecord {
                    form_id,
                    edid,
                    name,
                    model,
                    voice_type_id,
                    loop_sound_id,
                    radio_template_id,
                    script_id,
                },
            );
        }
        if r.remaining() >= 4 {
            let rn = r.read_u32()? as usize;
            radio_transmitters.reserve(rn.min(1024));
            for _ in 0..rn {
                radio_transmitters.push(RadioTransmitter {
                    refr_id: r.read_u32()?,
                    base_id: r.read_u32()?,
                    world_or_cell_id: r.read_u32()?,
                    pos: r.read_f32x3()?,
                    radius: r.read_f32()?,
                    broadcast_type: r.read_u8()?,
                    static_pct: r.read_f32()?,
                    name: r.read_str()?,
                    voice_type_id: r.read_opt_u32()?,
                    initially_disabled: r.read_bool()?,
                });
            }
        }
    }

    let mut notes = HashMap::new();
    if version >= 25 && r.remaining() >= 4 {
        let nn = r.read_u32()? as usize;
        notes.reserve(nn.min(4096));
        for _ in 0..nn {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let full_name = r.read_str()?;
            let note_type = r.read_u8()?;
            let text = r.read_str()?;
            let tnam_form_id = if version >= 29 {
                r.read_opt_u32()?
            } else {
                None
            };
            notes.insert(
                form_id,
                NoteRecord {
                    form_id,
                    edid,
                    full_name,
                    note_type,
                    text,
                    tnam_form_id,
                },
            );
        }
    }

    let mut effect_shaders = HashMap::new();
    if version >= 27 && r.remaining() >= 4 {
        let en = r.read_u32()? as usize;
        effect_shaders.reserve(en.min(4096));
        for _ in 0..en {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let flags = r.read_u32()?;
            let fill_color = r.read_array::<4>()?;
            let fill_alpha_ratio = r.read_f32()?;
            let edge_color = r.read_array::<4>()?;
            let edge_alpha_ratio = r.read_f32()?;
            let edge_falloff = r.read_f32()?;
            let pulse_freq = r.read_f32()?;
            effect_shaders.insert(
                form_id,
                EfshRecord {
                    form_id,
                    edid,
                    flags,
                    fill_color,
                    fill_alpha_ratio,
                    edge_color,
                    edge_alpha_ratio,
                    edge_falloff,
                    pulse_freq,
                },
            );
        }
    }

    let mut grasses = HashMap::new();
    let mut camera_shots = HashMap::new();
    let mut camera_paths = HashMap::new();
    let mut addon_nodes = HashMap::new();
    let mut loading_screen_types = HashMap::new();
    if version >= 28 && r.remaining() >= 4 {
        let gn = r.read_u32()? as usize;
        grasses.reserve(gn.min(4096));
        for _ in 0..gn {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let model = r.read_opt_str()?;
            let density = r.read_u8()?;
            let min_slope = r.read_u8()?;
            let max_slope = r.read_u8()?;
            let units_from_water = r.read_u16()?;
            let units_from_water_type = r.read_u32()?;
            let position_range = r.read_f32()?;
            let height_range = r.read_f32()?;
            let color_range = r.read_f32()?;
            let wave_period = r.read_f32()?;
            let flags = r.read_u8()?;
            grasses.insert(
                form_id,
                GrasRecord {
                    form_id,
                    edid,
                    model,
                    density,
                    min_slope,
                    max_slope,
                    units_from_water,
                    units_from_water_type,
                    position_range,
                    height_range,
                    color_range,
                    wave_period,
                    flags,
                },
            );
        }
        if r.remaining() >= 4 {
            let cn = r.read_u32()? as usize;
            camera_shots.reserve(cn.min(4096));
            for _ in 0..cn {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let action = r.read_u32()?;
                let location = r.read_u32()?;
                let target = r.read_u32()?;
                let flags = r.read_u32()?;
                let player_time_mult = r.read_f32()?;
                let target_time_mult = r.read_f32()?;
                let global_time_mult = r.read_f32()?;
                let max_time = r.read_f32()?;
                let min_time = r.read_f32()?;
                let target_pct_between_actors = r.read_f32()?;
                camera_shots.insert(
                    form_id,
                    CamsRecord {
                        form_id,
                        edid,
                        action,
                        location,
                        target,
                        flags,
                        player_time_mult,
                        target_time_mult,
                        global_time_mult,
                        max_time,
                        min_time,
                        target_pct_between_actors,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let pn = r.read_u32()? as usize;
            camera_paths.reserve(pn.min(4096));
            for _ in 0..pn {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let conditions = read_conditions(&mut r, version)?;
                let camera_zoom = r.read_u8()?;
                let shot_ids = read_u32_vec(&mut r)?;
                camera_paths.insert(
                    form_id,
                    CpthRecord {
                        form_id,
                        edid,
                        conditions,
                        camera_zoom,
                        shot_ids,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let an = r.read_u32()? as usize;
            addon_nodes.reserve(an.min(4096));
            for _ in 0..an {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let model = r.read_opt_str()?;
                let node_index = r.read_i32()?;
                let sound_id = r.read_opt_u32()?;
                let master_particle_cap = r.read_u16()?;
                let flags = r.read_u16()?;
                addon_nodes.insert(
                    form_id,
                    AddnRecord {
                        form_id,
                        edid,
                        model,
                        node_index,
                        sound_id,
                        master_particle_cap,
                        flags,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let ln = r.read_u32()? as usize;
            loading_screen_types.reserve(ln.min(1024));
            for _ in 0..ln {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let screen_type = r.read_u32()?;
                let data_len = r.read_u32()?;
                loading_screen_types.insert(
                    form_id,
                    LsctRecord {
                        form_id,
                        edid,
                        screen_type,
                        data_len,
                    },
                );
            }
        }
    }

    let mut loaded_plugins = Vec::new();
    let mut hunger_stages = HashMap::new();
    let mut dehydration_stages = HashMap::new();
    let mut sleep_stages = HashMap::new();
    let mut radiation_stages = HashMap::new();
    let mut encounter_zones = HashMap::new();
    let mut default_objects = None;
    let mut debris = HashMap::new();
    let mut media_sets = HashMap::new();
    let mut media_location_controllers = HashMap::new();
    let mut acoustic_spaces = HashMap::new();
    let mut anim_objects = HashMap::new();
    let mut ingredients = HashMap::new();
    if version >= 29 && r.remaining() >= 4 {
        let pln = r.read_u32()? as usize;
        loaded_plugins.reserve(pln.min(256));
        for _ in 0..pln {
            loaded_plugins.push(r.read_str()?);
        }
        if r.remaining() >= 4 {
            hunger_stages = read_need_stage_table(&mut r)?;
        }
        if r.remaining() >= 4 {
            dehydration_stages = read_need_stage_table(&mut r)?;
        }
        if r.remaining() >= 4 {
            sleep_stages = read_need_stage_table(&mut r)?;
        }
        if r.remaining() >= 4 {
            radiation_stages = read_need_stage_table(&mut r)?;
        }
        if r.remaining() >= 4 {
            let ezn = r.read_u32()? as usize;
            encounter_zones.reserve(ezn.min(4096));
            for _ in 0..ezn {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let owner_id = r.read_opt_u32()?;
                let rank = r.read_u8()? as i8;
                let min_level = r.read_u8()? as i8;
                let flags = r.read_u8()?;
                encounter_zones.insert(
                    form_id,
                    EcznRecord {
                        form_id,
                        edid,
                        owner_id,
                        rank,
                        min_level,
                        flags,
                    },
                );
            }
        }
        if r.remaining() >= 1 && r.read_u8()? != 0 {
            let form_id = r.read_u32()?;
            let edid = r.read_str()?;
            let slots = read_u32_vec(&mut r)?;
            default_objects = Some(DefaultObjectsRecord {
                form_id,
                edid,
                slots,
            });
        }
        if r.remaining() >= 4 {
            let dn = r.read_u32()? as usize;
            debris.reserve(dn.min(4096));
            for _ in 0..dn {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let mn = r.read_u32()? as usize;
                let mut models = Vec::with_capacity(mn.min(256));
                for _ in 0..mn {
                    models.push(DebrModelEntry {
                        pct: r.read_u8()?,
                        model: r.read_str()?,
                        has_collision: r.read_bool()?,
                    });
                }
                debris.insert(
                    form_id,
                    DebrRecord {
                        form_id,
                        edid,
                        models,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let msn = r.read_u32()? as usize;
            media_sets.reserve(msn.min(4096));
            for _ in 0..msn {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let full_name = r.read_str()?;
                let set_type = r.read_u32()?;
                let tracks = [
                    r.read_opt_str()?,
                    r.read_opt_str()?,
                    r.read_opt_str()?,
                    r.read_opt_str()?,
                    r.read_opt_str()?,
                    r.read_opt_str()?,
                ];
                let track_db = [
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                    r.read_f32()?,
                ];
                let flags = r.read_u8()?;
                let min_time = r.read_f32()?;
                let max_time = r.read_f32()?;
                let fade_time = r.read_f32()?;
                let intro_sound_id = r.read_opt_u32()?;
                let outro_sound_id = r.read_opt_u32()?;
                media_sets.insert(
                    form_id,
                    MsetRecord {
                        form_id,
                        edid,
                        full_name,
                        set_type,
                        tracks,
                        track_db,
                        flags,
                        min_time,
                        max_time,
                        fade_time,
                        intro_sound_id,
                        outro_sound_id,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let aln = r.read_u32()? as usize;
            media_location_controllers.reserve(aln.min(4096));
            for _ in 0..aln {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let full_name = r.read_str()?;
                let flags = r.read_u32()?;
                let neutral_sets = read_u32_vec(&mut r)?;
                let ally_sets = read_u32_vec(&mut r)?;
                let friend_sets = read_u32_vec(&mut r)?;
                let enemy_sets = read_u32_vec(&mut r)?;
                let location_sets = read_u32_vec(&mut r)?;
                let battle_sets = read_u32_vec(&mut r)?;
                let conditional_factions = read_u32_vec(&mut r)?;
                media_location_controllers.insert(
                    form_id,
                    AlocRecord {
                        form_id,
                        edid,
                        full_name,
                        flags,
                        neutral_sets,
                        ally_sets,
                        friend_sets,
                        enemy_sets,
                        location_sets,
                        battle_sets,
                        conditional_factions,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let asn = r.read_u32()? as usize;
            acoustic_spaces.reserve(asn.min(4096));
            for _ in 0..asn {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let dawn_sound_id = r.read_opt_u32()?;
                let afternoon_sound_id = r.read_opt_u32()?;
                let dusk_sound_id = r.read_opt_u32()?;
                let night_sound_id = r.read_opt_u32()?;
                let walla_sound_id = r.read_opt_u32()?;
                let walla_trigger_count = r.read_u32()?;
                let region_id = r.read_opt_u32()?;
                let env_type = r.read_u32()?;
                let is_interior = r.read_bool()?;
                acoustic_spaces.insert(
                    form_id,
                    AspcRecord {
                        form_id,
                        edid,
                        dawn_sound_id,
                        afternoon_sound_id,
                        dusk_sound_id,
                        night_sound_id,
                        walla_sound_id,
                        walla_trigger_count,
                        region_id,
                        env_type,
                        is_interior,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let ann = r.read_u32()? as usize;
            anim_objects.reserve(ann.min(4096));
            for _ in 0..ann {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let model = r.read_opt_str()?;
                let idle_id = r.read_opt_u32()?;
                anim_objects.insert(
                    form_id,
                    AnioRecord {
                        form_id,
                        edid,
                        model,
                        idle_id,
                    },
                );
            }
        }
        if r.remaining() >= 4 {
            let ign = r.read_u32()? as usize;
            ingredients.reserve(ign.min(4096));
            for _ in 0..ign {
                let form_id = r.read_u32()?;
                let edid = r.read_str()?;
                let full_name = r.read_str()?;
                let model = r.read_opt_str()?;
                let weight = r.read_f32()?;
                let value = r.read_u32()?;
                let flags = r.read_u8()?;
                let en = r.read_u32()? as usize;
                let mut effects = Vec::with_capacity(en.min(64));
                for _ in 0..en {
                    effects.push(SpellEffectEntry {
                        mgef_id: r.read_u32()?,
                        magnitude: r.read_f32()?,
                        area: r.read_u32()?,
                        duration: r.read_u32()?,
                        actor_value: r.read_i32()?,
                    });
                }
                ingredients.insert(
                    form_id,
                    IngrRecord {
                        form_id,
                        edid,
                        full_name,
                        model,
                        weight,
                        value,
                        flags,
                        effects,
                    },
                );
            }
        }
    }

    // Milestone M12 (Pack v32): actor stats, `WEAP` combat data, `LVLI` counts, `XMRC` chests.
    // Older packs (v13..=v31) keep `parsed == false` defaults and empty merchant links.
    let mut merchant_containers = HashMap::new();
    if version >= 32 && r.remaining() >= 4 {
        let ext = read_m12_extension(&mut r)?;
        for (k, st) in ext.npc_stats {
            if let Some(n) = npcs.get_mut(&k) {
                n.stats = st;
            }
        }
        for (k, st) in ext.crea_stats {
            if let Some(c) = creatures.get_mut(&k) {
                c.stats = st;
            }
        }
        for (k, c) in ext.weapon_combat {
            if let Some(wr) = weapons.get_mut(&k) {
                wr.combat = c;
            }
        }
        for (k, flags, chance_none, counts) in ext.lvli_extra {
            if let Some(l) = leveled_items.get_mut(&k) {
                l.flags = flags;
                l.chance_none = chance_none;
                if counts.len() == l.entries.len() {
                    l.entry_counts = counts;
                }
            }
        }
        merchant_containers = ext.merchant_containers;
    }

    let mut race_is_child = HashMap::new();
    let mut actor_death_items = HashMap::new();
    if version >= 33 {
        let count = r.read_u32()? as usize;
        if count > r.remaining() / 5 {
            return Err(FormatError::InvalidData("truncated RACE flags".into()));
        }
        for _ in 0..count {
            let id = r.read_u32()?;
            let child = r.read_u8()?;
            if child > 1 || race_is_child.insert(id, child != 0).is_some() {
                return Err(FormatError::InvalidData("invalid RACE flags".into()));
            }
        }
        if version >= 34 {
            let count = r.read_u32()? as usize;
            if count > r.remaining() / 8 || count > npcs.len() + creatures.len() {
                return Err(FormatError::InvalidData("invalid INAM count".into()));
            }
            for _ in 0..count {
                let actor = r.read_u32()?;
                let list = r.read_u32()?;
                if actor == 0 || list == 0 || !(npcs.contains_key(&actor) || creatures.contains_key(&actor))
                    || actor_death_items.insert(actor, list).is_some()
                {
                    return Err(FormatError::InvalidData("invalid actor INAM link".into()));
                }
            }
        }
        let mut saw_emotions = false;
        let mut saw_landings = false;
        while r.remaining() != 0 {
            let tag = r.read_array::<8>()?;
            if &tag == EMOTION_MAGIC && !saw_emotions {
                saw_emotions = true;
                read_emotions_body(&mut r, &mut dialogue)?;
            } else if &tag == LANDING_MAGIC && !saw_landings {
                saw_landings = true;
                read_map_marker_landings_body(&mut r, &mut map_markers)?;
            } else {
                return Err(FormatError::InvalidData("invalid obidx trailing section".into()));
            }
        }
    }
    let mut esm = EsmIndex::from_parts(
        fallback_esm_path,
        base_objects,
        sounds,
        lights,
        npcs,
        creatures,
        races,
        armors,
        weapons,
        alchs,
        ammos,
        miscs,
        containers,
        form_lists,
        hairs,
        head_parts,
        eyes,
        leveled_items,
        leveled_creatures,
        quests,
        globals,
        scripts,
        texture_sets,
        land_textures,
        interior_cells,
        worlds,
        door_owners,
        dial_grup,
        Some(dialogue),
    )
    .with_voice_types(voice_types)
    .with_loading_screens(loading_screens)
    .with_terminals(terminals)
    .with_factions(factions)
    .with_packages(packages)
    .with_messages(messages)
    .with_reputations(reputations)
    .with_imads(imads)
    .with_imgs(imgs)
    .with_idles(idles)
    .with_musics(musics)
    .with_magic_effects(magic_effects)
    .with_spells(spells)
    .with_alch_effects(alch_effects)
    .with_gmsts(gmsts)
    .with_perks(perks)
    .with_enchantments(enchantments)
    .with_projectiles(projectiles)
    .with_explosions(explosions)
    .with_body_part_datas(body_part_datas)
    .with_combat_styles(combat_styles)
    .with_recipe_categories(recipe_categories)
    .with_recipes(recipes)
    .with_item_mods(item_mods)
    .with_ammo_effects(ammo_effects)
    .with_faction_records(faction_records)
    .with_casinos(casinos)
    .with_caravan_cards(caravan_cards)
    .with_caravan_decks(caravan_decks)
    .with_currencies(currencies)
    .with_weathers(weathers)
    .with_climates(climates)
    .with_leveled_npcs(leveled_npcs)
    .with_door_portals(door_portals)
    .with_persistent_actors(persistent_actors)
    .with_persistent_positions(persistent_positions)
    .with_map_markers(map_markers)
    .with_enable_parents(enable_parents)
    .with_initially_disabled_refs(initially_disabled_refs)
    .with_regions(regions)
    .with_navmesh_info(navmesh_info)
    .with_lighting_templates(lighting_templates)
    .with_waters(waters)
    .with_placeable_waters(placeable_waters)
    .with_challenges(challenges)
    .with_chips(chips)
    .with_classes(classes)
    .with_actor_value_infos(actor_value_infos)
    .with_menu_icons(menu_icons)
    .with_impacts(impacts)
    .with_impact_data_sets(impact_data_sets)
    .with_ragdolls(ragdolls)
    .with_idle_markers(idle_markers)
    .with_talking_activators(talking_activators)
    .with_radio_transmitters(radio_transmitters)
    .with_notes(notes)
    .with_effect_shaders(effect_shaders)
    .with_grasses(grasses)
    .with_camera_shots(camera_shots)
    .with_camera_paths(camera_paths)
    .with_addon_nodes(addon_nodes)
    .with_loading_screen_types(loading_screen_types)
    .with_loaded_plugins(loaded_plugins)
    .with_hunger_stages(hunger_stages)
    .with_dehydration_stages(dehydration_stages)
    .with_sleep_stages(sleep_stages)
    .with_radiation_stages(radiation_stages)
    .with_encounter_zones(encounter_zones)
    .with_default_objects(default_objects)
    .with_debris(debris)
    .with_media_sets(media_sets)
    .with_media_location_controllers(media_location_controllers)
    .with_acoustic_spaces(acoustic_spaces)
    .with_anim_objects(anim_objects)
    .with_ingredients(ingredients)
    .with_merchant_containers(merchant_containers);
    esm.race_is_child = race_is_child;
    esm.actor_death_items = actor_death_items;
    Ok(esm)
}

fn read_emotions_body(r: &mut BinReader<'_>, dialogue: &mut DialogueDatabase) -> Result<()> {
    use openbryo_formats::esm::DialogueEmotion;
    let invalid = || FormatError::InvalidData("invalid dialogue emotion table".into());
    let count = r.read_u32()? as usize;
    if count.checked_mul(11).is_none_or(|n| n > r.remaining()) {
        return Err(invalid());
    }
    let responses: HashSet<_> = dialogue.infos.iter().flat_map(|info| {
        info.response_numbers.iter().map(move |&number| (info.form_id, number))
    }).collect();
    for _ in 0..count {
        let key = (r.read_u32()?, r.read_u8()?);
        let kind = r.read_u8()?;
        let value = r.read_i32()?;
        let animation = r.read_u8()?;
        if kind > 7 || animation > 1 || key.1 == 0 || !responses.contains(&key) {
            return Err(invalid());
        }
        let emotion = DialogueEmotion { kind, value, use_animation: animation != 0 };
        if dialogue.emotions.insert(key, emotion).is_some() {
            return Err(invalid());
        }
    }
    Ok(())
}

fn read_map_marker_landings_body(
    r: &mut BinReader<'_>,
    map_markers: &mut [MapMarkerRecord],
) -> Result<()> {
    let invalid = || FormatError::InvalidData("invalid map marker landing table".into());
    let count = r.read_u32()? as usize;
    if count > map_markers.len() || count.checked_mul(21).is_none_or(|n| n > r.remaining()) {
        return Err(invalid());
    }
    let index: HashMap<u32, usize> = map_markers
        .iter()
        .enumerate()
        .map(|(i, m)| (m.form_id, i))
        .collect();
    let mut seen = HashSet::with_capacity(count);
    for _ in 0..count {
        let id = r.read_u32()?;
        let pos = r.read_f32x3()?;
        let has_rot = r.read_u8()?;
        let rot_z = r.read_f32()?;
        if has_rot > 1
            || !pos.iter().all(|v| v.is_finite())
            || !rot_z.is_finite()
            || !seen.insert(id)
        {
            return Err(invalid());
        }
        let Some(&idx) = index.get(&id) else {
            return Err(invalid());
        };
        map_markers[idx].travel_pos = Some(pos);
        map_markers[idx].travel_rot_z = (has_rot != 0).then_some(rot_z);
    }
    Ok(())
}

const FACEGEN_QUANT_SCALE: f32 = 1024.0;

fn write_quantized_fg(w: &mut BinWriter, vals: &[f32]) {
    for &v in vals {
        let q = if v.is_finite() {
            (v * FACEGEN_QUANT_SCALE)
                .round()
                .clamp(i16::MIN as f32, i16::MAX as f32) as i16
        } else {
            0
        };
        w.write_i16(q);
    }
}

fn read_quantized_fg<const N: usize>(r: &mut BinReader<'_>) -> Result<[f32; N]> {
    let mut out = [0.0f32; N];
    for dst in &mut out {
        *dst = (r.read_i16()? as f32) / FACEGEN_QUANT_SCALE;
    }
    Ok(out)
}

/// Load an `EsmIndex` directly from an `index.obidx` file on disk.
pub fn read_esm_index_file<P: AsRef<Path>>(path: P, fallback_esm_path: PathBuf) -> Result<EsmIndex> {
    let bytes = fs::read(path.as_ref())?;
    decode_esm_index(&bytes, fallback_esm_path)
}

fn sorted_keys<V>(map: &HashMap<u32, V>) -> Vec<u32> {
    let mut keys: Vec<u32> = map.keys().copied().collect();
    keys.sort_unstable();
    keys
}

fn write_opt_span(w: &mut BinWriter, s: Option<ByteSpan>) {
    match s {
        Some(sp) => {
            w.write_u8(1);
            w.write_u64(sp.offset);
            w.write_u64(sp.len);
        }
        None => w.write_u8(0),
    }
}

fn read_opt_span(r: &mut BinReader<'_>) -> Result<Option<ByteSpan>> {
    if r.read_u8()? != 0 {
        Ok(Some(ByteSpan {
            offset: r.read_u64()?,
            len: r.read_u64()?,
        }))
    } else {
        Ok(None)
    }
}

fn write_alt_textures(w: &mut BinWriter, alts: &[AltTexture]) {
    w.write_u32(alts.len() as u32);
    for a in alts {
        w.write_str(&a.node_name);
        w.write_u32(a.txst_id);
        w.write_i32(a.index_3d);
    }
}

fn read_alt_textures(r: &mut BinReader<'_>) -> Result<Vec<AltTexture>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(AltTexture {
            node_name: r.read_str()?,
            txst_id: r.read_u32()?,
            index_3d: r.read_i32()?,
        });
    }
    Ok(out)
}

fn write_u32_vec(w: &mut BinWriter, vals: &[u32]) {
    w.write_u32(vals.len() as u32);
    for &v in vals {
        w.write_u32(v);
    }
}

fn write_u16_vec(w: &mut BinWriter, vals: &[u16]) {
    w.write_u32(vals.len() as u32);
    for &v in vals {
        w.write_u16(v);
    }
}

fn read_u16_vec(r: &mut BinReader<'_>) -> Result<Vec<u16>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        out.push(r.read_u16()?);
    }
    Ok(out)
}

fn write_need_stage_table(w: &mut BinWriter, map: &HashMap<u32, NeedStageRecord>) {
    let keys = sorted_keys(map);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let rec = &map[&k];
        w.write_u32(rec.form_id);
        w.write_str(&rec.edid);
        w.write_u32(rec.trigger_threshold);
        w.write_opt_u32(rec.effect_spell_id);
    }
}

fn read_need_stage_table(r: &mut BinReader<'_>) -> Result<HashMap<u32, NeedStageRecord>> {
    let n = r.read_u32()? as usize;
    let mut out = HashMap::with_capacity(n.min(256));
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let trigger_threshold = r.read_u32()?;
        let effect_spell_id = r.read_opt_u32()?;
        out.insert(
            form_id,
            NeedStageRecord {
                form_id,
                edid,
                trigger_threshold,
                effect_spell_id,
            },
        );
    }
    Ok(out)
}

fn read_u32_vec(r: &mut BinReader<'_>) -> Result<Vec<u32>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(r.read_u32()?);
    }
    Ok(out)
}

fn write_u32_i32_vec(w: &mut BinWriter, vals: &[(u32, i32)]) {
    w.write_u32(vals.len() as u32);
    for &(a, b) in vals {
        w.write_u32(a);
        w.write_i32(b);
    }
}

fn read_u32_i32_vec(r: &mut BinReader<'_>) -> Result<Vec<(u32, i32)>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push((r.read_u32()?, r.read_i32()?));
    }
    Ok(out)
}

fn write_race_parts(w: &mut BinWriter, p: &RaceGenderParts) {
    w.write_opt_str(p.head_model.as_deref());
    w.write_opt_str(p.head_tex.as_deref());
    w.write_opt_str(p.eye_left_model.as_deref());
    w.write_opt_str(p.eye_right_model.as_deref());
    w.write_opt_str(p.upper_body_model.as_deref());
    w.write_opt_str(p.upper_body_tex.as_deref());
    w.write_opt_str(p.left_hand_model.as_deref());
    w.write_opt_str(p.right_hand_model.as_deref());
    w.write_opt_str(p.hand_tex.as_deref());
}

fn read_race_parts(r: &mut BinReader<'_>) -> Result<RaceGenderParts> {
    Ok(RaceGenderParts {
        head_model: r.read_opt_str()?,
        head_tex: r.read_opt_str()?,
        eye_left_model: r.read_opt_str()?,
        eye_right_model: r.read_opt_str()?,
        upper_body_model: r.read_opt_str()?,
        upper_body_tex: r.read_opt_str()?,
        left_hand_model: r.read_opt_str()?,
        right_hand_model: r.read_opt_str()?,
        hand_tex: r.read_opt_str()?,
    })
}

fn write_cell_lighting_full(w: &mut BinWriter, l: CellLighting) {
    w.write_f32x3(l.ambient);
    w.write_f32x3(l.directional);
    w.write_f32x3(l.fog_color);
    w.write_f32(l.fog_near);
    w.write_f32(l.fog_far);
    w.write_i32(l.dir_rot_xy);
    w.write_i32(l.dir_rot_z);
    w.write_f32(l.dir_fade);
    w.write_f32(l.fog_clip_dist);
    w.write_f32(l.fog_power);
}

fn read_cell_lighting_full(r: &mut BinReader<'_>) -> Result<CellLighting> {
    Ok(CellLighting {
        ambient: r.read_f32x3()?,
        directional: r.read_f32x3()?,
        fog_color: r.read_f32x3()?,
        fog_near: r.read_f32()?,
        fog_far: r.read_f32()?,
        dir_rot_xy: r.read_i32()?,
        dir_rot_z: r.read_i32()?,
        dir_fade: r.read_f32()?,
        fog_clip_dist: r.read_f32()?,
        fog_power: r.read_f32()?,
    })
}

fn write_cell_meta(w: &mut BinWriter, c: &CellMeta) {
    w.write_u32(c.form_id);
    w.write_str(&c.edid);
    w.write_str(&c.full_name);
    w.write_bool(c.is_interior);
    w.write_u8(c.flags);
    w.write_opt_f32(c.water_height);
    match c.grid {
        Some((gx, gy)) => {
            w.write_u8(1);
            w.write_i32(gx);
            w.write_i32(gy);
        }
        None => w.write_u8(0),
    }
    match c.lighting {
        Some(l) => {
            w.write_u8(1);
            write_cell_lighting_full(w, l);
        }
        None => w.write_u8(0),
    }
    w.write_opt_u32(c.world_form_id);
    write_opt_span(w, c.child_grup);
    w.write_opt_u32(c.owner_id);
    match c.owner_rank {
        Some(rk) => {
            w.write_u8(1);
            w.write_i32(rk);
        }
        None => w.write_u8(0),
    }
    w.write_opt_u32(c.music_type_id);
    w.write_u32(c.ref_count);
    // Pack v21+: `LTMP` / `LNAM` / `XCWT` / `XCLR` / `XCIM`
    w.write_opt_u32(c.lighting_template_id);
    w.write_u32(c.inherit_flags);
    w.write_opt_u32(c.water_id);
    write_u32_vec(w, &c.region_ids);
    w.write_opt_u32(c.image_space_id);
    // Pack v29+: `XEZN` / `XCAS`
    w.write_opt_u32(c.encounter_zone_id);
    w.write_opt_u32(c.acoustic_space_id);
}

fn read_cell_meta(r: &mut BinReader<'_>, version: u32) -> Result<CellMeta> {
    let form_id = r.read_u32()?;
    let edid = r.read_str()?;
    let full_name = r.read_str()?;
    let is_interior = r.read_bool()?;
    let flags = r.read_u8()?;
    let water_height = r.read_opt_f32()?;
    let grid = if r.read_u8()? != 0 {
        Some((r.read_i32()?, r.read_i32()?))
    } else {
        None
    };
    let lighting = if r.read_u8()? != 0 {
        if version >= 21 {
            Some(read_cell_lighting_full(r)?)
        } else {
            Some(CellLighting {
                ambient: r.read_f32x3()?,
                directional: r.read_f32x3()?,
                fog_color: r.read_f32x3()?,
                fog_near: r.read_f32()?,
                fog_far: r.read_f32()?,
                ..CellLighting::default()
            })
        }
    } else {
        None
    };
    let world_form_id = r.read_opt_u32()?;
    let child_grup = read_opt_span(r)?;
    let owner_id = r.read_opt_u32()?;
    let owner_rank = if r.read_u8()? != 0 {
        Some(r.read_i32()?)
    } else {
        None
    };
    let music_type_id = if version >= 15 {
        r.read_opt_u32()?
    } else {
        None
    };
    let ref_count = if version >= 17 {
        r.read_u32()?
    } else {
        CELL_REF_COUNT_UNKNOWN
    };
    let (lighting_template_id, inherit_flags, water_id, region_ids, image_space_id) =
        if version >= 21 {
            (
                r.read_opt_u32()?,
                r.read_u32()?,
                r.read_opt_u32()?,
                read_u32_vec(r)?,
                r.read_opt_u32()?,
            )
        } else {
            (None, 0, None, Vec::new(), None)
        };
    let (encounter_zone_id, acoustic_space_id) = if version >= 29 {
        (r.read_opt_u32()?, r.read_opt_u32()?)
    } else {
        (None, None)
    };
    Ok(CellMeta {
        form_id,
        edid,
        full_name,
        is_interior,
        flags,
        water_height,
        grid,
        lighting,
        world_form_id,
        child_grup,
        overlay_child_grups: Vec::new(),
        owner_id,
        owner_rank,
        music_type_id,
        lighting_template_id,
        inherit_flags,
        water_id,
        region_ids,
        image_space_id,
        encounter_zone_id,
        acoustic_space_id,
        ref_count,
    })
}

fn write_dialogue_db(w: &mut BinWriter, db: &DialogueDatabase) {
    let topic_keys = sorted_keys(&db.topics);
    w.write_u32(topic_keys.len() as u32);
    for k in topic_keys {
        let t = &db.topics[&k];
        w.write_u32(t.form_id);
        w.write_str(&t.edid);
        w.write_str(&t.full_name);
        w.write_u8(t.dialogue_type);
        w.write_u8(t.flags);
    }

    w.write_u32(db.infos.len() as u32);
    for info in &db.infos {
        w.write_u32(info.form_id);
        w.write_u32(info.dial_id);
        w.write_u32(info.quest_id);
        w.write_u8(info.flags);
        w.write_opt_u32(info.prev_info_id);
        w.write_opt_str(info.prompt_override.as_deref());
        w.write_u32(info.responses.len() as u32);
        for resp in &info.responses {
            w.write_str(resp);
        }
        w.write_u32(info.response_numbers.len() as u32);
        w.write_bytes(&info.response_numbers);
        w.write_opt_u32(info.response_sound_id);
        write_conditions(w, &info.conditions);
        write_u32_vec(w, &info.linked_topics);
        write_u32_vec(w, &info.follow_up_infos);
        write_u32_vec(w, &info.add_topics);
        w.write_opt_u32(info.speaker_id);
        w.write_u32(info.result_scripts.len() as u32);
        for rs in &info.result_scripts {
            w.write_u32(rs.bytecode.len() as u32);
            w.write_bytes(&rs.bytecode);
            write_u32_vec(w, &rs.refs);
        }
        w.write_u32(info.end_scripts.len() as u32);
        for rs in &info.end_scripts {
            w.write_u32(rs.bytecode.len() as u32);
            w.write_bytes(&rs.bytecode);
            write_u32_vec(w, &rs.refs);
        }
    }

    let spk_keys = sorted_keys(&db.speaker_infos);
    w.write_u32(spk_keys.len() as u32);
    for spk in spk_keys {
        let list = &db.speaker_infos[&spk];
        w.write_u32(spk);
        w.write_u32(list.len() as u32);
        for &idx in list {
            w.write_u32(idx as u32);
        }
    }
}

fn read_dialogue_db(r: &mut BinReader<'_>, version: u32) -> Result<DialogueDatabase> {
    let tn = r.read_u32()? as usize;
    let mut topics = HashMap::with_capacity(tn);
    for _ in 0..tn {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let dialogue_type = r.read_u8()?;
        let flags = r.read_u8()?;
        topics.insert(
            form_id,
            DialogueTopic {
                form_id,
                edid,
                full_name,
                dialogue_type,
                flags,
            },
        );
    }

    let in_len = r.read_u32()? as usize;
    let mut infos = Vec::with_capacity(in_len);
    let mut topic_infos: HashMap<u32, Vec<usize>> = HashMap::with_capacity(tn);
    for idx in 0..in_len {
        let form_id = r.read_u32()?;
        let dial_id = r.read_u32()?;
        let quest_id = r.read_u32()?;
        let flags = r.read_u8()?;
        let prev_info_id = r.read_opt_u32()?;
        let prompt_override = r.read_opt_str()?;
        let rn = r.read_u32()? as usize;
        let mut responses = Vec::with_capacity(rn);
        for _ in 0..rn {
            responses.push(r.read_str()?);
        }
        let rnum_len = r.read_u32()? as usize;
        let response_numbers = r.read_slice(rnum_len)?.to_vec();
        let response_sound_id = if version >= 24 {
            r.read_opt_u32()?
        } else {
            None
        };
        let conditions = read_conditions(r, version)?;
        let linked_topics = read_u32_vec(r)?;
        let follow_up_infos = read_u32_vec(r)?;
        let add_topics = read_u32_vec(r)?;
        let speaker_id = r.read_opt_u32()?;
        let rsn = r.read_u32()? as usize;
        let mut result_scripts = Vec::with_capacity(rsn);
        for _ in 0..rsn {
            let blen = r.read_u32()? as usize;
            let bytecode = r.read_slice(blen)?.to_vec();
            let refs = read_u32_vec(r)?;
            result_scripts.push(CompiledScript { bytecode, refs });
        }
        let esn = r.read_u32()? as usize;
        let mut end_scripts = Vec::with_capacity(esn);
        for _ in 0..esn {
            let blen = r.read_u32()? as usize;
            let bytecode = r.read_slice(blen)?.to_vec();
            let refs = read_u32_vec(r)?;
            end_scripts.push(CompiledScript { bytecode, refs });
        }
        topic_infos.entry(dial_id).or_default().push(idx);
        infos.push(DialogueInfo {
            form_id,
            dial_id,
            quest_id,
            flags,
            prev_info_id,
            prompt_override,
            responses,
            response_numbers,
            response_sound_id,
            conditions,
            linked_topics,
            follow_up_infos,
            add_topics,
            speaker_id,
            result_scripts,
            end_scripts,
        });
    }

    let sn = r.read_u32()? as usize;
    let mut speaker_infos = HashMap::with_capacity(sn);
    for _ in 0..sn {
        let spk = r.read_u32()?;
        let cnt = r.read_u32()? as usize;
        let mut list = Vec::with_capacity(cnt);
        for _ in 0..cnt {
            list.push(r.read_u32()? as usize);
        }
        speaker_infos.insert(spk, list);
    }

    Ok(DialogueDatabase {
        shared: Default::default(),
        emotions: Default::default(),
        topics,
        infos,
        speaker_infos,
        topic_infos,
    })
}

pub(crate) fn write_conditions(w: &mut BinWriter, conds: &[Condition]) {
    w.write_u32(conds.len() as u32);
    for c in conds {
        w.write_u8(c.operator);
        w.write_f32(c.comp_val);
        w.write_u16(c.func_id);
        w.write_u32(c.param1);
        w.write_u32(c.param2);
        w.write_u32(c.run_on);
        w.write_u32(c.reference);
    }
}

pub(crate) fn read_conditions(r: &mut BinReader<'_>, version: u32) -> Result<Vec<Condition>> {
    let n = r.read_u32()? as usize;
    let width = if version >= 20 { 23 } else { 19 };
    if n > r.remaining() / width {
        return Err(FormatError::InvalidData("invalid CTDA count".into()));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(Condition {
            operator: r.read_u8()?,
            comp_val: r.read_f32()?,
            func_id: r.read_u16()?,
            param1: r.read_u32()?,
            param2: r.read_u32()?,
            run_on: r.read_u32()?,
            reference: if version >= 20 { r.read_u32()? } else { 0 },
        });
    }
    Ok(out)
}

fn write_opt_compiled_script(w: &mut BinWriter, sc: Option<&CompiledScript>) {
    match sc {
        Some(cs) => {
            w.write_u8(1);
            w.write_u32(cs.bytecode.len() as u32);
            w.write_bytes(&cs.bytecode);
            write_u32_vec(w, &cs.refs);
        }
        None => w.write_u8(0),
    }
}

fn read_opt_compiled_script(r: &mut BinReader<'_>) -> Result<Option<CompiledScript>> {
    if r.read_u8()? != 0 {
        let blen = r.read_u32()? as usize;
        let bytecode = r.read_slice(blen)?.to_vec();
        let refs = read_u32_vec(r)?;
        Ok(Some(CompiledScript { bytecode, refs }))
    } else {
        Ok(None)
    }
}

fn write_imad_color_keys(w: &mut BinWriter, keys: &[ImadColorKey]) {
    w.write_u32(keys.len() as u32);
    for k in keys {
        w.write_f32(k.time);
        w.write_f32(k.rgba[0]);
        w.write_f32(k.rgba[1]);
        w.write_f32(k.rgba[2]);
        w.write_f32(k.rgba[3]);
    }
}

fn read_imad_color_keys(r: &mut BinReader<'_>) -> Result<Vec<ImadColorKey>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(ImadColorKey {
            time: r.read_f32()?,
            rgba: [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?],
        });
    }
    Ok(out)
}

fn write_imad_float_keys(w: &mut BinWriter, keys: &[ImadFloatKey]) {
    w.write_u32(keys.len() as u32);
    for k in keys {
        w.write_f32(k.time);
        w.write_f32(k.value);
    }
}

fn read_imad_float_keys(r: &mut BinReader<'_>) -> Result<Vec<ImadFloatKey>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(ImadFloatKey {
            time: r.read_f32()?,
            value: r.read_f32()?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obidx_roundtrip_preserves_esm_and_dialogue() {
        let mut base_objects = HashMap::new();
        base_objects.insert(
            0x1234,
            BaseObject {
                form_id: 0x1234,
                sig: *b"STAT",
                edid: "TestHouse".into(),
                full_name: "Test House".into(),
                desc: "A quiet clinic in Goodsprings.".into(),
                model: Some("meshes\\test\\house.nif".into()),
                alt_textures: vec![AltTexture {
                    node_name: "Wall".into(),
                    txst_id: 0x99,
                    index_3d: 0,
                }],
                open_sound_id: Some(0x55),
                close_sound_id: None,
                script_id: Some(0x4001),
                furn_marker_flags: 0x4000_0004,
            },
        );
        let mut weapons = HashMap::new();
        weapons.insert(
            0x2000,
            WeaponRecord {
                form_id: 0x2000,
                edid: "WeapNV9mmPistol".into(),
                full_name: "9mm Pistol".into(),
                model: Some("meshes\\weapons\\9mm.nif".into()),
                ammo_id: Some(0x2001),
                value: 100,
                health: 200,
                weight: 1.5,
                base_damage: 16,
                clip_size: 13,
                anim_type: 3,
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.5,
                spread: 1.2,
                fire_sound_id: Some(0x300),
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: Some(0x8f20f),
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 16,
                crit_mult: 1.0,
                mod_ids: [Some(0x6001), None, None],
                mod_effects: [(2, 7.0), (0, 0.0), (0, 0.0)], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        let mut door_owners = HashMap::new();
        door_owners.insert(0xAAAA, DoorOwner::Interior { cell_idx: 0 });
        door_owners.insert(0xBBBB, DoorOwner::World { world_idx: 0 });

        let mut dlg = DialogueDatabase::default();
        let emotion = openbryo_formats::esm::DialogueEmotion { kind: 5, value: 42, use_animation: true };
        dlg.emotions.insert((0x1F01, 1), emotion);
        dlg.topics.insert(
            0xD001,
            DialogueTopic {
                form_id: 0xD001,
                edid: "GREETING".into(),
                full_name: "Greeting".into(),
                dialogue_type: 0,
                flags: 0x02,
            },
        );
        dlg.infos.push(DialogueInfo {
            form_id: 0x1F01,
            dial_id: 0xD001,
            quest_id: 0x5000,
            flags: 0x04,
            prev_info_id: None,
            prompt_override: Some("Hello Doc!".into()),
            responses: vec!["Welcome back to Goodsprings.".into()],
            response_numbers: vec![1],
            response_sound_id: None,
            conditions: vec![Condition {
                operator: 0,
                comp_val: 1.0,
                func_id: 72,
                param1: 0x104C0C,
                param2: 0,
                run_on: 0,
                reference: 0,
            }],
            linked_topics: vec![0xD002],
            follow_up_infos: vec![0x1F02],
            add_topics: vec![0xD003],
            speaker_id: Some(0x104C0C),
            result_scripts: vec![CompiledScript {
                bytecode: vec![0x1E, 0x00, 0x00, 0x00],
                refs: vec![0x0000_000F],
            }],
            end_scripts: vec![CompiledScript {
                bytecode: vec![0x1E, 0x00, 0x00, 0x00],
                refs: vec![0x0010_4C1C],
            }],
        });
        dlg.speaker_infos.insert(0x104C0C, vec![0]);
        dlg.topic_infos.insert(0xD001, vec![0]);

        let mut npcs = HashMap::new();
        npcs.insert(
            0x104C78,
            NpcRecord {
                form_id: 0x104C78,
                edid: "GSChet".into(),
                full_name: "Chet".into(),
                is_female: false,
                acbs_flags: 0,
                level: 5,
                base_health: 120,
                aggression: 0,
                services: 0x047F,
                race_id: None,
                template_id: None,
                voice_type_id: Some(0x0010_512d),
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: vec![(0x0010_4c6e, 0)],
                packages: vec![0x0016_8fac],
                script_id: Some(0x4001),
                combat_style_id: Some(0x0000_003d),
                class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        let mut globals = HashMap::new();
        globals.insert(
            0x3001,
            GlobalRecord {
                form_id: 0x3001,
                edid: "VNight".into(),
                value_type: b's',
                value: 1.0,
            },
        );
        let mut scripts = HashMap::new();
        scripts.insert(
            0x4001,
            ScriptRecord {
                form_id: 0x4001,
                edid: "NightQuestScript".into(),
                script_type: 1,
                ref_count: 1,
                compiled_size: 4,
                var_count: 1,
                bytecode: vec![0x1D, 0x00, 0x00, 0x00],
                vars: vec![ScriptVar {
                    index: 1,
                    var_type: 1,
                    name: "flag".into(),
                }],
                refs: vec![0x3001],
            },
        );

        let esm = EsmIndex::from_parts(
            PathBuf::from("FalloutNV.esm"),
            base_objects,
            HashMap::new(),
            HashMap::new(),
            npcs,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            weapons,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            globals,
            scripts,
            HashMap::new(),
            HashMap::new(),
            vec![CellMeta {
                form_id: 0xC001,
                edid: "GSDocMitchellHouse".into(),
                full_name: "Doc Mitchell's House".into(),
                is_interior: true,
                flags: 1,
                water_height: None,
                grid: None,
                lighting: Some(CellLighting::default()),
                world_form_id: None,
                child_grup: Some(ByteSpan { offset: 100, len: 500 }),
                overlay_child_grups: Vec::new(),
                owner_id: Some(0x104C78),
                owner_rank: Some(1),
                music_type_id: Some(0x00090907),
                lighting_template_id: None,
                inherit_flags: 0,
                water_id: None,
                region_ids: Vec::new(),
                image_space_id: None,
                encounter_zone_id: None,
                acoustic_space_id: None,
                ref_count: 42,
            }],
            vec![WorldMeta {
                form_id: 0x000DA726,
                edid: "WastelandNV".into(),
                full_name: "Mojave Wasteland".into(),
                music_type_id: None,
                persistent_grup: None,
                cells: vec![CellMeta {
                    form_id: 0xC002,
                    edid: "Goodsprings".into(),
                    full_name: "Goodsprings".into(),
                    is_interior: false,
                    flags: 0,
                    water_height: None,
                    grid: Some((-18, 0)),
                    lighting: None,
                    world_form_id: Some(0x000DA726),
                    child_grup: None,
                    overlay_child_grups: Vec::new(),
                    owner_id: None,
                    owner_rank: None,
                    music_type_id: None,
                    lighting_template_id: None,
                    inherit_flags: 0,
                    water_id: None,
                    region_ids: Vec::new(),
                    image_space_id: None,
                    encounter_zone_id: None,
                    acoustic_space_id: None,
                    ref_count: 17,
                }],
                grid_index: HashMap::from([((-18, 0), 0)]),
                ..WorldMeta::default()
            }],
            door_owners,
            Some(ByteSpan { offset: 999, len: 2048 }),
            Some(dlg),
        )
        .with_voice_types(HashMap::from([(
            0x0010_512d,
            "MaleAdult04".to_string(),
        )]))
        .with_loading_screens(vec![LoadingScreenRecord {
            form_id: 0x0016_6d93,
            edid: "EnclaveLoadScreen01".into(),
            icon: "textures\\interface\\loading\\loading_desktop01.dds".into(),
            desc: "War never changes in the Mojave Wasteland.".into(),
        }])
        .with_terminals(HashMap::from([(
            0x0006_4b87,
            TerminalRecord {
                form_id: 0x0006_4b87,
                edid: "DefaultUnlockTermDESK1Easy".into(),
                full_name: "Terminal".into(),
                desc: "SoftLock Solutions, Inc".into(),
                difficulty: 1,
                flags: 0,
                items: vec![TerminalMenuItem {
                    label: "Disengage Lock".into(),
                    result_text: "Unlocking...".into(),
                    note_id: None,
                    ..Default::default()
                }],
            },
        )]))
        .with_factions(HashMap::from([(
            0x0010_4c6e,
            "GoodspringsFaction".to_string(),
        )]))
        .with_packages(HashMap::from([(
            0x0016_8fac,
            PackageRecord {
                form_id: 0x0016_8fac,
                edid: "GSChetStoreSandbox".into(),
                flags: 0,
                package_type: openbryo_formats::esm::PACK_TYPE_SANDBOX,
                schedule: PackageSchedule::default(),
                location: Some(PackageLocation {
                    loc_type: 1,
                    loc_id: 0x0010_57f1,
                    radius: 512,
                }),
                target: None,
                conditions: Vec::new(),
                on_begin_script: None,
                on_end_script: None,
                on_change_script: None,
            },
        )]))
        .with_imads(HashMap::from([(
            0x0012_0E95,
            ImadRecord {
                form_id: 0x0012_0E95,
                edid: "VCG01FadeInFromBlackISFX".into(),
                animatable: true,
                duration: 7.0,
                fade_keys: vec![
                    ImadColorKey { time: 0.0, rgba: [1.0, 1.0, 1.0, 1.0] },
                    ImadColorKey { time: 0.71, rgba: [1.0, 1.0, 1.0, 0.0] },
                ],
                tint_keys: Vec::new(),
                blur_keys: vec![
                    ImadFloatKey { time: 0.0, value: 5.0 },
                    ImadFloatKey { time: 1.0, value: 0.0 },
                ],
                wobble_keys: vec![ImadFloatKey { time: 0.0, value: 0.1 }],
                radial_keys: Vec::new(),
                is_blackout: false,
            },
        )]))
        .with_imgs(HashMap::from([(
            0x000A_0001,
            ImgsRecord {
                form_id: 0x000A_0001,
                edid: "DefaultImageSpace".into(),
                saturation: 1.0,
                brightness: 1.0,
                contrast: 1.0,
                tint_amount: 0.0,
                tint_color: [1.0, 1.0, 1.0],
            },
        )]))
        .with_idles(HashMap::from([(
            0x0010_5501,
            IdleRecord {
                form_id: 0x0010_5501,
                edid: "VCG01DocGiveMirror".into(),
                kf_path: Some("meshes\\characters\\_male\\idleanims\\docgivemirror.kf".into()),
                anim_flags: 1,
                loop_min: 0,
                loop_max: 0,
                parent_id: None,
                prev_sibling_id: None,
            },
        )]))
        .with_musics(HashMap::from([(
            0x000A_0002,
            MuscRecord {
                form_id: 0x000A_0002,
                edid: "MUSGoodsprings".into(),
                filename: "music\\goodsprings\\explore.mp3".into(),
            },
        )]))
        .with_persistent_positions(HashMap::from([(0x0010_4E85, [-72000.0, 4200.0, 8800.0])]))
        .with_messages(HashMap::from([(
            0x0009_871a,
            MessageRecord {
                form_id: 0x0009_871a,
                edid: "CGTutorialPipboy".into(),
                title: "Pip-Boy".into(),
                desc: "Press [B / Tab] to open your Pip-Boy.".into(),
                flags: 1,
                buttons: vec!["OK".into()],
                button_conditions: vec![vec![Condition {
                    operator: 0x60,
                    comp_val: 1.0,
                    func_id: openbryo_formats::esm::CTDA_GET_ITEM_COUNT,
                    param1: 0x1234,
                    param2: 0,
                    run_on: 0,
                    reference: 0,
                }]],
                icon_id: None,
                display_time: 10,
            },
        )]))
        .with_reputations(HashMap::from([(
            0x0010_4c22,
            ReputationRecord {
                form_id: 0x0010_4c22,
                edid: "RepNVGoodsprings".into(),
                full_name: "Goodsprings".into(),
                icon: String::new(),
                positive_threshold: 15.0,
                negative_threshold: 15.0,
            },
        )]));

        let mut esm = esm;
        esm.actor_death_items.insert(0x104C78, 0x900);
        let bytes = encode_esm_index(&esm);
        let decoded = decode_esm_index(&bytes, PathBuf::from("FalloutNV.esm")).unwrap();

        assert_eq!(decoded.actor_death_items, esm.actor_death_items);
        assert_eq!(decoded.base_objects.len(), 1);
        assert_eq!(decoded.loading_screens.len(), 1);
        assert_eq!(decoded.loading_screens[0].edid, "EnclaveLoadScreen01");
        assert_eq!(
            decoded.loading_screens[0].icon,
            "textures\\interface\\loading\\loading_desktop01.dds"
        );
        assert!(decoded.loading_screens[0].desc.contains("Mojave"));
        assert_eq!(
            decoded.resolve_actor_voice_type(0x104C78, false),
            Some("MaleAdult04")
        );
        assert_eq!(decoded.base_objects[&0x1234].edid, "TestHouse");
        assert_eq!(decoded.weapons[&0x2000].clip_size, 13);
        assert_eq!(decoded.door_owners[&0xAAAA], DoorOwner::Interior { cell_idx: 0 });
        assert_eq!(decoded.worlds[0].grid_index[&(-18, 0)], 0);
        let dd = decoded.dialogue();
        assert_eq!(dd.emotions[&(0x1F01, 1)], emotion);
        let end = bytes.len() - EMOTION_MAGIC.len() - 4 - 11;
        let no_emotions = decode_esm_index(&bytes[..end], PathBuf::new()).unwrap();
        assert!(no_emotions.dialogue().emotions.is_empty());
        assert_eq!(no_emotions.actor_death_items, esm.actor_death_items);
        // v33 predates the count and (actor, list) pair, with or without OBEMO01.
        let mut legacy_bytes = bytes[..end - 12].to_vec();
        legacy_bytes[8..12].copy_from_slice(&33u32.to_le_bytes());
        let legacy = decode_esm_index(&legacy_bytes, PathBuf::new()).unwrap();
        assert!(legacy.dialogue().emotions.is_empty() && legacy.actor_death_items.is_empty());
        legacy_bytes.extend_from_slice(&bytes[end..]);
        let legacy = decode_esm_index(&legacy_bytes, PathBuf::new()).unwrap();
        assert_eq!(legacy.dialogue().emotions, dd.emotions);
        assert!(legacy.actor_death_items.is_empty());
        assert!(decode_esm_index(&bytes[..end - 1], PathBuf::new()).is_err());
        for (offset, value) in [(12, u32::MAX), (8, 0), (8, 0xdeadbeef), (4, 0)] {
            let mut bad = bytes.clone();
            bad[end - offset..end - offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(decode_esm_index(&bad, PathBuf::new()).is_err());
        }
        assert!(decode_esm_index(&bytes[..bytes.len() - 1], PathBuf::new()).is_err());
        for (offset, value) in [(4, 2), (5, 8), (10, 2)] {
            let mut bad = bytes.clone();
            bad[bytes.len() - 11 + offset] = value;
            assert!(decode_esm_index(&bad, PathBuf::new()).is_err());
        }
        assert_eq!(dd.topics.len(), 1);
        assert_eq!(dd.infos.len(), 1);
        assert_eq!(dd.infos[0].responses[0], "Welcome back to Goodsprings.");
        assert_eq!(dd.infos[0].result_scripts.len(), 1);
        assert_eq!(dd.infos[0].result_scripts[0].refs, vec![0x0000_000F]);
        assert!(decoded.npcs[&0x104C78].is_merchant());
        assert_eq!(decoded.globals[&0x3001].edid, "VNight");
        assert_eq!(decoded.scripts[&0x4001].edid, "NightQuestScript");
        assert_eq!(dd.speaker_infos[&0x104C0C], vec![0]);
        assert_eq!(dd.topic_infos[&0xD001], vec![0]);
        assert_eq!(
            decoded.find_terminal_by_edid("DefaultUnlockTermDESK1Easy").unwrap().difficulty,
            1
        );
        assert_eq!(decoded.find_faction_edid(0x0010_4c6e), Some("GoodspringsFaction"));
        assert_eq!(decoded.npcs[&0x104C78].factions, vec![(0x0010_4c6e, 0)]);
        assert_eq!(decoded.npcs[&0x104C78].packages, vec![0x0016_8fac]);
        assert_eq!(
            decoded.find_package_by_edid("GSChetStoreSandbox").unwrap().package_type,
            openbryo_formats::esm::PACK_TYPE_SANDBOX
        );
        assert_eq!(
            decoded.find_message_by_edid("CGTutorialPipboy").unwrap().title,
            "Pip-Boy"
        );
        assert_eq!(decoded.messages, esm.messages);
        assert_eq!(decoded.base_objects[&0x1234].script_id, Some(0x4001));
        assert_eq!(decoded.npcs[&0x104C78].script_id, Some(0x4001));
        assert_eq!(decoded.scripts[&0x4001].compiled_size, 4);
        assert_eq!(
            decoded.find_reputation_by_edid("RepNVGoodsprings").unwrap().full_name,
            "Goodsprings"
        );
        assert_eq!(
            decoded.find_imad_by_edid("VCG01FadeInFromBlackISFX").unwrap().duration,
            7.0
        );
        assert_eq!(decoded.imgs.len(), 1);
        assert_eq!(
            decoded.find_idle_by_edid("VCG01DocGiveMirror").unwrap().kf_path.as_deref(),
            Some("meshes\\characters\\_male\\idleanims\\docgivemirror.kf")
        );
        assert_eq!(
            decoded.find_musc_by_edid("MUSGoodsprings").unwrap().filename,
            "music\\goodsprings\\explore.mp3"
        );
        assert_eq!(decoded.persistent_positions[&0x0010_4E85], [-72000.0, 4200.0, 8800.0]);
        assert!(dd.infos[0].is_say_once());
        assert_eq!(dd.infos[0].follow_up_infos, vec![0x1F02]);
        assert_eq!(dd.infos[0].add_topics, vec![0xD003]);
        assert_eq!(dd.infos[0].end_scripts.len(), 1);
    }

    #[test]
    fn phase3_obidx_v12_roundtrips_all_layer3_tables() {
        use openbryo_formats::esm::{
            BodyPartEntry, BptdRecord, ClmtRecord, CstyRecord, EnchRecord, ExplRecord, GmstRecord,
            GmstValue, ImodRecord, LeveledNpcEntry, LeveledNpcRecord, PerkEffectEntry,
            PerkEntryKind, PerkRecord, ProjRecord, RcctRecord, RcpeRecord, SpellEffectEntry,
            WthrColorSlots, WthrRecord,
        };

        let mut esm = EsmIndex::from_parts(
            PathBuf::from("FalloutNV.esm"),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
        .with_gmsts(HashMap::from([(
            0x1001,
            GmstRecord {
                form_id: 0x1001,
                edid: "fBarterBuyBase".into(),
                value: GmstValue::Float(1.55),
            },
        )]))
        .with_perks(HashMap::from([(
            0x2001,
            PerkRecord {
                form_id: 0x2001,
                edid: "Toughness".into(),
                full_name: "Toughness".into(),
                desc: "+3 DT".into(),
                is_trait: false,
                min_level: 6,
                num_ranks: 2,
                is_playable: true,
                is_hidden: false,
                conditions: Vec::new(),
                entries: vec![PerkEffectEntry {
                    rank: 0,
                    priority: 0,
                    kind: PerkEntryKind::EntryPoint {
                        entry_point: 0x38,
                        function: 2,
                        value: 3.0,
                    },
                    conditions: Vec::new(),
                }],
            },
        )]))
        .with_enchantments(HashMap::from([(
            0x3001,
            EnchRecord {
                form_id: 0x3001,
                edid: "EnchArmor".into(),
                full_name: "Bonus".into(),
                ench_type: 3,
                effects: vec![SpellEffectEntry {
                    mgef_id: 0x3010,
                    magnitude: 5.0,
                    area: 0,
                    duration: 0,
                    actor_value: 43,
                }],
            },
        )]))
        .with_projectiles(HashMap::from([(
            0x4001,
            ProjRecord {
                form_id: 0x4001,
                edid: "PlasmaProj".into(),
                full_name: "Plasma".into(),
                flags: 0x0002,
                proj_type: 1,
                gravity: 0.2,
                speed: 2200.0,
                range: 5000.0,
                light_id: None,
                explosion_id: Some(0x4002),
                impact_force: 12.0,
                explosion_proximity: 0.0,
                explosion_timer: 2.5,
            },
        )]))
        .with_explosions(HashMap::from([(
            0x4002,
            ExplRecord {
                form_id: 0x4002,
                edid: "PlasmaExpl".into(),
                full_name: "Boom".into(),
                force: 80.0,
                damage: 75.0,
                radius: 300.0,
                light_id: None,
                sound_id: None,
                flags: 2,
                is_radius: 150.0,
            },
        )]))
        .with_body_part_datas(HashMap::from([(
            0x5001,
            BptdRecord {
                form_id: 0x5001,
                edid: "DefaultBPTD".into(),
                model: None,
                parts: vec![BodyPartEntry {
                    name: "Head".into(),
                    node_name: "Bip01 Head".into(),
                    vats_target: "Head".into(),
                    ik_data_start: String::new(),
                    damage_mult: 2.0,
                    flags: 1,
                    part_type: 1,
                    health_percent: 20,
                    actor_value: 25,
                    to_hit_chance: 65,
                    ..BodyPartEntry::default()
                }],
                ragdoll_id: None,
            },
        )]))
        .with_combat_styles(HashMap::from([(
            0x5002,
            CstyRecord {
                form_id: 0x5002,
                edid: "Gunfighter".into(),
                dodge_chance: 35,
                lr_chance: 50,
                strafe_mult: 0.9,
                ranged_mult: 1.2,
                cover_search_radius: 512.0,
                take_cover_chance: 45.0,
            },
        )]))
        .with_recipe_categories(HashMap::from([(
            0x6001,
            RcctRecord {
                form_id: 0x6001,
                edid: "CampfireRecipes".into(),
                full_name: "Campfire".into(),
                flags: 0,
            },
        )]))
        .with_recipes(HashMap::from([(
            0x6002,
            RcpeRecord {
                form_id: 0x6002,
                edid: "RecipeHealingPowder".into(),
                full_name: "Healing Powder".into(),
                skill_av: -1,
                skill_level: 0,
                category_id: 0x6001,
                subcategory_id: 0,
                conditions: Vec::new(),
                inputs: vec![(0x6101, 1), (0x6102, 1)],
                outputs: vec![(0x6103, 1)],
            },
        )]))
        .with_item_mods(HashMap::from([(
            0x6003,
            ImodRecord {
                form_id: 0x6003,
                edid: "ModScope".into(),
                full_name: "Scope".into(),
                desc: "Zoom".into(),
                value: 250,
                weight: 0.5,
            },
        )]))
        .with_weathers(HashMap::from([(
            0x7001,
            WthrRecord {
                form_id: 0x7001,
                edid: "NVWastelandGS".into(),
                sky_upper: WthrColorSlots {
                    sunrise: [80, 90, 120, 255],
                    day: [60, 120, 210, 255],
                    sunset: [140, 80, 70, 255],
                    night: [10, 16, 36, 255],
                },
                fog: WthrColorSlots::default(),
                clouds_lower: WthrColorSlots::default(),
                ambient: WthrColorSlots::default(),
                sunlight: WthrColorSlots::default(),
                sun: WthrColorSlots::default(),
                stars: WthrColorSlots::default(),
                sky_lower: WthrColorSlots::default(),
                horizon: WthrColorSlots::default(),
                clouds_upper: WthrColorSlots::default(),
                fog_day_near: 500.0,
                fog_day_far: 9000.0,
                fog_night_near: 400.0,
                fog_night_far: 6000.0,
                wind_speed: 32,
                cloud_speed: 10,
                trans_delta: 8,
                sun_glare: 100,
                sun_damage: 0,
                precip_flags: 0,
            },
        )]))
        .with_climates(HashMap::from([(
            0x7002,
            ClmtRecord {
                form_id: 0x7002,
                edid: "MojaveClimate".into(),
                weather_chances: vec![(0x7001, 100)],
                sunrise_begin: 36,
                sunrise_end: 48,
                sunset_begin: 108,
                sunset_end: 120,
                volatility: 4,
            },
        )]))
        .with_leveled_npcs(HashMap::from([(
            0x7003,
            LeveledNpcRecord {
                form_id: 0x7003,
                edid: "LvlRaider".into(),
                flags: 1,
                entries: vec![LeveledNpcEntry {
                    level: 1,
                    npc_id: 0x8001,
                    count: 1,
                }],
            },
        )]))
        .with_map_markers(vec![
            MapMarkerRecord {
                form_id: 0x000C_DF46,
                edid: "PrimmMapMarker".into(),
                full_name: "普里姆".into(),
                world_id: 0x000D_A726,
                world_edid: "WastelandNV".into(),
                pos: [-56752.0, -52992.0, 5824.0],
                rot_z: 0.75,
                travel_pos: Some([-56000.0, -52100.0, 5800.0]),
                travel_rot_z: Some(1.25),
                flags: 0x03,
                marker_type: 1,
            },
            MapMarkerRecord {
                form_id: 0x0009_289B,
                edid: "NovacMapMarker".into(),
                full_name: "诺瓦克".into(),
                world_id: 0x000D_A726,
                world_edid: "WastelandNV".into(),
                pos: [22205.0, -32624.0, 7057.0],
                rot_z: 1.5,
                travel_pos: None,
                travel_rot_z: None,
                flags: 0x01,
                marker_type: 3,
            },
        ]);

        let bytes = encode_esm_index(&esm);
        let dec = decode_esm_index(&bytes, PathBuf::from("FalloutNV.esm")).unwrap();
        assert!((dec.gmst_float("fBarterBuyBase", 0.0) - 1.55).abs() < 1e-4);
        assert_eq!(dec.perks[&0x2001].entries.len(), 1);
        assert_eq!(dec.enchantments[&0x3001].effects[0].actor_value, 43);
        assert_eq!(dec.projectiles[&0x4001].explosion_id, Some(0x4002));
        assert!((dec.explosions[&0x4002].radius - 300.0).abs() < 1e-3);
        assert!((dec.body_part_datas[&0x5001].parts[0].damage_mult - 2.0).abs() < 1e-3);
        assert_eq!(dec.combat_styles[&0x5002].dodge_chance, 35);
        assert_eq!(dec.recipe_categories[&0x6001].edid, "CampfireRecipes");
        assert_eq!(dec.recipes[&0x6002].outputs, vec![(0x6103, 1)]);
        assert_eq!(dec.item_mods[&0x6003].value, 250);
        assert_eq!(dec.weathers[&0x7001].sky_upper.day[2], 210);
        assert_eq!(dec.climates[&0x7002].weather_chances, vec![(0x7001, 100)]);
        assert_eq!(dec.leveled_npcs[&0x7003].entries[0].npc_id, 0x8001);
        assert_eq!(dec.map_markers.len(), 2);
        assert_eq!(dec.map_markers[0].full_name, "普里姆");
        assert_eq!(dec.map_markers[0].marker_type, 1);
        assert_eq!(dec.map_markers[0].travel_pos, Some([-56000.0, -52100.0, 5800.0]));
        assert_eq!(dec.map_markers[0].travel_rot_z, Some(1.25));
        assert_eq!(dec.map_markers[1].full_name, "诺瓦克");
        assert_eq!(dec.map_markers[1].travel_pos, None);
        assert_eq!(dec.map_markers[1].grid(), (5, -8));
        let _ = &mut esm;
    }

    #[test]
    fn stage2_obidx_v14_roundtrip_and_v13_compat() {
        let mut weapons = HashMap::new();
        weapons.insert(
            0x7001,
            WeaponRecord {
                form_id: 0x7001,
                edid: "WeapNVVarmintRifle".into(),
                full_name: "害兽步枪".into(),
                model: None,
                ammo_id: Some(0x7300),
                value: 75,
                health: 200,
                weight: 5.5,
                base_damage: 18,
                clip_size: 5,
                anim_type: 5,
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.3,
                spread: 0.8,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 18,
                crit_mult: 1.0,
                mod_ids: [Some(0x7101), Some(0x7102), Some(0x7103)],
                mod_effects: [(2, 3.0), (14, 15.0), (11, 0.0)], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        let mut ammos = HashMap::new();
        ammos.insert(
            0x7301,
            AmmoRecord {
                form_id: 0x7301,
                edid: "Ammo556mmArmorPiercing".into(),
                full_name: "5.56mm, AP".into(),
                short_name: "5.56mm AP".into(),
                abbr: "AP".into(),
                model: None,
                speed: 1.0,
                flags: 0,
                value: 4,
                clip_rounds: 24,
                weight: 0.026,
                proj_per_shot: 1,
                ammo_effect_ids: vec![0x7201],
            },
        );
        let mut armors = HashMap::new();
        armors.insert(
            0x7401,
            ArmorRecord {
                form_id: 0x7401,
                edid: "ArmorNVPGGuardArmor".into(),
                full_name: "火药帮守卫护甲".into(),
                biped_flags: 4,
                male_model: None,
                female_model: None,
                world_model: None,
                male_alt_textures: Vec::new(),
                female_alt_textures: Vec::new(),
                value: 85,
                health: 100,
                weight: 10.0,
                ar: 6,
                dt: 6.0,
                enchantment_id: None,
                repair_list_id: None,
                script_id: Some(0x7501),
                biped_model_list_id: Some(0x7601),
            },
        );
        let esm = EsmIndex::from_parts(
            PathBuf::from("FalloutNV.esm"),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            armors,
            weapons,
            HashMap::new(),
            ammos,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            Some(DialogueDatabase::default()),
        )
        .with_ammo_effects(HashMap::from([(
            0x7201,
            AmmoEffectRecord {
                form_id: 0x7201,
                edid: "AmmoEffect556APDTReduction".into(),
                full_name: "DT Reduction".into(),
                type_code: 2,
                operation: 2,
                value: 15.0,
            },
        )]))
        .with_faction_records(HashMap::from([(
            0x7601,
            FactionRecord {
                form_id: 0x7601,
                edid: "PowderGangerFactionNV".into(),
                full_name: "Powder Gangers".into(),
                flags: 0x0101,
                reactions: vec![FactionReaction {
                    faction_id: 0x7602,
                    modifier: -50,
                    group_combat_reaction: 1,
                }],
            },
        )]));

        let bytes = encode_esm_index(&esm);
        let dec = decode_esm_index(&bytes, PathBuf::from("FalloutNV.esm")).unwrap();
        assert_eq!(dec.weapons[&0x7001].mod_ids, [Some(0x7101), Some(0x7102), Some(0x7103)]);
        assert_eq!(dec.weapons[&0x7001].mod_effects[2], (11, 0.0));
        assert_eq!(dec.ammos[&0x7301].abbr, "AP");
        assert!((dec.ammos[&0x7301].weight - 0.026).abs() < 1e-5);
        assert_eq!(dec.ammos[&0x7301].ammo_effect_ids, vec![0x7201]);
        assert_eq!(dec.armors[&0x7401].script_id, Some(0x7501));
        assert_eq!(dec.ammo_effects[&0x7201].value, 15.0);
        assert_eq!(dec.faction_records[&0x7601].reactions[0].group_combat_reaction, 1);

        if let Some(v13_pack) = std::env::var_os("OPENBRYO_PACK_V13") {
            let v13_pack = PathBuf::from(v13_pack);
            assert!(v13_pack.is_dir(), "OPENBRYO_PACK_V13 must name a pack directory");
            let ds = crate::runtime::PackedDataset::try_open(v13_pack).unwrap().unwrap();
            assert_eq!(ds.manifest().version, 13);
            let idx = ds.load_esm_index().unwrap();
            assert!(idx.weapons.len() > 100);
            assert!(idx.item_mods.len() >= 40);
            // Pack v13 backfills ArmorRecord.script_id cleanly from base_objects!
            let pg = idx.find_armor_by_edid("ArmorNVPGGuardArmor").unwrap();
            assert!(pg.script_id.is_some(), "Pack v13 should backfill ARMO script_id from base_objects");
            assert!(idx.casinos.is_empty());
            assert!(ds.world_lod().is_none());
        }
    }

    #[test]
    fn obidx_v16_roundtrip_minigame_tables() {
        let esm = EsmIndex::from_parts(
            PathBuf::from("FalloutNV.esm"),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        )
        .with_casinos(HashMap::from([(
            0x0014_4C3F,
            CsnoRecord {
                form_id: 0x0014_4C3F,
                edid: "TheTopsCasinoData".into(),
                full_name: "顶峰娱乐场".into(),
                decks_shuffle_percent: 0.35,
                blackjack_payout_ratio: 1.5,
                slot_reel_stops: [2; 7],
                number_of_decks: 4,
                max_winnings: 10_000,
                chip_form_id: Some(0x0014_4C3B),
                winnings_quest_id: Some(0x0014_5F88),
                flags: 1,
            },
        )]))
        .with_caravan_cards(HashMap::from([(
            0x0016_6F60,
            CcrdRecord {
                form_id: 0x0016_6F60,
                edid: "CardSpadesKing".into(),
                full_name: "King of Spades".into(),
                suit: 2,
                value: 14,
                cap_value: 2,
            },
        )]))
        .with_caravan_decks(HashMap::from([(
            0x0015_D7A2,
            CdckRecord {
                form_id: 0x0015_D7A2,
                edid: "CaravanDeckRingo".into(),
                full_name: "Ringo's Deck".into(),
                card_ids: vec![0x0016_6F60],
                declared_count: 1,
            },
        )]))
        .with_currencies(HashMap::from([(
            0x0017_6AC9,
            CmnyRecord {
                form_id: 0x0017_6AC9,
                edid: "MoneyNCR100".into(),
                full_name: "$100 NCR".into(),
                cap_value: 40,
            },
        )]));
        let bytes = encode_esm_index(&esm);
        let dec = decode_esm_index(&bytes, PathBuf::from("FalloutNV.esm")).unwrap();
        assert_eq!(dec.casinos[&0x0014_4C3F].full_name, "顶峰娱乐场");
        assert_eq!(dec.casinos[&0x0014_4C3F].max_winnings, 10_000);
        assert_eq!(dec.caravan_cards[&0x0016_6F60].value, 14);
        assert_eq!(dec.caravan_decks[&0x0015_D7A2].card_ids, vec![0x0016_6F60]);
        assert_eq!(dec.currencies[&0x0017_6AC9].cap_value, 40);
    }

    #[test]
    fn obidx_v18_world_meta_roundtrip_and_legacy_v17_compat() {
        let mut esm = EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            vec![WorldMeta {
                form_id: 0x0013_B308,
                edid: "TheStripWorldNew".into(),
                full_name: "The Strip".into(),
                music_type_id: Some(0x0011_9D2E),
                parent_world_id: Some(0x000D_A726),
                parent_use_flags: 0x0004,
                climate_id: Some(0x0016_1242),
                image_space_id: Some(0x0008_809D),
                water_id: Some(0x0016_663E),
                flags: 0x03,
                object_bounds_min: Some([-131_072.0, -131_072.0]),
                object_bounds_max: Some([131_072.0, 131_072.0]),
                parent_map_scale: 0.7,
                parent_map_offset: [-20_500.0, 88_000.0],
                ..WorldMeta::default()
            }],
            HashMap::new(),
            None,
            None,
        );
        esm.worlds[0].cells.push(CellMeta {
            form_id: 0x0013_B309,
            edid: "StripLucky38".into(),
            full_name: String::new(),
            is_interior: false,
            flags: 0,
            water_height: None,
            grid: Some((0, 1)),
            lighting: None,
            world_form_id: Some(0x0013_B308),
            child_grup: None,
            overlay_child_grups: Vec::new(),
            owner_id: None,
            owner_rank: None,
            music_type_id: None,
            lighting_template_id: None,
            inherit_flags: 0,
            water_id: None,
            region_ids: Vec::new(),
            image_space_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            ref_count: 54,
        });
        esm.worlds[0].grid_index.insert((0, 1), 0);

        let bytes = encode_esm_index(&esm);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), PACK_SCHEMA_VERSION);
        let dec = decode_esm_index(&bytes, PathBuf::from("test.esm")).unwrap();
        let w = &dec.worlds[0];
        assert_eq!(w.parent_world_id, Some(0x000D_A726));
        assert_eq!(w.parent_use_flags, 0x0004);
        assert_eq!(w.climate_id, Some(0x0016_1242));
        assert_eq!(w.image_space_id, Some(0x0008_809D));
        assert_eq!(w.water_id, Some(0x0016_663E));
        assert_eq!(w.flags, 0x03);
        assert_eq!(w.object_bounds_min, Some([-131_072.0, -131_072.0]));
        assert_eq!(w.object_bounds_max, Some([131_072.0, 131_072.0]));
        assert!((w.parent_map_scale - 0.7).abs() < 1e-5);
        assert_eq!(w.parent_map_offset, [-20_500.0, 88_000.0]);
        assert!(dec.world_for_cell_id(0x0013_B309).is_some());

        for expected in [18, 17, 13] {
            let key = format!("OPENBRYO_PACK_V{expected}");
            let Some(dir) = std::env::var_os(&key).map(PathBuf::from) else { continue };
            assert!(dir.is_dir(), "{key} must name a pack directory");
            let p = dir.join(".openbryo/index.obidx");
            let ldec = read_esm_index_file(&p, PathBuf::new()).expect("decode legacy obidx");
            assert!(!ldec.worlds.is_empty());
            assert_eq!(ldec.default_world().unwrap().edid, "WastelandNV");
            assert!(ldec.enable_parents.is_empty());
            assert!(ldec.initially_disabled_refs.is_empty());
            let raw = fs::read(p).unwrap();
            let ver = u32::from_le_bytes(raw[8..12].try_into().unwrap());
            assert_eq!(ver, expected);
            if ver < 18 {
                assert!((ldec.worlds[0].parent_map_scale - 1.0).abs() < 1e-5);
                assert_eq!(ldec.worlds[0].parent_world_id, None);
            }
        }
    }

    #[test]
    fn obidx_v19_roundtrip_xesp_and_respawn_flags() {
        use openbryo_formats::esm::{ACBS_FLAG_RESPAWN, CONT_FLAG_RESPAWN};
        let mut esm = EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        );
        esm.npcs.insert(
            1,
            NpcRecord {
                form_id: 1,
                edid: "R".into(),
                full_name: "R".into(),
                is_female: true,
                acbs_flags: 1 | ACBS_FLAG_RESPAWN,
                level: 1,
                base_health: 50,
                aggression: 0,
                services: 0,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        esm.creatures.insert(
            2,
            CreaRecord {
                form_id: 2,
                edid: "G".into(),
                full_name: "G".into(),
                skeleton_model: None,
                model_parts: Vec::new(),
                voice_type_id: None,
                template_id: None,
                base_scale: 1.0,
                acbs_flags: ACBS_FLAG_RESPAWN,
                level: 1,
                health: 20,
                attack_damage: 5,
                aggression: 2,
                inventory: Vec::new(),
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None,
                body_part_data_id: None, kffz: Vec::new(), cscr: None, starts_dead: false,
                stats: Default::default(),
            },
        );
        esm.containers.insert(
            3,
            ContRecord {
                form_id: 3,
                edid: "C".into(),
                full_name: "C".into(),
                model: None,
                items: Vec::new(),
                open_sound_id: None,
                flags: CONT_FLAG_RESPAWN,
            },
        );
        esm.enable_parents.insert(10, (9, false));
        esm.enable_parents.insert(11, (9, true));
        esm.initially_disabled_refs.insert(9);

        let bytes = encode_esm_index(&esm);
        assert!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) >= 19);
        let dec = decode_esm_index(&bytes, PathBuf::new()).unwrap();
        assert!(dec.npcs[&1].respawns() && dec.npcs[&1].is_female);
        assert!(dec.creatures[&2].respawns());
        assert!(dec.containers[&3].respawns());
        assert_eq!(dec.enable_parents.get(&10), Some(&(9, false)));
        assert_eq!(dec.enable_parents.get(&11), Some(&(9, true)));
        assert!(dec.initially_disabled_refs.contains(&9));
    }

    #[test]
    fn obidx_v20_roundtrip_ctda_reference_and_qsdt_flags() {
        let mut esm = EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        );
        let condition = Condition {
            operator: 0, comp_val: 1.0, func_id: 79, param1: 0x0010_5555,
            param2: 35, run_on: 0, reference: 0,
        };
        let stages = vec![
            QuestStage { index: 0, entries: Vec::new() },
            QuestStage {
                index: 10,
                entries: vec![
                    QuestStageEntry {
                        flags: 1, conditions: vec![condition], log_entry: "A".into(),
                        result_scripts: vec![CompiledScript { bytecode: vec![1, 2, 3], refs: vec![8, 9] }],
                    },
                    QuestStageEntry {
                        flags: 2, conditions: vec![Condition { comp_val: 2.0, ..condition }],
                        log_entry: "B".into(), result_scripts: Vec::new(),
                    },
                ],
            },
        ];
        esm.quests.insert(0x0010_5555, QuestRecord {
            form_id: 0x0010_5555, edid: "Q20".into(), full_name: "Q20".into(),
            flags: 0, priority: 50, script_id: None, conditions: vec![condition], stages: stages.clone(),
            objectives: vec![QuestObjective {
                index: 1, text: String::new(), target_refs: Vec::new(), target_conditions: Vec::new(),
            }],
        });
        if let Some(q) = esm.quests.values_mut().next() {
            if let Some(obj) = q.objectives.first_mut() {
                obj.target_conditions.push((
                    0x0010_0001,
                    vec![Condition {
                        operator: 0x04,
                        comp_val: f32::from_bits(0x0000_003B),
                        func_id: 46,
                        param1: 0,
                        param2: 0,
                        run_on: 2,
                        reference: 0x0010_4C68,
                    }],
                ));
            }
        }
        let bytes = encode_esm_index(&esm);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), PACK_SCHEMA_VERSION);
        let dec = decode_esm_index(&bytes, PathBuf::new()).unwrap();
        let q = dec.quests.values().next().unwrap();
        assert_eq!(q.conditions, [condition]);
        assert_eq!(q.stages, stages);
        if let Some(obj) = q.objectives.first() {
            let last_c = obj.target_conditions.last().unwrap().1.last().unwrap();
            assert_eq!(last_c.run_on, 2);
            assert_eq!(last_c.reference, 0x0010_4C68);
            assert!(last_c.use_global());
        }
    }

    #[test]
    fn obidx_v25_roundtrip_repair_terminal_and_notes() {
        let mut esm = EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        );
        esm.npcs.insert(
            0x0010_AA01,
            NpcRecord {
                form_id: 0x0010_AA01,
                edid: "MajorKnightTest".into(),
                full_name: "Major Knight".into(),
                is_female: false,
                acbs_flags: 0,
                level: 10,
                base_health: 120,
                aggression: 0,
                services: 0x0002_0000,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None,
                class_id: None,
                starts_dead: false,
                repair_skill: 100,
                fggs: None,
                fgga: None,
                fgts: None,
                stats: Default::default(),
            },
        );
        esm.terminals.insert(
            0x0010_BB01,
            TerminalRecord {
                form_id: 0x0010_BB01,
                edid: "TestTerm".into(),
                full_name: "Security Terminal".into(),
                desc: "ROBCO".into(),
                difficulty: 1,
                flags: 0x02,
                items: vec![TerminalMenuItem {
                    label: "Unlock Door".into(),
                    result_text: "Unlocked.".into(),
                    note_id: Some(0x0010_CC01),
                    flags: 0x03,
                    item_id: Some(0x0010_CC02),
                    sub_menu_id: Some(0x0010_BB02),
                    result_script: vec![0x1D, 0x00, 0x04, 0x00, 0x22, 0x10],
                    result_refs: vec![openbryo_formats::esm::SCRV_REF_TAG | 1, 0x0010_CC02],
                    conditions: vec![Condition {
                        operator: 0x20,
                        comp_val: 1.0,
                        func_id: openbryo_formats::esm::CTDA_GET_LOCKED,
                        param1: 0,
                        param2: 0,
                        run_on: 2,
                        reference: 0x0010_CC02,
                    }],
                }],
            },
        );
        esm.notes.insert(
            0x0010_CC01,
            NoteRecord {
                form_id: 0x0010_CC01,
                edid: "TestNote".into(),
                full_name: "密码便签".into(),
                note_type: 1,
                text: "大门密码：101".into(),
                tnam_form_id: None,
            },
        );

        let bytes = encode_esm_index(&esm);
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            PACK_SCHEMA_VERSION
        );
        assert!(PACK_SCHEMA_VERSION >= 26);
        let dec = decode_esm_index(&bytes, PathBuf::new()).unwrap();
        assert_eq!(dec.npcs[&0x0010_AA01].repair_skill, 100);
        assert_eq!(dec.npcs[&0x0010_AA01].services, 0x0002_0000);
        let it = &dec.terminals[&0x0010_BB01].items[0];
        assert_eq!(it, &esm.terminals[&0x0010_BB01].items[0]);
        assert_eq!(it.flags, 0x03);
        assert_eq!(it.item_id, Some(0x0010_CC02));
        assert_eq!(it.sub_menu_id, Some(0x0010_BB02));
        assert_eq!(it.result_script, vec![0x1D, 0x00, 0x04, 0x00, 0x22, 0x10]);
        let note = &dec.notes[&0x0010_CC01];
        assert_eq!(note.edid, "TestNote");
        assert_eq!(note.full_name, "密码便签");
        assert_eq!(note.note_type, 1);
        assert_eq!(note.text, "大门密码：101");

        // Reconstruct the sole entry as v32 stored it. The following NOTE must stay aligned.
        let mut legacy = bytes;
        let mut extra = BinWriter::with_capacity(64);
        write_u32_vec(&mut extra, &it.result_refs);
        write_conditions(&mut extra, &it.conditions);
        let extra = extra.into_bytes();
        let pos = legacy.windows(extra.len()).position(|w| w == extra).unwrap();
        legacy.drain(pos..pos + extra.len());
        legacy[8..12].copy_from_slice(&32u32.to_le_bytes());
        let old = decode_esm_index(&legacy, PathBuf::new()).unwrap();
        let entry = &old.terminals[&0x0010_BB01].items[0];
        assert_eq!(entry.result_script, it.result_script);
        assert!(entry.result_refs.is_empty() && entry.conditions.is_empty());
        assert_eq!(&old.notes[&0x0010_CC01], note);
    }

    /// Pack v32: the M12 extension block round-trips NPC_/CREA stats, WEAP combat data and
    /// `XMRC` merchant chests.
    #[test]
    fn obidx_v32_roundtrip_m12_actor_stats_weapon_combat_and_merchants() {
        let mut esm = EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            None,
            None,
        );
        let mut stats = ActorBaseStats { parsed: true, ..Default::default() };
        stats.special = [6, 5, 4, 3, 7, 5, 8];
        stats.skills[1] = 64;
        stats.barter_gold = 300;
        stats.karma = -500.0;
        stats.confidence = 3;
        stats.assistance = 2;
        esm.npcs.insert(
            0x0010_DD01,
            NpcRecord {
                form_id: 0x0010_DD01,
                edid: "StatsTest".into(),
                full_name: "Stats".into(),
                is_female: false,
                acbs_flags: 0x0000_0080,
                level: 2,
                base_health: 90,
                aggression: 1,
                services: 0,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None,
                class_id: None,
                starts_dead: false,
                repair_skill: 0,
                fggs: None,
                fgga: None,
                fgts: None,
                stats,
            },
        );
        let mut dnam = vec![0u8; 204];
        dnam[42] = 7;
        dnam[48..52].copy_from_slice(&900.0f32.to_le_bytes());
        dnam[104..108].copy_from_slice(&41i32.to_le_bytes());
        let combat = WeaponCombatData::parse_dnam(&dnam);
        esm.weapons.insert(
            0x0010_DD02,
            WeaponRecord {
                form_id: 0x0010_DD02,
                edid: "ShotgunTest".into(),
                full_name: "Shotgun".into(),
                model: None,
                ammo_id: None,
                value: 10,
                health: 100,
                weight: 1.0,
                base_damage: 50,
                clip_size: 2,
                anim_type: 4,
                anim_mult: 1.0,
                reach: 0.0,
                min_spread: 0.0,
                spread: 1.5,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 0,
                crit_mult: 1.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3],
                impact_data_set_id: None,
                first_person_model_id: None,
                reload_anim: 0,
                attack_anim: 255,
                fire_rate: 1.0,
                embedded_ammo: None,
                combat,
            },
        );
        esm.merchant_containers.insert(0x0010_DD03, (0x0010_DD04, 0x0010_DD05));
        esm.race_is_child.extend([(203, true), (204, false)]);

        let bytes = encode_esm_index(&esm);
        assert!(PACK_SCHEMA_VERSION >= 32);
        let dec = decode_esm_index(&bytes, PathBuf::new()).unwrap();
        let s = &dec.npcs[&0x0010_DD01].stats;
        assert!(s.parsed);
        assert_eq!(s.special, [6, 5, 4, 3, 7, 5, 8]);
        assert_eq!(s.skills[1], 64);
        assert_eq!((s.barter_gold, s.karma, s.confidence, s.assistance), (300, -500.0, 3, 2));
        assert_eq!(dec.race_is_child, esm.race_is_child);
        assert!(decode_esm_index(&bytes[..bytes.len() - 1], PathBuf::new()).is_err());
        assert_eq!(dec.weapons[&0x0010_DD02].combat, combat);
        assert_eq!(dec.weapons[&0x0010_DD02].combat.projectile_count, 7);
        assert_eq!(dec.merchant_containers.get(&0x0010_DD03), Some(&(0x0010_DD04, 0x0010_DD05)));
    }
}
