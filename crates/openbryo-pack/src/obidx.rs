//! Deterministic binary encoder/decoder for `index.obidx` (full `EsmIndex` + `DialogueDatabase`).
//!
//! Eliminates the sequential 234 MiB `FalloutNV.esm` scan and lazy `DIAL` parse at startup,
//! loading all indexed records and dialogue lines in a single contiguous read (< 25 ms).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use openbryo_formats::esm::{
    AlchRecord, AltTexture, AmmoRecord, ArmorRecord, BaseObject, ByteSpan, CellLighting, CellMeta,
    CompiledScript, Condition, ContRecord, CreaRecord, DialogueDatabase, DialogueInfo,
    DialogueTopic, DoorOwner, DoorPortalRecord, EsmIndex, EyesRecord, FormListRecord, GlobalRecord,
    HairRecord, HeadPartRecord, IdleRecord, ImadColorKey, ImadFloatKey, ImadRecord, ImgsRecord,
    LandTexture, LeveledCreatureRecord, LeveledItemRecord, LightRecord, LoadingScreenRecord,
    MagicEffectRecord, MessageRecord, MiscRecord, MuscRecord, NpcRecord, PackageLocation,
    PackageRecord, PackageSchedule, PackageTarget, PersistentActorMeta, QuestObjective,
    QuestRecord, QuestStage, RaceGenderParts, RaceRecord, ReputationRecord, ScriptRecord,
    ScriptVar, SoundRecord, SpellEffectEntry, SpellRecord, TerminalMenuItem, TerminalRecord,
    TextureSet, WeaponRecord, WorldMeta,
};
use openbryo_formats::{FormatError, Result};

use crate::binio::{BinReader, BinWriter};
use crate::PACK_SCHEMA_VERSION;

