//! Route A · Phase 3 End-to-End Verification (`--test-route-a-phase3`)
//!
//! Verifies all Layer-3 data-driven RPG, Combat, Crafting & World subsystems directly against
//! real `FalloutNV.esm` (EN Raw, ZH Raw, and Standalone Full-Chinese Pack v12):
//! 1. Full Layer-3 ESM record parity (`GMST`, `PERK`, `ENCH`, `PROJ`, `EXPL`, `BPTD`, `CSTY`,
//!    `RCPE`, `RCCT`, `IMOD`, `WTHR`, `CLMT`, `LVLN`)
//! 2. `GmstRules` live formula engine (HP/AP/Carry/Barter/Condition/XP)
//! 3. `ALCH` `EFID`/`EFIT` timed `MGEF` buffs, Radiation Sickness tiers + `RadAway`, and `ARMO` `EITM` `ENCH` bonuses
//! 4. Real ESM Playable `PERK`s (`eligible_esm_perks` + `PRKE` EntryPoints + localized ZH display)
//! 5. Live `PROJ`/`EXPL` simulation, `BPTD` headshot/limb crippling + Stimpak/Sleep heal,
//!    Weapon Condition wear & Pip-Boy Field Repair, and `CSTY` tactical combat AI
//! 6. Real ESM `RCPE` / `RCCT` Crafting (Campfire, Workbench, Reloading Bench) + localized ZH output
//! 7. Dynamic `WeatherEngine` (`WTHR`/`CLMT` + `ForceWeather` / `ReleaseWeatherOverride`), `LVLN` resolution,
//!    and `SaveData` v6 JSON roundtrip!

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::gameplay::{
    BarterSession, CampfireCraftSession, CraftOutcome, CraftStationKind,
};
use openbryo_world::layer3::{
    apply_limb_damage, bptd_part_stats, eligible_esm_perks, localized_esm_perk_name,
    repair_inventory_item, spawn_projectile_from_esm, step_active_projectiles, Limb,
    RadiationStage, RepairOutcome, WeatherEngine,
};
use openbryo_world::polish::apply_sleep_or_wait;
use openbryo_world::radiant::RadiantAiState;
use openbryo_world::rpg::{
    fire_hitscan_shot_with_esm, step_actors_ai_with_esm, ActorRuntime, RpgState, ShotOutcome,
    Skill, UseItemOutcome,
};
use openbryo_world::save::{SaveData, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{CellTarget, NifCache};
use openbryo_world::script::{
    ScriptContext, ScriptVm, FN_FORCE_WEATHER, FN_RELEASE_WEATHER_OVERRIDE,
};

pub fn run_test_route_a_phase3(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    let mode_label = if packed.is_some() {
        "Standalone Pack v12"
    } else {
        "Raw ESM/BSA"
    };
    println!("=== Route A · Phase 3 Layer-3 Systems E2E ({mode_label}) ===");

    // 1. Verify all 13 Layer-3 ESM record tables loaded cleanly
    let gmst_n = esm.gmsts.len();
    let perk_n = esm.perks.len();
    let ench_n = esm.enchantments.len();
    let proj_n = esm.projectiles.len();
    let expl_n = esm.explosions.len();
    let bptd_n = esm.body_part_datas.len();
    let csty_n = esm.combat_styles.len();
    let rcpe_n = esm.recipes.len();
    let rcct_n = esm.recipe_categories.len();
    let imod_n = esm.item_mods.len();
    let wthr_n = esm.weathers.len();
    let clmt_n = esm.climates.len();
    let lvln_n = esm.leveled_npcs.len();

    if gmst_n < 600
        || perk_n < 100
        || ench_n < 100
        || proj_n < 50
        || expl_n < 100
        || bptd_n < 30
        || csty_n < 50
        || rcpe_n < 80
        || rcct_n < 5
        || imod_n < 30
        || wthr_n < 20
        || clmt_n < 10
        || lvln_n < 100
    {
        return Err(format!(
            "Layer-3 record counts too low: GMST={gmst_n} PERK={perk_n} ENCH={ench_n} PROJ={proj_n} EXPL={expl_n} BPTD={bptd_n} CSTY={csty_n} RCPE={rcpe_n} RCCT={rcct_n} IMOD={imod_n} WTHR={wthr_n} CLMT={clmt_n} LVLN={lvln_n}"
        ));
    }
    println!(
        "[PASS 1/7] Layer-3 ESM tables loaded: GMST={gmst_n}, PERK={perk_n}, ENCH={ench_n}, PROJ={proj_n}, EXPL={expl_n}, BPTD={bptd_n}, CSTY={csty_n}, RCPE={rcpe_n}, RCCT={rcct_n}, IMOD={imod_n}, WTHR={wthr_n}, CLMT={clmt_n}, LVLN={lvln_n}"
    );

    // 2. GmstRules formula engine verification
    let mut rpg = RpgState::new_game(esm);
    if (rpg.gmst.barter_buy_base - 1.55).abs() > 0.35
        || (rpg.gmst.weapon_cond_base - 0.66).abs() > 0.25
        || rpg.max_hp < 150.0
    {
        return Err(format!(
            "GmstRules not synced from ESM: buy_base={}, wcond_base={}, max_hp={}",
            rpg.gmst.barter_buy_base, rpg.gmst.weapon_cond_base, rpg.max_hp
        ));
    }
    let barter_sess = BarterSession::open(esm, &mut rpg, 0x0010_4c4b, "Chet", 0);
    let stim_id = esm
        .find_alch_by_edid("Stimpak")
        .ok_or("Stimpak ALCH missing")?
        .form_id;
    let buy_p = barter_sess.buy_price(esm, &rpg, stim_id);
    let sell_p = barter_sess.sell_price(esm, &rpg, stim_id);
    if buy_p <= sell_p || sell_p == 0 {
        return Err(format!("GMST Barter prices invalid: buy={buy_p}, sell={sell_p}"));
    }
    println!(
        "[PASS 2/7] GmstRules live formulas: max_hp={:.0} (END=5), carry={:.0}, buy={buy_p}c / sell={sell_p}c, wcond_base={:.2}",
        rpg.max_hp,
        rpg.max_weight(),
        rpg.gmst.weapon_cond_base
    );

    // 3. ALCH timed MGEF buffs + Radiation Sickness + RadAway + ARMO EITM ENCH bonus
    let buffout = esm
        .find_alch_by_edid("Buffout")
        .ok_or("Buffout ALCH missing")?;
    let buffout_id = buffout.form_id;
    let str_before = rpg.effective_special()[0];
    let hp_max_before = rpg.max_hp;
    rpg.add_item(esm, buffout_id, 1);
    match rpg.equip_or_use(esm, buffout_id) {
        UseItemOutcome::Healed { buffs, .. } => {
            if buffs.is_empty() || rpg.active_effects.is_empty() {
                return Err("Consuming Buffout produced no timed MGEF ActiveEffects".into());
            }
        }
        other => return Err(format!("Expected Buffout consume outcome, got {other:?}")),
    }
    if rpg.effective_special()[0] <= str_before || rpg.max_hp <= hp_max_before {
        return Err(format!(
            "Buffout did not raise STR ({} -> {}) and max_hp ({} -> {})",
            str_before,
            rpg.effective_special()[0],
            hp_max_before,
            rpg.max_hp
        ));
    }

    // Radiation exposure -> Minor Rad Poisoning (-1 END) -> RadAway cleanse!
    let end_pre_rad = rpg.effective_special()[2];
    let dirty_water_id = esm
        .find_alch_by_edid("WaterUnpurified")
        .map(|a| a.form_id)
        .unwrap_or(0);
    if dirty_water_id != 0 {
        rpg.add_item(esm, dirty_water_id, 1);
        let _ = rpg.equip_or_use(esm, dirty_water_id);
        if rpg.rads <= 0.0 {
            return Err("Drinking WaterUnpurified did not increase rads".into());
        }
    }
    rpg.add_rads(250.0, esm);
    if rpg.radiation_stage() != RadiationStage::Minor {
        return Err(format!("Expected Minor rad stage at {:.0} rads, got {:?}", rpg.rads, rpg.radiation_stage()));
    }
    if rpg.effective_special()[2] >= end_pre_rad {
        return Err(format!(
            "Minor Rad Poisoning failed to penalize END: before={end_pre_rad}, after={}",
            rpg.effective_special()[2]
        ));
    }
    let radaway_id = esm
        .find_alch_by_edid("RadAway")
        .ok_or("RadAway ALCH missing")?
        .form_id;
    let rads_before_cure = rpg.rads;
    rpg.add_item(esm, radaway_id, 1);
    let _ = rpg.equip_or_use(esm, radaway_id);
    if rpg.rads >= rads_before_cure - 50.0 {
        return Err(format!(
            "RadAway did not significantly cleanse rads: before={rads_before_cure:.1}, after={:.1}",
            rpg.rads
        ));
    }

    // Equip a real ESM `ARMO` carrying an `EITM` `ENCH` bonus and verify stat delta applies & reverts!
    let ench_armor = esm
        .armors
        .values()
        .find(|a| {
            let Some(eid) = a.enchantment_id else {
                return false;
            };
            let Some(ench) = esm.enchantments.get(&eid) else {
                return false;
            };
            ench.effects.iter().any(|ef| {
                let av = if ef.actor_value >= 0 {
                    ef.actor_value
                } else {
                    esm.magic_effects
                        .get(&ef.mgef_id)
                        .map(|m| m.actor_value)
                        .unwrap_or(-1)
                };
                ((5..=11).contains(&av) || Skill::from_av_index(av.max(0) as u32).is_some())
                    && ef.magnitude > 0.0
            })
        })
        .ok_or("No enchanted ARMO with SPECIAL/Skill ENCH found in ESM")?;
    let ench_armor_id = ench_armor.form_id;
    let skills_before_ench = rpg.all_skills();
    let spec_before_ench = rpg.effective_special();
    rpg.add_item(esm, ench_armor_id, 1);
    let _ = rpg.equip_or_use(esm, ench_armor_id);
    if rpg.all_skills() == skills_before_ench && rpg.effective_special() == spec_before_ench {
        return Err(format!(
            "Equipping enchanted armor '{}' (0x{:08x}) produced no SPECIAL/Skill delta",
            ench_armor.edid, ench_armor_id
        ));
    }
    let _ = rpg.equip_or_use(esm, ench_armor_id); // Unequip
    if rpg.all_skills() != skills_before_ench || rpg.effective_special() != spec_before_ench {
        return Err("Unequipping enchanted armor failed to revert ENCH stat delta".into());
    }
    println!(
        "[PASS 3/7] ActiveEffects/Rads/ENCH verified: Buffout active ({} effects), RadPoisoning -> RadAway ({:.0}->{:.0}), ENCH armor '{}' OK",
        rpg.active_effects.len(),
        rads_before_cure,
        rpg.rads,
        ench_armor.edid
    );

    // 4. Real ESM Playable PERKs (`eligible_esm_perks` + `PRKE` mechanical bonuses!)
    rpg.level = 10;
    rpg.special = [6, 6, 6, 6, 6, 6, 6];
    rpg.skill_points_spent = [35; 13];
    rpg.refresh_modifiers(esm);
    let elig = eligible_esm_perks(esm, &rpg, None);
    if elig.len() < 15 {
        return Err(format!("Expected >= 15 eligible ESM perks at Lv.10, got {}", elig.len()));
    }
    // Verify Toughness (+3 DT per rank) & BloodyMess (1.05x weapon damage) & StrongBack (+50 carry weight)
    let dt_before = rpg.player_dt(esm);
    let dmg_mult_before = rpg.weapon_damage_multiplier(false);
    let cw_before = rpg.max_weight();
    if let Some(tough) = esm.find_perk_by_edid("Toughness") {
        rpg.add_esm_perk(esm, tough.form_id);
        let loc_name = localized_esm_perk_name(tough, true);
        if loc_name.is_empty() {
            return Err("localized_esm_perk_name returned empty string".into());
        }
    }
    if let Some(bm) = esm.find_perk_by_edid("BloodyMess") {
        rpg.add_esm_perk(esm, bm.form_id);
    }
    if let Some(sb) = esm.find_perk_by_edid("StrongBack") {
        rpg.add_esm_perk(esm, sb.form_id);
    }
    let dt_after = rpg.player_dt(esm);
    let dmg_mult_after = rpg.weapon_damage_multiplier(false);
    let cw_after = rpg.max_weight();
    if dt_after < dt_before + 2.5 || dmg_mult_after <= dmg_mult_before + 0.02 || cw_after < cw_before + 45.0 {
        return Err(format!(
            "Real ESM PERK mechanics did not apply: DT {dt_before:.1}->{dt_after:.1}, dmg_mult {dmg_mult_before:.3}->{dmg_mult_after:.3}, carry {cw_before:.0}->{cw_after:.0}"
        ));
    }
    println!(
        "[PASS 4/7] Real ESM PERKs verified: {} eligible perks at Lv.10 | DT {:.1}->{:.1}, DmgMult {:.3}->{:.3}, Carry {:.0}->{:.0}",
        elig.len(),
        dt_before,
        dt_after,
        dmg_mult_before,
        dmg_mult_after,
        cw_before,
        cw_after
    );

    // 5. Real Scene Combat: BPTD Headshot & Limb Crippling + PROJ/EXPL + Weapon Wear/Repair + CSTY AI!
    let mut nif_cache = NifCache::new();
    let gs_scene = crate::load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("Goodsprings".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed loading Goodsprings scene: {e}"))?;
    let mut runtimes = ActorRuntime::from_scene_actors(&gs_scene.actors, &rpg);

    // Pick a real ESM firearm + spare donor copy for wear & Pip-Boy Field Repair
    let pistol = esm
        .find_weapon_by_edid("WeapNV9mmPistol")
        .or_else(|| esm.weapons.values().find(|w| !w.is_melee() && !w.is_explosive()))
        .ok_or("No firearm found in ESM")?;
    let pistol_id = pistol.form_id;
    rpg.add_item(esm, pistol_id, 2); // 2 copies so spare donor is in inventory!
    rpg.equipped_weapon = Some(pistol_id);

    // Verify BPTD headshot multiplier & hitscan weapon wear + limb crippling on a humanoid NPC in Goodsprings
    // (Securitron robots authentically use `NVSecuritronBodyPartData` with 1.0x head mult; humanoids use `DefaultBodyPartData` 2.0x!)
    let target_idx = gs_scene
        .actors
        .iter()
        .enumerate()
        .find(|(i, a)| !a.is_creature && runtimes[*i].is_alive_active())
        .map(|(i, _)| i)
        .ok_or("No living humanoid NPC found in Goodsprings for BPTD test")?;
    let target_actor = &gs_scene.actors[target_idx];
    let (head_mult, _) = bptd_part_stats(esm, target_actor.base_id, target_actor.is_creature, Limb::Head);
    let (torso_mult, _) = bptd_part_stats(esm, target_actor.base_id, target_actor.is_creature, Limb::Torso);
    if head_mult <= torso_mult {
        return Err(format!("BPTD headshot mult ({head_mult}) should exceed torso ({torso_mult})"));
    }

    let aabb = runtimes[target_idx].world_aabb;
    let head_pt = Vec3::new(
        (aabb.min.x + aabb.max.x) * 0.5,
        (aabb.min.y + aabb.max.y) * 0.5,
        aabb.min.z + (aabb.max.z - aabb.min.z) * 0.86,
    );
    let origin = head_pt.add(Vec3::new(0.0, -140.0, 0.0));
    let dir = head_pt.sub(origin).normalize_or_z();
    let cond_before = rpg.item_condition(pistol_id);
    let shot = fire_hitscan_shot_with_esm(
        origin,
        dir,
        35.0,
        1500.0,
        false,
        Some(esm),
        &gs_scene,
        &mut runtimes,
        &mut rpg,
    );
    let ShotOutcome::Actor(hit) = shot else {
        return Err(format!("Expected BPTD headshot hit, got {shot:?}"));
    };
    if !hit.headshot || hit.limb != Limb::Head {
        return Err(format!("Expected Limb::Head hit, got {:?}", hit.limb));
    }
    let cond_after_shots = {
        for _ in 0..80 {
            let _ = openbryo_world::layer3::degrade_weapon_condition(esm, &mut rpg, pistol_id);
        }
        rpg.item_condition(pistol_id)
    };
    if cond_after_shots >= cond_before - 15.0 {
        return Err(format!(
            "Weapon condition failed to wear on fire: before={cond_before:.1}, after={cond_after_shots:.1}"
        ));
    }
    let repair_res = repair_inventory_item(esm, &mut rpg, pistol_id);
    let cond_repaired = match repair_res {
        RepairOutcome::Repaired { old_cond, new_cond, .. } if new_cond > old_cond + 10.0 => new_cond,
        other => return Err(format!("Expected Repaired outcome, got {other:?}")),
    };

    // Player limb crippling -> leg speed 0.68x -> Stimpak & Sleep heal limbs!
    let crip = apply_limb_damage(&mut rpg.limb_conditions, Limb::LeftLeg, 500.0, rpg.max_hp, 25.0, 1.0);
    if !crip || rpg.leg_speed_multiplier() > 0.85 {
        return Err(format!(
            "Crippled leg failed to slow player: crip={crip}, mult={:.2}",
            rpg.leg_speed_multiplier()
        ));
    }
    rpg.add_item(esm, stim_id, 1);
    let _ = rpg.equip_or_use(esm, stim_id);
    if rpg.limb_conditions[Limb::LeftLeg.index()] <= 0.0 {
        return Err("Stimpak failed to heal crippled leg".into());
    }
    let _ = apply_limb_damage(&mut rpg.limb_conditions, Limb::Head, 500.0, rpg.max_hp, 20.0, 1.0);
    let mut cur_hr = 10.0;
    let mut rad = RadiantAiState::new(&gs_scene, esm);
    let _ = apply_sleep_or_wait(
        true,
        4,
        &mut cur_hr,
        gs_scene.default_camera.pos,
        &gs_scene,
        esm,
        &mut rpg,
        &mut rad,
        &mut runtimes,
    );
    if rpg.limb_conditions.iter().any(|&c| c < 99.5) {
        return Err(format!("Sleep failed to fully restore limbs: {:?}", rpg.limb_conditions));
    }

    // Live PROJ + EXPL projectile simulation!
    let expl_proj = esm
        .projectiles
        .values()
        .filter(|p| {
            p.explosion_id
                .and_then(|id| esm.explosions.get(&id))
                .is_some_and(|e| e.radius > 50.0)
                && p.speed > 200.0
        })
        .min_by_key(|p| p.form_id)
        .ok_or("No explosive PROJ with valid EXPL (radius > 50) found in ESM")?;
    let spawn_pt = Vec3::new(head_pt.x, head_pt.y - 220.0, head_pt.z);
    let mut active_projs = vec![spawn_projectile_from_esm(
        esm,
        expl_proj,
        None,
        spawn_pt,
        Vec3::new(0.0, 1.0, -0.35),
        45.0,
        false,
        true,
        None,
    )];
    let mut proj_exploded = false;
    for _ in 0..120 {
        let imps = step_active_projectiles(
            0.02,
            &mut active_projs,
            esm,
            &gs_scene,
            &gs_scene.actors,
            &mut runtimes,
            &mut rpg,
        );
        if imps.iter().any(|ev| ev.exploded && ev.explosion_radius > 50.0) {
            proj_exploded = true;
            break;
        }
    }
    if !proj_exploded {
        return Err(format!(
            "Simulated explosive PROJ '{}' never impacted/detonated",
            expl_proj.edid
        ));
    }

    // CSTY Tactical AI tick (non-panicking + resolves real CSTY on ranged NPCs)
    let _ = step_actors_ai_with_esm(
        0.03,
        gs_scene.default_camera.pos,
        rpg.player_dt(esm),
        &gs_scene.actors,
        &mut runtimes,
        &gs_scene.collider,
        false,
        Some(esm),
    );
    println!(
        "[PASS 5/7] Combat Layer-3 verified: BPTD head {head_mult:.1}x, Wear {cond_before:.0}%->{cond_after_shots:.0}%->Repair {cond_repaired:.0}%, PROJ/EXPL '{}' detonated, Limbs & CSTY AI OK",
        expl_proj.edid
    );

    // 6. Real ESM `RCPE` / `RCCT` Crafting (Campfire, Workbench, Reloading Bench)
    let camp_craft_check = CampfireCraftSession::from_esm(esm, &rpg, CraftStationKind::Campfire);
    let wb_craft_check = CampfireCraftSession::from_esm(esm, &rpg, CraftStationKind::Workbench);
    let rl_craft_check = CampfireCraftSession::from_esm(esm, &rpg, CraftStationKind::ReloadingBench);
    if camp_craft_check.recipes.len() < 15
        || wb_craft_check.recipes.is_empty()
        || rl_craft_check.recipes.is_empty()
    {
        return Err(format!(
            "RCPE station counts too low: Campfire={}, Workbench={}, Reloading={}",
            camp_craft_check.recipes.len(),
            wb_craft_check.recipes.len(),
            rl_craft_check.recipes.len()
        ));
    }
    let broc_id = esm.find_alch_by_edid("BrocFlower").ok_or("BrocFlower missing")?.form_id;
    let xander_id = esm.find_alch_by_edid("XanderRoot").ok_or("XanderRoot missing")?.form_id;
    let hp_powder_id = esm.find_alch_by_edid("NVHealingPowder").ok_or("NVHealingPowder missing")?.form_id;
    rpg.add_item(esm, broc_id, 1);
    rpg.add_item(esm, xander_id, 1);
    let mut craft = CampfireCraftSession::from_esm(esm, &rpg, CraftStationKind::Campfire);
    let hp_idx = craft
        .recipes
        .iter()
        .position(|r| r.edid.eq_ignore_ascii_case("RecipeHealingPowder"))
        .ok_or("RecipeHealingPowder not found in Campfire RCPE list")?;
    craft.selected = hp_idx;
    let zh_recipe_label = craft.recipes[hp_idx].display_name(esm, true);
    match craft.craft_selected(esm, &mut rpg) {
        CraftOutcome::Crafted { .. } => {}
        other => return Err(format!("RCPE Healing Powder craft failed: {other:?}")),
    }
    if rpg.item_count(hp_powder_id) == 0 {
        return Err("Crafted NVHealingPowder missing from inventory".into());
    }
    println!(
        "[PASS 6/7] Real ESM RCPE crafting verified: Campfire={} / Workbench={} / Reloading={} | Crafted '{}' (ZH: '{}')",
        camp_craft_check.recipes.len(),
        wb_craft_check.recipes.len(),
        rl_craft_check.recipes.len(),
        craft.recipes[hp_idx].raw_full_name,
        zh_recipe_label
    );

    // 7. WeatherEngine (`WTHR`/`CLMT` + `ForceWeather`/`ReleaseWeatherOverride`) + `LVLN` + `SaveData` v6 Roundtrip!
    let mut weather = WeatherEngine::from_esm(esm);
    let clear_atmo = weather
        .sample(esm, 14.0)
        .ok_or("WeatherEngine failed to sample default Goodsprings weather")?;
    let dust_wthr = esm
        .find_weather_by_edid("HVDustStorm")
        .or_else(|| esm.find_weather_by_edid("NVDustStorm"))
        .or_else(|| {
            esm.weathers
                .values()
                .find(|w| w.edid.to_ascii_lowercase().contains("dust"))
        })
        .ok_or("No dust storm WTHR record found in ESM")?;

    // Execute compiled SCDA `ForceWeather` (`0x112D`) bytecode directly through ScriptVm!
    let mut force_bc = Vec::new();
    let mut f_args = Vec::new();
    f_args.extend_from_slice(&1u16.to_le_bytes()); // 1 argument
    f_args.push(b'r');
    f_args.extend_from_slice(&1u16.to_le_bytes()); // SCRO #1 = dust_wthr.form_id
    force_bc.extend_from_slice(&FN_FORCE_WEATHER.to_le_bytes());
    force_bc.extend_from_slice(&(f_args.len() as u16).to_le_bytes());
    force_bc.extend_from_slice(&f_args);
    let ctx = ScriptContext {
        current_hour: 14.0,
        ..ScriptContext::default()
    };
    let _ = ScriptVm::execute(
        &force_bc,
        &[dust_wthr.form_id],
        esm,
        &mut rpg,
        &ctx,
    );
    if rpg.forced_weather_id != Some(dust_wthr.form_id) {
        return Err(format!(
            "SCDA ForceWeather failed to set forced_weather_id={:08x}",
            dust_wthr.form_id
        ));
    }
    weather.sync_from_rpg(rpg.forced_weather_id);
    for _ in 0..40 {
        weather.step(0.15);
    }
    let dust_atmo = weather
        .sample(esm, 14.0)
        .ok_or("WeatherEngine failed to sample forced dust weather")?;
    if !dust_atmo.is_dust_storm || dust_atmo.fog_far >= clear_atmo.fog_far {
        return Err(format!(
            "Dust storm atmosphere did not engage: dust={} fog_far={:.0} vs clear={:.0}",
            dust_atmo.is_dust_storm, dust_atmo.fog_far, clear_atmo.fog_far
        ));
    }

    // Verify LVLN leveled NPC resolution across player levels
    let lvln_sample = esm
        .leveled_npcs
        .values()
        .find(|l| !l.entries.is_empty())
        .ok_or("No non-empty LVLN found in ESM")?;
    let resolved_lv1 = esm.resolve_leveled_npc(lvln_sample.form_id, 1, 7, 4);
    let resolved_lv20 = esm.resolve_leveled_npc(lvln_sample.form_id, 20, 7, 4);
    if resolved_lv1.is_none() || resolved_lv20.is_none() {
        return Err(format!("LVLN '{}' failed to resolve", lvln_sample.edid));
    }

    // Verify SaveData v6 lossless JSON roundtrip!
    let save = SaveData::from_runtime(
        "Goodsprings",
        world,
        [0.0, 0.0, 100.0],
        45.0,
        0.0,
        true,
        14.0,
        &rpg,
    );
    if save.version != SAVE_FORMAT_VERSION || save.version < 6 {
        return Err(format!("Expected SaveData v6, got v{}", save.version));
    }
    let json = save.to_json();
    let parsed = SaveData::from_json(&json)?;
    let restored = parsed.into_rpg_state(esm);
    if (restored.rads - rpg.rads).abs() > 0.2
        || restored.esm_perks.len() != rpg.esm_perks.len()
        || restored.active_effects.len() != rpg.active_effects.len()
        || restored.forced_weather_id != rpg.forced_weather_id
        || (restored.item_condition(pistol_id) - rpg.item_condition(pistol_id)).abs() > 0.2
    {
        return Err(format!(
            "SaveData v6 roundtrip mismatch: rads {:.1} vs {:.1}, perks {} vs {}, effects {} vs {}, weather {:?} vs {:?}",
            restored.rads,
            rpg.rads,
            restored.esm_perks.len(),
            rpg.esm_perks.len(),
            restored.active_effects.len(),
            rpg.active_effects.len(),
            restored.forced_weather_id,
            rpg.forced_weather_id
        ));
    }

    // ReleaseWeatherOverride via SCDA restores default Goodsprings sky
    let mut rel_bc = Vec::new();
    rel_bc.extend_from_slice(&FN_RELEASE_WEATHER_OVERRIDE.to_le_bytes());
    rel_bc.extend_from_slice(&0u16.to_le_bytes());
    let _ = ScriptVm::execute(&rel_bc, &[], esm, &mut rpg, &ctx);
    weather.sync_from_rpg(rpg.forced_weather_id);
    for _ in 0..40 {
        weather.step(0.15);
    }
    let back_clear = weather.sample(esm, 14.0).ok_or("failed sampling released weather")?;
    if back_clear.is_dust_storm {
        return Err("ReleaseWeatherOverride failed to exit dust storm".into());
    }

    println!(
        "[PASS 7/7] WeatherEngine ('{}' fog {:.0} -> '{}' fog {:.0} -> released), LVLN ('{}'), & SaveData v6 roundtrip OK!",
        clear_atmo.weather_edid,
        clear_atmo.fog_far,
        dust_atmo.weather_edid,
        dust_atmo.fog_far,
        lvln_sample.edid
    );
    println!("=== Route A · Phase 3 Layer-3 Systems E2E PASSED (7/7) ===");
    Ok(())
}
