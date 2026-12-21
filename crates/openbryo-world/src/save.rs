//! Pure-Rust JSON Save/Load persistence for `RpgState` + world pose, backed by
//! [`game_kit_pack::json`] (`serde_json`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use game_kit_pack::json::{self, Value};
use openbryo_formats::esm::EsmIndex;

use crate::companion::{CompanionManager, CompanionState};
use crate::layer3::{ActiveEffect, ActorStatModifiers, GmstRules, PerkModifiers};
use crate::minigames::CasinoStanding;
use crate::portal::{ActorWorldPlacement, WorldActorRegistry};
use crate::rpg::{InventoryItem, Perk, QuestProgress, RpgState, Skill, Trait};

mod disk;

pub const SAVE_FORMAT_VERSION: u32 = 15;

#[derive(Clone, Debug, PartialEq)]
pub struct SaveData {
    pub version: u32,
    pub slot_label: String,
    pub location_name: String,
    pub quest_title: String,
    pub play_time_secs: u64,
    pub saved_at_unix: u64,
    pub cell_spec: String,
    pub world_edid: String,
    pub pos: [f32; 3],
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub walk_mode: bool,
    pub hour: f32,
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub xp: u32,
    pub xp_next: u32,
    pub caps: u32,
    pub special: [u8; 7],
    pub courier_name: String,
    pub player_is_female: bool,
    pub traits: Vec<u8>,
    pub tag_skills: [bool; 13],
    pub skill_points_spent: [u8; 13],
    pub perks: Vec<u8>,
    pub pending_skill_points: u32,
    pub pending_perks: u32,
    pub char_created: bool,
    pub passed_skill_checks: Vec<u32>,
    pub inventory: Vec<(u32, u32)>,
    pub equipped_weapon: Option<u32>,
    pub weapon_holstered: bool,
    pub equipped_armor: Option<u32>,
    pub ammo_in_clip: Vec<(u32, u32)>,
    pub picked_up_refs: Vec<u32>,
    pub container_contents: Vec<(u32, Vec<(u32, u32)>)>,
    pub dead_actors: Vec<u32>,
    pub actor_loot: Vec<(u32, Vec<(u32, u32)>)>,
    pub talked_to_npcs: Vec<u32>,
    pub has_pipboy: bool,
    pub is_hardcore: bool,
    pub discovered_locations: Vec<String>,
    pub tracked_quest_id: Option<u32>,
    pub quests: Vec<(u32, String, String, i16, bool, String)>,
    pub completed_stages: Vec<(u32, i16)>,
    pub displayed_objectives: Vec<(u32, i32)>,
    pub completed_objectives: Vec<(u32, i32)>,
    pub globals: Vec<(u32, f32)>,
    pub unlocked_refs: Vec<u32>,
    pub disabled_refs: Vec<u32>,
    /// Engine Phase B3 (`SaveData` v11): explicit `Enable` overrides for `InitiallyDisabled` refs.
    pub enabled_refs: Vec<u32>,
    pub destroyed_refs: Vec<u32>,
    pub said_infos: Vec<u32>,
    pub known_topics: Vec<u32>,
    pub script_locals: Vec<(u32, u16, f32)>,
    /// Milestone M7a (`SaveData` v12): lossless `SCRV` local `ref` FormIDs `(owner, var_idx, form_id)`.
    pub script_ref_locals: Vec<(u32, u16, u32)>,
    /// Milestone M7a (`SaveData` v12): unlocked `CHAL` FormIDs, progress counts, completions, and stripped recurring flags.
    pub unlocked_challenges: Vec<u32>,
    pub challenge_progress: Vec<(u32, u32)>,
    pub challenge_completions: Vec<(u32, u32)>,
    pub removed_recurring_challenges: Vec<u32>,
    pub hacked_terminals: Vec<u32>,
    pub campfire_crafted: bool,
    /// PR #13: Faction reputations `(rep_id, fame, infamy)` and Script Director / Evil Route state.
    pub reputations: Vec<(u32, f32, f32)>,
    /// Route A Phase 2: `SCDA` world flags & persistent cross-cell actor placements.
    pub fast_travel_enabled: bool,
    pub fast_travel_persist_cell_change: bool,
    pub shown_map_markers: Vec<u32>,
    pub pc_enemy_factions: Vec<u32>,
    pub player_teammates: Vec<u32>,
    pub pc_can_use_power_armor: bool,
    pub world_actors: Vec<ActorWorldPlacement>,
    /// Route A Phase 3 (`SaveData` v6): Radiation, ActiveEffects, real ESM PERKs, 6-limb conditions, item conditions & weather override.
    pub rads: f32,
    pub active_effects: Vec<ActiveEffect>,
    pub esm_perks: Vec<(u32, u8)>,
    pub limb_conditions: [f32; 6],
    pub item_conditions: Vec<(u32, f32)>,
    pub forced_weather_id: Option<u32>,
    /// Route A Phase 4 (`SaveData` v7): World Map visibility/discovery sets & active Companion roster.
    pub visible_map_markers: Vec<u32>,
    pub discovered_map_markers: Vec<u32>,
    pub companions: Vec<CompanionState>,
    /// Engine Stage 1 (`SaveData` v8): dynamic ownership, actor transforms/scale, ash piles & pickpocket state.
    pub ref_ownership_overrides: Vec<(u32, Option<u32>)>,
    pub cell_ownership_overrides: Vec<(u32, Option<u32>)>,
    pub cell_public_overrides: Vec<(u32, bool)>,
    pub ref_scales: Vec<(u32, f32)>,
    pub ref_angles: Vec<(u32, [f32; 3])>,
    pub ash_piles: Vec<(u32, u8)>,
    pub pickpocket_caught_refs: Vec<u32>,
    pub actor_combat_styles: Vec<(u32, u32)>,
    pub actor_alphas: Vec<(u32, f32)>,
    pub actor_full_names: Vec<(u32, String)>,
    pub map_all_visible: bool,
    pub map_all_reachable: bool,
    pub stolen_items_count: u32,
    /// Engine Stage 2 (`SaveData` v9): installed weapon mods, active ammo per weapon,
    /// Hardcore survival meters (`H2O`/`FOD`/`SLP`), and faction disguise state.
    pub installed_weapon_mods: Vec<(u32, Vec<u32>)>,
    pub selected_ammo_by_weapon: Vec<(u32, u32)>,
    pub dehydration_h2o: f32,
    pub starvation_fod: f32,
    pub sleep_deprivation_slp: f32,
    pub active_disguise_faction_id: Option<u32>,
    pub disguise_blown: bool,
    /// Engine Stage 4 (`SaveData` v10): Caravan career stats/deck & per-casino standings
    /// `(casino_id, chips, net_winnings, highest_comp_tier, banned)`.
    pub caravan_wins: u32,
    pub caravan_losses: u32,
    pub caravan_deck_ids: Vec<u32>,
    pub casino_standings: Vec<(u32, u32, i64, u8, bool)>,
    /// Engine Phase B3 (`SaveData` v11): cumulative in-game hours and cell delta/respawn timestamps.
    pub total_game_hours: f64,
    pub cell_last_visited_hours: Vec<(u32, f64)>,
    pub cell_cleared_hours: Vec<(u32, f64)>,
    pub looted_containers: Vec<(u32, u32, u32, f64)>,
    pub dead_respawnable_actors: Vec<(u32, u32, u32, bool, f64)>,
    /// Milestone M8a (`SaveData` v13): per-station radio broadcast state overrides `(station_id, on)`.
    pub broadcast_states: Vec<(u32, bool)>,
    /// Milestone M11 (`SaveData` v14): loaded plugin filenames (index = FormID master slot `0..N`),
    /// `BPTD` dismemberment state, and all 17 previously dropped `RpgState` runtime fields.
    pub loaded_plugins: Vec<String>,
    pub dismembered_actors: Vec<(u32, u8)>,
    pub gore_disabled: bool,
    /// Milestone M12 (`SaveData` v15): runtime faction reactions `from -> [(to, reaction)]`,
    /// memberships `ref -> [(faction, rank + 128)]`, `RemoveFromAllFactions` refs,
    /// `PlaceAtMe` spawned refs `(ref, base)`, NPC equipped items and RNG state.
    pub faction_reaction_overrides: Vec<(u32, Vec<(u32, u32)>)>,
    pub faction_memberships: Vec<(u32, Vec<(u32, u32)>)>,
    pub faction_cleared_refs: Vec<u32>,
    /// `SetFactionReaction` modifiers `from -> [(to, modifier + 1_000_000)]`.
    pub faction_modifier_overrides: Vec<(u32, Vec<(u32, u32)>)>,
    pub spawned_refs: Vec<(u32, u32)>,
    pub next_spawn_ref_id: u32,
    pub actor_equipped: Vec<(u32, Vec<(u32, u32)>)>,
    pub rng_seed: u64,
    /// Optional in early v15 files. The seed alone restarts the roll sequence on load.
    pub rng_epoch: u64,
    pub stopped_quests: Vec<u32>,
    pub failed_quests: Vec<u32>,
    pub dead_ref_bases: Vec<(u32, u32)>,
    pub notes: Vec<u32>,
    pub merchant_caps: Vec<(u32, u32)>,
    pub merchant_stock: Vec<(u32, Vec<(u32, u32)>)>,
    pub radio_states: Vec<(u32, bool)>,
    pub destruction_stages: Vec<(u32, f32, u8)>,
    pub dynamic_form_lists: Vec<(u32, Vec<u32>)>,
    pub quest_delays: Vec<(u32, f32)>,
    pub pc_misc_stats: Vec<(u16, i32)>,
    pub actor_dispositions: Vec<(u32, i32)>,
    pub actor_killers: Vec<(u32, u32)>,
    pub quest_object_overrides: Vec<(u32, bool)>,
    pub item_value_overrides: Vec<(u32, u32)>,
    pub disabled_navmeshes: Vec<u32>,
    pub disabled_path_links: Vec<u32>,
}

fn valid_plugin_table(plugins: &[String]) -> bool {
    // 0xff is the runtime-created reference namespace, never a plugin.
    let mut seen = HashSet::new();
    plugins.len() <= 0xff
        && plugins.iter().all(|p| !p.trim().is_empty() && seen.insert(p.to_ascii_lowercase()))
}

