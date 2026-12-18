//! Isolated `--cheats` Trainer & automated combat-test fixture helpers.
//!
//! Architectural rule (Route A): NOTHING in this module is ever invoked during normal gameplay!
//! Normal New Game boots strictly via real `FalloutNV.esm` `StartQuest VCG00` -> `VCG01` -> `VCG01Test`
//! bytecode, `PACK` Radiant AI, and real `DIAL`/`INFO` trees.

use openbryo_formats::esm::EsmIndex;

use crate::actors::{ActorInstance, ActorRaidRole};
use crate::rpg::{ActorAiState, ActorRuntime, RpgState, Skill, TownRecruitKind, BOBBY_PIN_FORM_ID};

/// `--cheats` Trainer helper: grants the full Chapter 1 weapons & supplies test kit
/// (9mm Pistol, Varmint Rifle, 10mm Pistol, 10x Dynamite, 200 rounds each, 10 Stimpaks, 10 Bobby Pins).
pub fn grant_cheat_weapon_kit(rpg: &mut RpgState, esm: &EsmIndex) {
    for edid in [
        "WeapNV9mmPistol",
        "WeapNVVarmintRifle",
        "Weap10mmPistol",
    ] {
        if let Some(w) = esm.find_weapon_by_edid(edid) {
            if rpg.item_count(w.form_id) == 0 {
                rpg.add_item(esm, w.form_id, 1);
            }
            let clip = (w.clip_size as u32).max(8);
            rpg.ammo_in_clip.insert(w.form_id, clip);
            if let Some(aid) = esm.resolve_weapon_ammo(w) {
                rpg.add_item(esm, aid, 200);
            }
            if rpg.equipped_weapon.is_none() {
                rpg.equipped_weapon = Some(w.form_id);
                rpg.weapon_holstered = false;
            }
        }
    }
    if let Some(dyn_w) = esm.find_weapon_by_edid("WeapNVDynamite") {
        rpg.add_item(esm, dyn_w.form_id, 10);
    }
    if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
        rpg.add_item(esm, stim.form_id, 10);
    }
    let bobby = rpg.bobby_pin_form_id(esm);
    rpg.add_item(esm, bobby, 10);
}

/// Automated combat/regression test fixture: pre-equips Pip-Boy 3000, 9mm Pistol, Varmint Rifle,
/// Vault 21 armor, Stimpaks, Water, Bobby Pins, and 50 Caps for isolated combat/UI test harnesses
/// that do not walk through Doc Mitchell's full clinic opening.
pub fn new_game_with_test_kit(esm: &EsmIndex) -> RpgState {
    let mut s = RpgState::new_game(esm);
    s.caps = 50;
    s.has_pipboy = true;

    let mut primary_weap: Option<u32> = None;
    if let Some(pistol) = esm
        .find_weapon_by_edid("WeapNV9mmPistol")
        .or_else(|| esm.find_weapon_by_edid("Weap10mmPistol"))
    {
        s.add_item(esm, pistol.form_id, 1);
        let clip = (pistol.clip_size as u32).max(8);
        s.ammo_in_clip.insert(pistol.form_id, clip);
        primary_weap = Some(pistol.form_id);
        if let Some(ammo_id) = esm.resolve_weapon_ammo(pistol) {
            s.add_item(esm, ammo_id, 52);
        }
    }
    if let Some(rifle) = esm.find_weapon_by_edid("WeapNVVarmintRifle") {
        s.add_item(esm, rifle.form_id, 1);
        let clip = (rifle.clip_size as u32).max(5);
        s.ammo_in_clip.insert(rifle.form_id, clip);
        if primary_weap.is_none() {
            primary_weap = Some(rifle.form_id);
        }
        if let Some(ammo_id) = esm.resolve_weapon_ammo(rifle) {
            s.add_item(esm, ammo_id, 30);
        }
    }
    s.equipped_weapon = primary_weap;
    s.weapon_holstered = true;

    if let Some(armored) = esm
        .find_armor_by_edid("MS03VaultSuit21Armored")
        .or_else(|| esm.find_armor_by_edid("ArmorLeather"))
    {
        s.add_item(esm, armored.form_id, 1);
        s.equipped_armor = Some(armored.form_id);
    }
    if let Some(suit) = esm.find_armor_by_edid("VaultSuit21") {
        s.add_item(esm, suit.form_id, 1);
        if s.equipped_armor.is_none() {
            s.equipped_armor = Some(suit.form_id);
        }
    }

    if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
        s.add_item(esm, stim.form_id, 3);
    }
    if let Some(water) = esm.find_alch_by_edid("WaterPurified") {
        s.add_item(esm, water.form_id, 2);
    }
    let bobby_id = esm
        .find_misc_by_edid("BobbyPin")
        .map(|m| m.form_id)
        .unwrap_or(BOBBY_PIN_FORM_ID);
    s.add_item(esm, bobby_id, 5);
    s
}

