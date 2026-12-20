//! Isolated `--cheats` Trainer & automated combat-test fixture helpers.
//!
//! Architectural rule (Route A): NOTHING in this module is ever invoked during normal gameplay!
//! Normal New Game boots strictly via real `FalloutNV.esm` `StartQuest VCG00` -> `VCG01` -> `VCG01Test`
//! bytecode, `PACK` Radiant AI, and real `DIAL`/`INFO` trees.

use openbryo_formats::esm::EsmIndex;

use crate::rpg::{RpgState, BOBBY_PIN_FORM_ID};

#[derive(Clone, Copy, Debug)]
pub struct FastTravelTarget {
    pub label: &'static str,
    pub cell_spec: &'static str,
    pub world_edid: &'static str,
    pub is_exterior: bool,
    pub discovery_key: &'static str,
}

/// All 8 Goodsprings cells (used by `--cheats` Trainer teleport and coverage tests).
pub const FAST_TRAVEL_LOCATIONS: &[FastTravelTarget] = &[
    FastTravelTarget {
        label: "Doc Mitchell's House",
        cell_spec: "GSDocMitchellHouse",
        world_edid: "WastelandNV",
        is_exterior: false,
        discovery_key: "Doc Mitchell's House",
    },
    FastTravelTarget {
        label: "Goodsprings",
        cell_spec: "Goodsprings",
        world_edid: "WastelandNV",
        is_exterior: true,
        discovery_key: "Goodsprings",
    },
    FastTravelTarget {
        label: "Prospector Saloon",
        cell_spec: "GSProspectorSaloonInterior",
        world_edid: "WastelandNV",
        is_exterior: false,
        discovery_key: "Prospector Saloon",
    },
    FastTravelTarget {
        label: "Goodsprings General Store",
        cell_spec: "GSGeneralStore",
        world_edid: "WastelandNV",
        is_exterior: false,
        discovery_key: "Goodsprings General Store",
    },
    FastTravelTarget {
        label: "Goodsprings Gas Station",
        cell_spec: "GSGasStation",
        world_edid: "WastelandNV",
        is_exterior: false,
        discovery_key: "Goodsprings Gas Station",
    },
    FastTravelTarget {
        label: "Goodsprings Schoolhouse",
        cell_spec: "GSSchoolHouse",
        world_edid: "WastelandNV",
        is_exterior: false,
        discovery_key: "Goodsprings Schoolhouse",
    },
    FastTravelTarget {
        label: "Victor's Shack",
        cell_spec: "GSShackVictorInt",
        world_edid: "WastelandNV",
        is_exterior: false,
        discovery_key: "Victor's Shack",
    },
    FastTravelTarget {
        label: "Goodsprings Source",
        cell_spec: "-16,-5",
        world_edid: "WastelandNV",
        is_exterior: true,
        discovery_key: "Goodsprings Source",
    },
];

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

/// Debug / screenshot helper: run a quest stage's real `QUST` result script by EDID
/// (e.g. `VMS16` 70 starts *Ghost Town Gunfight* via its own `SetEnemy`/`SetAlly`/`Enable`).
/// NEVER invoked by normal gameplay.
pub fn debug_run_quest_stage(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    quest_edid: &str,
    stage: i16,
) -> Option<crate::script::ScriptExecReport> {
    let q = esm.find_quest_by_edid(quest_edid)?;
    Some(crate::script::run_quest_stage(esm, rpg, q.form_id, stage))
}

/// Debug / screenshot helper: split living scene actors into those the data-driven faction
/// model makes hostile to the player and non-creature actors allied/friendly to the player.
pub fn debug_combat_sides(
    esm: &EsmIndex,
    rpg: &RpgState,
    actors: &[crate::actors::ActorInstance],
    runtimes: &[crate::rpg::ActorRuntime],
) -> (Vec<usize>, Vec<usize>) {
    let env = crate::combat::CombatEnv::new(Some(esm), rpg, actors);
    let mut hostile = Vec::new();
    let mut allies = Vec::new();
    for (i, (a, rt)) in actors.iter().zip(runtimes.iter()).enumerate() {
        if !rt.is_alive_active() {
            continue;
        }
        if env.attacks_player(i) {
            hostile.push(i);
        } else if !a.is_creature {
            let p = env.profile(i);
            let r = rpg.faction_runtime.reaction_between(Some(esm), &p.factions, &env.player_factions);
            if r == openbryo_formats::factions::REACTION_ALLY || r == openbryo_formats::factions::REACTION_FRIEND {
                allies.push(i);
            }
        }
    }
    (hostile, allies)
}
