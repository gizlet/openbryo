//! Generic Engine Stage 2 End-to-End Verification (`--test-engine-stage2`, PR #23).
//!
//! Verifies all 4 generic Bethesda Gamebryo engine pillars directly against real `FalloutNV.esm`
//! (Raw EN, Raw ZH, AND backward-compatible `PackedData-zh-mojave` Pack v13):
//! 1. Real ESM Weapon Mod Installation (`IMOD` + `WEAP::WMI1..3` + `DNAM[140..164]`):
//!    clip expansion, scope zoom, silencer acoustic reduction (`82 -> 14` keeping stealth `Hidden`).
//! 2. Real ESM Special Ammo Types (`AMEF` + `AMMO::DAT2`/`ONAM`/`QNAM`/`RCIL`):
//!    live variant swapping across `AmmoList556mm` (Standard / AP `-15 DT` / HP `1.75x Dmg, 3x DT`
//!    / Surplus `3x Wear`), live combat damage & weapon wear math.
//! 3. Generic Faction Armor Disguise (`ARMO::SCRI` + `FLST` + `FACT::XNAM` + Sniffer/Guard):
//!    equip/unequip notifications, live faction hostility flip, close-range `< 450u` guard blow-cover.
//! 4. Native Hardcore Mode Survival Engine (`SetHardcore` opcode + `GMST` rates + `H2O`/`FOD`/`SLP`
//!    tiers + ESM stage `SPEL` debuffs + `WaterPurified`/`SalisburySteak`/bed recovery + gradual
//!    Stimpak HoT + Doctor's Bag limb heal + ammo carry weight + companion permadeath + `SaveData` v9).

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{EsmIndex, WEAP_MOD_INCREASE_CLIP, WEAP_MOD_INCREASE_ZOOM, WEAP_MOD_SILENCE};
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::layer3::{apply_limb_damage, degrade_weapon_condition, Limb};
use openbryo_world::polish::apply_sleep_or_wait;
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{
    compute_stealth_state_full, ActorRuntime, RpgState, Skill, StealthMovementKind, StealthState,
    UseItemOutcome,
};
use openbryo_world::save::{SaveData, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{load_scene_cached, CellTarget, NifCache, Scene};
use openbryo_world::script::{ScriptContext, ScriptVm, FN_SET_HARDCORE, PLAYER_REF_ID};
use openbryo_world::stage2::{
    advance_hardcore_needs, compute_ammo_combat_modifiers, compute_damage_with_ammo,
    compute_effective_weapon_stats, compute_weapon_stats_with_mods, format_hardcore_hud_badge,
    install_weapon_mod, resolve_armor_disguise, step_faction_disguise_detection,
    sync_scene_disguise_reactions, weapon_fire_noise_level, weapon_mod_slots, DisguiseChangeEvent,
    HardcoreNeedStage,
};

fn load_scene_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    cell: &str,
    nif_cache: &mut NifCache,
) -> Result<Scene, String> {
    let target = CellTarget::parse(cell);
    if let Some(ds) = packed {
        if let Some(sc) = ds
            .try_load_scene(world, &target)
            .map_err(|e| format!("packed load '{cell}': {e}"))?
        {
            return Ok(sc);
        }
    }
    load_scene_cached(vfs, esm, world, &target, 0, nif_cache)
        .map_err(|e| format!("raw load {cell}: {e}"))
}