impl SaveData {
    /// Merge the live actor poses into this snapshot only. Saving must leave
    /// the running simulation and its package schedule unchanged.
    pub fn with_live_actors(
        mut self, scene: &crate::scene::Scene, runtimes: &[crate::rpg::ActorRuntime], esm: &EsmIndex,
    ) -> Self {
        let mut registry = WorldActorRegistry::new();
        for placement in self.world_actors.drain(..) {
            registry.record(placement);
        }
        registry.capture_actor_positions(scene, runtimes, esm, true);
        self.world_actors.extend(registry.placements.into_values());
        self.world_actors.sort_unstable_by_key(|p| p.actor_ref_id);
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_runtime(
        cell_spec: &str,
        world_edid: &str,
        foot_pos: [f32; 3],
        yaw_deg: f32,
        pitch_deg: f32,
        walk_mode: bool,
        hour: f32,
        rpg: &RpgState,
    ) -> Self {
        let mut ammo_in_clip: Vec<(u32, u32)> =
            rpg.ammo_in_clip.iter().map(|(&k, &v)| (k, v)).collect();
        ammo_in_clip.sort_unstable_by_key(|(k, _)| *k);

        let mut picked_up_refs: Vec<u32> = rpg.picked_up_refs.iter().copied().collect();
        picked_up_refs.sort_unstable();

        let mut dead_actors: Vec<u32> = rpg.dead_actors.iter().copied().collect();
        dead_actors.sort_unstable();

        let mut talked_to_npcs: Vec<u32> = rpg.talked_to_npcs.iter().copied().collect();
        talked_to_npcs.sort_unstable();

        let mut container_contents: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .container_contents
            .iter()
            .map(|(&cid, items)| {
                (
                    cid,
                    items.iter().map(|it| (it.form_id, it.count)).collect(),
                )
            })
            .collect();
        container_contents.sort_unstable_by_key(|(k, _)| *k);

        let mut actor_loot: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .actor_loot
            .iter()
            .map(|(&aid, items)| {
                (
                    aid,
                    items.iter().map(|it| (it.form_id, it.count)).collect(),
                )
            })
            .collect();
        actor_loot.sort_unstable_by_key(|(k, _)| *k);

        let mut globals: Vec<(u32, f32)> = rpg.globals.iter().map(|(&k, &v)| (k, v)).collect();
        globals.sort_unstable_by_key(|(k, _)| *k);

        let mut unlocked_refs: Vec<u32> = rpg.unlocked_refs.iter().copied().collect();
        unlocked_refs.sort_unstable();

        let mut disabled_refs: Vec<u32> = rpg.disabled_refs.iter().copied().collect();
        disabled_refs.sort_unstable();

        let mut enabled_refs: Vec<u32> = rpg.enabled_refs.iter().copied().collect();
        enabled_refs.sort_unstable();

        let mut destroyed_refs: Vec<u32> = rpg.destroyed_refs.iter().copied().collect();
        destroyed_refs.sort_unstable();

        let mut said_infos: Vec<u32> = rpg.said_infos.iter().copied().collect();
        said_infos.sort_unstable();

        let mut known_topics: Vec<u32> = rpg.known_topics.iter().copied().collect();
        known_topics.sort_unstable();

        let mut completed_stages: Vec<(u32, i16)> = rpg.completed_stages.iter().copied().collect();
        completed_stages.sort_unstable();

        let mut displayed_objectives: Vec<(u32, i32)> =
            rpg.displayed_objectives.iter().copied().collect();
        displayed_objectives.sort_unstable();

        let mut completed_objectives: Vec<(u32, i32)> =
            rpg.completed_objectives.iter().copied().collect();
        completed_objectives.sort_unstable();

        let mut script_locals: Vec<(u32, u16, f32)> = rpg
            .script_locals
            .iter()
            .map(|(&(o, idx), &v)| (o, idx, v))
            .collect();
        script_locals.sort_unstable_by_key(|(o, idx, _)| (*o, *idx));

        let mut script_ref_locals: Vec<(u32, u16, u32)> = rpg
            .script_ref_locals
            .iter()
            .map(|(&(o, idx), &fid)| (o, idx, fid))
            .collect();
        script_ref_locals.sort_unstable();

        let mut unlocked_challenges: Vec<u32> = rpg.unlocked_challenges.iter().copied().collect();
        unlocked_challenges.sort_unstable();

        let mut challenge_progress: Vec<(u32, u32)> = rpg
            .challenge_progress
            .iter()
            .map(|(&cid, &p)| (cid, p))
            .collect();
        challenge_progress.sort_unstable();

        let mut challenge_completions: Vec<(u32, u32)> = rpg
            .challenge_completions
            .iter()
            .map(|(&cid, &c)| (cid, c))
            .collect();
        challenge_completions.sort_unstable();

        let mut removed_recurring_challenges: Vec<u32> =
            rpg.removed_recurring_challenges.iter().copied().collect();
        removed_recurring_challenges.sort_unstable();

        let mut reputations: Vec<(u32, f32, f32)> = rpg
            .reputations
            .iter()
            .map(|(&rid, &(fame, infamy))| (rid, fame, infamy))
            .collect();
        reputations.sort_unstable_by_key(|(rid, _, _)| *rid);

        let mut passed_skill_checks: Vec<u32> = rpg.passed_skill_checks.iter().copied().collect();
        passed_skill_checks.sort_unstable();
        let mut hacked_terminals: Vec<u32> = rpg.hacked_terminals.iter().copied().collect();
        hacked_terminals.sort_unstable();
        let perks: Vec<u8> = rpg.perks.iter().map(|p| p.id()).collect();
        let traits: Vec<u8> = rpg.traits.iter().map(|t| t.id()).collect();

        let mut discovered_locations: Vec<String> =
            rpg.discovered_locations.iter().cloned().collect();
        discovered_locations.sort_unstable();

        let mut shown_map_markers: Vec<u32> = rpg.shown_map_markers.iter().copied().collect();
        shown_map_markers.sort_unstable();
        let mut visible_map_markers: Vec<u32> = rpg.visible_map_markers.iter().copied().collect();
        visible_map_markers.sort_unstable();
        let mut discovered_map_markers: Vec<u32> =
            rpg.discovered_map_markers.iter().copied().collect();
        discovered_map_markers.sort_unstable();
        let mut pc_enemy_factions: Vec<u32> = rpg.pc_enemy_factions.iter().copied().collect();
        pc_enemy_factions.sort_unstable();
        let mut player_teammates: Vec<u32> = rpg.player_teammates.iter().copied().collect();
        player_teammates.sort_unstable();
        let mut world_actors: Vec<ActorWorldPlacement> =
            rpg.world_actors.placements.values().cloned().collect();
        world_actors.sort_unstable_by_key(|p| p.actor_ref_id);

        let mut esm_perks: Vec<(u32, u8)> = rpg
            .esm_perks
            .iter()
            .filter(|&(_, &r)| r > 0)
            .map(|(&id, &r)| (id, r))
            .collect();
        esm_perks.sort_unstable_by_key(|(id, _)| *id);

        let mut item_conditions: Vec<(u32, f32)> = rpg
            .inventory
            .iter()
            .filter(|i| i.condition != 100.0)
            .map(|i| (i.form_id, i.condition))
            .collect();
        for (&fid, &cond) in &rpg.item_conditions {
            if cond != 100.0 && !item_conditions.iter().any(|(id, _)| *id == fid) {
                item_conditions.push((fid, cond));
            }
        }
        item_conditions.sort_unstable_by_key(|(id, _)| *id);

        let mut ref_ownership_overrides: Vec<(u32, Option<u32>)> = rpg
            .ref_ownership_overrides
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        ref_ownership_overrides.sort_unstable_by_key(|(k, _)| *k);

        let mut cell_ownership_overrides: Vec<(u32, Option<u32>)> = rpg
            .cell_ownership_overrides
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        cell_ownership_overrides.sort_unstable_by_key(|(k, _)| *k);

        let mut cell_public_overrides: Vec<(u32, bool)> = rpg
            .cell_public_overrides
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        cell_public_overrides.sort_unstable_by_key(|(k, _)| *k);

        let mut ref_scales: Vec<(u32, f32)> =
            rpg.ref_scales.iter().map(|(&k, &v)| (k, v)).collect();
        ref_scales.sort_unstable_by_key(|(k, _)| *k);

        let mut ref_angles: Vec<(u32, [f32; 3])> =
            rpg.ref_angles.iter().map(|(&k, &v)| (k, v)).collect();
        ref_angles.sort_unstable_by_key(|(k, _)| *k);

        let mut ash_piles: Vec<(u32, u8)> = rpg.ash_piles.iter().map(|(&k, &v)| (k, v)).collect();
        ash_piles.sort_unstable_by_key(|(k, _)| *k);

        let mut pickpocket_caught_refs: Vec<u32> =
            rpg.pickpocket_caught_refs.iter().copied().collect();
        pickpocket_caught_refs.sort_unstable();

        let mut actor_combat_styles: Vec<(u32, u32)> = rpg
            .actor_combat_styles
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        actor_combat_styles.sort_unstable_by_key(|(k, _)| *k);

        let mut actor_alphas: Vec<(u32, f32)> =
            rpg.actor_alphas.iter().map(|(&k, &v)| (k, v)).collect();
        actor_alphas.sort_unstable_by_key(|(k, _)| *k);

        let mut actor_full_names: Vec<(u32, String)> = rpg
            .actor_full_names
            .iter()
            .map(|(&k, v)| (k, v.clone()))
            .collect();
        actor_full_names.sort_unstable_by_key(|(k, _)| *k);

        let mut installed_weapon_mods: Vec<(u32, Vec<u32>)> = rpg
            .installed_weapon_mods
            .iter()
            .filter(|(_, mods)| !mods.is_empty())
            .map(|(&wid, mods)| (wid, mods.clone()))
            .collect();
        installed_weapon_mods.sort_unstable_by_key(|(wid, _)| *wid);

        let mut selected_ammo_by_weapon: Vec<(u32, u32)> = rpg
            .selected_ammo_by_weapon
            .iter()
            .map(|(&wid, &aid)| (wid, aid))
            .collect();
        selected_ammo_by_weapon.sort_unstable_by_key(|(wid, _)| *wid);

        let mut casino_standings: Vec<(u32, u32, i64, u8, bool)> = rpg
            .casino_standings
            .iter()
            .map(|(&cid, st)| (cid, st.chips, st.net_winnings, st.highest_comp_tier, st.banned))
            .collect();
        casino_standings.sort_unstable_by_key(|(cid, _, _, _, _)| *cid);

        let mut cell_last_visited_hours: Vec<(u32, f64)> = rpg
            .cell_last_visited_hours
            .iter()
            .map(|(&cid, &h)| (cid, h))
            .collect();
        cell_last_visited_hours.sort_unstable_by_key(|(cid, _)| *cid);

        let mut cell_cleared_hours: Vec<(u32, f64)> = rpg
            .cell_cleared_hours
            .iter()
            .map(|(&cid, &h)| (cid, h))
            .collect();
        cell_cleared_hours.sort_unstable_by_key(|(cid, _)| *cid);

        let mut looted_containers: Vec<(u32, u32, u32, f64)> = rpg
            .looted_containers
            .iter()
            .map(|(&rid, &(cid, bid, h))| (rid, cid, bid, h))
            .collect();
        looted_containers.sort_unstable_by_key(|(rid, _, _, _)| *rid);

        let mut dead_respawnable_actors: Vec<(u32, u32, u32, bool, f64)> = rpg
            .dead_respawnable_actors
            .iter()
            .map(|(&rid, &(cid, bid, is_c, h))| (rid, cid, bid, is_c, h))
            .collect();
        dead_respawnable_actors.sort_unstable_by_key(|(rid, _, _, _, _)| *rid);

        let mut broadcast_states: Vec<(u32, bool)> =
            rpg.broadcast_states.iter().map(|(&k, &v)| (k, v)).collect();
        broadcast_states.sort_unstable_by_key(|(k, _)| *k);

        let mut dismembered_actors: Vec<(u32, u8)> =
            rpg.dismembered_actors.iter().map(|(&k, &v)| (k, v)).collect();
        dismembered_actors.sort_unstable_by_key(|(k, _)| *k);
        let mut fr_by_from: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
        for (&(from, to), &r) in &rpg.faction_runtime.reaction_overrides {
            fr_by_from.entry(from).or_default().push((to, r as u32));
        }
        let mut faction_reaction_overrides: Vec<(u32, Vec<(u32, u32)>)> = fr_by_from
            .into_iter()
            .map(|(k, mut v)| {
                v.sort_unstable();
                (k, v)
            })
            .collect();
        faction_reaction_overrides.sort_unstable_by_key(|(k, _)| *k);
        let mut faction_memberships: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .faction_runtime
            .memberships
            .iter()
            .map(|(&r, v)| (r, v.iter().map(|&(f, rank)| (f, (rank as i32 + 128) as u32)).collect()))
            .collect();
        faction_memberships.sort_unstable_by_key(|(k, _)| *k);
        let mut fm_by_from: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
        for (&(from, to), &m) in &rpg.faction_runtime.modifier_overrides {
            fm_by_from.entry(from).or_default().push((to, m.wrapping_add(1_000_000) as u32));
        }
        let mut faction_modifier_overrides: Vec<(u32, Vec<(u32, u32)>)> = fm_by_from
            .into_iter()
            .map(|(k, mut v)| {
                v.sort_unstable();
                (k, v)
            })
            .collect();
        faction_modifier_overrides.sort_unstable_by_key(|(k, _)| *k);
        let mut faction_cleared_refs: Vec<u32> = rpg.faction_runtime.cleared.iter().copied().collect();
        faction_cleared_refs.sort_unstable();
        let mut spawned_refs: Vec<(u32, u32)> = rpg.spawned_refs.iter().map(|(&a, &b)| (a, b)).collect();
        spawned_refs.sort_unstable();
        let mut actor_equipped: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .actor_equipped
            .iter()
            .map(|(&r, v)| (r, v.iter().map(|&i| (i, 1)).collect()))
            .collect();
        actor_equipped.sort_unstable_by_key(|(k, _)| *k);

        let mut stopped_quests: Vec<u32> = rpg.stopped_quests.iter().copied().collect();
        stopped_quests.sort_unstable();

        let mut failed_quests: Vec<u32> = rpg.failed_quests.iter().copied().collect();
        failed_quests.sort_unstable();

        let mut dead_ref_bases: Vec<(u32, u32)> =
            rpg.dead_ref_bases.iter().map(|(&k, &v)| (k, v)).collect();
        dead_ref_bases.sort_unstable_by_key(|(k, _)| *k);

        let mut notes: Vec<u32> = rpg.notes.iter().copied().collect();
        notes.sort_unstable();

        let mut merchant_caps: Vec<(u32, u32)> =
            rpg.merchant_caps.iter().map(|(&k, &v)| (k, v)).collect();
        merchant_caps.sort_unstable_by_key(|(k, _)| *k);

        let mut merchant_stock: Vec<(u32, Vec<(u32, u32)>)> = rpg
            .merchant_stock
            .iter()
            .map(|(&mid, items)| {
                (
                    mid,
                    items.iter().map(|it| (it.form_id, it.count)).collect(),
                )
            })
            .collect();
        merchant_stock.sort_unstable_by_key(|(k, _)| *k);

        let mut radio_states: Vec<(u32, bool)> =
            rpg.radio_states.iter().map(|(&k, &v)| (k, v)).collect();
        radio_states.sort_unstable_by_key(|(k, _)| *k);

        let mut destruction_stages: Vec<(u32, f32, u8)> = rpg
            .destruction_stages
            .iter()
            .map(|(&k, &(dmg, st))| (k, dmg, st))
            .collect();
        destruction_stages.sort_unstable_by_key(|(k, _, _)| *k);

        let mut dynamic_form_lists: Vec<(u32, Vec<u32>)> = rpg
            .dynamic_form_lists
            .iter()
            .map(|(&k, v)| (k, v.clone()))
            .collect();
        dynamic_form_lists.sort_unstable_by_key(|(k, _)| *k);

        let mut quest_delays: Vec<(u32, f32)> =
            rpg.quest_delays.iter().map(|(&k, &v)| (k, v)).collect();
        quest_delays.sort_unstable_by_key(|(k, _)| *k);

        let mut pc_misc_stats: Vec<(u16, i32)> =
            rpg.pc_misc_stats.iter().map(|(&k, &v)| (k, v)).collect();
        pc_misc_stats.sort_unstable_by_key(|(k, _)| *k);

        let mut actor_dispositions: Vec<(u32, i32)> =
            rpg.actor_dispositions.iter().map(|(&k, &v)| (k, v)).collect();
        actor_dispositions.sort_unstable_by_key(|(k, _)| *k);

        let mut actor_killers: Vec<(u32, u32)> =
            rpg.actor_killers.iter().map(|(&k, &v)| (k, v)).collect();
        actor_killers.sort_unstable_by_key(|(k, _)| *k);

        let mut quest_object_overrides: Vec<(u32, bool)> = rpg
            .quest_object_overrides
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        quest_object_overrides.sort_unstable_by_key(|(k, _)| *k);

        let mut item_value_overrides: Vec<(u32, u32)> = rpg
            .item_value_overrides
            .iter()
            .map(|(&k, &v)| (k, v))
            .collect();
        item_value_overrides.sort_unstable_by_key(|(k, _)| *k);

        let mut disabled_navmeshes: Vec<u32> = rpg.disabled_navmeshes.iter().copied().collect();
        disabled_navmeshes.sort_unstable();

        let mut disabled_path_links: Vec<u32> = rpg.disabled_path_links.iter().copied().collect();
        disabled_path_links.sort_unstable();

        let quest_title = rpg
            .quests
            .first()
            .map(|q| q.title.clone())
            .unwrap_or_default();

        Self {
            version: SAVE_FORMAT_VERSION,
            slot_label: String::new(),
            location_name: cell_spec.to_string(),
            quest_title,
            play_time_secs: 0,
            saved_at_unix: now_unix_secs(),
            cell_spec: cell_spec.to_string(),
            world_edid: world_edid.to_string(),
            pos: foot_pos,
            yaw_deg,
            pitch_deg,
            walk_mode,
            hour,
            hp: rpg.hp,
            max_hp: rpg.max_hp,
            ap: rpg.ap,
            max_ap: rpg.max_ap,
            level: rpg.level,
            xp: rpg.xp,
            xp_next: rpg.xp_next,
            caps: rpg.caps,
            special: rpg.special,
            courier_name: rpg.courier_name.clone(),
            player_is_female: rpg.player_is_female,
            traits,
            tag_skills: rpg.tag_skills,
            skill_points_spent: rpg.skill_points_spent,
            perks,
            pending_skill_points: rpg.pending_skill_points,
            pending_perks: rpg.pending_perks,
            char_created: rpg.char_created,
            passed_skill_checks,
            inventory: rpg.inventory.iter().map(|i| (i.form_id, i.count)).collect(),
            equipped_weapon: rpg.equipped_weapon,
            weapon_holstered: rpg.weapon_holstered,
            equipped_armor: rpg.equipped_armor,
            ammo_in_clip,
            picked_up_refs,
            container_contents,
            dead_actors,
            actor_loot,
            talked_to_npcs,
            has_pipboy: rpg.has_pipboy,
            is_hardcore: rpg.is_hardcore,
            discovered_locations,
            tracked_quest_id: rpg.tracked_quest_id,
            quests: rpg
                .quests
                .iter()
                .map(|q| {
                    (
                        q.quest_id,
                        q.edid.clone(),
                        q.title.clone(),
                        q.stage,
                        q.completed,
                        q.objective.clone(),
                    )
                })
                .collect(),
            completed_stages,
            displayed_objectives,
            completed_objectives,
            globals,
            unlocked_refs,
            disabled_refs,
            enabled_refs,
            destroyed_refs,
            said_infos,
            known_topics,
            script_locals,
            script_ref_locals,
            unlocked_challenges,
            challenge_progress,
            challenge_completions,
            removed_recurring_challenges,
            hacked_terminals,
            campfire_crafted: rpg.campfire_crafted,
            reputations,
            fast_travel_enabled: rpg.fast_travel_enabled,
            fast_travel_persist_cell_change: rpg.fast_travel_persist_cell_change,
            shown_map_markers,
            pc_enemy_factions,
            player_teammates,
            pc_can_use_power_armor: rpg.pc_can_use_power_armor,
            world_actors,
            rads: rpg.rads,
            active_effects: rpg.active_effects.clone(),
            esm_perks,
            limb_conditions: rpg.limb_conditions,
            item_conditions,
            forced_weather_id: rpg.forced_weather_id,
            visible_map_markers,
            discovered_map_markers,
            companions: rpg.companions.active.clone(),
            ref_ownership_overrides,
            cell_ownership_overrides,
            cell_public_overrides,
            ref_scales,
            ref_angles,
            ash_piles,
            pickpocket_caught_refs,
            actor_combat_styles,
            actor_alphas,
            actor_full_names,
            map_all_visible: rpg.map_all_visible,
            map_all_reachable: rpg.map_all_reachable,
            stolen_items_count: rpg.stolen_items_count,
            installed_weapon_mods,
            selected_ammo_by_weapon,
            dehydration_h2o: rpg.dehydration_h2o,
            starvation_fod: rpg.starvation_fod,
            sleep_deprivation_slp: rpg.sleep_deprivation_slp,
            active_disguise_faction_id: rpg.active_disguise_faction_id,
            disguise_blown: rpg.disguise_blown,
            caravan_wins: rpg.caravan_wins,
            caravan_losses: rpg.caravan_losses,
            caravan_deck_ids: rpg.caravan_deck_ids.clone(),
            casino_standings,
            total_game_hours: rpg.total_game_hours,
            cell_last_visited_hours,
            cell_cleared_hours,
            looted_containers,
            dead_respawnable_actors,
            broadcast_states,
            loaded_plugins: Vec::new(),
            dismembered_actors,
            gore_disabled: rpg.gore_disabled,
            faction_reaction_overrides,
            faction_memberships,
            faction_cleared_refs,
            faction_modifier_overrides,
            spawned_refs,
            next_spawn_ref_id: rpg.next_spawn_ref_id,
            actor_equipped,
            rng_seed: rpg.rng_seed,
            rng_epoch: rpg.rng_epoch,
            stopped_quests,
            failed_quests,
            dead_ref_bases,
            notes,
            merchant_caps,
            merchant_stock,
            radio_states,
            destruction_stages,
            dynamic_form_lists,
            quest_delays,
            pc_misc_stats,
            actor_dispositions,
            actor_killers,
            quest_object_overrides,
            item_value_overrides,
            disabled_navmeshes,
            disabled_path_links,
        }
    }

    /// Attach the active plugin load order (`esm.loaded_plugins`) to the save.
    pub fn with_loaded_plugins(mut self, plugins: &[String]) -> Self {
        self.loaded_plugins = plugins.to_vec();
        self
    }

    /// Resolve the saved table as a unit. A missing plugin's old slot may now belong to
    /// another plugin, so applying even a partial permutation could merge distinct IDs.
    /// On any warning the save is unchanged and can be retried with the correct plugins.
    pub fn remap_form_ids_for_load_order(&mut self, current_plugins: &[String]) -> Vec<String> {
        if self.loaded_plugins.is_empty() {
            return Vec::new(); // Pre-v14, no plugin names to resolve.
        }
        if !valid_plugin_table(&self.loaded_plugins) || !valid_plugin_table(current_plugins) {
            return vec!["Invalid or ambiguous plugin table".into()];
        }
        if !current_plugins.first().is_some_and(|p| p.eq_ignore_ascii_case(&self.loaded_plugins[0])) {
            return vec![format!("Save requires base master '{}'", self.loaded_plugins[0])];
        }
        let mut warnings = Vec::new();
        let mut slots: [u8; 256] = std::array::from_fn(|i| i as u8);
        for (old, name) in self.loaded_plugins.iter().enumerate().skip(1) {
            if let Some(new) = current_plugins.iter().position(|p| p.eq_ignore_ascii_case(name)) {
                slots[old] = new as u8;
            } else {
                warnings.push(format!("Save references missing plugin '{name}' (previous slot 0x{old:02X})"));
            }
        }
        if !warnings.is_empty() {
            return warnings;
        }
        if slots.iter().enumerate().any(|(i, &slot)| slot as usize != i) {
            self.map_form_ids(|id| {
                let slot = slots[(id >> 24) as usize];
                ((slot as u32) << 24) | (id & 0x00ff_ffff)
            });
        }
        self.loaded_plugins = current_plugins.to_vec();
        warnings
    }

    /// Use the same load-order check for Continue, manual loads and quickloads.
    pub fn for_load_order(mut self, plugins: &[String]) -> Result<Self, String> {
        let warnings = self.remap_form_ids_for_load_order(plugins);
        if warnings.is_empty() {
            Ok(self)
        } else {
            Err(warnings.join(", "))
        }
    }

    fn map_form_ids(&mut self, rm: impl Fn(u32) -> u32) {
        let rm_opt = |opt: &mut Option<u32>| {
            if let Some(id) = opt {
                *id = rm(*id);
            }
        };
        let rm_vec = |v: &mut Vec<u32>| {
            for id in v.iter_mut() {
                *id = rm(*id);
            }
        };

        rm_vec(&mut self.passed_skill_checks);
        for (fid, _) in &mut self.inventory {
            *fid = rm(*fid);
        }
        rm_opt(&mut self.equipped_weapon);
        rm_opt(&mut self.equipped_armor);
        for (wid, _) in &mut self.ammo_in_clip {
            *wid = rm(*wid);
        }
        rm_vec(&mut self.picked_up_refs);
        for (cid, items) in &mut self.container_contents {
            *cid = rm(*cid);
            for (fid, _) in items.iter_mut() {
                *fid = rm(*fid);
            }
        }
        rm_vec(&mut self.dead_actors);
        for (aid, items) in &mut self.actor_loot {
            *aid = rm(*aid);
            for (fid, _) in items.iter_mut() {
                *fid = rm(*fid);
            }
        }
        rm_vec(&mut self.talked_to_npcs);
        rm_opt(&mut self.tracked_quest_id);
        for q in &mut self.quests {
            q.0 = rm(q.0);
        }
        for (qid, _) in &mut self.completed_stages {
            *qid = rm(*qid);
        }
        for (qid, _) in &mut self.displayed_objectives {
            *qid = rm(*qid);
        }
        for (qid, _) in &mut self.completed_objectives {
            *qid = rm(*qid);
        }
        for (gid, _) in &mut self.globals {
            *gid = rm(*gid);
        }
        rm_vec(&mut self.unlocked_refs);
        rm_vec(&mut self.disabled_refs);
        rm_vec(&mut self.enabled_refs);
        rm_vec(&mut self.destroyed_refs);
        rm_vec(&mut self.said_infos);
        rm_vec(&mut self.known_topics);
        for (owner, _, _) in &mut self.script_locals {
            *owner = rm(*owner);
        }
        for (owner, _, fid) in &mut self.script_ref_locals {
            *owner = rm(*owner);
            *fid = rm(*fid);
        }
        rm_vec(&mut self.unlocked_challenges);
        for (cid, _) in &mut self.challenge_progress {
            *cid = rm(*cid);
        }
        for (cid, _) in &mut self.challenge_completions {
            *cid = rm(*cid);
        }
        rm_vec(&mut self.removed_recurring_challenges);
        rm_vec(&mut self.hacked_terminals);
        for (rid, _, _) in &mut self.reputations {
            *rid = rm(*rid);
        }
        rm_vec(&mut self.shown_map_markers);
        rm_vec(&mut self.pc_enemy_factions);
        rm_vec(&mut self.player_teammates);
        for pl in &mut self.world_actors {
            pl.actor_ref_id = rm(pl.actor_ref_id);
            pl.base_id = rm(pl.base_id);
            pl.cell_id = rm(pl.cell_id);
            rm_opt(&mut pl.active_pack_id);
        }
        for ae in &mut self.active_effects {
            ae.source_form_id = rm(ae.source_form_id);
            ae.mgef_id = rm(ae.mgef_id);
        }
        for (pid, _) in &mut self.esm_perks {
            *pid = rm(*pid);
        }
        for (fid, _) in &mut self.item_conditions {
            *fid = rm(*fid);
        }
        rm_opt(&mut self.forced_weather_id);
        rm_vec(&mut self.visible_map_markers);
        rm_vec(&mut self.discovered_map_markers);
        for c in &mut self.companions {
            c.ref_id = rm(c.ref_id);
            c.base_id = rm(c.base_id);
            c.home_cell_id = rm(c.home_cell_id);
            rm_opt(&mut c.equipped_weapon);
            rm_opt(&mut c.equipped_armor);
            for it in &mut c.inventory {
                it.form_id = rm(it.form_id);
            }
        }
        for (k, v) in &mut self.ref_ownership_overrides {
            *k = rm(*k);
            rm_opt(v);
        }
        for (k, v) in &mut self.cell_ownership_overrides {
            *k = rm(*k);
            rm_opt(v);
        }
        for (k, _) in &mut self.cell_public_overrides {
            *k = rm(*k);
        }
        for (k, _) in &mut self.ref_scales {
            *k = rm(*k);
        }
        for (k, _) in &mut self.ref_angles {
            *k = rm(*k);
        }
        for (k, _) in &mut self.ash_piles {
            *k = rm(*k);
        }
        rm_vec(&mut self.pickpocket_caught_refs);
        for (k, v) in &mut self.actor_combat_styles {
            *k = rm(*k);
            *v = rm(*v);
        }
        for (k, _) in &mut self.actor_alphas {
            *k = rm(*k);
        }
        for (k, _) in &mut self.actor_full_names {
            *k = rm(*k);
        }
        for (wid, mods) in &mut self.installed_weapon_mods {
            *wid = rm(*wid);
            rm_vec(mods);
        }
        for (wid, aid) in &mut self.selected_ammo_by_weapon {
            *wid = rm(*wid);
            *aid = rm(*aid);
        }
        rm_opt(&mut self.active_disguise_faction_id);
        rm_vec(&mut self.caravan_deck_ids);
        for (cid, _, _, _, _) in &mut self.casino_standings {
            *cid = rm(*cid);
        }
        for (cid, _) in &mut self.cell_last_visited_hours {
            *cid = rm(*cid);
        }
        for (cid, _) in &mut self.cell_cleared_hours {
            *cid = rm(*cid);
        }
        for (rid, cid, bid, _) in &mut self.looted_containers {
            *rid = rm(*rid);
            *cid = rm(*cid);
            *bid = rm(*bid);
        }
        for (rid, cid, bid, _, _) in &mut self.dead_respawnable_actors {
            *rid = rm(*rid);
            *cid = rm(*cid);
            *bid = rm(*bid);
        }
        for (sid, _) in &mut self.broadcast_states {
            *sid = rm(*sid);
        }
        for (aid, _) in &mut self.dismembered_actors {
            *aid = rm(*aid);
        }
        for (from, tos) in &mut self.faction_reaction_overrides {
            *from = rm(*from);
            for (to, _) in tos.iter_mut() {
                *to = rm(*to);
            }
        }
        for (r, facs) in &mut self.faction_memberships {
            *r = rm(*r);
            for (f, _) in facs.iter_mut() {
                *f = rm(*f);
            }
        }
        rm_vec(&mut self.faction_cleared_refs);
        for (from, tos) in &mut self.faction_modifier_overrides {
            *from = rm(*from);
            for (to, _) in tos.iter_mut() {
                *to = rm(*to);
            }
        }
        for (r, b) in &mut self.spawned_refs {
            *r = rm(*r);
            *b = rm(*b);
        }
        for (r, items) in &mut self.actor_equipped {
            *r = rm(*r);
            for (i, _) in items.iter_mut() {
                *i = rm(*i);
            }
        }
        rm_vec(&mut self.stopped_quests);
        rm_vec(&mut self.failed_quests);
        for (k, v) in &mut self.dead_ref_bases {
            *k = rm(*k);
            *v = rm(*v);
        }
        rm_vec(&mut self.notes);
        for (k, _) in &mut self.merchant_caps {
            *k = rm(*k);
        }
        for (mid, items) in &mut self.merchant_stock {
            *mid = rm(*mid);
            for (fid, _) in items.iter_mut() {
                *fid = rm(*fid);
            }
        }
        for (k, _) in &mut self.radio_states {
            *k = rm(*k);
        }
        for (k, _, _) in &mut self.destruction_stages {
            *k = rm(*k);
        }
        for (flst, entries) in &mut self.dynamic_form_lists {
            *flst = rm(*flst);
            rm_vec(entries);
        }
        for (qid, _) in &mut self.quest_delays {
            *qid = rm(*qid);
        }
        for (aid, _) in &mut self.actor_dispositions {
            *aid = rm(*aid);
        }
        for (vic, kil) in &mut self.actor_killers {
            *vic = rm(*vic);
            *kil = rm(*kil);
        }
        for (fid, _) in &mut self.quest_object_overrides {
            *fid = rm(*fid);
        }
        for (fid, _) in &mut self.item_value_overrides {
            *fid = rm(*fid);
        }
        rm_vec(&mut self.disabled_navmeshes);
        rm_vec(&mut self.disabled_path_links);
    }

    pub fn with_metadata(
        mut self,
        slot_label: impl Into<String>,
        location_name: impl Into<String>,
        quest_title: impl Into<String>,
        play_time_secs: u64,
        saved_at_unix: u64,
    ) -> Self {
        self.slot_label = slot_label.into();
        self.location_name = location_name.into();
        self.quest_title = quest_title.into();
        self.play_time_secs = play_time_secs;
        self.saved_at_unix = saved_at_unix;
        self
    }

    pub fn into_rpg_state(&self, esm: &EsmIndex) -> RpgState {
        let mut ammo_in_clip = HashMap::new();
        for &(k, v) in &self.ammo_in_clip {
            ammo_in_clip.insert(k, v);
        }
        let mut container_contents = HashMap::new();
        for (cid, list) in &self.container_contents {
            container_contents.insert(
                *cid,
                list.iter()
                    .map(|&(form_id, count)| InventoryItem::new(form_id, count))
                    .collect(),
            );
        }
        let mut actor_loot = HashMap::new();
        for (aid, list) in &self.actor_loot {
            actor_loot.insert(
                *aid,
                list.iter()
                    .map(|&(form_id, count)| InventoryItem::new(form_id, count))
                    .collect(),
            );
        }

        let mut globals: HashMap<u32, f32> = esm.globals.iter().map(|(&k, g)| (k, g.value)).collect();
        for &(gid, val) in &self.globals {
            globals.insert(gid, val);
        }
        let mut script_locals = HashMap::new();
        for &(owner, idx, val) in &self.script_locals {
            script_locals.insert((owner, idx), val);
        }
        let mut reputations = HashMap::new();
        for &(rep_id, fame, infamy) in &self.reputations {
            reputations.insert(rep_id, (fame, infamy));
        }

        let mut tag_skill_slots = [None; 3];
        let mut slot_i = 0usize;
        for sk in Skill::ALL {
            if self.tag_skills[sk.index()] && slot_i < 3 {
                tag_skill_slots[slot_i] = Some(sk);
                slot_i += 1;
            }
        }

        let cond_map: HashMap<u32, f32> = self.item_conditions.iter().copied().collect();
        let esm_perks_map: HashMap<u32, u8> = self
            .esm_perks
            .iter()
            .filter(|&&(_, r)| r > 0)
            .copied()
            .collect();

        let mut state = RpgState {
            hp: self.hp.clamp(1.0, self.max_hp.max(1.0)),
            max_hp: self.max_hp.max(10.0),
            ap: self.ap.clamp(0.0, self.max_ap.max(1.0)),
            max_ap: self.max_ap.max(10.0),
            level: self.level.max(1),
            xp: self.xp,
            xp_next: self.xp_next.max(100),
            caps: self.caps,
            special: self.special,
            courier_name: if self.courier_name.trim().is_empty() {
                "Courier Six".to_string()
            } else {
                self.courier_name.clone()
            },
            player_is_female: self.player_is_female,
            player_furniture_ref_id: None,
            traits: self.traits.iter().filter_map(|&id| Trait::from_id(id)).collect(),
            tag_skills: self.tag_skills,
            tag_skill_slots,
            skill_points_spent: self.skill_points_spent,
            perks: self.perks.iter().filter_map(|&id| Perk::from_id(id)).collect(),
            pending_skill_points: self.pending_skill_points,
            pending_perks: self.pending_perks,
            char_created: self.char_created,
            passed_skill_checks: self
                .passed_skill_checks
                .iter()
                .copied()
                .collect::<HashSet<_>>(),
            inventory: self
                .inventory
                .iter()
                .map(|&(form_id, count)| InventoryItem {
                    form_id,
                    count,
                    condition: cond_map.get(&form_id).copied().unwrap_or(100.0).clamp(0.0, 100.0),
                })
                .collect(),
            equipped_weapon: self.equipped_weapon,
            weapon_holstered: self.weapon_holstered,
            equipped_armor: self.equipped_armor,
            ammo_in_clip,
            picked_up_refs: self.picked_up_refs.iter().copied().collect::<HashSet<_>>(),
            container_contents,
            dead_actors: self.dead_actors.iter().copied().collect::<HashSet<_>>(),
            actor_loot,
            quests: self
                .quests
                .iter()
                .map(|(qid, edid, title, stage, completed, objective)| QuestProgress {
                    quest_id: *qid,
                    edid: edid.clone(),
                    title: title.clone(),
                    stage: *stage,
                    completed: *completed,
                    objective: objective.clone(),
                })
                .collect(),
            has_pipboy: self.has_pipboy,
            discovered_locations: self.discovered_locations.iter().cloned().collect(),
            god_mode: false,
            tracked_quest_id: self.tracked_quest_id,
            is_hardcore: self.is_hardcore,
            time_scale: 1.0,
            talked_to_npcs: self.talked_to_npcs.iter().copied().collect::<HashSet<_>>(),
            globals,
            unlocked_refs: self.unlocked_refs.iter().copied().collect::<HashSet<_>>(),
            disabled_refs: self.disabled_refs.iter().copied().collect::<HashSet<_>>(),
            stopped_quests: self.stopped_quests.iter().copied().collect(),
            failed_quests: self.failed_quests.iter().copied().collect(),
            dead_ref_bases: self.dead_ref_bases.iter().copied().collect(),
            enabled_refs: self.enabled_refs.iter().copied().collect::<HashSet<_>>(),
            destroyed_refs: self.destroyed_refs.iter().copied().collect::<HashSet<_>>(),
            said_infos: self.said_infos.iter().copied().collect::<HashSet<_>>(),
            known_topics: self.known_topics.iter().copied().collect::<HashSet<_>>(),
            script_locals,
            script_ref_locals: self
                .script_ref_locals
                .iter()
                .map(|&(o, idx, fid)| ((o, idx), fid))
                .collect(),
            completed_stages: self.completed_stages.iter().copied().collect(),
            displayed_objectives: self.displayed_objectives.iter().copied().collect(),
            completed_objectives: self.completed_objectives.iter().copied().collect(),
            notes: self.notes.iter().copied().collect(),
            reputations,
            merchant_caps: self.merchant_caps.iter().copied().collect(),
            merchant_stock: self
                .merchant_stock
                .iter()
                .map(|(mid, items)| {
                    (
                        *mid,
                        items
                            .iter()
                            .map(|&(fid, cnt)| InventoryItem::new(fid, cnt))
                            .collect(),
                    )
                })
                .collect(),
            hacked_terminals: self.hacked_terminals.iter().copied().collect::<HashSet<_>>(),
            campfire_crafted: self.campfire_crafted,
            pending_reputation_banners: Vec::new(),
            local_theft_count: 0,
            radio_states: self.radio_states.iter().copied().collect(),
            fast_travel_enabled: self.fast_travel_enabled,
            fast_travel_persist_cell_change: self.fast_travel_persist_cell_change,
            shown_map_markers: self.shown_map_markers.iter().copied().collect(),
            visible_map_markers: self
                .visible_map_markers
                .iter()
                .chain(self.shown_map_markers.iter())
                .chain(self.discovered_map_markers.iter())
                .copied()
                .collect(),
            discovered_map_markers: self.discovered_map_markers.iter().copied().collect(),
            companions: CompanionManager {
                active: self.companions.clone(),
                ..CompanionManager::default()
            },
            pc_enemy_factions: self.pc_enemy_factions.iter().copied().collect(),
            broadcast_states: self.broadcast_states.iter().copied().collect(),
            destruction_stages: self
                .destruction_stages
                .iter()
                .map(|&(k, d, s)| (k, (d, s)))
                .collect(),
            active_script_effects: Vec::new(),
            unlocked_challenges: self.unlocked_challenges.iter().copied().collect(),
            challenge_progress: self.challenge_progress.iter().copied().collect(),
            challenge_completions: self.challenge_completions.iter().copied().collect(),
            removed_recurring_challenges: self
                .removed_recurring_challenges
                .iter()
                .copied()
                .collect(),
            dynamic_form_lists: self
                .dynamic_form_lists
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            quest_delays: self.quest_delays.iter().copied().collect(),
            pc_can_use_power_armor: self.pc_can_use_power_armor,
            pc_misc_stats: self.pc_misc_stats.iter().copied().collect(),
            player_teammates: self.player_teammates.iter().copied().collect(),
            world_actors: {
                let mut reg = WorldActorRegistry::new();
                for pl in &self.world_actors {
                    reg.record(pl.clone());
                }
                reg
            },
            gmst: if esm.gmsts.is_empty() {
                GmstRules::legacy_default()
            } else {
                GmstRules::from_esm(esm)
            },
            rads: self.rads.clamp(0.0, 1000.0),
            breath_secs: 25.0 + (self.special[2].clamp(1, 10) as f32) * 3.0,
            active_effects: self.active_effects.clone(),
            esm_perks: esm_perks_map,
            limb_conditions: self.limb_conditions,
            forced_weather_id: self.forced_weather_id,
            cached_stat_mods: ActorStatModifiers::default(),
            cached_perk_mods: PerkModifiers::default(),
            head_cripple_blur_timer: 0.0,
            item_conditions: cond_map,
            ref_scales: self.ref_scales.iter().copied().collect(),
            ref_angles: self.ref_angles.iter().copied().collect(),
            ref_ownership_overrides: self.ref_ownership_overrides.iter().copied().collect(),
            cell_ownership_overrides: self.cell_ownership_overrides.iter().copied().collect(),
            cell_public_overrides: self.cell_public_overrides.iter().copied().collect(),
            ash_piles: self.ash_piles.iter().copied().collect(),
            actor_combat_styles: self.actor_combat_styles.iter().copied().collect(),
            actor_alphas: self.actor_alphas.iter().copied().collect(),
            actor_full_names: self.actor_full_names.iter().cloned().collect(),
            actor_dispositions: self.actor_dispositions.iter().copied().collect(),
            actor_force_sneak: HashMap::new(),
            actor_killers: self.actor_killers.iter().copied().collect(),
            actor_knocked_states: HashMap::new(),
            actor_anim_groups: HashMap::new(),
            actor_playing_idles: HashMap::new(),
            map_all_visible: self.map_all_visible,
            map_all_reachable: self.map_all_reachable,
            quest_object_overrides: self.quest_object_overrides.iter().copied().collect(),
            item_value_overrides: self.item_value_overrides.iter().copied().collect(),
            pack_duration_overrides: HashMap::new(),
            disabled_navmeshes: self.disabled_navmeshes.iter().copied().collect(),
            enabled_navmesh_keys: HashMap::new(),
            disabled_path_links: self.disabled_path_links.iter().copied().collect(),
            active_noise_events: Vec::new(),
            pickpocket_caught_refs: self.pickpocket_caught_refs.iter().copied().collect(),
            stolen_items_count: self.stolen_items_count,
            installed_weapon_mods: self
                .installed_weapon_mods
                .iter()
                .map(|(wid, mods)| (*wid, mods.clone()))
                .collect(),
            selected_ammo_by_weapon: self.selected_ammo_by_weapon.iter().copied().collect(),
            ammo_recycle_counter: 0,
            active_disguise_faction_id: self.active_disguise_faction_id,
            active_disguise_name_en: String::new(),
            active_disguise_name_zh: String::new(),
            disguise_blown: self.disguise_blown,
            pending_disguise_event: None,
            disguise_pacified_refs: HashSet::new(),
            disguise_provoked_refs: HashSet::new(),
            dehydration_h2o: self.dehydration_h2o.clamp(0.0, 1000.0),
            starvation_fod: self.starvation_fod.clamp(0.0, 1000.0),
            sleep_deprivation_slp: self.sleep_deprivation_slp.clamp(0.0, 1000.0),
            caravan_wins: self.caravan_wins,
            caravan_losses: self.caravan_losses,
            caravan_deck_ids: self.caravan_deck_ids.clone(),
            casino_standings: self
                .casino_standings
                .iter()
                .map(|&(cid, chips, net_winnings, highest_comp_tier, banned)| {
                    (
                        cid,
                        CasinoStanding {
                            chips,
                            net_winnings,
                            highest_comp_tier,
                            banned,
                        },
                    )
                })
                .collect(),
            active_image_space: None,
            pending_vats_target: None,
            total_game_hours: self.total_game_hours,
            cell_last_visited_hours: self.cell_last_visited_hours.iter().copied().collect(),
            cell_cleared_hours: self.cell_cleared_hours.iter().copied().collect(),
            looted_containers: self
                .looted_containers
                .iter()
                .map(|&(rid, cid, bid, h)| (rid, (cid, bid, h)))
                .collect(),
            dead_respawnable_actors: self
                .dead_respawnable_actors
                .iter()
                .map(|&(rid, cid, bid, is_c, h)| (rid, (cid, bid, is_c, h)))
                .collect(),
            dismembered_actors: self.dismembered_actors.iter().copied().collect(),
            gore_disabled: self.gore_disabled,
            faction_runtime: openbryo_formats::factions::FactionRuntime {
                reaction_overrides: self
                    .faction_reaction_overrides
                    .iter()
                    .flat_map(|(from, tos)| tos.iter().map(move |&(to, r)| ((*from, to), r.min(3) as u8)))
                    .collect(),
                memberships: self
                    .faction_memberships
                    .iter()
                    .map(|(r, v)| (*r, v.iter().map(|&(f, rank)| (f, (rank.min(255) as i32 - 128) as i8)).collect()))
                    .collect(),
                cleared: self.faction_cleared_refs.iter().copied().collect(),
                modifier_overrides: self
                    .faction_modifier_overrides
                    .iter()
                    .flat_map(|(from, tos)| tos.iter().map(move |&(to, m)| ((*from, to), (m as i32).wrapping_sub(1_000_000))))
                    .collect(),
            },
            world_snapshot: Default::default(),
            pending_deaths: Vec::new(),
            rng_seed: self.rng_seed,
            rng_epoch: self.rng_epoch,
            player_sneaking: false,
            game_hour: self.hour,
            next_spawn_ref_id: self.next_spawn_ref_id.max(RpgState::default().next_spawn_ref_id),
            spawned_refs: self.spawned_refs.iter().copied().collect(),
            actor_equipped: self
                .actor_equipped
                .iter()
                .map(|(r, v)| (*r, v.iter().map(|&(i, _)| i).collect()))
                .collect(),
        };
        if let Some(aid) = state.equipped_armor {
            if let Some(info) = crate::stage2::resolve_armor_disguise(esm, aid) {
                state.active_disguise_faction_id = Some(info.faction_id);
                state.active_disguise_name_en = info.faction_name_en;
                state.active_disguise_name_zh = info.faction_name_zh;
            }
        }
        let saved_hp = state.hp;
        let saved_ap = state.ap;
        state.refresh_modifiers(esm);
        state.hp = saved_hp.clamp(1.0, state.max_hp.max(1.0));
        state.ap = saved_ap.clamp(0.0, state.max_ap.max(1.0));
        state
    }

    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\n");
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "  \"version\": {},\n  \"slot_label\": {},\n  \"location_name\": {},\n  \"quest_title\": {},\n  \"play_time_secs\": {},\n  \"saved_at_unix\": {},\n  \"cell_spec\": {},\n  \"world_edid\": {},\n  \"pos\": [{:?}, {:?}, {:?}],\n  \"yaw_deg\": {:?},\n  \"pitch_deg\": {:?},\n  \"walk_mode\": {},\n  \"hour\": {:?},\n",
                self.version,
                json_str(&self.slot_label),
                json_str(&self.location_name),
                json_str(&self.quest_title),
                self.play_time_secs,
                self.saved_at_unix,
                json_str(&self.cell_spec),
                json_str(&self.world_edid),
                self.pos[0],
                self.pos[1],
                self.pos[2],
                self.yaw_deg,
                self.pitch_deg,
                self.walk_mode,
                self.hour,
            ),
        );
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "  \"hp\": {:?},\n  \"max_hp\": {:?},\n  \"ap\": {:?},\n  \"max_ap\": {:?},\n  \"level\": {},\n  \"xp\": {},\n  \"xp_next\": {},\n  \"caps\": {},\n",
                self.hp,
                self.max_hp,
                self.ap,
                self.max_ap,
                self.level,
                self.xp,
                self.xp_next,
                self.caps,
            ),
        );
        out.push_str("  \"special\": [");
        for (i, &v) in self.special.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "],\n  \"courier_name\": {},\n  \"player_is_female\": {},\n  \"traits\": [",
                json_str(&self.courier_name),
                self.player_is_female,
            ),
        );
        for (i, &v) in self.traits.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        out.push_str("],\n  \"tag_skills\": [");
        for (i, &b) in self.tag_skills.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(if b { "true" } else { "false" });
        }
        out.push_str("],\n  \"skill_points_spent\": [");
        for (i, &v) in self.skill_points_spent.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        out.push_str("],\n  \"perks\": [");
        for (i, &v) in self.perks.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&v.to_string());
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "],\n  \"pending_skill_points\": {},\n  \"pending_perks\": {},\n  \"char_created\": {},\n",
                self.pending_skill_points, self.pending_perks, self.char_created,
            ),
        );
        write_u32_list(&mut out, "passed_skill_checks", &self.passed_skill_checks);
        out.push_str(",\n");

        out.push_str("  \"equipped_weapon\": ");
        match self.equipped_weapon {
            Some(id) => out.push_str(&id.to_string()),
            None => out.push_str("null"),
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                ",\n  \"weapon_holstered\": {},\n  \"has_pipboy\": {},\n  \"is_hardcore\": {}",
                self.weapon_holstered,
                self.has_pipboy,
                self.is_hardcore,
            ),
        );
        out.push_str(",\n  \"discovered_locations\": [");
        for (i, loc) in self.discovered_locations.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&json_str(loc));
        }
        out.push(']');
        out.push_str(",\n  \"tracked_quest_id\": ");
        match self.tracked_quest_id {
            Some(id) => out.push_str(&id.to_string()),
            None => out.push_str("null"),
        }
        out.push_str(",\n  \"equipped_armor\": ");
        match self.equipped_armor {
            Some(id) => out.push_str(&id.to_string()),
            None => out.push_str("null"),
        }
        out.push_str(",\n");

        write_pair_list(&mut out, "inventory", &self.inventory);
        out.push_str(",\n");
        write_pair_list(&mut out, "ammo_in_clip", &self.ammo_in_clip);
        out.push_str(",\n");
        write_u32_list(&mut out, "picked_up_refs", &self.picked_up_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "dead_actors", &self.dead_actors);
        out.push_str(",\n");
        write_u32_list(&mut out, "talked_to_npcs", &self.talked_to_npcs);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "container_contents", &self.container_contents);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "actor_loot", &self.actor_loot);
        out.push_str(",\n");

        out.push_str("  \"quests\": [");
        for (i, (qid, edid, title, stage, completed, objective)) in self.quests.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "\n    [{}, {}, {}, {}, {}, {}]",
                    qid,
                    json_str(edid),
                    json_str(title),
                    stage,
                    completed,
                    json_str(objective),
                ),
            );
        }
        if !self.quests.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("],\n");

        write_u32_list(&mut out, "unlocked_refs", &self.unlocked_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "disabled_refs", &self.disabled_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "enabled_refs", &self.enabled_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "destroyed_refs", &self.destroyed_refs);
        out.push_str(",\n");
        write_u32_list(&mut out, "said_infos", &self.said_infos);
        out.push_str(",\n");
        write_u32_list(&mut out, "known_topics", &self.known_topics);
        out.push_str(",\n  \"completed_stages\": [");
        for (i, &(q, s)) in self.completed_stages.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{q}, {s}]"));
        }
        out.push_str("],\n  \"displayed_objectives\": [");
        for (i, &(q, o)) in self.displayed_objectives.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{q}, {o}]"));
        }
        out.push_str("],\n  \"completed_objectives\": [");
        for (i, &(q, o)) in self.completed_objectives.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{q}, {o}]"));
        }
        out.push_str("],\n  \"globals\": [");
        for (i, &(k, v)) in self.globals.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v:?}]"));
        }
        out.push_str("],\n  \"script_locals\": [");
        for (i, &(o, idx, v)) in self.script_locals.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{o}, {idx}, {v:?}]"));
        }
        out.push_str("],\n  \"script_ref_locals\": [");
        for (i, &(o, idx, fid)) in self.script_ref_locals.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{o}, {idx}, {fid}]"));
        }
        out.push_str("],\n");
        write_u32_list(&mut out, "unlocked_challenges", &self.unlocked_challenges);
        out.push_str(",\n  \"challenge_progress\": [");
        for (i, &(cid, p)) in self.challenge_progress.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{cid}, {p}]"));
        }
        out.push_str("],\n  \"challenge_completions\": [");
        for (i, &(cid, c)) in self.challenge_completions.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{cid}, {c}]"));
        }
        out.push_str("],\n");
        write_u32_list(
            &mut out,
            "removed_recurring_challenges",
            &self.removed_recurring_challenges,
        );
        out.push_str(",\n  \"reputations\": [");
        for (i, &(rid, fame, infamy)) in self.reputations.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!("[{rid}, {fame:?}, {infamy:?}]"),
            );
        }
        out.push_str("],\n");
        write_u32_list(&mut out, "hacked_terminals", &self.hacked_terminals);
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                ",\n  \"campfire_crafted\": {},\n  \"fast_travel_enabled\": {},{}\n  \"pc_can_use_power_armor\": {},\n",
                self.campfire_crafted,
                self.fast_travel_enabled,
                if self.fast_travel_persist_cell_change {
                    "\n  \"fast_travel_persist_cell_change\": true,"
                } else {
                    ""
                },
                self.pc_can_use_power_armor,
            ),
        );
        write_u32_list(&mut out, "shown_map_markers", &self.shown_map_markers);
        out.push_str(",\n");
        write_u32_list(&mut out, "pc_enemy_factions", &self.pc_enemy_factions);
        out.push_str(",\n");
        write_u32_list(&mut out, "player_teammates", &self.player_teammates);
        out.push_str(",\n  \"world_actors\": [");
        for (i, pl) in self.world_actors.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let pack_json = match pl.active_pack_id {
                Some(pid) => pid.to_string(),
                None => "null".to_string(),
            };
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "\n    [{}, {}, {}, {}, {}, {}, {}, [{:?}, {:?}, {:?}], {:?}, {}, {}, {}, {:?}]",
                    pl.actor_ref_id,
                    pl.base_id,
                    pl.is_creature,
                    json_str(&pl.edid),
                    pl.cell_id,
                    json_str(&pl.cell_name),
                    json_str(&pl.world_edid),
                    pl.pos[0],
                    pl.pos[1],
                    pl.pos[2],
                    pl.yaw_rad,
                    pack_json,
                    pl.is_following_player,
                    pl.is_dead,
                    pl.hp,
                ),
            );
        }
        if !self.world_actors.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("],\n");
        let fw_json = match self.forced_weather_id {
            Some(wid) => wid.to_string(),
            None => "null".to_string(),
        };
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "  \"rads\": {:?},\n  \"forced_weather_id\": {},\n  \"limb_conditions\": [{:?}, {:?}, {:?}, {:?}, {:?}, {:?}],\n",
                self.rads,
                fw_json,
                self.limb_conditions[0],
                self.limb_conditions[1],
                self.limb_conditions[2],
                self.limb_conditions[3],
                self.limb_conditions[4],
                self.limb_conditions[5],
            ),
        );
        out.push_str("  \"esm_perks\": [");
        for (i, &(pid, rank)) in self.esm_perks.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{pid}, {rank}]"));
        }
        out.push_str("],\n  \"item_conditions\": [");
        for (i, &(fid, cond)) in self.item_conditions.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{fid}, {cond:?}]"));
        }
        out.push_str("],\n  \"active_effects\": [");
        for (i, ae) in self.active_effects.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "\n    [{}, {}, {}, {}, {}, {:?}, {:?}, {:?}, {}, {}]",
                    ae.source_form_id,
                    json_str(&ae.source_name),
                    ae.mgef_id,
                    json_str(&ae.effect_name),
                    ae.actor_value,
                    ae.magnitude,
                    ae.remaining_secs,
                    ae.duration_secs,
                    ae.is_restore_over_time,
                    ae.is_detrimental,
                ),
            );
        }
        if !self.active_effects.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("],\n");
        write_u32_list(&mut out, "visible_map_markers", &self.visible_map_markers);
        out.push_str(",\n");
        write_u32_list(&mut out, "discovered_map_markers", &self.discovered_map_markers);
        out.push_str(",\n  \"companions\": [");
        for (i, c) in self.companions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let eq_w = match c.equipped_weapon {
                Some(id) => id.to_string(),
                None => "null".to_string(),
            };
            let eq_a = match c.equipped_armor {
                Some(id) => id.to_string(),
                None => "null".to_string(),
            };
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!(
                    "\n    [{}, {}, {}, {}, {}, {}, {}, {}, [{:?}, {:?}, {:?}], {}, {}, {}, {}, {}, {}, {:?}, {:?}, [{:?}, {:?}, {:?}, {:?}, {:?}, {:?}], {:?}, [",
                    c.ref_id,
                    c.base_id,
                    json_str(&c.edid),
                    json_str(&c.name),
                    c.is_non_humanoid,
                    c.home_cell_id,
                    json_str(&c.home_cell_name),
                    json_str(&c.home_world_edid),
                    c.home_pos[0],
                    c.home_pos[1],
                    c.home_pos[2],
                    c.stance_wait,
                    c.prefer_melee,
                    c.aggressive,
                    c.follow_close,
                    eq_w,
                    eq_a,
                    c.hp,
                    c.max_hp,
                    c.limb_conditions[0],
                    c.limb_conditions[1],
                    c.limb_conditions[2],
                    c.limb_conditions[3],
                    c.limb_conditions[4],
                    c.limb_conditions[5],
                    c.unconscious_timer,
                ),
            );
            for (j, it) in c.inventory.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                let _ = std::fmt::Write::write_fmt(
                    &mut out,
                    format_args!("[{}, {}, {:?}]", it.form_id, it.count, it.condition),
                );
            }
            out.push_str("]]");
        }
        if !self.companions.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("],\n  \"ref_ownership_overrides\": [");
        for (i, &(k, v)) in self.ref_ownership_overrides.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            match v {
                Some(oid) => {
                    let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {oid}]"));
                }
                None => {
                    let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, null]"));
                }
            }
        }
        out.push_str("],\n  \"cell_ownership_overrides\": [");
        for (i, &(k, v)) in self.cell_ownership_overrides.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            match v {
                Some(oid) => {
                    let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {oid}]"));
                }
                None => {
                    let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, null]"));
                }
            }
        }
        out.push_str("],\n  \"cell_public_overrides\": [");
        for (i, &(k, v)) in self.cell_public_overrides.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v}]"));
        }
        out.push_str("],\n  \"ref_scales\": [");
        for (i, &(k, v)) in self.ref_scales.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v:?}]"));
        }
        out.push_str("],\n  \"ref_angles\": [");
        for (i, &(k, a)) in self.ref_angles.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!("[{k}, {:?}, {:?}, {:?}]", a[0], a[1], a[2]),
            );
        }
        out.push_str("],\n  \"ash_piles\": [");
        for (i, &(k, v)) in self.ash_piles.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v}]"));
        }
        out.push_str("],\n");
        write_u32_list(&mut out, "pickpocket_caught_refs", &self.pickpocket_caught_refs);
        out.push_str(",\n");
        write_pair_list(&mut out, "actor_combat_styles", &self.actor_combat_styles);
        out.push_str(",\n  \"actor_alphas\": [");
        for (i, &(k, v)) in self.actor_alphas.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v:?}]"));
        }
        out.push_str("],\n  \"actor_full_names\": [");
        for (i, (k, name)) in self.actor_full_names.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {}]", json_str(name)));
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "],\n  \"map_all_visible\": {},\n  \"map_all_reachable\": {},\n  \"stolen_items_count\": {},\n  \"installed_weapon_mods\": [",
                self.map_all_visible, self.map_all_reachable, self.stolen_items_count
            ),
        );
        for (i, (wid, mods)) in self.installed_weapon_mods.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{wid}, ["));
            for (j, &mid) in mods.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{mid}"));
            }
            out.push_str("]]");
        }
        out.push_str("],\n");
        write_pair_list(&mut out, "selected_ammo_by_weapon", &self.selected_ammo_by_weapon);
        let disg_str = match self.active_disguise_faction_id {
            Some(fid) => fid.to_string(),
            None => "null".to_string(),
        };
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                ",\n  \"dehydration_h2o\": {:?},\n  \"starvation_fod\": {:?},\n  \"sleep_deprivation_slp\": {:?},\n  \"active_disguise_faction_id\": {disg_str},\n  \"disguise_blown\": {},\n  \"caravan_wins\": {},\n  \"caravan_losses\": {},\n",
                self.dehydration_h2o,
                self.starvation_fod,
                self.sleep_deprivation_slp,
                self.disguise_blown,
                self.caravan_wins,
                self.caravan_losses
            ),
        );
        write_u32_list(&mut out, "caravan_deck_ids", &self.caravan_deck_ids);
        out.push_str(",\n  \"casino_standings\": [");
        for (i, &(cid, chips, net, tier, banned)) in self.casino_standings.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!("[{cid}, {chips}, {net}, {tier}, {banned}]"),
            );
        }
        out.push_str("]");
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(",\n  \"total_game_hours\": {:?}", self.total_game_hours),
        );
        out.push_str(",\n  \"cell_last_visited_hours\": [");
        for (i, &(cid, h)) in self.cell_last_visited_hours.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{cid}, {h:?}]"));
        }
        out.push_str("],\n  \"cell_cleared_hours\": [");
        for (i, &(cid, h)) in self.cell_cleared_hours.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{cid}, {h:?}]"));
        }
        out.push_str("],\n  \"looted_containers\": [");
        for (i, &(rid, cid, bid, h)) in self.looted_containers.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!("[{rid}, {cid}, {bid}, {h:?}]"),
            );
        }
        out.push_str("],\n  \"dead_respawnable_actors\": [");
        for (i, &(rid, cid, bid, is_c, h)) in self.dead_respawnable_actors.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(
                &mut out,
                format_args!("[{rid}, {cid}, {bid}, {is_c}, {h:?}]"),
            );
        }
        out.push_str("],\n  \"broadcast_states\": [");
        for (i, &(sid, on)) in self.broadcast_states.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{sid}, {on}]"));
        }
        out.push_str("],\n  \"loaded_plugins\": [");
        for (i, p) in self.loaded_plugins.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&json_str(p));
        }
        out.push_str("],\n  \"dismembered_actors\": [");
        for (i, &(aid, mask)) in self.dismembered_actors.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{aid}, {mask}]"));
        }
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!("],\n  \"gore_disabled\": {},\n", self.gore_disabled),
        );
        write_nested_pair_list(&mut out, "faction_reaction_overrides", &self.faction_reaction_overrides);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "faction_memberships", &self.faction_memberships);
        out.push_str(",\n");
        write_u32_list(&mut out, "faction_cleared_refs", &self.faction_cleared_refs);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "faction_modifier_overrides", &self.faction_modifier_overrides);
        out.push_str(",\n");
        write_pair_list(&mut out, "spawned_refs", &self.spawned_refs);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "actor_equipped", &self.actor_equipped);
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                ",\n  \"next_spawn_ref_id\": {},\n  \"rng_seed\": \"{}\",\n  \"rng_epoch\": \"{}\",\n",
                self.next_spawn_ref_id, self.rng_seed, self.rng_epoch
            ),
        );
        write_u32_list(&mut out, "stopped_quests", &self.stopped_quests);
        out.push_str(",\n");
        write_u32_list(&mut out, "failed_quests", &self.failed_quests);
        out.push_str(",\n");
        write_pair_list(&mut out, "dead_ref_bases", &self.dead_ref_bases);
        out.push_str(",\n");
        write_u32_list(&mut out, "notes", &self.notes);
        out.push_str(",\n");
        write_pair_list(&mut out, "merchant_caps", &self.merchant_caps);
        out.push_str(",\n");
        write_nested_pair_list(&mut out, "merchant_stock", &self.merchant_stock);
        out.push_str(",\n  \"radio_states\": [");
        for (i, &(k, on)) in self.radio_states.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {on}]"));
        }
        out.push_str("],\n  \"destruction_stages\": [");
        for (i, &(k, dmg, st)) in self.destruction_stages.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {dmg:?}, {st}]"));
        }
        out.push_str("],\n  \"dynamic_form_lists\": [");
        for (i, (flst, entries)) in self.dynamic_form_lists.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{flst}, ["));
            for (j, &eid) in entries.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{eid}"));
            }
            out.push_str("]]");
        }
        out.push_str("],\n  \"quest_delays\": [");
        for (i, &(k, v)) in self.quest_delays.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v:?}]"));
        }
        out.push_str("],\n  \"pc_misc_stats\": [");
        for (i, &(k, v)) in self.pc_misc_stats.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v}]"));
        }
        out.push_str("],\n  \"actor_dispositions\": [");
        for (i, &(k, v)) in self.actor_dispositions.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {v}]"));
        }
        out.push_str("],\n");
        write_pair_list(&mut out, "actor_killers", &self.actor_killers);
        out.push_str(",\n  \"quest_object_overrides\": [");
        for (i, &(k, b)) in self.quest_object_overrides.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("[{k}, {b}]"));
        }
        out.push_str("],\n");
        write_pair_list(&mut out, "item_value_overrides", &self.item_value_overrides);
        out.push_str(",\n");
        write_u32_list(&mut out, "disabled_navmeshes", &self.disabled_navmeshes);
        out.push_str(",\n");
        write_u32_list(&mut out, "disabled_path_links", &self.disabled_path_links);
        out.push_str("\n}\n");
        out
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let root = json::parse_str(text).map_err(|e| e.to_string())?;
        let Value::Object(map) = root else {
            return Err("save root must be a JSON object".into());
        };

        if let Some(tag) = map.get("fnv1a64") {
            disk::verify(text, tag)?;
        }
        let version = map.get("version").and_then(Value::as_u64)
            .ok_or("missing or invalid save version")?;
        if !(1..=u64::from(SAVE_FORMAT_VERSION)).contains(&version) {
            return Err(format!("unsupported save version {version}"));
        }
        let cell_spec = map.get("cell_spec").and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty()).ok_or("missing or invalid save cell")?.to_owned();
        let loaded_plugins = match map.get("loaded_plugins") {
            None => Vec::new(),
            Some(Value::Array(names)) => names.iter().map(|n| n.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>().ok_or("invalid plugin name")?,
            _ => return Err("invalid plugin table".into()),
        };
        if !valid_plugin_table(&loaded_plugins) {
            return Err("invalid or ambiguous plugin table".into());
        }
        let rng_value = |key: &str| -> Result<Option<u64>, String> {
            map.get(key).map(|v| {
                v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok())
                    .ok_or_else(|| format!("invalid {key}"))
            }).transpose()
        };
        let get_str = |k: &str, default: &str| -> String {
            map.get(k)
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| default.to_string())
        };
        let get_f64 = |k: &str, default: f64| -> f64 {
            map.get(k)
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
                .unwrap_or(default)
        };
        let get_f32 = |k: &str, default: f32| -> f32 {
            map.get(k)
                .and_then(Value::as_f64)
                .map(|n| n as f32)
                .unwrap_or(default)
        };
        let get_u32 = |k: &str, default: u32| -> u32 {
            map.get(k)
                .and_then(|v| {
                    v.as_u64()
                        .map(|n| n as u32)
                        .or_else(|| v.as_f64().filter(|&n| n >= 0.0).map(|n| n as u32))
                })
                .unwrap_or(default)
        };
        let get_u64 = |k: &str, default: u64| -> u64 {
            map.get(k)
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_f64().filter(|&n| n >= 0.0).map(|n| n as u64))
                })
                .unwrap_or(default)
        };
        let get_bool = |k: &str, default: bool| -> bool {
            map.get(k).and_then(Value::as_bool).unwrap_or(default)
        };
        let get_opt_u32 = |k: &str| -> Option<u32> {
            map.get(k).and_then(|v| {
                v.as_u64()
                    .map(|n| n as u32)
                    .or_else(|| v.as_f64().filter(|&n| n >= 0.0).map(|n| n as u32))
            })
        };

        // The current writer always emits a pose, vitals and inventory. Don't turn
        // a partial JSON object into a new character with a recent timestamp.
        let finite = |v: &Value| v.as_f64().is_some_and(|f| (f as f32).is_finite());
        let pos = match map.get("pos") {
            Some(Value::Array(a)) if a.len() == 3 && a.iter().all(finite) => {
                std::array::from_fn(|i| a[i].as_f64().unwrap() as f32)
            }
            None if version < 15 => [0.0; 3],
            _ => return Err("invalid save position".into()),
        };
        for key in ["hp", "max_hp", "ap", "max_ap", "hour", "yaw_deg", "pitch_deg"] {
            if map.get(key).map_or(version >= 15, |v| !finite(v)) {
                return Err(format!("missing or invalid {key}"));
            }
        }
        for key in ["saved_at_unix", "play_time_secs"] {
            if map.get(key).is_some_and(|v| v.as_u64().is_none()) {
                return Err(format!("invalid {key}"));
            }
        }
        for key in ["level", "caps", "xp", "next_spawn_ref_id"] {
            if map.get(key).is_some_and(|v| !matches!(v.as_u64(), Some(0..=0xffff_ffff))) {
                return Err(format!("invalid {key}"));
            }
        }
        for key in ["inventory", "spawned_refs", "script_ref_locals"] {
            let Some(rows) = map.get(key) else {
                if version >= 15 && key == "inventory" {
                    return Err("missing inventory".into());
                }
                continue;
            };
            let mut created = HashSet::new();
            let columns = if key == "script_ref_locals" { 3 } else { 2 };
            for row in rows.as_array().ok_or_else(|| format!("invalid {key}"))? {
                let fields = row.as_array().ok_or_else(|| format!("invalid {key} row"))?;
                if fields.len() != columns || fields.iter().any(|v| !matches!(v.as_u64(), Some(0..=0xffff_ffff))) {
                    return Err(format!("invalid {key} row"));
                }
                if key == "spawned_refs" {
                    let id = fields[0].as_u64().unwrap();
                    if id < 0xff00_0800 || !created.insert(id) || fields[1].as_u64() == Some(0) {
                        return Err("invalid or duplicate created reference".into());
                    }
                }
                if key == "script_ref_locals" && fields[1].as_u64().unwrap() > u16::MAX as u64 {
                    return Err("invalid script reference index".into());
                }
            }
        }

        let mut special = [5u8; 7];
        if let Some(Value::Array(a)) = map.get("special") {
            for (i, slot) in special.iter_mut().enumerate() {
                if let Some(v) = a.get(i).and_then(Value::as_f64) {
                    *slot = v.clamp(1.0, 10.0) as u8;
                }
            }
        }

        let mut tag_skills = [false; 13];
        if let Some(Value::Array(a)) = map.get("tag_skills") {
            for (i, slot) in tag_skills.iter_mut().enumerate() {
                if let Some(b) = a.get(i).and_then(Value::as_bool) {
                    *slot = b;
                }
            }
        } else {
            // Backward-compatible defaults for older saves without tag_skills
            tag_skills[3] = true; // Guns
            tag_skills[5] = true; // Medicine
            tag_skills[10] = true; // Speech
        }

        let mut skill_points_spent = [0u8; 13];
        if let Some(Value::Array(a)) = map.get("skill_points_spent") {
            for (i, slot) in skill_points_spent.iter_mut().enumerate() {
                if let Some(v) = a.get(i).and_then(Value::as_f64) {
                    *slot = v.clamp(0.0, 100.0) as u8;
                }
            }
        }

        let mut traits = Vec::new();
        if let Some(Value::Array(a)) = map.get("traits") {
            for item in a {
                if let Some(v) = item.as_f64() {
                    traits.push(v.clamp(0.0, 255.0) as u8);
                }
            }
        }

        let mut perks = Vec::new();
        if let Some(Value::Array(a)) = map.get("perks") {
            for item in a {
                if let Some(v) = item.as_f64() {
                    perks.push(v.clamp(0.0, 255.0) as u8);
                }
            }
        }

        let parse_pairs = |k: &str| -> Vec<(u32, u32)> {
            let mut out = Vec::new();
            if let Some(Value::Array(arr)) = map.get(k) {
                for item in arr {
                    if let Value::Array(pair) = item {
                        if pair.len() >= 2 {
                            if let (Some(a), Some(b)) = (pair[0].as_f64(), pair[1].as_f64()) {
                                out.push((a as u32, b as u32));
                            }
                        }
                    }
                }
            }
            out
        };

        let parse_u32s = |k: &str| -> Vec<u32> {
            let mut out = Vec::new();
            if let Some(Value::Array(arr)) = map.get(k) {
                for item in arr {
                    if let Some(v) = item.as_f64() {
                        out.push(v as u32);
                    }
                }
            }
            out
        };

        let parse_nested_pairs = |k: &str| -> Vec<(u32, Vec<(u32, u32)>)> {
            let mut out = Vec::new();
            if let Some(Value::Array(arr)) = map.get(k) {
                for entry in arr {
                    if let Value::Array(pair) = entry {
                        if pair.len() >= 2 {
                            if let (Some(id), Value::Array(items)) =
                                (pair[0].as_f64(), &pair[1])
                            {
                                let mut sub = Vec::new();
                                for it in items {
                                    if let Value::Array(p2) = it {
                                        if p2.len() >= 2 {
                                            if let (Some(a), Some(b)) =
                                                (p2[0].as_f64(), p2[1].as_f64())
                                            {
                                                sub.push((a as u32, b as u32));
                                            }
                                        }
                                    }
                                }
                                out.push((id as u32, sub));
                            }
                        }
                    }
                }
            }
            out
        };

        let mut quests = Vec::new();
        if let Some(Value::Array(arr)) = map.get("quests") {
            for entry in arr {
                if let Value::Array(q) = entry {
                    if q.len() >= 6 {
                        let qid = q[0].as_f64().unwrap_or(0.0) as u32;
                        let edid = q[1].as_str().unwrap_or("").to_string();
                        let title = q[2].as_str().unwrap_or("").to_string();
                        let stage = q[3].as_f64().unwrap_or(0.0) as i16;
                        let completed = q[4].as_bool().unwrap_or(false);
                        let objective = q[5].as_str().unwrap_or("").to_string();
                        quests.push((qid, edid, title, stage, completed, objective));
                    }
                }
            }
        }

        let mut globals = Vec::new();
        if let Some(Value::Array(arr)) = map.get("globals") {
            for entry in arr {
                if let Value::Array(p) = entry {
                    if p.len() >= 2 {
                        if let (Some(k), Some(v)) = (p[0].as_f64(), p[1].as_f64()) {
                            globals.push((k as u32, v as f32));
                        }
                    }
                }
            }
        }
        let mut script_locals = Vec::new();
        if let Some(Value::Array(arr)) = map.get("script_locals") {
            for entry in arr {
                if let Value::Array(t) = entry {
                    if t.len() >= 3 {
                        if let (Some(o), Some(idx), Some(v)) =
                            (t[0].as_f64(), t[1].as_f64(), t[2].as_f64())
                        {
                            script_locals.push((o as u32, idx as u16, v as f32));
                        }
                    }
                }
            }
        }

        let mut script_ref_locals = Vec::new();
        if let Some(Value::Array(arr)) = map.get("script_ref_locals") {
            for entry in arr {
                if let Value::Array(t) = entry {
                    if t.len() >= 3 {
                        let o = t[0]
                            .as_u64()
                            .map(|v| v as u32)
                            .or_else(|| t[0].as_f64().map(|v| v as u32));
                        let idx = t[1]
                            .as_u64()
                            .map(|v| v as u16)
                            .or_else(|| t[1].as_f64().map(|v| v as u16));
                        let fid = t[2]
                            .as_u64()
                            .map(|v| v as u32)
                            .or_else(|| t[2].as_f64().map(|v| v as u32));
                        if let (Some(o), Some(idx), Some(fid)) = (o, idx, fid) {
                            if fid != 0 {
                                script_ref_locals.push((o, idx, fid));
                            }
                        }
                    }
                }
            }
        }
        let unlocked_challenges = parse_u32s("unlocked_challenges");
        let parse_u32_pairs = |key: &str| -> Vec<(u32, u32)> {
            let mut out = Vec::new();
            if let Some(Value::Array(arr)) = map.get(key) {
                for entry in arr {
                    if let Value::Array(p) = entry {
                        if p.len() >= 2 {
                            let a = p[0].as_u64().or_else(|| p[0].as_f64().map(|v| v as u64));
                            let b = p[1].as_u64().or_else(|| p[1].as_f64().map(|v| v as u64));
                            if let (Some(a), Some(b)) = (a, b) {
                                out.push((a as u32, b as u32));
                            }
                        }
                    }
                }
            }
            out
        };
        let challenge_progress = parse_u32_pairs("challenge_progress");
        let challenge_completions = parse_u32_pairs("challenge_completions");
        let removed_recurring_challenges = parse_u32s("removed_recurring_challenges");

        let mut reputations = Vec::new();
        if let Some(Value::Array(arr)) = map.get("reputations") {
            for entry in arr {
                if let Value::Array(t) = entry {
                    if t.len() >= 3 {
                        if let (Some(rid), Some(fame), Some(infamy)) =
                            (t[0].as_f64(), t[1].as_f64(), t[2].as_f64())
                        {
                            reputations.push((rid as u32, fame as f32, infamy as f32));
                        }
                    }
                }
            }
        }

        let location_name = {
            let v = get_str("location_name", "");
            if v.is_empty() { cell_spec.clone() } else { v }
        };
        let quest_title = {
            let v = get_str("quest_title", "");
            if v.is_empty() {
                quests.first().map(|q| q.2.clone()).unwrap_or_default()
            } else {
                v
            }
        };

        let has_pipboy_val = get_bool("has_pipboy", true);
        let char_created_val = get_bool("char_created", false);
        let mut discovered_locations = Vec::new();
        if let Some(Value::Array(arr)) = map.get("discovered_locations") {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if !s.is_empty() {
                        discovered_locations.push(s.to_string());
                    }
                }
            }
        }
        let parse_i16_pairs = |k: &str| -> Vec<(u32, i16)> {
            let mut out = Vec::new();
            if let Some(Value::Array(arr)) = map.get(k) {
                for item in arr {
                    if let Value::Array(pair) = item {
                        if pair.len() >= 2 {
                            if let (Some(a), Some(b)) = (pair[0].as_f64(), pair[1].as_f64()) {
                                out.push((a as u32, b as i16));
                            }
                        }
                    }
                }
            }
            out
        };
        let parse_i32_pairs = |k: &str| -> Vec<(u32, i32)> {
            let mut out = Vec::new();
            if let Some(Value::Array(arr)) = map.get(k) {
                for item in arr {
                    if let Value::Array(pair) = item {
                        if pair.len() >= 2 {
                            if let (Some(a), Some(b)) = (pair[0].as_f64(), pair[1].as_f64()) {
                                out.push((a as u32, b as i32));
                            }
                        }
                    }
                }
            }
            out
        };

        let mut save = Self {
            version: version as u32,
            slot_label: get_str("slot_label", ""),
            location_name,
            quest_title,
            play_time_secs: get_u64("play_time_secs", 0),
            saved_at_unix: get_u64("saved_at_unix", 0),
            cell_spec,
            world_edid: get_str("world_edid", ""),
            pos,
            yaw_deg: get_f32("yaw_deg", 0.0),
            pitch_deg: get_f32("pitch_deg", 0.0),
            walk_mode: get_bool("walk_mode", true),
            hour: get_f32("hour", 15.5),
            hp: get_f32("hp", 120.0),
            max_hp: get_f32("max_hp", 120.0),
            ap: get_f32("ap", 85.0),
            max_ap: get_f32("max_ap", 85.0),
            level: get_u32("level", 1),
            xp: get_u32("xp", 0),
            xp_next: get_u32("xp_next", 200),
            caps: get_u32("caps", 50),
            special,
            courier_name: get_str("courier_name", "Courier Six"),
            player_is_female: get_bool("player_is_female", false),
            traits,
            tag_skills,
            skill_points_spent,
            perks,
            pending_skill_points: get_u32("pending_skill_points", 0),
            pending_perks: get_u32("pending_perks", 0),
            char_created: char_created_val,
            passed_skill_checks: parse_u32s("passed_skill_checks"),
            inventory: parse_pairs("inventory"),
            equipped_weapon: get_opt_u32("equipped_weapon"),
            weapon_holstered: get_bool("weapon_holstered", false),
            equipped_armor: get_opt_u32("equipped_armor"),
            ammo_in_clip: parse_pairs("ammo_in_clip"),
            picked_up_refs: parse_u32s("picked_up_refs"),
            container_contents: parse_nested_pairs("container_contents"),
            dead_actors: parse_u32s("dead_actors"),
            actor_loot: parse_nested_pairs("actor_loot"),
            talked_to_npcs: parse_u32s("talked_to_npcs"),
            has_pipboy: has_pipboy_val,
            is_hardcore: get_bool("is_hardcore", false),
            discovered_locations,
            tracked_quest_id: get_opt_u32("tracked_quest_id"),
            quests,
            completed_stages: parse_i16_pairs("completed_stages"),
            displayed_objectives: parse_i32_pairs("displayed_objectives"),
            completed_objectives: parse_i32_pairs("completed_objectives"),
            globals,
            unlocked_refs: parse_u32s("unlocked_refs"),
            disabled_refs: parse_u32s("disabled_refs"),
            enabled_refs: parse_u32s("enabled_refs"),
            // SaveData <= v14 tracked shot target bottles separately; they are destroyed refs.
            destroyed_refs: {
                let mut v = parse_u32s("destroyed_refs");
                if version <= 14 {
                    v.extend(parse_u32s("broken_bottles"));
                    v.sort_unstable();
                    v.dedup();
                }
                v
            },
            said_infos: parse_u32s("said_infos"),
            known_topics: parse_u32s("known_topics"),
            script_locals,
            script_ref_locals,
            unlocked_challenges,
            challenge_progress,
            challenge_completions,
            removed_recurring_challenges,
            hacked_terminals: parse_u32s("hacked_terminals"),
            campfire_crafted: get_bool("campfire_crafted", false),
            reputations,
            fast_travel_enabled: get_bool("fast_travel_enabled", true),
            fast_travel_persist_cell_change: get_bool("fast_travel_persist_cell_change", false),
            shown_map_markers: parse_u32s("shown_map_markers"),
            pc_enemy_factions: parse_u32s("pc_enemy_factions"),
            player_teammates: parse_u32s("player_teammates"),
            pc_can_use_power_armor: get_bool("pc_can_use_power_armor", false),
            world_actors: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("world_actors") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 13 {
                                let p3 = match &row[7] {
                                    Value::Array(a) if a.len() >= 3 => [
                                        a[0].as_f64().unwrap_or(0.0) as f32,
                                        a[1].as_f64().unwrap_or(0.0) as f32,
                                        a[2].as_f64().unwrap_or(0.0) as f32,
                                    ],
                                    _ => [0.0; 3],
                                };
                                let active_pack_id =
                                    row[9].as_f64().filter(|&v| v > 0.0).map(|v| v as u32);
                                out.push(ActorWorldPlacement {
                                    actor_ref_id: row[0].as_f64().unwrap_or(0.0) as u32,
                                    base_id: row[1].as_f64().unwrap_or(0.0) as u32,
                                    is_creature: row[2].as_bool().unwrap_or(false),
                                    edid: row[3].as_str().unwrap_or("").to_string(),
                                    cell_id: row[4].as_f64().unwrap_or(0.0) as u32,
                                    cell_name: row[5].as_str().unwrap_or("").to_string(),
                                    world_edid: row[6].as_str().unwrap_or("").to_string(),
                                    pos: p3,
                                    yaw_rad: row[8].as_f64().unwrap_or(0.0) as f32,
                                    active_pack_id,
                                    is_following_player: row[10].as_bool().unwrap_or(false),
                                    is_dead: row[11].as_bool().unwrap_or(false),
                                    hp: row[12].as_f64().unwrap_or(100.0) as f32,
                                });
                            }
                        }
                    }
                }
                out
            },
            rads: get_f32("rads", 0.0).clamp(0.0, 1000.0),
            forced_weather_id: get_opt_u32("forced_weather_id"),
            limb_conditions: match map.get("limb_conditions") {
                Some(Value::Array(a)) if a.len() >= 6 => [
                    a[0].as_f64().unwrap_or(100.0) as f32,
                    a[1].as_f64().unwrap_or(100.0) as f32,
                    a[2].as_f64().unwrap_or(100.0) as f32,
                    a[3].as_f64().unwrap_or(100.0) as f32,
                    a[4].as_f64().unwrap_or(100.0) as f32,
                    a[5].as_f64().unwrap_or(100.0) as f32,
                ],
                _ => [100.0; 6],
            },
            esm_perks: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("esm_perks") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(pid), Some(r)) = (p[0].as_f64(), p[1].as_f64()) {
                                    out.push((pid as u32, r.clamp(0.0, 255.0) as u8));
                                }
                            }
                        }
                    }
                }
                out
            },
            item_conditions: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("item_conditions") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(fid), Some(c)) = (p[0].as_f64(), p[1].as_f64()) {
                                    out.push((fid as u32, (c as f32).clamp(0.0, 100.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            active_effects: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("active_effects") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 10 {
                                out.push(ActiveEffect {
                                    source_form_id: row[0].as_f64().unwrap_or(0.0) as u32,
                                    source_name: row[1].as_str().unwrap_or("").to_string(),
                                    mgef_id: row[2].as_f64().unwrap_or(0.0) as u32,
                                    effect_name: row[3].as_str().unwrap_or("").to_string(),
                                    actor_value: row[4].as_f64().unwrap_or(-1.0) as i32,
                                    magnitude: row[5].as_f64().unwrap_or(0.0) as f32,
                                    remaining_secs: row[6].as_f64().unwrap_or(0.0) as f32,
                                    duration_secs: row[7].as_f64().unwrap_or(0.0) as f32,
                                    is_restore_over_time: row[8].as_bool().unwrap_or(false),
                                    is_detrimental: row[9].as_bool().unwrap_or(false),
                                });
                            }
                        }
                    }
                }
                out
            },
            visible_map_markers: parse_u32s("visible_map_markers"),
            discovered_map_markers: parse_u32s("discovered_map_markers"),
            companions: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("companions") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 20 {
                                let home_pos = match &row[8] {
                                    Value::Array(a) if a.len() >= 3 => [
                                        a[0].as_f64().unwrap_or(0.0) as f32,
                                        a[1].as_f64().unwrap_or(0.0) as f32,
                                        a[2].as_f64().unwrap_or(0.0) as f32,
                                    ],
                                    _ => [0.0; 3],
                                };
                                let limb_conditions = match &row[17] {
                                    Value::Array(a) if a.len() >= 6 => [
                                        a[0].as_f64().unwrap_or(100.0) as f32,
                                        a[1].as_f64().unwrap_or(100.0) as f32,
                                        a[2].as_f64().unwrap_or(100.0) as f32,
                                        a[3].as_f64().unwrap_or(100.0) as f32,
                                        a[4].as_f64().unwrap_or(100.0) as f32,
                                        a[5].as_f64().unwrap_or(100.0) as f32,
                                    ],
                                    _ => [100.0; 6],
                                };
                                let mut inv = Vec::new();
                                if let Value::Array(inv_arr) = &row[19] {
                                    for item in inv_arr {
                                        if let Value::Array(it) = item {
                                            if it.len() >= 2 {
                                                inv.push(InventoryItem {
                                                    form_id: it[0].as_f64().unwrap_or(0.0) as u32,
                                                    count: it[1].as_f64().unwrap_or(0.0) as u32,
                                                    condition: it
                                                        .get(2)
                                                        .and_then(|v| v.as_f64())
                                                        .unwrap_or(100.0)
                                                        as f32,
                                                });
                                            }
                                        }
                                    }
                                }
                                out.push(CompanionState {
                                    ref_id: row[0].as_f64().unwrap_or(0.0) as u32,
                                    base_id: row[1].as_f64().unwrap_or(0.0) as u32,
                                    edid: row[2].as_str().unwrap_or("").to_string(),
                                    name: row[3].as_str().unwrap_or("").to_string(),
                                    is_non_humanoid: row[4].as_bool().unwrap_or(false),
                                    home_cell_id: row[5].as_f64().unwrap_or(0.0) as u32,
                                    home_cell_name: row[6].as_str().unwrap_or("").to_string(),
                                    home_world_edid: row[7]
                                        .as_str()
                                        .unwrap_or("")
                                        .to_string(),
                                    home_pos,
                                    stance_wait: row[9].as_bool().unwrap_or(false),
                                    prefer_melee: row[10].as_bool().unwrap_or(false),
                                    aggressive: row[11].as_bool().unwrap_or(true),
                                    follow_close: row[12].as_bool().unwrap_or(false),
                                    equipped_weapon: row[13]
                                        .as_f64()
                                        .filter(|&v| v > 0.0)
                                        .map(|v| v as u32),
                                    equipped_armor: row[14]
                                        .as_f64()
                                        .filter(|&v| v > 0.0)
                                        .map(|v| v as u32),
                                    hp: row[15].as_f64().unwrap_or(120.0) as f32,
                                    max_hp: row[16].as_f64().unwrap_or(120.0) as f32,
                                    limb_conditions,
                                    unconscious_timer: row[18].as_f64().unwrap_or(0.0) as f32,
                                    inventory: inv,
                                });
                            }
                        }
                    }
                }
                out
            },
            ref_ownership_overrides: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("ref_ownership_overrides") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let Some(k) = p[0].as_f64() {
                                    let v = p[1].as_f64().map(|n| n as u32);
                                    out.push((k as u32, v));
                                }
                            }
                        }
                    }
                }
                out
            },
            cell_ownership_overrides: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("cell_ownership_overrides") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let Some(k) = p[0].as_f64() {
                                    let v = p[1].as_f64().map(|n| n as u32);
                                    out.push((k as u32, v));
                                }
                            }
                        }
                    }
                }
                out
            },
            cell_public_overrides: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("cell_public_overrides") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(k), Some(b)) = (p[0].as_f64(), p[1].as_bool()) {
                                    out.push((k as u32, b));
                                }
                            }
                        }
                    }
                }
                out
            },
            ref_scales: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("ref_scales") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(k), Some(v)) = (p[0].as_f64(), p[1].as_f64()) {
                                    out.push((k as u32, (v as f32).clamp(0.1, 10.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            ref_angles: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("ref_angles") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 4 {
                                if let (Some(k), Some(ax), Some(ay), Some(az)) = (
                                    p[0].as_f64(),
                                    p[1].as_f64(),
                                    p[2].as_f64(),
                                    p[3].as_f64(),
                                ) {
                                    out.push((k as u32, [ax as f32, ay as f32, az as f32]));
                                }
                            }
                        }
                    }
                }
                out
            },
            ash_piles: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("ash_piles") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(k), Some(v)) = (p[0].as_f64(), p[1].as_f64()) {
                                    out.push((k as u32, (v as u8).clamp(1, 2)));
                                }
                            }
                        }
                    }
                }
                out
            },
            pickpocket_caught_refs: parse_u32s("pickpocket_caught_refs"),
            actor_combat_styles: parse_pairs("actor_combat_styles"),
            actor_alphas: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("actor_alphas") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(k), Some(v)) = (p[0].as_f64(), p[1].as_f64()) {
                                    out.push((k as u32, (v as f32).clamp(0.0, 1.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            actor_full_names: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("actor_full_names") {
                    for entry in arr {
                        if let Value::Array(p) = entry {
                            if p.len() >= 2 {
                                if let (Some(k), Some(s)) = (p[0].as_f64(), p[1].as_str()) {
                                    out.push((k as u32, s.to_string()));
                                }
                            }
                        }
                    }
                }
                out
            },
            map_all_visible: get_bool("map_all_visible", false),
            map_all_reachable: get_bool("map_all_reachable", false),
            stolen_items_count: get_u32("stolen_items_count", 0),
            installed_weapon_mods: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("installed_weapon_mods") {
                    for entry in arr {
                        if let Value::Array(pair) = entry {
                            if pair.len() >= 2 {
                                if let (Some(wid), Value::Array(mlist)) =
                                    (pair[0].as_f64(), &pair[1])
                                {
                                    let mods: Vec<u32> = mlist
                                        .iter()
                                        .filter_map(|v| v.as_f64().map(|n| n as u32))
                                        .take(3)
                                        .collect();
                                    if !mods.is_empty() {
                                        out.push((wid as u32, mods));
                                    }
                                }
                            }
                        }
                    }
                }
                out
            },
            selected_ammo_by_weapon: parse_pairs("selected_ammo_by_weapon"),
            dehydration_h2o: get_f32("dehydration_h2o", 0.0).clamp(0.0, 1000.0),
            starvation_fod: get_f32("starvation_fod", 0.0).clamp(0.0, 1000.0),
            sleep_deprivation_slp: get_f32("sleep_deprivation_slp", 0.0).clamp(0.0, 1000.0),
            active_disguise_faction_id: get_opt_u32("active_disguise_faction_id"),
            disguise_blown: get_bool("disguise_blown", false),
            caravan_wins: get_u32("caravan_wins", 0),
            caravan_losses: get_u32("caravan_losses", 0),
            caravan_deck_ids: parse_u32s("caravan_deck_ids"),
            casino_standings: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("casino_standings") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 5 {
                                if let (Some(cid), Some(chips), Some(net), Some(tier)) = (
                                    row[0].as_f64(),
                                    row[1].as_f64(),
                                    row[2].as_i64(),
                                    row[3].as_f64(),
                                ) {
                                    let banned = matches!(row[4], Value::Bool(true));
                                    out.push((
                                        cid as u32,
                                        chips as u32,
                                        net,
                                        tier.clamp(0.0, 255.0) as u8,
                                        banned,
                                    ));
                                }
                            }
                        }
                    }
                }
                out
            },
            total_game_hours: get_f64("total_game_hours", get_f32("hour", 0.0).max(0.0) as f64)
                .max(0.0),
            cell_last_visited_hours: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("cell_last_visited_hours") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(cid), Some(h)) = (row[0].as_f64(), row[1].as_f64()) {
                                    out.push((cid as u32, h.max(0.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            cell_cleared_hours: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("cell_cleared_hours") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(cid), Some(h)) = (row[0].as_f64(), row[1].as_f64()) {
                                    out.push((cid as u32, h.max(0.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            looted_containers: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("looted_containers") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 4 {
                                if let (Some(rid), Some(cid), Some(bid), Some(h)) = (
                                    row[0].as_f64(),
                                    row[1].as_f64(),
                                    row[2].as_f64(),
                                    row[3].as_f64(),
                                ) {
                                    out.push((rid as u32, cid as u32, bid as u32, h.max(0.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            dead_respawnable_actors: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("dead_respawnable_actors") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 5 {
                                if let (Some(rid), Some(cid), Some(bid), Some(h)) = (
                                    row[0].as_f64(),
                                    row[1].as_f64(),
                                    row[2].as_f64(),
                                    row[4].as_f64(),
                                ) {
                                    let is_c = matches!(row[3], Value::Bool(true));
                                    out.push((rid as u32, cid as u32, bid as u32, is_c, h.max(0.0)));
                                }
                            }
                        }
                    }
                }
                out
            },
            broadcast_states: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("broadcast_states") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let Some(sid) = row[0].as_f64() {
                                    let on = matches!(row[1], Value::Bool(true))
                                        || row[1].as_f64().is_some_and(|v| v != 0.0);
                                    out.push((sid as u32, on));
                                }
                            }
                        }
                    }
                }
                out
            },
            loaded_plugins,
            dismembered_actors: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("dismembered_actors") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(aid), Some(mask)) = (row[0].as_f64(), row[1].as_f64())
                                {
                                    out.push((aid as u32, mask.clamp(0.0, 255.0) as u8));
                                }
                            }
                        }
                    }
                }
                out
            },
            gore_disabled: get_bool("gore_disabled", false),
            faction_reaction_overrides: parse_nested_pairs("faction_reaction_overrides"),
            faction_memberships: parse_nested_pairs("faction_memberships"),
            faction_cleared_refs: parse_u32s("faction_cleared_refs"),
            faction_modifier_overrides: parse_nested_pairs("faction_modifier_overrides"),
            spawned_refs: parse_pairs("spawned_refs"),
            next_spawn_ref_id: get_u32("next_spawn_ref_id", 0),
            actor_equipped: parse_nested_pairs("actor_equipped"),
            rng_seed: rng_value("rng_seed")?.unwrap_or_else(|| RpgState::default().rng_seed),
            rng_epoch: rng_value("rng_epoch")?.unwrap_or(0),
            stopped_quests: parse_u32s("stopped_quests"),
            failed_quests: parse_u32s("failed_quests"),
            dead_ref_bases: parse_pairs("dead_ref_bases"),
            notes: parse_u32s("notes"),
            merchant_caps: parse_pairs("merchant_caps"),
            merchant_stock: parse_nested_pairs("merchant_stock"),
            radio_states: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("radio_states") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let Some(k) = row[0].as_f64() {
                                    let on = matches!(row[1], Value::Bool(true))
                                        || row[1].as_f64().is_some_and(|v| v != 0.0);
                                    out.push((k as u32, on));
                                }
                            }
                        }
                    }
                }
                out
            },
            destruction_stages: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("destruction_stages") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 3 {
                                if let (Some(k), Some(dmg), Some(st)) =
                                    (row[0].as_f64(), row[1].as_f64(), row[2].as_f64())
                                {
                                    out.push((k as u32, dmg as f32, st.clamp(0.0, 255.0) as u8));
                                }
                            }
                        }
                    }
                }
                out
            },
            dynamic_form_lists: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("dynamic_form_lists") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(flst), Value::Array(e_arr)) =
                                    (row[0].as_f64(), &row[1])
                                {
                                    let entries: Vec<u32> = e_arr
                                        .iter()
                                        .filter_map(|v| v.as_f64().map(|n| n as u32))
                                        .collect();
                                    out.push((flst as u32, entries));
                                }
                            }
                        }
                    }
                }
                out
            },
            quest_delays: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("quest_delays") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(k), Some(v)) = (row[0].as_f64(), row[1].as_f64()) {
                                    out.push((k as u32, v as f32));
                                }
                            }
                        }
                    }
                }
                out
            },
            pc_misc_stats: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("pc_misc_stats") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(k), Some(v)) = (row[0].as_f64(), row[1].as_f64()) {
                                    out.push((k as u16, v as i32));
                                }
                            }
                        }
                    }
                }
                out
            },
            actor_dispositions: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("actor_dispositions") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let (Some(k), Some(v)) = (row[0].as_f64(), row[1].as_f64()) {
                                    out.push((k as u32, v as i32));
                                }
                            }
                        }
                    }
                }
                out
            },
            actor_killers: parse_pairs("actor_killers"),
            quest_object_overrides: {
                let mut out = Vec::new();
                if let Some(Value::Array(arr)) = map.get("quest_object_overrides") {
                    for entry in arr {
                        if let Value::Array(row) = entry {
                            if row.len() >= 2 {
                                if let Some(k) = row[0].as_f64() {
                                    let b = matches!(row[1], Value::Bool(true))
                                        || row[1].as_f64().is_some_and(|v| v != 0.0);
                                    out.push((k as u32, b));
                                }
                            }
                        }
                    }
                }
                out
            },
            item_value_overrides: parse_pairs("item_value_overrides"),
            disabled_navmeshes: parse_u32s("disabled_navmeshes"),
            disabled_path_links: parse_u32s("disabled_path_links"),
        };
        // A stale counter or an old save without a spawn table can still have live
        // created IDs in script locals, inventories, actor placements, etc. Reserve
        // those too, without interpreting counts, ranks or timers as FormIDs.
        let next = std::cell::Cell::new(save.next_spawn_ref_id.max(0xff00_0800));
        save.map_form_ids(|id| {
            if id >= next.get() && id != u32::MAX {
                next.set(id + 1);
            }
            id
        });
        save.next_spawn_ref_id = next.get();
        Ok(save)
    }

    pub fn write_to_file<P: AsRef<Path>>(&self, path: P) -> Result<(), String> {
        disk::write(path.as_ref(), self)
    }

    pub fn read_from_file<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let path = path.as_ref();
        disk::read(disk::generations(path))?
            .map(|file| file.data)
            .ok_or_else(|| format!("save {} not found", path.display()))
    }
}