/// Test-only helper for legacy street-battle regression tests that stage synthetic raid squads
/// without running the full `VMS16`/`VMS16b` ESM dialogue trees.
pub fn sync_test_raid_actors(
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &RpgState,
) {
    for (actor, rt) in actors.iter().zip(runtimes.iter_mut()) {
        if rt.state == ActorAiState::Dead || rpg.dead_actors.contains(&actor.form_id) {
            continue;
        }
        let good_battle = rpg.gunfight_started && !rpg.gunfight_victory;
        let evil_battle = rpg.evil_raid_started && !rpg.evil_raid_victory;
        let any_battle = good_battle || evil_battle;
        match actor.raid_role {
            ActorRaidRole::Normal => {}
            ActorRaidRole::RaidAttacker => {
                if any_battle {
                    if rt.state == ActorAiState::Inactive {
                        rt.state = ActorAiState::Idle;
                        rt.update_aabb_public(actor);
                    }
                    rt.hostile = good_battle;
                } else {
                    rt.state = ActorAiState::Inactive;
                    rt.hostile = false;
                }
            }
            ActorRaidRole::RaidDefender => {
                if any_battle {
                    if rt.state == ActorAiState::Inactive {
                        rt.state = ActorAiState::Idle;
                        rt.update_aabb_public(actor);
                    }
                    rt.hostile = evil_battle;
                } else {
                    rt.state = ActorAiState::Inactive;
                    rt.hostile = false;
                }
            }
            ActorRaidRole::CompanionFollower => {
                if rpg.sunny_following && !any_battle {
                    if rt.state == ActorAiState::Inactive {
                        rt.state = ActorAiState::Follow;
                        rt.following_player = true;
                        rt.hostile = false;
                        rt.update_aabb_public(actor);
                    }
                } else {
                    rt.state = ActorAiState::Inactive;
                    rt.following_player = false;
                }
            }
        }
    }
}

/// Test-only helper for legacy Goodsprings combat fixtures (NEVER invoked during normal gameplay).
pub fn recruit_test_townsfolk(
    rpg: &mut RpgState,
    esm: &EsmIndex,
    kind: TownRecruitKind,
) -> Result<(), String> {
    match kind {
        TownRecruitKind::EasyPete => {
            if rpg.skill(Skill::Explosives) < 25 {
                return Err("Requires Explosives 25".into());
            }
            if !rpg.recruited_easy_pete {
                rpg.recruited_easy_pete = true;
                if let Some(d) = esm.find_weapon_by_edid("WeapNVDynamite") {
                    rpg.add_item(esm, d.form_id, 5);
                }
            }
        }
        TownRecruitKind::Chet => {
            if rpg.skill(Skill::Barter) < 25 {
                return Err("Requires Barter 25".into());
            }
            rpg.recruited_chet = true;
        }
        TownRecruitKind::DocMitchell => {
            if rpg.skill(Skill::Medicine) < 25 {
                return Err("Requires Medicine 25".into());
            }
            rpg.recruited_doc_mitchell = true;
        }
        TownRecruitKind::Trudy => {
            if rpg.skill(Skill::Speech) < 25 {
                return Err("Requires Speech 25".into());
            }
            rpg.recruited_trudy = true;
        }
    }
    Ok(())
}