/// Build a tiny compiled `SCDA` script calling `SetHardcore(val)` (`FN_SET_HARDCORE`).
fn build_set_hardcore_scda(enable: i32) -> Vec<u8> {
    let mut b = Vec::new();
    // ScriptName header (0x001D, len 0)
    b.extend_from_slice(&0x001Du16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    // SetHardcore (`FN_SET_HARDCORE` = 0x124B): 1 integer param ('n' + i32)
    let mut p = Vec::new();
    p.extend_from_slice(&1u16.to_le_bytes());
    p.push(b'n');
    p.extend_from_slice(&enable.to_le_bytes());
    b.extend_from_slice(&FN_SET_HARDCORE.to_le_bytes());
    b.extend_from_slice(&(p.len() as u16).to_le_bytes());
    b.extend_from_slice(&p);
    b
}

pub fn run_test_engine_stage2(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let pack_ver = packed.map(|p| p.manifest().version);
    let is_legacy_v13 = pack_ver.map(|v| v < 14).unwrap_or(false);
    let mode = match pack_ver {
        Some(v) => format!("PACKED v{v}"),
        None => "RAW ESM".to_string(),
    };
    println!("=== Generic Engine Stage 2 E2E Verification ({mode}) ===");

    // Load Goodsprings exterior once for live stealth, disguise, and bed tests
    let mut nif_cache = NifCache::new();
    let gs_scene = load_scene_any(packed, vfs, esm, world, "Goodsprings", &mut nif_cache)?;

    // =========================================================================
    // PILLAR 1: Real ESM Weapon Mod Installation (`IMOD` + `WMI1..3` + `DNAM`)
    // =========================================================================
    if esm.item_mods.len() < 50 {
        return Err(format!(
            "expected >= 50 real IMOD records in ESM, got {}",
            esm.item_mods.len()
        ));
    }

    let pistol = esm
        .find_weapon_by_edid("WeapNV9mmPistol")
        .ok_or("WeapNV9mmPistol missing from ESM")?;
    let varmint = esm
        .find_weapon_by_edid("WeapNVVarmintRifle")
        .ok_or("WeapNVVarmintRifle missing from ESM")?;

    let mut rpg = RpgState::new_game(esm);
    rpg.has_pipboy = true;
    rpg.add_item(esm, pistol.form_id, 1);
    rpg.add_item(esm, varmint.form_id, 1);

    if !is_legacy_v13 {
        // Verify real FalloutNV.esm WMI1..3 and DNAM[140..164] parsed cleanly!
        let p_slots = weapon_mod_slots(esm, &rpg, pistol.form_id);
        if p_slots.len() < 2 {
            return Err(format!(
                "WeapNV9mmPistol expected >=2 WMI slots, got {}",
                p_slots.len()
            ));
        }
        let ext_slot = p_slots
            .iter()
            .find(|s| s.effect_code == WEAP_MOD_INCREASE_CLIP)
            .ok_or("WeapNV9mmPistol missing Increase Clip WMI slot")?;
        rpg.add_item(esm, ext_slot.imod_id, 1);
        let p_before = compute_effective_weapon_stats(esm, &rpg, pistol.form_id)
            .ok_or("failed to compute WeapNV9mmPistol baseline stats")?;
        let p_out = install_weapon_mod(esm, &mut rpg, pistol.form_id, ext_slot.imod_id)?;
        if rpg.item_count(ext_slot.imod_id) != 0 {
            return Err("IMOD was not consumed on installation".into());
        }
        if p_out.after.clip_size <= p_before.clip_size {
            return Err(format!(
                "9mm ExtMags did not increase clip size ({} -> {})",
                p_before.clip_size, p_out.after.clip_size
            ));
        }

        // Varmint Rifle: Extended Mags (+3 clip), Night Scope (Zoom), Silencer (Silence!)
        let v_slots = weapon_mod_slots(esm, &rpg, varmint.form_id);
        if v_slots.len() != 3 {
            return Err(format!(
                "WeapNVVarmintRifle expected 3 WMI slots, got {}",
                v_slots.len()
            ));
        }
        let v_clip_slot = v_slots
            .iter()
            .find(|s| s.effect_code == WEAP_MOD_INCREASE_CLIP)
            .ok_or("WeapNVVarmintRifle missing clip mod")?;
        let v_scope_slot = v_slots
            .iter()
            .find(|s| s.effect_code == WEAP_MOD_INCREASE_ZOOM)
            .ok_or("WeapNVVarmintRifle missing scope zoom mod")?;
        let v_sil_slot = v_slots
            .iter()
            .find(|s| s.effect_code == WEAP_MOD_SILENCE)
            .ok_or("WeapNVVarmintRifle missing silencer mod")?;

        // Check loud vs silenced gunfire noise in Stage-1 stealth engine on live Goodsprings actor
        rpg.equipped_weapon = Some(varmint.form_id);
        rpg.skill_points_spent[Skill::Sneak.index()] = 40;
        let loud_noise = weapon_fire_noise_level(esm, &rpg, Some(varmint.form_id), false);
        if loud_noise < 75.0 {
            return Err(format!("expected unsilenced rifle noise >= 75, got {loud_noise}"));
        }

        // Test acoustic stealth with a live observer at 620u in Goodsprings (nighttime, behind observer)
        let mut stealth_rts = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);
        if let Some((obs_idx, _)) = gs_scene
            .actors
            .iter()
            .enumerate()
            .find(|(i, a)| !a.is_creature && stealth_rts[*i].is_alive_active())
        {
            let obs_pos = stealth_rts[obs_idx].pos;
            // Face observer away (+Y) and place sneaking player behind them (-Y, 320u away):
            // Unsilenced rifle (`noise=82` -> acoustic reach ~480u) alerts observer, while
            // Silenced rifle (`noise=14` -> acoustic reach ~85u) keeps player `Hidden`!
            stealth_rts[obs_idx].yaw_rad = 0.0;
            let sneak_pos = Vec3::new(obs_pos.x, obs_pos.y - 320.0, obs_pos.z);
            let sneak_eye = Vec3::new(sneak_pos.x, sneak_pos.y, sneak_pos.z + 52.0);
            let empty_col = openbryo_world::physics::SpatialCollider::default();
            // Put all other actors out of range for clean single-observer acoustic test
            for (i, rt) in stealth_rts.iter_mut().enumerate() {
                if i != obs_idx {
                    rt.pos = Vec3::new(obs_pos.x + 9000.0, obs_pos.y + 9000.0, obs_pos.z);
                }
            }

            // Unsilenced shot -> alerts observer!
            rpg.active_noise_events.clear();
            rpg.push_noise_event(sneak_pos, PLAYER_REF_ID, loud_noise, 3.0);
            let st_loud = compute_stealth_state_full(
                true,
                sneak_pos,
                sneak_eye,
                rpg.skill(Skill::Sneak),
                23.0,
                false,
                false,
                StealthMovementKind::Still,
                0.0,
                &rpg.active_noise_events,
                &rpg.gmst,
                Some(esm),
                &gs_scene.actors,
                &stealth_rts,
                &empty_col,
            );

            // Install all 3 real ESM mods (ExtMags + Night Scope + Silencer)
            rpg.add_item(esm, v_clip_slot.imod_id, 1);
            rpg.add_item(esm, v_scope_slot.imod_id, 1);
            rpg.add_item(esm, v_sil_slot.imod_id, 1);
            let _ = install_weapon_mod(esm, &mut rpg, varmint.form_id, v_clip_slot.imod_id)?;
            let _ = install_weapon_mod(esm, &mut rpg, varmint.form_id, v_scope_slot.imod_id)?;
            let v_out = install_weapon_mod(esm, &mut rpg, varmint.form_id, v_sil_slot.imod_id)?;
            if !v_out.after.is_silenced || v_out.after.zoom_fov_deg.is_none() || v_out.after.clip_size != (varmint.clip_size as u32 + 3) {
                return Err(format!(
                    "Varmint Rifle modded stats mismatch: {:?}",
                    v_out.after
                ));
            }
            let sil_noise = weapon_fire_noise_level(esm, &rpg, Some(varmint.form_id), false);
            if sil_noise > 20.0 {
                return Err(format!("expected silenced noise <= 20, got {sil_noise}"));
            }
            rpg.active_noise_events.clear();
            rpg.push_noise_event(sneak_pos, PLAYER_REF_ID, sil_noise, 3.0);
            let st_sil = compute_stealth_state_full(
                true,
                sneak_pos,
                sneak_eye,
                rpg.skill(Skill::Sneak),
                23.0,
                false,
                false,
                StealthMovementKind::Still,
                0.0,
                &rpg.active_noise_events,
                &rpg.gmst,
                Some(esm),
                &gs_scene.actors,
                &stealth_rts,
                &empty_col,
            );
            if st_loud == StealthState::Hidden || st_sil != StealthState::Hidden {
                return Err(format!(
                    "silencer stealth acoustic mismatch: loud={st_loud:?} (noise={loud_noise}), silenced={st_sil:?} (noise={sil_noise})"
                ));
            }
            println!(
                "[PASS 1/4] Weapon Mods (IMOD + WMI1..3 + DNAM): {} IMODs | 9mm clip {}->{} | Varmint clip {}->{}, scope={:.0}°, silenced noise {:.0}->{:.0} ({:?} -> {:?})",
                esm.item_mods.len(),
                p_before.clip_size,
                p_out.after.clip_size,
                varmint.clip_size,
                v_out.after.clip_size,
                v_out.after.zoom_fov_deg.unwrap_or(0.0),
                loud_noise,
                sil_noise,
                st_loud,
                st_sil
            );
        } else {
            return Err("Goodsprings scene had no live humanoid observer for silencer test".into());
        }
    } else {
        // Legacy Pack v13 graceful compatibility check
        let mut synthetic_weap = varmint.clone();
        synthetic_weap.mod_ids = [Some(0xDEAD_0001), None, Some(0xDEAD_0003)];
        synthetic_weap.mod_effects = [(WEAP_MOD_INCREASE_CLIP, 3.0), (0, 0.0), (WEAP_MOD_SILENCE, 0.0)];
        let eff = compute_weapon_stats_with_mods(&synthetic_weap, &[0xDEAD_0001, 0xDEAD_0003]);
        if !eff.is_silenced || eff.clip_size != varmint.clip_size as u32 + 3 {
            return Err("Pack v13 weapon mod fallback calculation mismatch".into());
        }
        println!(
            "[PASS 1/4] Weapon Mods (Pack v13 compat): {} IMODs loaded cleanly (v14 WMI1..3 degrades gracefully on legacy v13 packs)",
            esm.item_mods.len()
        );
    }

    // =========================================================================
    // PILLAR 2: Real ESM Special Ammo Types (`AMEF` + `AMMO` + Live Swapping)
    // =========================================================================
    let ammo_std = esm
        .find_ammo_by_edid("Ammo556mm")
        .ok_or("Ammo556mm missing from ESM")?;
    let ammo_ap = esm
        .find_ammo_by_edid("Ammo556mmArmorPiercing")
        .ok_or("Ammo556mmArmorPiercing missing from ESM")?;
    let ammo_hp = esm
        .find_ammo_by_edid("Ammo556mmHollowPoint")
        .ok_or("Ammo556mmHollowPoint missing from ESM")?;
    let ammo_sur = esm.find_ammo_by_edid("Ammo556mmSurplus");

    rpg.equipped_weapon = Some(varmint.form_id);
    rpg.add_item(esm, ammo_std.form_id, 40);
    rpg.add_item(esm, ammo_ap.form_id, 40);
    rpg.add_item(esm, ammo_hp.form_id, 40);
    if let Some(sur) = ammo_sur {
        rpg.add_item(esm, sur.form_id, 40);
    }

    let variants = rpg.compatible_owned_ammo_variants(esm, varmint.form_id);
    if variants.len() < 3 {
        return Err(format!(
            "expected >=3 owned compatible 5.56mm ammo variants from AmmoList556mm, got {}",
            variants.len()
        ));
    }

    // Live swap cycling (`D-Pad Down` / `2` path)
    let first_id = rpg
        .active_weapon_ammo_id(esm, varmint.form_id)
        .ok_or("active_weapon_ammo_id returned None")?;
    let swap1 = rpg
        .cycle_weapon_ammo(esm)
        .ok_or("cycle_weapon_ammo returned None")?;
    let swap2 = rpg
        .cycle_weapon_ammo(esm)
        .ok_or("second cycle_weapon_ammo returned None")?;
    if swap1.ammo_id == first_id || swap2.ammo_id == swap1.ammo_id {
        return Err("cycle_weapon_ammo did not advance across owned ammo variants".into());
    }

    // Select AP directly via Pip-Boy `equip_or_use`
    match rpg.equip_or_use(esm, ammo_ap.form_id) {
        UseItemOutcome::SwappedAmmo(sw) if sw.ammo_id == ammo_ap.form_id => {}
        other => {
            return Err(format!(
                "expected UseItemOutcome::SwappedAmmo for 5.56mm AP, got {other:?}"
            ));
        }
    }
    let badge = rpg
        .active_weapon_ammo_badge(esm)
        .ok_or("active_weapon_ammo_badge returned None")?;

    if !is_legacy_v13 {
        if esm.ammo_effects.len() < 20 {
            return Err(format!(
                "expected >= 20 real AMEF records, got {}",
                esm.ammo_effects.len()
            ));
        }
        let m_std = compute_ammo_combat_modifiers(esm, ammo_std.form_id);
        let m_ap = compute_ammo_combat_modifiers(esm, ammo_ap.form_id);
        let m_hp = compute_ammo_combat_modifiers(esm, ammo_hp.form_id);
        if m_ap.dt_add >= -10.0 {
            return Err(format!(
                "expected 5.56mm AP dt_add <= -10, got {:?}",
                m_ap
            ));
        }
        if m_hp.damage_mult < 1.5 || m_hp.dt_mult < 2.0 {
            return Err(format!(
                "expected 5.56mm HP dmg_mult>=1.5 & dt_mult>=2.0, got {:?}",
                m_hp
            ));
        }

        // Verify live combat damage against armored (DT=15) vs unarmored (DT=0) targets
        let base_dmg = 30.0;
        let dmg_armored_std = compute_damage_with_ammo(base_dmg, 15.0, false, &m_std);
        let dmg_armored_ap = compute_damage_with_ammo(base_dmg, 15.0, false, &m_ap);
        let dmg_armored_hp = compute_damage_with_ammo(base_dmg, 15.0, false, &m_hp);
        let dmg_soft_std = compute_damage_with_ammo(base_dmg, 0.0, false, &m_std);
        let dmg_soft_hp = compute_damage_with_ammo(base_dmg, 0.0, false, &m_hp);
        if !(dmg_armored_ap > dmg_armored_std && dmg_armored_std > dmg_armored_hp) {
            return Err(format!(
                "armored DT=15 combat ranking wrong: AP={dmg_armored_ap:.1}, STD={dmg_armored_std:.1}, HP={dmg_armored_hp:.1}"
            ));
        }
        if dmg_soft_hp <= dmg_soft_std * 1.65 {
            return Err(format!(
                "unarmored HP bonus wrong: HP={dmg_soft_hp:.1} vs STD={dmg_soft_std:.1}"
            ));
        }

        // Verify Surplus wear multiplier vs Standard
        if let Some(sur) = ammo_sur {
            let m_sur = compute_ammo_combat_modifiers(esm, sur.form_id);
            if m_sur.condition_wear_mult <= 1.5 {
                return Err(format!(
                    "expected Surplus condition_wear_mult > 1.5, got {}",
                    m_sur.condition_wear_mult
                ));
            }
            rpg.item_conditions.insert(varmint.form_id, 100.0);
            let _ = rpg.select_weapon_ammo(esm, ammo_std.form_id);
            let cond_std = degrade_weapon_condition(esm, &mut rpg, varmint.form_id);

            rpg.item_conditions.insert(varmint.form_id, 100.0);
            let _ = rpg.select_weapon_ammo(esm, sur.form_id);
            let cond_sur = degrade_weapon_condition(esm, &mut rpg, varmint.form_id);
            if cond_sur >= cond_std {
                return Err(format!(
                    "Surplus ammo did not wear weapon faster: sur={cond_sur:.3} vs std={cond_std:.3}"
                ));
            }
            // Restore AP as active selection for SaveData roundtrip
            let _ = rpg.select_weapon_ammo(esm, ammo_ap.form_id);
        }
        println!(
            "[PASS 2/4] Special Ammo (AMEF + RCIL + Live Swap): {} AMEFs | {} variants | badge='{}' | vs DT15: AP={:.1} > STD={:.1} > HP={:.1} | vs DT0: HP={:.1} vs STD={:.1}",
            esm.ammo_effects.len(),
            variants.len(),
            badge,
            dmg_armored_ap,
            dmg_armored_std,
            dmg_armored_hp,
            dmg_soft_hp,
            dmg_soft_std
        );
    } else {
        println!(
            "[PASS 2/4] Special Ammo (Pack v13 compat): {} compatible 5.56mm variants cycled cleanly, active badge='{}' (v14 AMEF/RCIL degrades gracefully on v13)",
            variants.len(),
            badge
        );
    }

    // =========================================================================
    // PILLAR 3: Generic Faction Armor Disguise (`ARMO::SCRI` + `FACT::XNAM`)
    // =========================================================================
    let pg_armor = esm
        .find_armor_by_edid("ArmorNVPGGuardArmor")
        .or_else(|| esm.find_armor_by_edid("ArmorNVPGSimple"))
        .ok_or("Powder Ganger faction armor missing from ESM")?;
    let ncr_armor = esm
        .armors
        .values()
        .find(|a| {
            a.edid.to_ascii_lowercase().contains("ncr")
                && resolve_armor_disguise(esm, a.form_id).is_some()
        })
        .ok_or("NCR faction armor disguise not resolved from ESM")?;

    let pg_disg = resolve_armor_disguise(esm, pg_armor.form_id)
        .ok_or("resolve_armor_disguise failed for Powder Ganger armor")?;
    let ncr_disg = resolve_armor_disguise(esm, ncr_armor.form_id)
        .ok_or("resolve_armor_disguise failed for NCR armor")?;

    // Equip Powder Ganger armor -> verify Entered event + bilingual toast!
    rpg.add_item(esm, pg_armor.form_id, 1);
    let _ = rpg.equip_or_use(esm, pg_armor.form_id);
    match rpg.take_disguise_event() {
        Some(DisguiseChangeEvent::Entered { faction_id, .. }) if faction_id == pg_disg.faction_id => {}
        other => {
            return Err(format!(
                "expected DisguiseChangeEvent::Entered for PG armor, got {other:?}"
            ));
        }
    }

    // Live faction reaction test using REAL `FalloutNV.esm` Powder Ganger, Sniffer & NCR NPC records!
    let mut disg_scene = gs_scene.clone();
    let mut disg_rts = ActorRuntime::from_scene_actors(&disg_scene.actors, &rpg);

    if disg_scene.actors.len() < 3 {
        return Err("Goodsprings scene expected >= 3 actors for disguise test".into());
    }
    let pg_idx = 0usize;
    let sniffer_idx = 1usize;
    let ncr_idx = 2usize;

    // Look up genuine `FalloutNV.esm` NPCs in Powder Ganger, Powder Ganger Sniffer, and NCR factions!
    let real_pg_npc = esm
        .npcs
        .values()
        .find(|n| {
            n.factions.iter().any(|&(f, _)| f == pg_disg.faction_id)
                && pg_disg
                    .sniffer_faction_id
                    .map(|sf| !n.factions.iter().any(|&(f, _)| f == sf))
                    .unwrap_or(true)
        })
        .ok_or("no real Powder Ganger NPC found in ESM")?;
    let real_sniffer_npc = pg_disg.sniffer_faction_id.and_then(|sf| {
        esm.npcs
            .values()
            .find(|n| n.factions.iter().any(|&(f, _)| f == sf))
    });
    let real_ncr_npc = esm
        .npcs
        .values()
        .find(|n| {
            n.factions.iter().any(|&(f, _)| f == ncr_disg.faction_id)
                && !n.factions.iter().any(|&(f, _)| f == pg_disg.faction_id)
        })
        .ok_or("no real NCR NPC found in ESM")?;

    disg_scene.actors[pg_idx].base_id = real_pg_npc.form_id;
    disg_scene.actors[pg_idx].is_creature = false;
    disg_scene.actors[pg_idx].name = if !real_pg_npc.full_name.is_empty() {
        real_pg_npc.full_name.clone()
    } else {
        real_pg_npc.edid.clone()
    };
    disg_rts[pg_idx].hostile = true;
    disg_rts[pg_idx].state = openbryo_world::rpg::ActorAiState::Idle;

    disg_scene.actors[sniffer_idx].is_creature = false;
    if let Some(sn) = real_sniffer_npc {
        disg_scene.actors[sniffer_idx].base_id = sn.form_id;
        disg_scene.actors[sniffer_idx].name = if !sn.full_name.is_empty() {
            sn.full_name.clone()
        } else {
            sn.edid.clone()
        };
    } else {
        disg_scene.actors[sniffer_idx].base_id = real_pg_npc.form_id;
        disg_scene.actors[sniffer_idx].name = "Powder Ganger Guard".to_string();
    }
    disg_scene.actors[ncr_idx].base_id = real_ncr_npc.form_id;
    disg_scene.actors[ncr_idx].is_creature = false;
    disg_scene.actors[ncr_idx].name = if !real_ncr_npc.full_name.is_empty() {
        real_ncr_npc.full_name.clone()
    } else {
        real_ncr_npc.edid.clone()
    };

    // Keep sniffer far away first (> 900u)
    let p_pos = disg_rts[pg_idx].pos.add(Vec3::new(120.0, 0.0, 0.0));
    disg_rts[sniffer_idx].pos = p_pos.add(Vec3::new(1400.0, 0.0, 0.0));
    disg_rts[sniffer_idx].state = openbryo_world::rpg::ActorAiState::Idle;
    disg_rts[ncr_idx].hostile = false;
    disg_rts[ncr_idx].state = openbryo_world::rpg::ActorAiState::Idle;

    // Sync disguise reactions -> hostile Powder Ganger pacified!
    sync_scene_disguise_reactions(esm, &mut rpg, &disg_scene, &mut disg_rts);
    if disg_rts[pg_idx].hostile {
        return Err("Powder Ganger disguise failed to pacify hostile Powder Ganger actor".into());
    }

    // On full ESM/v14, also verify FACT::XNAM enemy flip against real NCR actor!
    let mut xnam_enemy_verified = false;
    if !is_legacy_v13 {
        if !disg_rts[ncr_idx].hostile {
            return Err("Powder Ganger disguise failed to provoke real NCR actor via FACT::XNAM".into());
        }
        xnam_enemy_verified = true;
    }

    // Move Sniffer Guard within close range (< 450u, clear LOS) -> blows disguise!
    disg_rts[sniffer_idx].pos = p_pos.add(Vec3::new(180.0, 0.0, 0.0));
    // Clear collider on temporary test scene so indoor/outdoor props don't block the 180u LOS ray
    disg_scene.collider = openbryo_world::physics::SpatialCollider::default();
    let blown = step_faction_disguise_detection(
        esm,
        &mut rpg,
        p_pos,
        p_pos.add(Vec3::new(0.0, 0.0, 56.0)),
        &disg_scene,
        &mut disg_rts,
    )
    .ok_or("close-range Sniffer/Guard failed to blow faction disguise")?;
    if !rpg.disguise_blown || !disg_rts[pg_idx].hostile {
        return Err("blown disguise did not revert pacified faction actor to hostile".into());
    }

    // Unequip armor -> Exited event & clears disguise
    let _ = rpg.equip_or_use(esm, pg_armor.form_id);
    match rpg.take_disguise_event() {
        Some(DisguiseChangeEvent::Exited { faction_id, .. }) if faction_id == pg_disg.faction_id => {}
        other => {
            return Err(format!(
                "expected DisguiseChangeEvent::Exited on unequip, got {other:?}"
            ));
        }
    }
    if rpg.active_disguise_faction_id.is_some() || rpg.disguise_blown {
        return Err("unequipping faction armor did not clear disguise state".into());
    }
    println!(
        "[PASS 3/4] Faction Disguise (ARMO::SCRI + FACT::XNAM): PG='{}'/'{}' & NCR='{}'/'{}' | pacify=OK | XNAM_enemy={} | guard_blow='{}'",
        pg_disg.faction_name_en,
        pg_disg.faction_name_zh,
        ncr_disg.faction_name_en,
        ncr_disg.faction_name_zh,
        xnam_enemy_verified,
        blown.detector_name
    );

    // =========================================================================
    // PILLAR 4: Native Hardcore Mode Survival Engine + SaveData v9 Roundtrip
    // =========================================================================
    // 4a. Toggle via real compiled SCDA `SetHardcore 1` (`0x1105`) opcode!
    let scda = build_set_hardcore_scda(1);
    let ctx = ScriptContext {
        owner_id: 0xDEAD_BEEF,
        self_ref_id: PLAYER_REF_ID,
        self_base_id: 0x0000_0007,
        current_cell_id: gs_scene.cell_form_id,
        current_hour: 12.0,
        ..ScriptContext::default()
    };
    let _ = ScriptVm::execute(&scda, &[], esm, &mut rpg, &ctx);
    if !rpg.is_hardcore {
        return Err("SCDA SetHardcore 1 opcode did not enable rpg.is_hardcore".into());
    }

    // 4b. Time progression -> H2O/FOD/SLP tiers + real ESM stage SPEL SPECIAL debuffs!
    let base_end = rpg.effective_special()[2];
    let ev_10h = advance_hardcore_needs(esm, &mut rpg, 10.0, false, false);
    if rpg.dehydration_h2o < 200.0 || rpg.starvation_fod < 200.0 {
        return Err(format!(
            "Hardcore needs did not advance after 10h: H2O={:.1}, FOD={:.1}, SLP={:.1}",
            rpg.dehydration_h2o, rpg.starvation_fod, rpg.sleep_deprivation_slp
        ));
    }
    if ev_10h.notifications_en.is_empty() || ev_10h.notifications_zh.is_empty() {
        return Err("Hardcore threshold crossing emitted no EN/ZH notifications".into());
    }
    let debuffed_end = rpg.effective_special()[2];
    if debuffed_end >= base_end {
        return Err(format!(
            "Hardcore Dehydration/Starvation SPEL did not reduce END: {base_end} -> {debuffed_end}"
        ));
    }
    let hc_badge = format_hardcore_hud_badge(&rpg, true)
        .ok_or("format_hardcore_hud_badge returned None while Hardcore is ON")?;

    // 4c. Food & Drink ALCH restoration (WaterPurified, SalisburySteak, NukaCola)
    let water = esm
        .find_alch_by_edid("WaterPurified")
        .ok_or("WaterPurified missing")?;
    let steak = esm
        .find_alch_by_edid("SalisburySteak")
        .ok_or("SalisburySteak missing")?;
    let nuka = esm
        .find_alch_by_edid("NukaCola")
        .ok_or("NukaCola missing")?;

    let h2o_before = rpg.dehydration_h2o;
    rpg.add_item(esm, water.form_id, 1);
    let _ = rpg.equip_or_use(esm, water.form_id);
    if rpg.dehydration_h2o >= h2o_before {
        return Err(format!(
            "WaterPurified did not reduce H2O ({h2o_before:.1} -> {:.1})",
            rpg.dehydration_h2o
        ));
    }

    let fod_before = rpg.starvation_fod;
    rpg.add_item(esm, steak.form_id, 1);
    let _ = rpg.equip_or_use(esm, steak.form_id);
    if rpg.starvation_fod >= fod_before {
        return Err(format!(
            "SalisburySteak did not reduce FOD ({fod_before:.1} -> {:.1})",
            rpg.starvation_fod
        ));
    }

    rpg.sleep_deprivation_slp = 450.0;
    let slp_before = rpg.sleep_deprivation_slp;
    rpg.add_item(esm, nuka.form_id, 1);
    let _ = rpg.equip_or_use(esm, nuka.form_id);
    if rpg.sleep_deprivation_slp >= slp_before {
        return Err(format!(
            "NukaCola did not reduce SLP ({slp_before:.1} -> {:.1})",
            rpg.sleep_deprivation_slp
        ));
    }

    // 4d. Gradual Stimpak HoT (NO instant heal, NO limb heal) + Doctor's Bag limb heal!
    let stim = esm.find_alch_by_edid("Stimpak").ok_or("Stimpak missing")?;
    let docbag = esm
        .find_alch_by_edid("NVDoctorBag")
        .ok_or("NVDoctorBag missing")?;
    rpg.hp = 45.0;
    let _ = apply_limb_damage(&mut rpg.limb_conditions, Limb::LeftLeg, 500.0, rpg.max_hp, 25.0, 1.0);
    if rpg.limb_conditions[Limb::LeftLeg.index()] > 1.0 {
        return Err("failed to cripple LeftLeg for Hardcore test".into());
    }
    rpg.add_item(esm, stim.form_id, 1);
    match rpg.equip_or_use(esm, stim.form_id) {
        UseItemOutcome::Healed {
            amount,
            hot_heal_total,
            limbs_healed,
            ..
        } => {
            if amount > 0.5 || hot_heal_total < 15.0 || limbs_healed {
                return Err(format!(
                    "Hardcore Stimpak expected instant=0, HoT>=15, limbs_healed=false; got instant={amount}, HoT={hot_heal_total}, limbs={limbs_healed}"
                ));
            }
        }
        other => return Err(format!("unexpected Stimpak outcome: {other:?}")),
    }
    if (rpg.hp - 45.0).abs() > 0.5 || rpg.limb_conditions[Limb::LeftLeg.index()] > 1.0 {
        return Err("Hardcore Stimpak healed HP or limb instantaneously".into());
    }
    // Step 6.5s -> Stimpak HoT gradually restores HP!
    for _ in 0..65 {
        rpg.step_active_effects(0.1, esm);
    }
    if rpg.hp <= 60.0 {
        return Err(format!(
            "Hardcore Stimpak HoT did not restore HP over 6.5s (hp={:.1})",
            rpg.hp
        ));
    }
    if rpg.limb_conditions[Limb::LeftLeg.index()] > 1.0 {
        return Err("Hardcore Stimpak unexpectedly healed crippled limb during HoT".into());
    }
    // Use Doctor's Bag -> heals crippled limb!
    rpg.add_item(esm, docbag.form_id, 1);
    let _ = rpg.equip_or_use(esm, docbag.form_id);
    if rpg.limb_conditions[Limb::LeftLeg.index()] < 99.0 {
        return Err(format!(
            "NVDoctorBag did not restore crippled limb (cond={:.1})",
            rpg.limb_conditions[Limb::LeftLeg.index()]
        ));
    }

    // 4e. Bed sleep reduces SLP AND heals crippled limb!
    let _ = apply_limb_damage(&mut rpg.limb_conditions, Limb::RightArm, 500.0, rpg.max_hp, 25.0, 1.0);
    rpg.sleep_deprivation_slp = 500.0;
    let mut bed_hour = 22.0;
    let mut bed_rad = RadiantAiState::new(&gs_scene, esm);
    let mut bed_rts = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);
    let sleep_out = apply_sleep_or_wait(
        true,
        4,
        &mut bed_hour,
        Vec3::ZERO,
        &gs_scene,
        esm,
        &mut rpg,
        &mut bed_rad,
        &mut bed_rts,
    );
    if rpg.sleep_deprivation_slp > 10.0 || rpg.limb_conditions[Limb::RightArm.index()] < 99.0 || !sleep_out.hardcore_events.limbs_healed_by_sleep {
        return Err(format!(
            "Hardcore bed sleep failed: SLP={:.1}, RightArm={:.1}, limbs_healed={}",
            rpg.sleep_deprivation_slp,
            rpg.limb_conditions[Limb::RightArm.index()],
            sleep_out.hardcore_events.limbs_healed_by_sleep
        ));
    }

    // 4f. Hardcore Ammo Carry Weight (`DAT2` weight on Raw/v14)
    rpg.add_item(esm, ammo_std.form_id, 200);
    rpg.is_hardcore = false;
    let wt_normal = rpg.carry_weight(esm);
    rpg.is_hardcore = true;
    let wt_hardcore = rpg.carry_weight(esm);
    if !is_legacy_v13 && wt_hardcore <= wt_normal + 1.0 {
        return Err(format!(
            "Hardcore ammo carry weight did not increase weight: normal={wt_normal:.2}, hardcore={wt_hardcore:.2}"
        ));
    }

    // 4g. Companion Permadeath in Hardcore (`essential = false`) vs Unconscious in Normal!
    let ede_ref = 0x0017_32D1u32;
    let _ = rpg.companions.recruit(
        esm,
        ede_ref,
        0x0017_32D0,
        true,
        "VDialogueEDE",
        "ED-E",
        gs_scene.cell_form_id.unwrap_or(0),
        "Goodsprings",
        world,
        [0.0, 0.0, 0.0],
        200.0,
    );
    if !rpg.companions.apply_damage(ede_ref, 9999.0, false) {
        return Err("Normal mode should knock companion unconscious".into());
    }
    if rpg.companions.apply_damage(ede_ref, 9999.0, true) {
        return Err("Hardcore mode should allow permanent companion death (not unconscious)".into());
    }
    if rpg.companions.get(ede_ref).map(|c| c.hp).unwrap_or(1.0) > 0.0 {
        return Err("Hardcore companion HP did not drop to 0 on lethal hit".into());
    }

    // 4h. SaveData v9 JSON roundtrip (weapon mods + selected ammo + disguise + Hardcore meters!)
    let _ = rpg.equip_or_use(esm, pg_armor.form_id);
    rpg.disguise_blown = true;
    rpg.dehydration_h2o = 312.5;
    rpg.starvation_fod = 245.0;
    rpg.sleep_deprivation_slp = 188.0;
    let sd = SaveData::from_runtime(
        "Goodsprings",
        world,
        [10.0, 20.0, 30.0],
        45.0,
        0.0,
        true,
        14.5,
        &rpg,
    );
    if sd.version != SAVE_FORMAT_VERSION || sd.version < 9 {
        return Err(format!("expected SaveData v9+, got v{}", sd.version));
    }
    let json = sd.to_json();
    let parsed = SaveData::from_json(&json)?;
    let restored = parsed.into_rpg_state(esm);
    if !restored.is_hardcore
        || (restored.dehydration_h2o - 312.5).abs() > 0.1
        || (restored.starvation_fod - 245.0).abs() > 0.1
        || (restored.sleep_deprivation_slp - 188.0).abs() > 0.1
        || restored.installed_weapon_mods != rpg.installed_weapon_mods
        || restored.selected_ammo_by_weapon != rpg.selected_ammo_by_weapon
        || restored.active_disguise_faction_id != rpg.active_disguise_faction_id
        || !restored.disguise_blown
    {
        return Err("SaveData v9 roundtrip lost Stage 2 state".into());
    }

    // Verify fatal stage threshold helper (`HardcoreNeedStage::Fatal == 1000`)
    if HardcoreNeedStage::from_value(1000.0) != HardcoreNeedStage::Fatal {
        return Err("HardcoreNeedStage::Fatal threshold mismatch".into());
    }

    println!(
        "[PASS 4/4] Native Hardcore Mode + SaveData v{}: SetHardcore=OK | END {}->{} | badge='{}' | Stimpak HoT + DoctorBag + Bed sleep + ammo wt ({:.2}->{:.2}) + companion permadeath + JSON roundtrip=OK",
        sd.version, base_end, debuffed_end, hc_badge, wt_normal, wt_hardcore
    );
    println!("=== ALL 4 GENERIC ENGINE STAGE 2 CHECKS PASSED ({mode}) ===");
    Ok(())
}