/// Resolve the default save file path (`--save` > `$GIZLET_SAVE_DIR/save0.json` > `./openbryo_save.json`).
pub fn resolve_save_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(dir) = std::env::var("GIZLET_SAVE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("save0.json");
        }
    }
    PathBuf::from("openbryo_save.json")
}

/// An explicit profile must not inherit the process-wide or working-directory quicksave.
pub fn resolve_quick_load_path(explicit_dir: Option<&Path>, explicit_file: Option<&Path>) -> PathBuf {
    match (explicit_dir, explicit_file) {
        (Some(dir), None) => dir.join("save0.json"),
        _ => resolve_save_path(explicit_file),
    }
}

/// Resolve the multi-slot save & settings directory:
/// `--save-dir` > parent dir of `--save` > `$GIZLET_SAVE_DIR` > `./saves`.
pub fn resolve_save_dir(explicit_dir: Option<&Path>, explicit_save_file: Option<&Path>) -> PathBuf {
    if let Some(d) = explicit_dir {
        return d.to_path_buf();
    }
    if let Some(f) = explicit_save_file {
        return f.parent().filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new(".")).to_owned();
    }
    if let Ok(dir) = std::env::var("GIZLET_SAVE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from("saves")
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Format a Unix epoch timestamp (UTC) as `"YYYY-MM-DD HH:MM"` without external crate dependencies.
pub fn format_unix_timestamp(unix_secs: u64) -> String {
    if unix_secs == 0 {
        return "--".to_string();
    }
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;

    // Howard Hinnant's civil-from-days algorithm (exact Gregorian calendar conversion)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

/// Format elapsed gameplay seconds as `"HH:MM:SS"`.
pub fn format_play_time(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SaveSlotId {
    Autosave,
    Quicksave,
    Manual(u8),
}

impl SaveSlotId {
    pub const ALL: [Self; 8] = [
        Self::Autosave,
        Self::Quicksave,
        Self::Manual(1),
        Self::Manual(2),
        Self::Manual(3),
        Self::Manual(4),
        Self::Manual(5),
        Self::Manual(6),
    ];

    pub fn filename(self) -> &'static str {
        match self {
            Self::Autosave => "autosave.json",
            Self::Quicksave => "quicksave.json",
            Self::Manual(1) => "slot_1.json",
            Self::Manual(2) => "slot_2.json",
            Self::Manual(3) => "slot_3.json",
            Self::Manual(4) => "slot_4.json",
            Self::Manual(5) => "slot_5.json",
            Self::Manual(6) => "slot_6.json",
            Self::Manual(_) => "invalid_slot.json",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::Autosave => "AUTOSAVE",
            Self::Quicksave => "QUICKSAVE",
            Self::Manual(1) => "SLOT 1",
            Self::Manual(2) => "SLOT 2",
            Self::Manual(3) => "SLOT 3",
            Self::Manual(4) => "SLOT 4",
            Self::Manual(5) => "SLOT 5",
            Self::Manual(6) => "SLOT 6",
            Self::Manual(_) => "SLOT",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Autosave => "自动存档",
            Self::Quicksave => "快速存档",
            Self::Manual(1) => "手动存档 1",
            Self::Manual(2) => "手动存档 2",
            Self::Manual(3) => "手动存档 3",
            Self::Manual(4) => "手动存档 4",
            Self::Manual(5) => "手动存档 5",
            Self::Manual(6) => "手动存档 6",
            Self::Manual(_) => "手动存档",
        }
    }

    pub fn is_manual_writable(self) -> bool {
        matches!(self, Self::Quicksave | Self::Manual(1..=6))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SaveSlotSummary {
    pub slot: SaveSlotId,
    pub occupied: bool,
    pub location_name: String,
    pub courier_name: String,
    pub traits: Vec<u8>,
    pub cell_spec: String,
    pub quest_title: String,
    pub level: u32,
    pub hp: f32,
    pub max_hp: f32,
    pub caps: u32,
    pub play_time_secs: u64,
    pub saved_at_unix: u64,
    pub timestamp_str: String,
}

impl SaveSlotSummary {
    /// Unreadable files still occupy a slot and can be explicitly deleted. A
    /// successfully parsed save always has a nonempty cell specification.
    pub fn is_unreadable(&self) -> bool {
        self.occupied && self.cell_spec.is_empty()
    }

    pub fn empty(slot: SaveSlotId) -> Self {
        Self {
            slot,
            occupied: false,
            location_name: String::new(),
            courier_name: String::new(),
            traits: Vec::new(),
            cell_spec: String::new(),
            quest_title: String::new(),
            level: 1,
            hp: 0.0,
            max_hp: 0.0,
            caps: 0,
            play_time_secs: 0,
            saved_at_unix: 0,
            timestamp_str: String::new(),
        }
    }
}

/// Multi-slot save file manager (`autosave.json`, `quicksave.json`, `slot_1..6.json`) with
/// backward-compatible discovery of legacy `save0.json` for `Quicksave`.
pub struct SaveManager;

impl SaveManager {
    pub fn slot_path(dir: &Path, slot: SaveSlotId) -> PathBuf {
        dir.join(slot.filename())
    }

    fn paths(dir: &Path, slot: SaveSlotId) -> Result<Vec<PathBuf>, String> {
        if !SaveSlotId::ALL.contains(&slot) {
            return Err(format!("invalid save slot {slot:?}"));
        }
        let mut paths = disk::generations(&Self::slot_path(dir, slot)).to_vec();
        if slot == SaveSlotId::Quicksave {
            paths.extend(disk::generations(&dir.join("save0.json")));
        }
        Ok(paths)
    }

    /// Collect the rows and Continue selection in one snapshot, using the same
    /// generation as load_from_slot, including its own mtime on legacy saves.
    pub fn scan_slots(dir: &Path) -> (Vec<SaveSlotSummary>, Option<usize>) {
        let mut out = Vec::with_capacity(SaveSlotId::ALL.len());
        let mut latest = None;
        for slot in SaveSlotId::ALL {
            match Self::paths(dir, slot).and_then(disk::read) {
                Ok(Some(file)) => {
                    let sd = file.data;
                    let ts = if sd.saved_at_unix > 0 {
                        sd.saved_at_unix
                    } else {
                        file.modified.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
                    };
                    // Multiple saves can share the same Unix second. Use precise
                    // mtime, then play time on coarse filesystems, then ALL order.
                    let key = (ts, file.modified, sd.play_time_secs);
                    if latest.is_none_or(|(best, _)| key > best) {
                        latest = Some((key, out.len()));
                    }
                    let loc = if !sd.location_name.is_empty() {
                        sd.location_name
                    } else {
                        sd.cell_spec.clone()
                    };
                    out.push(SaveSlotSummary {
                        slot,
                        occupied: true,
                        location_name: loc,
                        courier_name: if sd.courier_name.trim().is_empty() {
                            "Courier Six".to_string()
                        } else {
                            sd.courier_name
                        },
                        traits: sd.traits,
                        cell_spec: sd.cell_spec,
                        quest_title: sd.quest_title,
                        level: sd.level,
                        hp: sd.hp,
                        max_hp: sd.max_hp,
                        caps: sd.caps,
                        play_time_secs: sd.play_time_secs,
                        saved_at_unix: ts,
                        timestamp_str: format_unix_timestamp(ts),
                    });
                }
                Ok(None) => out.push(SaveSlotSummary::empty(slot)),
                Err(_) => out.push(SaveSlotSummary {
                    occupied: true,
                    ..SaveSlotSummary::empty(slot)
                }),
            }
        }
        (out, latest.map(|(_, i)| i))
    }

    pub fn list_slots(dir: &Path) -> Vec<SaveSlotSummary> {
        Self::scan_slots(dir).0
    }

    pub fn latest_slot(dir: &Path) -> Option<SaveSlotSummary> {
        let (mut slots, latest) = Self::scan_slots(dir);
        latest.map(|i| slots.swap_remove(i))
    }

    pub fn save_to_slot(dir: &Path, slot: SaveSlotId, data: &SaveData) -> Result<PathBuf, String> {
        if !SaveSlotId::ALL.contains(&slot) {
            return Err(format!("invalid save slot {slot:?}"));
        }
        let mut tagged = data.clone();
        if tagged.slot_label.is_empty() {
            tagged.slot_label = slot.label_en().to_string();
        }
        if tagged.saved_at_unix == 0 {
            tagged.saved_at_unix = now_unix_secs();
        }
        let path = Self::slot_path(dir, slot);
        tagged.write_to_file(&path)?;
        Ok(path)
    }

    /// `--save` requests an additional legacy copy. Don't write the same slot twice
    /// (which would replace the previous backup with the just-written generation).
    pub fn quicksave(dir: &Path, explicit_file: Option<&Path>, data: &SaveData) -> Result<PathBuf, String> {
        let path = Self::save_to_slot(dir, SaveSlotId::Quicksave, data)?;
        if let Some(copy) = explicit_file {
            let same_path = copy == path || matches!(
                (copy.canonicalize(), path.canonicalize()), (Ok(a), Ok(b)) if a == b
            );
            if !same_path {
                data.write_to_file(copy).map_err(|e| format!("quicksave committed, copy failed: {e}"))?;
            }
        }
        Ok(path)
    }

    pub fn load_from_slot(dir: &Path, slot: SaveSlotId) -> Result<SaveData, String> {
        let file = disk::read(Self::paths(dir, slot)?)?
            .ok_or_else(|| format!("save slot {} is empty", slot.label_en()))?;
        if file.path != Self::slot_path(dir, slot) {
            eprintln!("[save] loading {} from {}", slot.label_en(), file.path.display());
        }
        Ok(file.data)
    }

    pub fn delete_slot(dir: &Path, slot: SaveSlotId) -> Result<(), String> {
        let mut deleted = false;
        // Delete fallbacks first so an interrupted delete cannot resurrect an older save.
        for path in Self::paths(dir, slot)?.into_iter().rev() {
            match fs::remove_file(&path) {
                Ok(()) => deleted = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("failed to delete {}: {e}", path.display())),
            }
        }
        if deleted {
            Ok(())
        } else {
            Err(format!("save slot {} is already empty", slot.label_en()))
        }
    }
}

/// Runtime rendering quality tier persisted in `settings.json` (`"auto"`, `"handheld"`, `"desktop"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GraphicsTier {
    #[default]
    Auto,
    Handheld,
    Desktop,
}

impl GraphicsTier {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Handheld, Self::Desktop];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Handheld => "handheld",
            Self::Desktop => "desktop",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "handheld" | "gles" | "low" => Some(Self::Handheld),
            "desktop" | "high" | "pbr" => Some(Self::Desktop),
            _ => None,
        }
    }

    pub fn step(self, delta: i32) -> Self {
        let cur = match self {
            Self::Auto => 0i32,
            Self::Handheld => 1,
            Self::Desktop => 2,
        };
        let n = Self::ALL.len() as i32;
        Self::ALL[((cur + delta).rem_euclid(n)) as usize]
    }
}