const OBIDX_MAGIC: &[u8; 8] = b"OBIDX01\0";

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
    }

    // 18. Leveled creatures
    let keys = sorted_keys(&esm.leveled_creatures);
    w.write_u32(keys.len() as u32);
    for k in keys {
        let r = &esm.leveled_creatures[&k];
        w.write_u32(r.form_id);
        w.write_str(&r.edid);
        write_u32_vec(&mut w, &r.entries);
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
        w.write_u32(r.stages.len() as u32);
        for st in &r.stages {
            w.write_i16(st.index);
            w.write_str(&st.log_entry);
            w.write_u32(st.result_scripts.len() as u32);
            for rs in &st.result_scripts {
                w.write_u32(rs.bytecode.len() as u32);
                w.write_bytes(&rs.bytecode);
                write_u32_vec(&mut w, &rs.refs);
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
        for b in &m.buttons {
            w.write_str(b);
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
        w.write_u32(m.archetype);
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

    w.into_bytes()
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
    if version != PACK_SCHEMA_VERSION {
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
        sounds.insert(
            form_id,
            SoundRecord {
                form_id,
                edid,
                filename,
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
        npcs.insert(
            form_id,
            NpcRecord {
                form_id,
                edid,
                full_name,
                is_female,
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
                level,
                health,
                attack_damage,
                aggression,
                inventory,
                factions,
                packages,
                script_id,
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
        ammos.insert(
            form_id,
            AmmoRecord {
                form_id,
                edid,
                full_name,
                short_name,
                model,
                speed,
                flags,
                value,
                clip_rounds,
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
        containers.insert(
            form_id,
            ContRecord {
                form_id,
                edid,
                full_name,
                model,
                items,
                open_sound_id,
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
        leveled_items.insert(form_id, LeveledItemRecord { form_id, entries });
    }

    // 18. Leveled creatures
    let n = r.read_u32()? as usize;
    let mut leveled_creatures = HashMap::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let entries = read_u32_vec(&mut r)?;
        leveled_creatures.insert(
            form_id,
            LeveledCreatureRecord {
                form_id,
                edid,
                entries,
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
        let sn = r.read_u32()? as usize;
        let mut stages = Vec::with_capacity(sn);
        for _ in 0..sn {
            let index = r.read_i16()?;
            let log_entry = r.read_str()?;
            let rsn = r.read_u32()? as usize;
            let mut result_scripts = Vec::with_capacity(rsn);
            for _ in 0..rsn {
                let bcl = r.read_u32()? as usize;
                let bytecode = r.read_slice(bcl)?.to_vec();
                let refs = read_u32_vec(&mut r)?;
                result_scripts.push(CompiledScript { bytecode, refs });
            }
            stages.push(QuestStage {
                index,
                log_entry,
                result_scripts,
            });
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
                let conds = read_conditions(&mut r)?;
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
        texture_sets.insert(
            form_id,
            TextureSet {
                form_id,
                edid,
                diffuse,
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
        land_textures.insert(
            form_id,
            LandTexture {
                form_id,
                edid,
                txst_id,
                icon_fallback,
            },
        );
    }

    // 22. Interior cells
    let n = r.read_u32()? as usize;
    let mut interior_cells = Vec::with_capacity(n);
    for _ in 0..n {
        interior_cells.push(read_cell_meta(&mut r)?);
    }

    // 23. Worlds
    let n = r.read_u32()? as usize;
    let mut worlds = Vec::with_capacity(n);
    for _ in 0..n {
        let form_id = r.read_u32()?;
        let edid = r.read_str()?;
        let full_name = r.read_str()?;
        let persistent_grup = read_opt_span(&mut r)?;
        let cn = r.read_u32()? as usize;
        let mut cells = Vec::with_capacity(cn);
        let mut grid_index = HashMap::with_capacity(cn);
        for idx in 0..cn {
            let cm = read_cell_meta(&mut r)?;
            if let Some(g) = cm.grid {
                grid_index.insert(g, idx);
            }
            cells.push(cm);
        }
        worlds.push(WorldMeta {
            form_id,
            edid,
            full_name,
            persistent_grup,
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
    let dialogue = read_dialogue_db(&mut r)?;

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
            items.push(TerminalMenuItem {
                label: r.read_str()?,
                result_text: r.read_str()?,
                note_id: r.read_opt_u32()?,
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
        let conditions = read_conditions(&mut r)?;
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
        for _ in 0..bn {
            buttons.push(r.read_str()?);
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
        let archetype = r.read_u32()?;
        let script_id = r.read_opt_u32()?;
        magic_effects.insert(
            form_id,
            MagicEffectRecord {
                form_id,
                edid,
                full_name,
                archetype,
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

    Ok(EsmIndex::from_parts(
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
    .with_door_portals(door_portals)
    .with_persistent_actors(persistent_actors)
    .with_persistent_positions(persistent_positions))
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
            w.write_f32x3(l.ambient);
            w.write_f32x3(l.directional);
            w.write_f32x3(l.fog_color);
            w.write_f32(l.fog_near);
            w.write_f32(l.fog_far);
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
}

fn read_cell_meta(r: &mut BinReader<'_>) -> Result<CellMeta> {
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
        Some(CellLighting {
            ambient: r.read_f32x3()?,
            directional: r.read_f32x3()?,
            fog_color: r.read_f32x3()?,
            fog_near: r.read_f32()?,
            fog_far: r.read_f32()?,
        })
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
        owner_id,
        owner_rank,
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

fn read_dialogue_db(r: &mut BinReader<'_>) -> Result<DialogueDatabase> {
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
        let conditions = read_conditions(r)?;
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
        topics,
        infos,
        speaker_infos,
        topic_infos,
    })
}

fn write_conditions(w: &mut BinWriter, conds: &[Condition]) {
    w.write_u32(conds.len() as u32);
    for c in conds {
        w.write_u8(c.operator);
        w.write_f32(c.comp_val);
        w.write_u16(c.func_id);
        w.write_u32(c.param1);
        w.write_u32(c.param2);
        w.write_u32(c.run_on);
    }
}

fn read_conditions(r: &mut BinReader<'_>) -> Result<Vec<Condition>> {
    let n = r.read_u32()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(Condition {
            operator: r.read_u8()?,
            comp_val: r.read_f32()?,
            func_id: r.read_u16()?,
            param1: r.read_u32()?,
            param2: r.read_u32()?,
            run_on: r.read_u32()?,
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
            },
        );
        let mut door_owners = HashMap::new();
        door_owners.insert(0xAAAA, DoorOwner::Interior { cell_idx: 0 });
        door_owners.insert(0xBBBB, DoorOwner::World { world_idx: 0 });

        let mut dlg = DialogueDatabase::default();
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
            conditions: vec![Condition {
                operator: 0,
                comp_val: 1.0,
                func_id: 72,
                param1: 0x104C0C,
                param2: 0,
                run_on: 0,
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
                owner_id: Some(0x104C78),
                owner_rank: Some(1),
            }],
            vec![WorldMeta {
                form_id: 0x000DA726,
                edid: "WastelandNV".into(),
                full_name: "Mojave Wasteland".into(),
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
                    owner_id: None,
                    owner_rank: None,
                }],
                grid_index: HashMap::from([((-18, 0), 0)]),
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

        let bytes = encode_esm_index(&esm);
        let decoded = decode_esm_index(&bytes, PathBuf::from("FalloutNV.esm")).unwrap();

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
}