/// Persistent user settings stored in `<save_dir>/settings.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct UserSettings {
    /// `"zh"`, `"en"`, or `"auto"`.
    pub lang: String,
    /// `0..=100` (10% steps).
    pub master_volume: u8,
    /// `0..=100` (10% steps).
    pub music_volume: u8,
    /// `0..=100` (10% steps).
    pub sfx_volume: u8,
    /// `0..=100` (10% steps).
    pub voice_volume: u8,
    /// `0..=100` (10% steps).
    pub radio_volume: u8,
    /// `0.5..=2.0` (0.25 steps).
    pub look_sensitivity: f32,
    /// One of `1.0`, `0.85`, `0.75`.
    pub render_scale: f32,
    /// Runtime graphics tier (`Auto` / `Handheld` / `Desktop`).
    pub graphics_tier: GraphicsTier,
    /// Enable authentic `CPTH`/`CAMS` slow-motion kill-cam on V.A.T.S. lethal & critical kills.
    pub kill_cam_enabled: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            lang: "auto".to_string(),
            master_volume: 100,
            music_volume: 80,
            sfx_volume: 100,
            voice_volume: 100,
            radio_volume: 100,
            look_sensitivity: 1.0,
            render_scale: 1.0,
            graphics_tier: GraphicsTier::Auto,
            kill_cam_enabled: true,
        }
    }
}

impl UserSettings {
    pub const RENDER_SCALES: [f32; 3] = [1.0, 0.85, 0.75];

    pub fn clamp_in_place(&mut self) {
        let low = self.lang.trim().to_ascii_lowercase();
        self.lang = if low.starts_with("zh") {
            "zh".to_string()
        } else if low.starts_with("en") {
            "en".to_string()
        } else {
            "auto".to_string()
        };
        self.master_volume = ((self.master_volume.min(100) + 5) / 10 * 10).min(100);
        self.music_volume = ((self.music_volume.min(100) + 5) / 10 * 10).min(100);
        self.sfx_volume = ((self.sfx_volume.min(100) + 5) / 10 * 10).min(100);
        self.voice_volume = ((self.voice_volume.min(100) + 5) / 10 * 10).min(100);
        self.radio_volume = ((self.radio_volume.min(100) + 5) / 10 * 10).min(100);
        self.look_sensitivity = ((self.look_sensitivity.clamp(0.5, 2.0) * 4.0).round() / 4.0)
            .clamp(0.5, 2.0);
        // Snap render scale to nearest supported preset (`1.0`, `0.85`, `0.75`)
        self.render_scale = Self::RENDER_SCALES
            .iter()
            .copied()
            .min_by(|a, b| {
                (a - self.render_scale)
                    .abs()
                    .total_cmp(&(b - self.render_scale).abs())
            })
            .unwrap_or(1.0);
    }

    pub fn step_master_volume(&mut self, delta: i32) {
        let next = (self.master_volume as i32 + delta * 10).clamp(0, 100);
        self.master_volume = next as u8;
    }

    pub fn step_music_volume(&mut self, delta: i32) {
        let next = (self.music_volume as i32 + delta * 10).clamp(0, 100);
        self.music_volume = next as u8;
    }

    pub fn step_sfx_volume(&mut self, delta: i32) {
        let next = (self.sfx_volume as i32 + delta * 10).clamp(0, 100);
        self.sfx_volume = next as u8;
    }

    pub fn step_voice_volume(&mut self, delta: i32) {
        let next = (self.voice_volume as i32 + delta * 10).clamp(0, 100);
        self.voice_volume = next as u8;
    }

    pub fn step_radio_volume(&mut self, delta: i32) {
        let next = (self.radio_volume as i32 + delta * 10).clamp(0, 100);
        self.radio_volume = next as u8;
    }

    pub fn step_look_sensitivity(&mut self, delta: i32) {
        let next = (self.look_sensitivity + delta as f32 * 0.25).clamp(0.5, 2.0);
        self.look_sensitivity = (next * 4.0).round() / 4.0;
    }

    pub fn step_render_scale(&mut self, delta: i32) {
        let cur_idx = Self::RENDER_SCALES
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (*a - self.render_scale)
                    .abs()
                    .total_cmp(&(*b - self.render_scale).abs())
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        let n = Self::RENDER_SCALES.len() as i32;
        let next_idx = ((cur_idx as i32 + delta).rem_euclid(n)) as usize;
        self.render_scale = Self::RENDER_SCALES[next_idx];
    }

    pub fn step_graphics_tier(&mut self, delta: i32) {
        self.graphics_tier = self.graphics_tier.step(delta);
    }

    pub fn toggle_kill_cam(&mut self) {
        self.kill_cam_enabled = !self.kill_cam_enabled;
    }

    pub fn to_json(&self) -> String {
        format!(
            "{{\n  \"lang\": {},\n  \"master_volume\": {},\n  \"music_volume\": {},\n  \"sfx_volume\": {},\n  \"voice_volume\": {},\n  \"radio_volume\": {},\n  \"look_sensitivity\": {:.2},\n  \"render_scale\": {:.2},\n  \"graphics_tier\": {},\n  \"kill_cam_enabled\": {}\n}}\n",
            json_str(&self.lang),
            self.master_volume,
            self.music_volume,
            self.sfx_volume,
            self.voice_volume,
            self.radio_volume,
            self.look_sensitivity,
            self.render_scale,
            json_str(self.graphics_tier.as_str()),
            self.kill_cam_enabled,
        )
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let root = json::parse_str(text).map_err(|e| e.to_string())?;
        let Value::Object(map) = root else {
            return Err("settings root must be a JSON object".into());
        };
        let mut s = Self::default();
        if let Some(v) = map.get("lang").and_then(Value::as_str) {
            s.lang = v.to_string();
        }
        if let Some(n) = map.get("master_volume").and_then(Value::as_f64) {
            s.master_volume = n.clamp(0.0, 100.0).round() as u8;
        }
        if let Some(n) = map.get("music_volume").and_then(Value::as_f64) {
            s.music_volume = n.clamp(0.0, 100.0).round() as u8;
        }
        if let Some(n) = map.get("sfx_volume").and_then(Value::as_f64) {
            s.sfx_volume = n.clamp(0.0, 100.0).round() as u8;
        }
        if let Some(n) = map.get("voice_volume").and_then(Value::as_f64) {
            s.voice_volume = n.clamp(0.0, 100.0).round() as u8;
        }
        if let Some(n) = map.get("radio_volume").and_then(Value::as_f64) {
            s.radio_volume = n.clamp(0.0, 100.0).round() as u8;
        }
        if let Some(n) = map.get("look_sensitivity").and_then(Value::as_f64) {
            s.look_sensitivity = n as f32;
        }
        if let Some(n) = map.get("render_scale").and_then(Value::as_f64) {
            s.render_scale = n as f32;
        }
        if let Some(v) = map.get("graphics_tier").and_then(Value::as_str) {
            if let Some(tier) = GraphicsTier::from_str_lossy(v) {
                s.graphics_tier = tier;
            }
        }
        if let Some(b) = map.get("kill_cam_enabled").and_then(Value::as_bool) {
            s.kill_cam_enabled = b;
        }
        s.clamp_in_place();
        Ok(s)
    }

    pub fn settings_path(save_dir: &Path) -> PathBuf {
        save_dir.join("settings.json")
    }

    pub fn load_from_dir(save_dir: &Path) -> Self {
        let p = Self::settings_path(save_dir);
        fs::read_to_string(&p)
            .ok()
            .and_then(|txt| Self::from_json(&txt).ok())
            .unwrap_or_default()
    }

    pub fn save_to_dir(&self, save_dir: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(save_dir)
            .map_err(|e| format!("failed to create settings dir {}: {e}", save_dir.display()))?;
        let p = Self::settings_path(save_dir);
        fs::write(&p, self.to_json())
            .map_err(|e| format!("failed to write settings {}: {e}", p.display()))?;
        Ok(p)
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_u32_list(out: &mut String, key: &str, vals: &[u32]) {
    let _ = std::fmt::Write::write_fmt(out, format_args!("  \"{key}\": ["));
    for (i, &v) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&v.to_string());
    }
    out.push(']');
}

fn write_pair_list(out: &mut String, key: &str, vals: &[(u32, u32)]) {
    let _ = std::fmt::Write::write_fmt(out, format_args!("  \"{key}\": ["));
    for (i, &(a, b)) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = std::fmt::Write::write_fmt(out, format_args!("[{a}, {b}]"));
    }
    out.push(']');
}

fn write_nested_pair_list(out: &mut String, key: &str, vals: &[(u32, Vec<(u32, u32)>)]) {
    let _ = std::fmt::Write::write_fmt(out, format_args!("  \"{key}\": ["));
    for (i, (id, items)) in vals.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = std::fmt::Write::write_fmt(out, format_args!("[{id}, ["));
        for (j, &(a, b)) in items.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            let _ = std::fmt::Write::write_fmt(out, format_args!("[{a}, {b}]"));
        }
        out.push_str("]]");
    }
    out.push(']');
}

#[cfg(test)]
mod persistence_tests;

#[cfg(test)]
fn empty_esm() -> EsmIndex {
    EsmIndex::from_parts(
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
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_data_json_roundtrip_preserves_exact_rpg_state() {
        let mut rpg = RpgState::default();
        rpg.hp = 92.5;
        rpg.caps = 137;
        rpg.level = 2;
        rpg.xp = 75;
        rpg.equipped_weapon = Some(0x000e_3778);
        rpg.weapon_holstered = true;
        rpg.player_is_female = true;
        rpg.said_infos.insert(0x0010_558f);
        rpg.displayed_objectives.insert((0x0010_4c1c, 40));
        rpg.equipped_armor = Some(0x0002_0423);
        rpg.inventory.push(InventoryItem {
            form_id: 0x000e_3778,
            count: 1,
            condition: 72.5,
        });
        rpg.inventory.push(InventoryItem::new(0x0001_5169, 4));
        rpg.ammo_in_clip.insert(0x000e_3778, 11);
        rpg.picked_up_refs.insert(0x0010_5bf3);
        rpg.dead_actors.insert(0x0015_9617);
        rpg.container_contents
            .insert(0x0010_3e37, vec![InventoryItem::new(0x0001_5169, 2)]);
        rpg.quests.push(QuestProgress {
            quest_id: 0x0010_4c1c,
            edid: "VCG01".into(),
            title: "Ain't That a Kick in the Head".into(),
            stage: 50,
            completed: false,
            objective: "Exit Doc \"Mitchell's\" House.".into(),
        });
        rpg.globals.insert(0x0017_6537, 1.0);
        rpg.unlocked_refs.insert(0x0010_873f);
        rpg.disabled_refs.insert(0x0011_8354);
        rpg.script_locals.insert((0x0010_4eae, 4), 1.0);
        rpg.tag_skills[crate::rpg::Skill::Explosives.index()] = true;
        rpg.skill_points_spent[crate::rpg::Skill::Speech.index()] = 12;
        rpg.perks.push(Perk::Toughness);
        rpg.pending_skill_points = 5;
        rpg.pending_perks = 1;
        rpg.char_created = true;
        rpg.has_pipboy = false;
        rpg.tracked_quest_id = Some(0x0010_4c1c);
        rpg.passed_skill_checks.insert(0x0010_4c4b);

        let saved = SaveData::from_runtime(
            "GSDocMitchellHouse",
            "WastelandNV",
            [1234.5, -567.25, 7360.0],
            142.5,
            -6.0,
            true,
            14.25,
            &rpg,
        );
        let json = saved.to_json();
        let loaded = SaveData::from_json(&json).expect("valid JSON");

        assert_eq!(loaded.has_pipboy, false);
        assert_eq!(loaded.tracked_quest_id, Some(0x0010_4c1c));
        // Legacy save missing `has_pipboy` must default to `true`!
        let legacy_json = json.replace("\"has_pipboy\": false,\n", "");
        let legacy_loaded = SaveData::from_json(&legacy_json).expect("legacy JSON");
        assert!(legacy_loaded.has_pipboy, "legacy saves must default has_pipboy=true");

        assert_eq!(loaded.cell_spec, "GSDocMitchellHouse");
        assert_eq!(loaded.caps, 137);
        assert_eq!(loaded.level, 2);
        assert_eq!(loaded.xp, 75);
        assert_eq!(loaded.equipped_weapon, Some(0x000e_3778));
        assert!(loaded.weapon_holstered);
        assert!(loaded.player_is_female);
        assert_eq!(loaded.said_infos, vec![0x0010_558f]);
        assert_eq!(loaded.displayed_objectives, vec![(0x0010_4c1c, 40)]);
        assert_eq!(loaded.equipped_armor, Some(0x0002_0423));
        assert_eq!(loaded.ammo_in_clip, vec![(0x000e_3778, 11)]);
        assert_eq!(loaded.picked_up_refs, vec![0x0010_5bf3]);
        assert_eq!(loaded.dead_actors, vec![0x0015_9617]);
        assert_eq!(loaded.container_contents.len(), 1);
        assert_eq!(loaded.quests.len(), 1);
        assert_eq!(loaded.quests[0].5, "Exit Doc \"Mitchell's\" House.");
        assert_eq!(loaded.globals, vec![(0x0017_6537, 1.0)]);
        assert_eq!(loaded.unlocked_refs, vec![0x0010_873f]);
        assert_eq!(loaded.disabled_refs, vec![0x0011_8354]);
        assert_eq!(loaded.script_locals, vec![(0x0010_4eae, 4, 1.0)]);
        assert!(loaded.tag_skills[crate::rpg::Skill::Explosives.index()]);
        assert_eq!(loaded.skill_points_spent[crate::rpg::Skill::Speech.index()], 12);
        assert_eq!(loaded.perks, vec![Perk::Toughness.id()]);
        assert_eq!(loaded.pending_skill_points, 5);
        assert_eq!(loaded.pending_perks, 1);
        assert!(loaded.char_created);
        assert_eq!(loaded.passed_skill_checks, vec![0x0010_4c4b]);
        assert!((loaded.pos[0] - 1234.5).abs() < 1e-2);
        assert!((loaded.hp - 92.5).abs() < 1e-2);
    }

    #[test]
    fn save_manager_multi_slot_save_list_latest_load_delete() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_savemgr_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        // Initially all 8 slots exist and are empty
        let initial = SaveManager::list_slots(&dir);
        assert_eq!(initial.len(), 8);
        assert!(initial.iter().all(|s| !s.occupied));
        assert!(SaveManager::latest_slot(&dir).is_none());

        let mut rpg1 = RpgState::default();
        rpg1.level = 2;
        rpg1.caps = 120;
        let sd1 = SaveData::from_runtime(
            "GSDocMitchellHouse",
            "WastelandNV",
            [1.0, 2.0, 3.0],
            0.0,
            0.0,
            true,
            15.5,
            &rpg1,
        )
        .with_metadata("SLOT 1", "Doc Mitchell's House", "Ain't That a Kick in the Head", 185, 1_700_000_000);
        SaveManager::save_to_slot(&dir, SaveSlotId::Manual(1), &sd1).unwrap();

        let mut rpg2 = RpgState::default();
        rpg2.level = 3;
        rpg2.caps = 240;
        let sd2 = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [10.0, 20.0, 30.0],
            90.0,
            0.0,
            true,
            16.0,
            &rpg2,
        )
        .with_metadata("AUTOSAVE", "Goodsprings", "Back in the Saddle", 740, 1_700_003_600);
        SaveManager::save_to_slot(&dir, SaveSlotId::Autosave, &sd2).unwrap();

        let latest = SaveManager::latest_slot(&dir).expect("latest slot");
        assert_eq!(latest.slot, SaveSlotId::Autosave);
        assert_eq!(latest.location_name, "Goodsprings");
        assert_eq!(latest.level, 3);
        assert_eq!(latest.caps, 240);
        assert_eq!(latest.play_time_secs, 740);
        assert_eq!(format_play_time(740), "00:12:20");
        assert_eq!(format_unix_timestamp(1_700_003_600), "2023-11-14 23:13");

        let loaded = SaveManager::load_from_slot(&dir, SaveSlotId::Manual(1)).unwrap();
        assert_eq!(loaded.location_name, "Doc Mitchell's House");
        assert_eq!(loaded.play_time_secs, 185);

        SaveManager::delete_slot(&dir, SaveSlotId::Autosave).unwrap();
        let next_latest = SaveManager::latest_slot(&dir).expect("fallback latest");
        assert_eq!(next_latest.slot, SaveSlotId::Manual(1));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_settings_json_roundtrip_and_stepping() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_settings_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        let mut s = UserSettings::default();
        s.lang = "zh".to_string();
        s.step_master_volume(-2); // 100 -> 80
        s.step_music_volume(-3); // 80 -> 50
        s.step_look_sensitivity(2); // 1.0 -> 1.5
        s.step_render_scale(1); // 1.0 -> 0.85
        s.save_to_dir(&dir).unwrap();

        let loaded = UserSettings::load_from_dir(&dir);
        assert_eq!(loaded.lang, "zh");
        assert_eq!(loaded.master_volume, 80);
        assert_eq!(loaded.music_volume, 50);
        assert!((loaded.look_sensitivity - 1.5).abs() < 1e-3);
        assert!((loaded.render_scale - 0.85).abs() < 1e-3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_json_roundtrips_courier_name_and_traits_and_defaults_legacy_saves() {
        let mut rpg = RpgState::default();
        let mut tags = [false; 13];
        tags[3] = true;
        tags[5] = true;
        tags[10] = true;
        rpg.apply_chargen_full(
            [6, 6, 6, 5, 6, 6, 5],
            tags,
            "莫哈韦游侠",
            vec![Trait::WildWasteland, Trait::SmallFrame],
        );

        let sd = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [-68600.0, 2400.0, 8450.0],
            30.0,
            0.0,
            true,
            18.8,
            &rpg,
        );
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("round-trip JSON");
        assert_eq!(parsed.courier_name, "莫哈韦游侠");
        assert_eq!(parsed.traits, vec![0, 5]);

        // Legacy save missing `courier_name`, `traits`, `reputations`, and evil-route fields loads safely
        let legacy = "{\"version\": 2, \"cell_spec\": \"Goodsprings\"}";
        let legacy_parsed = SaveData::from_json(legacy).expect("legacy JSON");
        assert_eq!(legacy_parsed.courier_name, "Courier Six");
        assert!(legacy_parsed.traits.is_empty());
        assert!(legacy_parsed.reputations.is_empty());
    }

    #[test]
    fn save_json_roundtrips_reputations_and_m12_faction_runtime() {
        let mut rpg = RpgState::default();
        rpg.faction_runtime.set_enemy(0x0010_4C7E, 0x0001_B2A4, false, true);
        rpg.faction_runtime.set_membership(0x0010_4C79, 0x0015_EC58, Some(1));
        rpg.faction_runtime.set_membership(0x0010_4C79, 0x0010_4C6E, None);
        rpg.faction_runtime.clear_all(0x0010_4C6D);
        rpg.spawned_refs.insert(0xFF00_0801, 0x0010_4C0C);
        rpg.next_spawn_ref_id = 0xFF00_0802;
        rpg.actor_equipped.insert(0x0010_4C79, vec![0x000E_3778]);
        rpg.reputations
            .insert(crate::director::REPU_GOODSPRINGS_ID, (0.0, 15.0));
        rpg.reputations
            .insert(crate::director::REPU_POWDER_GANGERS_ID, (28.0, 0.0));

        let sd = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [-68600.0, 2400.0, 8450.0],
            30.0,
            0.0,
            true,
            15.0,
            &rpg,
        );
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("round-trip PR13 save JSON");
        assert_eq!(parsed.reputations.len(), 2);

        let esm = empty_esm();
        let restored = parsed.into_rpg_state(&esm);
        assert_eq!(restored.faction_runtime, rpg.faction_runtime);
        assert_eq!(restored.spawned_refs.get(&0xFF00_0801), Some(&0x0010_4C0C));
        assert_eq!(restored.next_spawn_ref_id, 0xFF00_0802);
        assert_eq!(restored.actor_equipped.get(&0x0010_4C79), Some(&vec![0x000E_3778]));
        assert_eq!(
            restored.reputations.get(&crate::director::REPU_GOODSPRINGS_ID),
            Some(&(0.0, 15.0))
        );
        assert_eq!(
            restored.reputations.get(&crate::director::REPU_POWDER_GANGERS_ID),
            Some(&(28.0, 0.0))
        );
    }

    #[test]
    fn phase2_save_v5_world_actors_and_scda_roundtrip() {
        let mut rpg = RpgState::default();
        rpg.fast_travel_enabled = false;
        rpg.pc_can_use_power_armor = true;
        rpg.shown_map_markers.insert(0x0010_82C3);
        rpg.pc_enemy_factions.insert(0x0010_4C6E);
        rpg.player_teammates.insert(0x0010_4E85);
        rpg.world_actors.record(crate::portal::ActorWorldPlacement {
            actor_ref_id: 0x0010_4C67,
            base_id: 0x0010_4C68,
            is_creature: false,
            edid: "GSJoeCobb".into(),
            cell_id: 0x000D_A7E7,
            cell_name: "Goodsprings".into(),
            world_edid: "WastelandNV".into(),
            pos: [-72500.0, 1400.0, 8820.0],
            yaw_rad: 1.25,
            active_pack_id: Some(0x0010_663E),
            is_following_player: false,
            is_dead: false,
            hp: 95.0,
        });

        let sd = SaveData::from_runtime(
            "GSProspectorSaloonInterior",
            "WastelandNV",
            [10.0, 20.0, 30.0],
            90.0,
            0.0,
            true,
            15.5,
            &rpg,
        );
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("v5 JSON parse");
        assert_eq!(parsed.version, SAVE_FORMAT_VERSION);
        assert!(!parsed.fast_travel_enabled);
        assert!(parsed.pc_can_use_power_armor);
        assert_eq!(parsed.shown_map_markers, vec![0x0010_82C3]);
        assert_eq!(parsed.pc_enemy_factions, vec![0x0010_4C6E]);
        assert_eq!(parsed.player_teammates, vec![0x0010_4E85]);
        assert_eq!(parsed.world_actors.len(), 1);

        let esm = EsmIndex::from_parts(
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
        let restored = parsed.into_rpg_state(&esm);
        assert!(!restored.fast_travel_enabled);
        assert!(restored.pc_can_use_power_armor);
        assert!(restored.shown_map_markers.contains(&0x0010_82C3));
        assert!(restored.pc_enemy_factions.contains(&0x0010_4C6E));
        assert!(restored.player_teammates.contains(&0x0010_4E85));
        let pl = restored.world_actors.get(0x0010_4C67).expect("Joe Cobb placement");
        assert_eq!(pl.cell_name, "Goodsprings");
        assert_eq!(pl.active_pack_id, Some(0x0010_663E));
        assert!((pl.hp - 95.0).abs() < 1e-3);
    }

    #[test]
    fn phase4_save_v7_world_map_and_companions_roundtrip() {
        let esm = EsmIndex::from_parts(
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
        let mut rpg = RpgState::default();
        rpg.visible_map_markers.insert(0x000C_DF46);
        rpg.discovered_map_markers.insert(0x000C_DF46);
        rpg.discovered_map_markers.insert(0x0009_289B);
        rpg.companions.active.push(CompanionState {
            ref_id: 0x0017_32D1,
            base_id: 0x0010_C769,
            edid: "EDE1Ref".into(),
            name: "ED-E".into(),
            is_non_humanoid: true,
            home_cell_id: 0x000D_70E2,
            home_cell_name: "PrimmNashResidence".into(),
            home_world_edid: "WastelandNV".into(),
            home_pos: [2093.0, 1576.0, 7751.0],
            stance_wait: false,
            prefer_melee: false,
            aggressive: true,
            follow_close: true,
            inventory: vec![InventoryItem {
                form_id: 0x000E_3778,
                count: 1,
                condition: 88.5,
            }],
            equipped_weapon: Some(0x000E_3778),
            equipped_armor: None,
            hp: 195.0,
            max_hp: 220.0,
            limb_conditions: [100.0, 90.0, 100.0, 100.0, 100.0, 100.0],
            unconscious_timer: 0.0,
        });

        let sd = SaveData::from_runtime(
            "-14,-13",
            "WastelandNV",
            [-56752.0, -52992.0, 5824.0],
            45.0,
            0.0,
            true,
            11.0,
            &rpg,
        );
        assert!(sd.version >= 7);
        assert_eq!(sd.version, SAVE_FORMAT_VERSION);
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("v7+ JSON parse");
        assert_eq!(parsed.version, SAVE_FORMAT_VERSION);
        assert_eq!(parsed.discovered_map_markers, vec![0x0009_289B, 0x000C_DF46]);
        assert_eq!(parsed.companions.len(), 1);
        assert_eq!(parsed.companions[0].name, "ED-E");
        assert!(parsed.companions[0].follow_close);

        let restored = parsed.into_rpg_state(&esm);
        assert!(restored.discovered_map_markers.contains(&0x000C_DF46));
        assert!(restored.discovered_map_markers.contains(&0x0009_289B));
        let ede = restored.companions.get(0x0017_32D1).expect("ED-E restored");
        assert_eq!(ede.home_cell_name, "PrimmNashResidence");
        assert_eq!(ede.inventory.len(), 1);
        assert!((ede.hp - 195.0).abs() < 0.1);
    }

    #[test]
    fn stage1_save_v8_ownership_transforms_ash_and_pickpocket_roundtrip() {
        let esm = EsmIndex::from_parts(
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
        let mut rpg = RpgState::default();
        rpg.ref_ownership_overrides.insert(0x0010_6001, Some(0x0000_0014));
        rpg.ref_ownership_overrides.insert(0x0010_6002, None);
        rpg.cell_ownership_overrides.insert(0x0010_0010, Some(0x0000_0014));
        rpg.cell_public_overrides.insert(0x0010_0010, true);
        rpg.ref_scales.insert(0x0010_4C0F, 1.35);
        rpg.ref_angles.insert(0x0010_4C0F, [10.0, 0.0, 180.0]);
        rpg.ash_piles.insert(0x0010_4C68, 2);
        rpg.pickpocket_caught_refs.insert(0x0010_4C79);
        rpg.actor_combat_styles.insert(0x0010_4C68, 0x0002_A110);
        rpg.actor_alphas.insert(0x0010_4C0F, 0.45);
        rpg.actor_full_names
            .insert(0x0010_4C0F, "Doc Mitchell (Renamed)".into());
        rpg.map_all_visible = true;
        rpg.map_all_reachable = true;
        rpg.stolen_items_count = 3;

        let sd = SaveData::from_runtime(
            "GSGeneralStore",
            "WastelandNV",
            [120.0, 240.0, 10.0],
            90.0,
            0.0,
            true,
            13.5,
            &rpg,
        );
        assert_eq!(sd.version, SAVE_FORMAT_VERSION);
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("v9 JSON parse");
        let restored = parsed.into_rpg_state(&esm);

        assert_eq!(
            restored.ref_ownership_overrides.get(&0x0010_6001),
            Some(&Some(0x0000_0014))
        );
        assert_eq!(restored.ref_ownership_overrides.get(&0x0010_6002), Some(&None));
        assert_eq!(restored.cell_public_overrides.get(&0x0010_0010), Some(&true));
        assert!((restored.ref_scales[&0x0010_4C0F] - 1.35).abs() < 0.01);
        assert!((restored.ref_angles[&0x0010_4C0F][2] - 180.0).abs() < 0.1);
        assert_eq!(restored.ash_piles.get(&0x0010_4C68), Some(&2));
        assert!(restored.pickpocket_caught_refs.contains(&0x0010_4C79));
        assert_eq!(restored.actor_combat_styles.get(&0x0010_4C68), Some(&0x0002_A110));
        assert!((restored.actor_alphas[&0x0010_4C0F] - 0.45).abs() < 0.01);
        assert_eq!(
            restored.actor_full_names.get(&0x0010_4C0F).map(String::as_str),
            Some("Doc Mitchell (Renamed)")
        );
        assert!(restored.map_all_visible);
        assert!(restored.map_all_reachable);
        assert_eq!(restored.stolen_items_count, 3);
    }

    #[test]
    fn stage2_save_v9_mods_ammo_disguise_hardcore_roundtrip() {
        let esm = EsmIndex::from_parts(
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
        let mut rpg = RpgState::default();
        rpg.is_hardcore = true;
        rpg.dehydration_h2o = 315.5;
        rpg.starvation_fod = 240.0;
        rpg.sleep_deprivation_slp = 420.25;
        rpg.installed_weapon_mods
            .insert(0x0007_EA24, vec![0x000E_EED8, 0x000E_EED7]);
        rpg.selected_ammo_by_weapon.insert(0x0007_EA24, 0x0014_0A9F);
        rpg.active_disguise_faction_id = Some(0x0010_1F42);
        rpg.disguise_blown = true;

        let sd = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [0.0; 3],
            0.0,
            0.0,
            true,
            14.0,
            &rpg,
        );
        assert_eq!(sd.version, SAVE_FORMAT_VERSION);
        assert!(sd.version >= 9);
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("v9 parse");
        let restored = parsed.into_rpg_state(&esm);
        assert!(restored.is_hardcore);
        assert!((restored.dehydration_h2o - 315.5).abs() < 0.05);
        assert!((restored.starvation_fod - 240.0).abs() < 0.05);
        assert!((restored.sleep_deprivation_slp - 420.25).abs() < 0.05);
        assert_eq!(
            restored.installed_weapon_mods.get(&0x0007_EA24),
            Some(&vec![0x000E_EED8, 0x000E_EED7])
        );
        assert_eq!(
            restored.selected_ammo_by_weapon.get(&0x0007_EA24),
            Some(&0x0014_0A9F)
        );
        assert_eq!(restored.active_disguise_faction_id, Some(0x0010_1F42));
        assert!(restored.disguise_blown);
    }

    #[test]
    fn save_v10_roundtrip_minigames_and_v9_compat() {
        let esm = EsmIndex::from_parts(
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
        let mut rpg = RpgState::new_game(&esm);
        rpg.caravan_wins = 7;
        rpg.caravan_losses = 2;
        rpg.caravan_deck_ids = vec![0x0016_6F60, 0x0016_6F61, 0x0016_6F5F];
        rpg.casino_standings.insert(
            0x0014_4C3F,
            CasinoStanding {
                chips: 1250,
                net_winnings: 10_000,
                highest_comp_tier: 4,
                banned: true,
            },
        );
        let sd = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [1.0, 2.0, 3.0],
            45.0,
            0.0,
            true,
            12.0,
            &rpg,
        );
        assert_eq!(sd.version, SAVE_FORMAT_VERSION);
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("v10 parse");
        let restored = parsed.into_rpg_state(&esm);
        assert_eq!(restored.caravan_wins, 7);
        assert_eq!(restored.caravan_losses, 2);
        assert_eq!(restored.caravan_deck_ids, vec![0x0016_6F60, 0x0016_6F61, 0x0016_6F5F]);
        let st = restored.casino_standings[&0x0014_4C3F];
        assert_eq!(st.chips, 1250);
        assert_eq!(st.net_winnings, 10_000);
        assert_eq!(st.highest_comp_tier, 4);
        assert!(st.banned);

        // Simulate legacy v9 JSON lacking v10/v11 fields
        let legacy_json = json
            .replace(&format!("\"version\": {SAVE_FORMAT_VERSION}"), "\"version\": 9")
            .replace("\"caravan_wins\":", "\"_old_cw\":")
            .replace("\"casino_standings\":", "\"_old_cs\":")
            .replace("\"total_game_hours\":", "\"_old_tgh\":")
            .replace("\"enabled_refs\":", "\"_old_er\":");
        let legacy = SaveData::from_json(&legacy_json).expect("legacy v9 parse");
        assert_eq!(legacy.version, 9);
        assert_eq!(legacy.caravan_wins, 0);
        assert!(legacy.casino_standings.is_empty());
        assert!(legacy.enabled_refs.is_empty());
        assert!(legacy.cell_last_visited_hours.is_empty());
    }

    #[test]
    fn save_data_v11_roundtrip_and_v10_compat() {
        let esm = EsmIndex::from_parts(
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
        let mut rpg = RpgState::new_game(&esm);
        rpg.enabled_refs.insert(0x0010_0001);
        rpg.disabled_refs.insert(0x0010_0002);
        rpg.total_game_hours = 123.5;
        rpg.cell_last_visited_hours.insert(0x000A_0001, 100.25);
        rpg.cell_cleared_hours.insert(0x000A_0002, 50.0);
        rpg.looted_containers.insert(0x000B_0001, (0x000A_0001, 0x000C_0001, 99.0));
        rpg.dead_respawnable_actors
            .insert(0x000D_0001, (0x000A_0001, 0x000E_0001, true, 98.5));

        let sd = SaveData::from_runtime(
            "GSDocMitchellHouse",
            "WastelandNV",
            [1.0, 2.0, 3.0],
            45.0,
            0.0,
            true,
            15.5,
            &rpg,
        );
        assert_eq!(sd.version, SAVE_FORMAT_VERSION);
        let json = sd.to_json();
        let parsed = SaveData::from_json(&json).expect("v11 parse");
        let restored = parsed.into_rpg_state(&esm);
        assert!(restored.enabled_refs.contains(&0x0010_0001));
        assert!(restored.disabled_refs.contains(&0x0010_0002));
        assert!((restored.total_game_hours - 123.5).abs() < 1e-4);
        assert!((restored.cell_last_visited_hours[&0x000A_0001] - 100.25).abs() < 1e-4);
        assert!((restored.cell_cleared_hours[&0x000A_0002] - 50.0).abs() < 1e-4);
        assert_eq!(
            restored.looted_containers[&0x000B_0001],
            (0x000A_0001, 0x000C_0001, 99.0)
        );
        assert_eq!(
            restored.dead_respawnable_actors[&0x000D_0001],
            (0x000A_0001, 0x000E_0001, true, 98.5)
        );

        let v10_json = json
            .replace(&format!("\"version\": {SAVE_FORMAT_VERSION}"), "\"version\": 10")
            .replace("\"total_game_hours\":", "\"_old_tgh\":")
            .replace("\"enabled_refs\":", "\"_old_er\":")
            .replace("\"cell_last_visited_hours\":", "\"_old_clv\":")
            .replace("\"cell_cleared_hours\":", "\"_old_cch\":")
            .replace("\"looted_containers\":", "\"_old_lc\":")
            .replace("\"dead_respawnable_actors\":", "\"_old_dra\":");
        let v10 = SaveData::from_json(&v10_json).expect("v10 compat parse");
        assert_eq!(v10.version, 10);
        assert!((v10.total_game_hours - 15.5).abs() < 1e-3);
        assert!(v10.enabled_refs.is_empty());
        assert!(v10.looted_containers.is_empty());
    }
}
