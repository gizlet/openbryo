//! Milestone M12: data-driven combat rules shared by NPC AI, player shots and script opcodes.
//!
//! - Death / essential pipeline (`Kill`, lethal hits, `Resurrect`) with kill XP, karma and
//!   `OnDeath` queueing.
//! - Faction / aggression driven hostility ([`CombatEnv`]).
//! - NPC weapon damage, spread and fire rate from `WEAP::DATA`/`DNAM` + skill `GMST`s.
//!
//! Every tunable here is either an ESM field or a `GMST` confirmed present in `FalloutNV.esm`
//! (defaults below are the `FalloutNV.esm` values, used only when the index lacks the setting,
//! e.g. synthetic unit-test indexes).

use std::collections::HashSet;

use openbryo_formats::esm::{EsmIndex, WeaponRecord, AV_UNARMED};
use openbryo_formats::factions::{
    aggression_attacks, reaction_toward_player, ActorBaseProfile, FactionRuntime, REACTION_ALLY,
    REACTION_FRIEND,
};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::radiant::RadiantAiState;
use crate::scene::Scene;
use openbryo_formats::esm::{ActorConditionState, WorldSnapshot};
use std::collections::HashMap;
use crate::rpg::{ActorAiState, ActorRuntime, RpgState};
use crate::script::PLAYER_REF_ID;

/// Seconds an essential actor stays unconscious after reaching `0` health.
///
/// `FalloutNV.esm` overrides no essential-recovery `GMST`, so this reuses the engine's companion
/// knock-out duration (`companion::COMPANION_UNCONSCIOUS_DURATION`).
pub const ESSENTIAL_UNCONSCIOUS_SECS: f32 = crate::companion::COMPANION_UNCONSCIOUS_DURATION;

/// Fraction of max health an essential actor recovers with when getting back up
/// (same convention as `CompanionManager::step_unconscious`).
pub const ESSENTIAL_RECOVER_HEALTH_FRAC: f32 = 0.5;

/// `script_locals` slot written by `SetEssential` (`0xFF03`).
pub const SET_ESSENTIAL_SLOT: u16 = 0xFF03;
/// `script_locals` slot mirrored for `GetUnconscious` / `SetUnconscious` (`0xFF15`).
pub const UNCONSCIOUS_SLOT: u16 = 0xFF15;

/// Read a float `GMST` with the `FalloutNV.esm` value as fallback.
#[inline]
pub fn gmst_f(esm: Option<&EsmIndex>, name: &str, fnv_value: f32) -> f32 {
    esm.map(|e| e.gmst_float(name, fnv_value)).unwrap_or(fnv_value)
}

/// Read an integer `GMST` with the `FalloutNV.esm` value as fallback.
#[inline]
pub fn gmst_i(esm: Option<&EsmIndex>, name: &str, fnv_value: i32) -> i32 {
    esm.map(|e| e.gmst_int(name, fnv_value)).unwrap_or(fnv_value)
}

/// Template-resolved base profile of a scene actor.
pub fn actor_profile(esm: Option<&EsmIndex>, actor: &ActorInstance) -> Option<ActorBaseProfile> {
    esm.and_then(|e| e.actor_base_profile(actor.base_id))
}

/// `true` when the actor cannot die: `SetEssential` override, else `ACBS` essential, plus
/// companions outside Hardcore mode (FNV companions are essential unless Hardcore).
pub fn actor_is_essential(esm: Option<&EsmIndex>, rpg: &RpgState, actor: &ActorInstance) -> bool {
    // `SetEssential` targets the base object in the GECK; honor both ref and base overrides.
    for key in [actor.form_id, actor.base_id] {
        if let Some(&v) = rpg.script_locals.get(&(key, SET_ESSENTIAL_SLOT)) {
            return v != 0.0;
        }
    }
    if rpg.companions.is_companion(actor.form_id) && !rpg.is_hardcore {
        return true;
    }
    match actor_profile(esm, actor) {
        Some(p) => p.is_essential(),
        // Without an index, fall back to the live snapshot built from the ESM each tick.
        None => rpg.world_snapshot.actors.get(&actor.form_id).map(|s| s.essential).unwrap_or(false),
    }
}

/// Effective level of a scene actor (PC-level-mult aware).
pub fn actor_level(esm: Option<&EsmIndex>, rpg: &RpgState, actor: &ActorInstance) -> u32 {
    actor_profile(esm, actor)
        .map(|p| p.effective_level(rpg.level.max(1)))
        .or_else(|| rpg.world_snapshot.actors.get(&actor.form_id).map(|s| s.level).filter(|&l| l > 0))
        .unwrap_or(1)
}

/// Maximum health of an actor from data:
/// - creatures: `CREA::DATA` health;
/// - NPCs: `NPC_::DATA` base health + `END x fAVDNPCHealthEnduranceMult` + `level x fAVDNPCHealthLevelMult`.
pub fn actor_max_health(esm: Option<&EsmIndex>, profile: &ActorBaseProfile, pc_level: u32) -> f32 {
    if profile.is_creature {
        return profile.base_health.max(1) as f32;
    }
    let end = profile.stats.special[2] as f32;
    let lvl = profile.effective_level(pc_level) as f32;
    let end_mult = gmst_f(esm, "fAVDNPCHealthEnduranceMult", 5.0);
    let lvl_mult = gmst_f(esm, "fAVDNPCHealthLevelMult", 5.0);
    (profile.base_health.max(1) as f32 + end * end_mult + lvl * lvl_mult).max(1.0)
}

/// Kill XP for a victim of effective `level` from the `iXPLevelKill*` thresholds and
/// `iXPRewardKillOpponent*` rewards.
pub fn kill_xp_reward(esm: Option<&EsmIndex>, level: u32, is_creature: bool) -> u32 {
    let lv = level as i32;
    let (vh, h, avg, easy) = if is_creature {
        (
            gmst_i(esm, "iXPLevelKillCreatureVeryHard", 12),
            gmst_i(esm, "iXPLevelKillCreatureHard", 9),
            gmst_i(esm, "iXPLevelKillCreatureAverage", 6),
            gmst_i(esm, "iXPLevelKillCreatureEasy", 3),
        )
    } else {
        (
            gmst_i(esm, "iXPLevelKillNPCVeryHard", 13),
            gmst_i(esm, "iXPLevelKillNPCHard", 10),
            gmst_i(esm, "iXPLevelKillNPCAverage", 7),
            gmst_i(esm, "iXPLevelKillNPCEasy", 1),
        )
    };
    let reward = if lv >= vh {
        gmst_i(esm, "iXPRewardKillOpponentVeryHard", 50)
    } else if lv >= h {
        gmst_i(esm, "iXPRewardKillOpponentHard", 25)
    } else if lv >= avg {
        gmst_i(esm, "iXPRewardKillOpponentAverage", 10)
    } else if lv >= easy {
        gmst_i(esm, "iXPRewardKillOpponentEasy", 5)
    } else {
        gmst_i(esm, "iXPRewardKillOpponentVeryEasy", 1)
    };
    reward.max(0) as u32
}

/// One actor death awaiting `Begin OnDeath` dispatch by the `ScriptDirector`.
#[derive(Clone, Debug, PartialEq)]
pub struct ActorDeathEvent {
    pub victim_ref: u32,
    pub victim_base: u32,
    pub killer_ref: u32,
    pub is_creature: bool,
    pub xp_awarded: u32,
    pub karma_delta: f32,
    pub level_up_toast: Option<String>,
}

/// Result of applying lethal damage (or `Kill`) to an actor.
#[derive(Clone, Debug, PartialEq)]
pub enum LethalOutcome {
    Killed(ActorDeathEvent),
    /// Essential actor (or non-Hardcore companion) knocked unconscious instead of dying.
    Unconscious,
    /// Actor was already dead / inactive.
    Ignored,
}

/// `true` when `killer_ref` is the player or a player teammate (whose kills reward the player).
pub fn is_player_side(rpg: &RpgState, killer_ref: u32) -> bool {
    killer_ref == PLAYER_REF_ID
        || rpg.player_teammates.contains(&killer_ref)
        || rpg.companions.is_companion(killer_ref)
}

/// Knock an actor unconscious (essential pipeline / `SetUnconscious`).
pub fn knock_unconscious(rpg: &mut RpgState, actor: &ActorInstance, rt: &mut ActorRuntime, secs: f32) {
    rt.hp = rt.hp.max(1.0);
    rt.unconscious_timer = secs.max(0.1);
    rt.knocked_timer = rt.knocked_timer.max(secs.max(0.1) + 0.6);
    rt.attack_cooldown = rt.attack_cooldown.max(1.0);
    rpg.script_locals.insert((actor.form_id, UNCONSCIOUS_SLOT), 1.0);
    if let Some(comp) = rpg.companions.get_mut(actor.form_id) {
        comp.hp = 1.0;
        comp.unconscious_timer = secs;
    }
}

/// Apply lethal damage from `killer_ref` (or the `Kill` opcode) honoring essential flags.
pub fn apply_lethal(
    esm: Option<&EsmIndex>,
    rpg: &mut RpgState,
    actor: &ActorInstance,
    rt: &mut ActorRuntime,
    killer_ref: u32,
) -> LethalOutcome {
    if matches!(rt.state, ActorAiState::Dead) {
        return LethalOutcome::Ignored;
    }
    if actor_is_essential(esm, rpg, actor) {
        knock_unconscious(rpg, actor, rt, ESSENTIAL_UNCONSCIOUS_SECS);
        return LethalOutcome::Unconscious;
    }
    LethalOutcome::Killed(mark_actor_dead(esm, rpg, actor, rt, killer_ref))
}

/// Transition an actor to `Dead`, recording killer, kill XP, karma and queueing `OnDeath`.
pub fn mark_actor_dead(
    esm: Option<&EsmIndex>,
    rpg: &mut RpgState,
    actor: &ActorInstance,
    rt: &mut ActorRuntime,
    killer_ref: u32,
) -> ActorDeathEvent {
    rt.state = ActorAiState::Dead;
    rt.hp = 0.0;
    rt.hostile = false;
    rt.following_player = false;
    rt.death_anim_time = 0.0;
    rt.unconscious_timer = 0.0;
    rt.combat_target = None;
    rpg.script_locals.remove(&(actor.form_id, UNCONSCIOUS_SLOT));
    rpg.dead_actors.insert(actor.form_id);
    rpg.dead_ref_bases.insert(actor.form_id, actor.base_id);
    rpg.record_actor_killer(actor.form_id, actor.base_id, killer_ref);
    if rpg.companions.is_companion(actor.form_id) {
        rpg.companions.dismiss(actor.form_id);
    }
    rpg.player_teammates.remove(&actor.form_id);

    let mut xp_awarded = 0;
    let mut level_up_toast = None;
    let mut karma_delta = 0.0;
    if is_player_side(rpg, killer_ref) && killer_ref != actor.form_id {
        let lvl = actor_level(esm, rpg, actor);
        xp_awarded = kill_xp_reward(esm, lvl, actor.is_creature);
        if xp_awarded > 0 {
            level_up_toast = rpg.award_xp(xp_awarded);
        }
    }
    if killer_ref == PLAYER_REF_ID {
        // Killing an evil actor (ACBS karma in the FNV "Evil" band, <= -250) grants
        // `fKarmaModKillingEvilActor`. No GMST covers killing good actors, so none is applied.
        let victim_karma = actor_profile(esm, actor)
            .map(|p| p.stats.karma)
            .or_else(|| rpg.world_snapshot.actors.get(&actor.form_id).map(|s| s.karma))
            .unwrap_or(0.0);
        if victim_karma <= -250.0 {
            karma_delta = gmst_f(esm, "fKarmaModKillingEvilActor", 100.0);
            let key = (PLAYER_REF_ID, 0xFF20);
            let cur = *rpg.script_locals.get(&key).unwrap_or(&0.0);
            rpg.script_locals.insert(key, (cur + karma_delta).clamp(-1000.0, 1000.0));
        }
    }
    let ev = ActorDeathEvent {
        victim_ref: actor.form_id,
        victim_base: actor.base_id,
        killer_ref,
        is_creature: actor.is_creature,
        xp_awarded,
        karma_delta,
        level_up_toast,
    };
    rpg.pending_deaths.push(ev.clone());
    ev
}

/// `Kill` on an actor that is not loaded in the current scene: honors `ACBS` / `SetEssential`
/// essential flags, records the death, killer, kill XP and queues `OnDeath`.
pub fn kill_unloaded(esm: &EsmIndex, rpg: &mut RpgState, victim: u32, victim_base: u32, killer: u32) -> bool {
    if rpg.dead_actors.contains(&victim) {
        return false;
    }
    let profile = esm.actor_base_profile(victim_base);
    let essential_override = [victim, victim_base]
        .iter()
        .find_map(|k| rpg.script_locals.get(&(*k, SET_ESSENTIAL_SLOT)).copied());
    let essential = match essential_override {
        Some(v) => v != 0.0,
        None => profile.map(|p| p.is_essential()).unwrap_or(false),
    };
    if essential {
        rpg.script_locals.insert((victim, UNCONSCIOUS_SLOT), 1.0);
        return false;
    }
    rpg.dead_actors.insert(victim);
    if victim_base != 0 {
        rpg.dead_ref_bases.insert(victim, victim_base);
    }
    rpg.record_actor_killer(victim, victim_base, killer);
    if let Some(p) = rpg.world_actors.placements.get_mut(&victim) {
        p.is_dead = true;
        p.hp = 0.0;
    }
    let mut xp_awarded = 0;
    let mut level_up_toast = None;
    if is_player_side(rpg, killer) {
        let lvl = profile.map(|p| p.effective_level(rpg.level.max(1))).unwrap_or(1);
        xp_awarded = kill_xp_reward(Some(esm), lvl, profile.map(|p| p.is_creature).unwrap_or(false));
        if xp_awarded > 0 {
            level_up_toast = rpg.award_xp(xp_awarded);
        }
    }
    rpg.pending_deaths.push(ActorDeathEvent {
        victim_ref: victim,
        victim_base,
        killer_ref: killer,
        is_creature: profile.map(|p| p.is_creature).unwrap_or(false),
        xp_awarded,
        karma_delta: 0.0,
        level_up_toast,
    });
    true
}

/// `Resurrect`: bring a dead actor back with full health.
pub fn resurrect_actor(rpg: &mut RpgState, actor: &ActorInstance, rt: &mut ActorRuntime) {
    rpg.dead_actors.remove(&actor.form_id);
    rpg.dead_ref_bases.remove(&actor.form_id);
    rpg.actor_killers.remove(&actor.form_id);
    rpg.dismembered_actors.remove(&actor.form_id);
    rpg.ash_piles.remove(&actor.form_id);
    rpg.script_locals.remove(&(actor.form_id, UNCONSCIOUS_SLOT));
    rt.state = ActorAiState::Idle;
    rt.hp = rt.max_hp.max(1.0);
    rt.hostile = false;
    rt.combat_target = None;
    rt.death_pitch = 0.0;
    rt.death_roll = 0.0;
    rt.death_target_pitch = 0.0;
    rt.death_target_roll = 0.0;
    rt.death_anim_time = 0.0;
    rt.unconscious_timer = 0.0;
    rt.knocked_timer = 0.0;
    rt.limb_conditions = [100.0; 6];
    rt.dismembered_mask = 0;
    rt.ash_pile_kind = 0;
    rt.update_aabb_public(actor);
}

/// Per-actor combat inputs resolved once per AI tick.
#[derive(Clone, Debug, Default)]
pub struct ActorCombatProfile {
    pub factions: Vec<(u32, i8)>,
    pub aggression: u8,
    pub confidence: u8,
    pub assistance: u8,
    /// Governing combat skill for the equipped weapon (NPC `DNAM` skill or `CREA` combat skill).
    pub weapon_skill: f32,
    /// `S.P.E.C.I.A.L.` (`[5; 7]` when the ESM lacks stats).
    pub special: [u8; 7],
    pub unarmed_skill: f32,
    pub is_teammate: bool,
}

/// Faction / aggression / weapon context shared by every actor during one AI tick.
#[derive(Clone, Default)]
pub struct CombatEnv<'a> {
    pub esm: Option<&'a EsmIndex>,
    pub factions: FactionRuntime,
    pub pc_enemy_factions: HashSet<u32>,
    pub player_factions: Vec<(u32, i8)>,
    pub profiles: Vec<ActorCombatProfile>,
    /// Per-actor "detects the player" flags from the perception snapshot (`None` = unknown,
    /// fall back to line of sight within `fSneakMaxDistance`).
    pub detects_player: Vec<Option<bool>>,
    /// Deterministic xorshift state for to-hit rolls.
    pub rng: u64,
    pub pc_level: u32,
}

impl<'a> CombatEnv<'a> {
    /// Build from ESM + live `RpgState` (runtime factions, `pc_enemy_factions`, teammates).
    pub fn new(esm: Option<&'a EsmIndex>, rpg: &RpgState, actors: &[ActorInstance]) -> Self {
        let profiles = actors
            .iter()
            .map(|a| build_profile(esm, &rpg.faction_runtime, a, rpg))
            .collect();
        let detects_player = actors
            .iter()
            .map(|a| rpg.world_snapshot.actors.get(&a.form_id).map(|s| s.detects_player))
            .collect();
        Self {
            esm,
            factions: rpg.faction_runtime.clone(),
            pc_enemy_factions: rpg.pc_enemy_factions.clone(),
            player_factions: player_factions_with_disguise(rpg),
            profiles,
            detects_player,
            rng: rpg.combat_rng_seed(),
            pc_level: rpg.level.max(1),
        }
    }

    /// Build without runtime game state (unit tests / legacy wrappers).
    pub fn without_rpg(esm: Option<&'a EsmIndex>, actors: &[ActorInstance]) -> Self {
        let rpg = RpgState::default();
        let mut env = Self::new(esm, &rpg, actors);
        env.rng = 0x9E37_79B9_7F4A_7C15;
        env
    }

    pub fn profile(&self, idx: usize) -> ActorCombatProfile {
        self.profiles.get(idx).cloned().unwrap_or_default()
    }

    /// Faction-model decision: does actor `idx` initiate combat with the player on detection?
    pub fn attacks_player(&self, idx: usize) -> bool {
        let Some(p) = self.profiles.get(idx) else {
            return false;
        };
        if p.is_teammate {
            return false;
        }
        let reaction = reaction_toward_player(
            &self.factions,
            self.esm,
            &p.factions,
            &self.player_factions,
            &self.pc_enemy_factions,
        );
        aggression_attacks(p.aggression, reaction)
    }

    /// Faction-model decision: does actor `i` initiate combat with actor `j`?
    pub fn attacks_actor(&self, i: usize, j: usize) -> bool {
        let (Some(a), Some(b)) = (self.profiles.get(i), self.profiles.get(j)) else {
            return false;
        };
        if a.is_teammate && b.is_teammate {
            return false;
        }
        let reaction = self.factions.reaction_between(self.esm, &a.factions, &b.factions);
        aggression_attacks(a.aggression, reaction)
    }

    /// `AIDT` assistance: does `helper` defend `victim` (`1` = allies, `2` = allies and friends)?
    pub fn assists(&self, helper: usize, victim: usize) -> bool {
        let (Some(h), Some(v)) = (self.profiles.get(helper), self.profiles.get(victim)) else {
            return false;
        };
        if h.assistance == 0 {
            return false;
        }
        let r = self.factions.reaction_between(self.esm, &h.factions, &v.factions);
        r == REACTION_ALLY || (h.assistance >= 2 && r == REACTION_FRIEND)
    }

    /// Uniform `[0, 1)` from the deterministic combat RNG.
    pub fn next_unit(&mut self) -> f32 {
        let mut x = self.rng.max(1);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        ((x >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

fn build_profile(
    esm: Option<&EsmIndex>,
    factions_rt: &FactionRuntime,
    actor: &ActorInstance,
    rpg: &RpgState,
) -> ActorCombatProfile {
    let base = esm.and_then(|e| e.actor_base_profile(actor.base_id));
    let base_factions = esm.map(|e| e.actor_base_factions(actor.base_id)).unwrap_or_default();
    let factions = factions_rt.effective_factions(actor.form_id, &base_factions);
    let av = |idx: u32| rpg.script_locals.get(&(actor.form_id, 0x8000 | idx as u16)).copied();
    let (aggr, conf, assist, special, skills, combat_skill, parsed) = match base {
        Some(p) => (
            p.aggression,
            p.stats.confidence,
            p.stats.assistance,
            p.stats.special,
            p.stats.skills,
            p.stats.combat_skill,
            p.stats.parsed,
        ),
        None => (0, 2, 0, [5; 7], [0; 14], 0, false),
    };
    let weapon = actor.equipped_weapon_id.and_then(|w| esm.and_then(|e| e.weapons.get(&w)));
    let weapon_skill = if actor.is_creature {
        combat_skill as f32
    } else {
        let skill_av = weapon.map(|w| w.governing_skill_av()).unwrap_or(AV_UNARMED);
        av(skill_av)
            .unwrap_or(if parsed {
                skills[(skill_av - 32).min(13) as usize] as f32
            } else {
                0.0
            })
    };
    let unarmed_skill = av(AV_UNARMED).unwrap_or(skills[13] as f32);
    ActorCombatProfile {
        factions,
        aggression: av(0).map(|v| v.clamp(0.0, 3.0) as u8).unwrap_or(aggr),
        confidence: av(1).map(|v| v.clamp(0.0, 4.0) as u8).unwrap_or(conf),
        assistance: av(57).map(|v| v.clamp(0.0, 2.0) as u8).unwrap_or(assist),
        weapon_skill,
        special,
        unarmed_skill,
        is_teammate: rpg.player_teammates.contains(&actor.form_id)
            || rpg.companions.is_companion(actor.form_id),
    }
}

/// Player memberships: `PlayerFaction`, runtime edits, plus an intact faction disguise
/// (FNV faction armor makes its wearer read as a member of that faction until seen through).
pub fn player_factions_with_disguise(rpg: &RpgState) -> Vec<(u32, i8)> {
    let mut f = rpg.faction_runtime.player_factions(PLAYER_REF_ID);
    if let Some(d) = rpg.active_disguise_faction_id.filter(|_| !rpg.disguise_blown) {
        if !f.iter().any(|(x, _)| *x == d) {
            f.push((d, 0));
        }
    }
    f
}

/// Collider line of sight between two eye points (`true` when nothing blocks the segment).
pub fn has_los(collider: &crate::physics::SpatialCollider, from: Vec3, to: Vec3) -> bool {
    let dv = to.sub(from);
    let dl = dv.length();
    if dl < 1.0 {
        return true;
    }
    collider
        .raycast_distance(from, dv.scale(1.0 / dl), (dl - 24.0).max(1.0))
        .map(|wd| wd >= dl - 26.0)
        .unwrap_or(true)
}

/// Eye point of a scene actor.
pub fn actor_eye(actor: &ActorInstance, rt: &ActorRuntime) -> Vec3 {
    Vec3::new(rt.pos.x, rt.pos.y, rt.pos.z + (actor.local_height * 0.82).max(40.0))
}

/// Per-observer player detection (`GetDetected`):
/// - not sneaking: line of sight within `fSneakMaxDistance` (x `fSneakExteriorDistanceMult` outdoors);
/// - sneaking: the light + noise + facing stealth model restricted to this observer.
#[allow(clippy::too_many_arguments)]
pub fn observer_detects_player(
    esm: &EsmIndex,
    rpg: &RpgState,
    scene: &Scene,
    actor: &ActorInstance,
    rt: &ActorRuntime,
    player_pos: Vec3,
    los: bool,
) -> bool {
    if !rt.is_alive_active() || rt.unconscious_timer > 0.0 {
        return false;
    }
    let mut max_d = gmst_f(Some(esm), "fSneakMaxDistance", 2500.0);
    if !scene.is_interior {
        max_d *= gmst_f(Some(esm), "fSneakExteriorDistanceMult", 2.0);
    }
    let d = player_pos.sub(rt.pos).length();
    if d > max_d {
        return false;
    }
    if !rpg.player_sneaking {
        return los;
    }
    let peye = Vec3::new(player_pos.x, player_pos.y, player_pos.z + crate::physics::PLAYER_CROUCH_EYE);
    let ev = crate::rpg::evaluate_stealth(&crate::rpg::StealthQuery {
        crouching: true,
        player_pos,
        player_eye: peye,
        sneak_skill: rpg.skill(crate::rpg::Skill::Sneak),
        game_hour: rpg.game_hour,
        is_interior: scene.is_interior,
        pipboy_light_on: false,
        movement: crate::rpg::StealthMovementKind::SneakWalk,
        equipped_armor_weight: rpg.equipped_armor_weight(esm),
        noise_events: &rpg.active_noise_events,
        gmst: &rpg.gmst,
        esm: Some(esm),
        actors: std::slice::from_ref(actor),
        runtimes: std::slice::from_ref(rt),
        collider: &scene.collider,
    });
    // Witness evaluation applies to non-hostile observers too: force threat semantics off/on by state.
    !matches!(ev.state, crate::rpg::StealthState::Hidden | crate::rpg::StealthState::Standing)
}

/// Build the live world snapshot consumed by `CTDA` evaluation and script opcodes.
///
/// Line of sight / detection are recomputed only when `refresh_perception` (4 Hz `GameMode`
/// tick); other frames reuse `prev`'s perception bits.
#[allow(clippy::too_many_arguments)]
pub fn build_world_snapshot(
    scene: &Scene,
    runtimes: &[ActorRuntime],
    radiant: &RadiantAiState,
    esm: &EsmIndex,
    rpg: &RpgState,
    talking: &[u32],
    player_pos: Vec3,
    prev: &WorldSnapshot,
    refresh_perception: bool,
    worldspace_id: Option<u32>,
) -> WorldSnapshot {
    let mut actors: HashMap<u32, ActorConditionState> = HashMap::with_capacity(scene.actors.len());
    let peye = Vec3::new(player_pos.x, player_pos.y, player_pos.z + crate::physics::PLAYER_STAND_EYE);
    let detect_max = gmst_f(Some(esm), "fSneakMaxDistance", 2500.0);
    let mut player_in_combat = false;
    for (i, (a, rt)) in scene.actors.iter().zip(runtimes.iter()).enumerate() {
        let profile = esm.actor_base_profile(a.base_id);
        let base_f = esm.actor_base_factions(a.base_id);
        let factions = rpg.faction_runtime.effective_factions(a.form_id, &base_f);
        let rs = radiant.actor_snapshot(i);
        let (pack, pack_type, seated) = rs
            .as_ref()
            .map(|r| (r.active_pack_id.unwrap_or(0), r.active_pack_id.map(|_| r.active_pack_type as i32).unwrap_or(-1), r.is_seated))
            .unwrap_or((0, -1, false));
        let alive = rt.is_alive_active();
        let in_combat = alive
            && rt.unconscious_timer <= 0.0
            && matches!(rt.state, ActorAiState::Attack | ActorAiState::Chase)
            && (rt.hostile || rt.combat_target.is_some());
        let combat_target = rt
            .combat_target
            .unwrap_or(if in_combat && rt.hostile { PLAYER_REF_ID } else { 0 });
        if in_combat && combat_target == PLAYER_REF_ID {
            player_in_combat = true;
        }
        let (los_to_player, detects_player, los_refs) = if refresh_perception {
            let eye = actor_eye(a, rt);
            let los = alive && eye.sub(peye).length() <= detect_max * 2.0 && has_los(&scene.collider, eye, peye);
            let det = observer_detects_player(esm, rpg, scene, a, rt, player_pos, los);
            let mut refs = Vec::new();
            if alive {
                for (b, brt) in scene.actors.iter().zip(runtimes.iter()) {
                    if b.form_id == a.form_id || !brt.is_alive_active() {
                        continue;
                    }
                    let beye = actor_eye(b, brt);
                    if beye.sub(eye).length() <= detect_max && has_los(&scene.collider, eye, beye) {
                        refs.push(b.form_id);
                    }
                }
            }
            (los, det, refs)
        } else {
            prev.actors
                .get(&a.form_id)
                .map(|p| (p.los_to_player, p.detects_player, p.los_refs.clone()))
                .unwrap_or((false, false, Vec::new()))
        };
        let weapon = a
            .equipped_weapon_id
            .or_else(|| esm.npcs.get(&a.base_id).and_then(|n| crate::actors::resolve_npc_equipped_weapon(esm, n)));
        let items: Vec<(u32, u32)> = rpg
            .actor_loot
            .get(&a.form_id)
            .map(|v| v.iter().map(|it| (it.form_id, it.count)).collect())
            .unwrap_or_else(|| a.loot_items.clone());
        let equipped = rpg
            .actor_equipped
            .get(&a.form_id)
            .cloned()
            .unwrap_or_else(|| weapon.into_iter().collect());
        let st = ActorConditionState {
            base_id: a.base_id,
            is_creature: a.is_creature,
            creature_type: profile.map(|p| p.stats.creature_type).unwrap_or(0),
            pos: rt.pos.to_array(),
            health: rt.hp,
            max_health: rt.max_hp,
            level: profile.map(|p| p.effective_level(rpg.level.max(1))).unwrap_or(1),
            dead: rt.state == ActorAiState::Dead,
            unconscious: rt.unconscious_timer > 0.0,
            essential: actor_is_essential(Some(esm), rpg, a),
            in_combat,
            combat_target,
            detects_player,
            los_to_player,
            los_refs,
            sleeping: pack_type == openbryo_formats::esm::PACK_TYPE_SLEEP as i32 && seated,
            sitting: if seated && pack_type != openbryo_formats::esm::PACK_TYPE_SLEEP as i32 { 3 } else { 0 },
            current_package: pack,
            current_package_type: pack_type,
            knocked_state: rt.knocked_state(),
            weapon_out: in_combat && weapon.is_some(),
            alerted: in_combat || (detects_player && rt.hostile),
            sneaking: rt.sneaking,
            weapon_anim_type: weapon
                .and_then(|w| esm.weapons.get(&w))
                .map(|w| w.anim_type as i32)
                .unwrap_or(-1),
            aggression: profile.map(|p| p.aggression).unwrap_or(0),
            confidence: profile.map(|p| p.stats.confidence).unwrap_or(0),
            energy: profile.map(|p| p.stats.energy).unwrap_or(0),
            responsibility: profile.map(|p| p.stats.responsibility).unwrap_or(0),
            mood: profile.map(|p| p.stats.mood).unwrap_or(0),
            assistance: profile.map(|p| p.stats.assistance).unwrap_or(0),
            special: profile.map(|p| p.stats.special).unwrap_or([5; 7]),
            skills: profile.map(|p| p.stats.skills).unwrap_or([0; 14]),
            speed_mult: profile.map(|p| p.stats.speed_mult as f32).unwrap_or(100.0),
            karma: profile.map(|p| p.stats.karma).unwrap_or(0.0),
            limb_conditions: rt.limb_conditions,
            items,
            equipped,
            factions,
        };
        actors.insert(a.form_id, st);
    }
    let mut locks = HashMap::new();
    for d in &scene.doors {
        locks.insert(d.form_id, rpg.lock_state(d.form_id, d.lock));
    }
    for d in &scene.swing_doors {
        locks.insert(d.refr_form_id, rpg.lock_state(d.refr_form_id, d.lock));
    }
    for c in &scene.containers {
        locks.insert(c.form_id, rpg.lock_state(c.form_id, c.lock));
    }
    for t in &scene.terminals {
        let level = crate::gameplay::required_science_skill(t.difficulty);
        locks.insert(t.form_id, (level, !crate::gameplay::TerminalHackSession::is_unlocked(t, rpg)));
    }
    let mut open_states = HashMap::new();
    for d in &scene.swing_doors {
        let st = if d.is_open {
            if d.open_progress >= 0.999 { 1 } else { 2 }
        } else if d.open_progress <= 0.001 {
            3
        } else {
            4
        };
        open_states.insert(d.refr_form_id, st);
    }
    for d in &scene.doors {
        open_states.entry(d.form_id).or_insert(3);
    }
    WorldSnapshot {
        actors,
        locks,
        open_states,
        player_pos: player_pos.to_array(),
        player_sneaking: rpg.player_sneaking,
        player_in_combat,
        talking: talking.iter().copied().collect(),
        loaded: true,
        containers: scene.containers.iter().map(|c| (c.form_id, c.initial_items.clone())).collect(),
        is_interior: scene.is_interior,
        worldspace_id: if scene.is_interior { None } else { worldspace_id },
    }
}

/// Damage multiplier from the governing skill: `fDamageSkillBase + fDamageSkillMult * skill / 100`.
pub fn skill_damage_mult(esm: Option<&EsmIndex>, skill: f32) -> f32 {
    let base = gmst_f(esm, "fDamageSkillBase", 0.5);
    let mult = gmst_f(esm, "fDamageSkillMult", 0.5);
    (base + mult * skill.clamp(0.0, 100.0) / 100.0).max(0.0)
}

/// Total weapon spread cone (degrees): `(min spread + spread) x (1 + max(0, fGunSpreadSkillBase
/// + fGunSpreadSkillMult x skill))`, plus `fGunSpreadArmBase + fGunSpreadArmMult x arm condition`
/// when an arm is crippled.
pub fn weapon_spread_deg(esm: Option<&EsmIndex>, weap: &WeaponRecord, skill: f32, arm_condition: f32) -> f32 {
    let base = (weap.min_spread.max(0.0) + weap.spread.max(0.0)).max(0.0);
    let skill_term = (gmst_f(esm, "fGunSpreadSkillBase", 0.5)
        + gmst_f(esm, "fGunSpreadSkillMult", -0.005) * skill.clamp(0.0, 100.0))
    .max(0.0);
    let arm_term = if arm_condition <= 0.0 {
        (gmst_f(esm, "fGunSpreadArmBase", 0.5) + gmst_f(esm, "fGunSpreadArmMult", -0.5) * (arm_condition / 100.0))
            .max(0.0)
    } else {
        0.0
    };
    base * (1.0 + skill_term + arm_term)
}

/// Per-projectile damage of one NPC shot / swing (before target DT):
/// `WEAP::DATA` damage split over `DNAM[42]` projectiles, scaled by the skill multiplier; melee adds
/// the Melee Damage AV (`STR x fAVDMeleeDamageStrengthMult + fAVDMeleeDamageStrengthOffset`).
pub fn npc_weapon_projectile_damage(esm: Option<&EsmIndex>, weap: &WeaponRecord, profile: &ActorCombatProfile) -> f32 {
    let count = weap.combat.projectile_count.max(1) as f32;
    let mut dmg = weap.base_damage as f32 / count;
    if weap.is_melee() {
        let str_v = profile.special[0] as f32;
        dmg += str_v * gmst_f(esm, "fAVDMeleeDamageStrengthMult", 0.5)
            + gmst_f(esm, "fAVDMeleeDamageStrengthOffset", 0.0);
    }
    dmg * skill_damage_mult(esm, profile.weapon_skill)
}

/// Unarmed damage AV: `fAVDUnarmedDamageBase + fAVDUnarmedDamageMult x Unarmed`.
pub fn unarmed_damage(esm: Option<&EsmIndex>, unarmed_skill: f32) -> f32 {
    gmst_f(esm, "fAVDUnarmedDamageBase", 0.5) + gmst_f(esm, "fAVDUnarmedDamageMult", 0.05) * unarmed_skill.max(0.0)
}

/// DT mitigation with the `fMinDamMultiplier` floor.
pub fn mitigate_dt(esm: Option<&EsmIndex>, dmg: f32, dt: f32) -> f32 {
    let floor = gmst_f(esm, "fMinDamMultiplier", 0.2);
    (dmg - dt.max(0.0)).max(dmg * floor).max(0.0)
}

/// Perturb a unit aim direction uniformly inside a cone of `spread_deg` (full angle).
pub fn perturb_dir(dir: Vec3, spread_deg: f32, u1: f32, u2: f32) -> Vec3 {
    let half = (spread_deg.max(0.0) * 0.5).to_radians();
    if half <= 1e-6 {
        return dir;
    }
    let theta = half * u1.sqrt();
    let phi = u2 * std::f32::consts::TAU;
    let up = if dir.z.abs() < 0.95 { Vec3::Z } else { Vec3::X };
    let right = dir.cross(up).normalize_or_z();
    let up2 = right.cross(dir).normalize_or_z();
    let off = right.scale(theta.sin() * phi.cos()).add(up2.scale(theta.sin() * phi.sin()));
    dir.scale(theta.cos()).add(off).normalize_or_z()
}

/// Ray vs vertical capsule (`foot`, `radius`, `height`). Returns the hit distance.
pub fn ray_capsule(origin: Vec3, dir: Vec3, max_t: f32, foot: Vec3, radius: f32, height: f32) -> Option<f32> {
    // Approximate the capsule with a vertical cylinder; good enough for limb resolution.
    let ox = origin.x - foot.x;
    let oy = origin.y - foot.y;
    let a = dir.x * dir.x + dir.y * dir.y;
    let b = 2.0 * (ox * dir.x + oy * dir.y);
    let c = ox * ox + oy * oy - radius * radius;
    let t = if a < 1e-8 {
        if c > 0.0 {
            return None;
        }
        0.0
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc < 0.0 {
            return None;
        }
        let s = disc.sqrt();
        let t0 = (-b - s) / (2.0 * a);
        let t1 = (-b + s) / (2.0 * a);
        if t1 < 0.0 {
            return None;
        }
        t0.max(0.0)
    };
    if t > max_t {
        return None;
    }
    let z = origin.z + dir.z * t - foot.z;
    if (0.0..=height).contains(&z) {
        Some(t)
    } else {
        None
    }
}

/// Synthetic `EsmIndex` builders shared by M12 unit tests.
#[cfg(test)]
pub(crate) mod test_support {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use openbryo_formats::esm::{
        ActorBaseStats, EsmIndex, FactionReaction, FactionRecord, NpcRecord, WeaponCombatData, WeaponRecord,
        ACBS_FLAG_ESSENTIAL,
    };

    pub const FAC_PG: u32 = 0x00A0_0001;
    pub const FAC_TOWN: u32 = 0x00A0_0002;
    pub const WEAP_PISTOL: u32 = 0x00B0_0001;

    pub fn npc(form_id: u32, factions: &[u32], aggression: u8, essential: bool, weapon: Option<u32>) -> NpcRecord {
        let mut stats = ActorBaseStats { parsed: true, ..Default::default() };
        stats.skills[(openbryo_formats::esm::AV_GUNS - 32) as usize] = 50;
        stats.assistance = 1;
        NpcRecord {
            form_id,
            edid: format!("TestNpc{form_id:X}"),
            full_name: format!("Test {form_id:X}"),
            is_female: false,
            acbs_flags: if essential { ACBS_FLAG_ESSENTIAL } else { 0 },
            level: 5,
            base_health: 50,
            aggression,
            services: 0,
            race_id: None,
            voice_type_id: None,
            template_id: None,
            hair_id: None,
            hair_color: None,
            eyes_id: None,
            head_parts: Vec::new(),
            skeleton_model: None,
            inventory: weapon.into_iter().collect(),
            item_counts: weapon.into_iter().map(|w| (w, 1)).collect(),
            factions: factions.iter().map(|&f| (f, 0)).collect(),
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
        }
    }

    pub fn pistol() -> WeaponRecord {
        WeaponRecord {
            form_id: WEAP_PISTOL,
            edid: "TestPistol".into(),
            full_name: "Test Pistol".into(),
            model: None,
            ammo_id: None,
            value: 100,
            health: 150,
            weight: 1.5,
            base_damage: 16,
            clip_size: 13,
            anim_type: 3,
            anim_mult: 1.0,
            reach: 0.0,
            min_spread: 0.0,
            spread: 0.0,
            fire_sound_id: None,
            dry_fire_sound_id: None,
            equip_sound_id: None,
            projectile_id: None,
            enchantment_id: None,
            repair_list_id: None,
            crit_damage: 16,
            crit_mult: 1.0,
            mod_ids: [None; 3],
            mod_effects: [(0, 0.0); 3],
            impact_data_set_id: None,
            first_person_model_id: None,
            reload_anim: 0,
            attack_anim: 255,
            fire_rate: 3.125,
            embedded_ammo: None,
            combat: WeaponCombatData {
                parsed: true,
                min_range: 256.0,
                max_range: 768.0,
                skill_av: openbryo_formats::esm::AV_GUNS as i32,
                semi_auto_delay_max: 0.3,
                anim_reload_time: 1.6,
                ..Default::default()
            },
        }
    }

    pub fn fact(form_id: u32, reactions: &[(u32, u32)]) -> FactionRecord {
        FactionRecord {
            form_id,
            edid: format!("TestFaction{form_id:X}"),
            full_name: String::new(),
            flags: 0,
            reactions: reactions
                .iter()
                .map(|&(f, r)| FactionReaction { faction_id: f, modifier: 0, group_combat_reaction: r })
                .collect(),
        }
    }

    /// Index with `npcs`, the test pistol, and FACT records: Powder Gangers are enemies of the
    /// player and of the town; the town is enemies with the Powder Gangers.
    pub fn esm_with(npcs: Vec<NpcRecord>) -> EsmIndex {
        let mut npc_map = HashMap::new();
        for n in npcs {
            npc_map.insert(n.form_id, n);
        }
        let mut weapons = HashMap::new();
        weapons.insert(WEAP_PISTOL, pistol());
        let mut facts = HashMap::new();
        facts.insert(FAC_PG, fact(FAC_PG, &[(openbryo_formats::factions::PLAYER_FACTION_ID, 1), (FAC_TOWN, 1)]));
        facts.insert(FAC_TOWN, fact(FAC_TOWN, &[(FAC_PG, 1), (openbryo_formats::factions::PLAYER_FACTION_ID, 2)]));
        EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            npc_map,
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
        .with_faction_records(facts)
    }

    pub fn actor(form_id: u32, pos: openbryo_formats::math::Vec3, weapon: Option<u32>) -> crate::actors::ActorInstance {
        use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
        crate::actors::ActorInstance {
            form_id,
            base_id: form_id,
            race_id: None,
            name: format!("Actor {form_id:X}"),
            edid: format!("Actor{form_id:X}"),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 80.0,
            attack_damage: 0.0,
            dt: 0.0,
            has_ranged_weapon: weapon.is_some(),
            equipped_weapon_id: weapon,
            initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform { translation: pos, rotation: Mat3::IDENTITY, scale: 1.0 },
            local_aabb: Aabb { min: Vec3::new(-20.0, -20.0, 0.0), max: Vec3::new(20.0, 20.0, 120.0) },
            local_height: 120.0,
            aabb: Aabb {
                min: pos.add(Vec3::new(-20.0, -20.0, 0.0)),
                max: pos.add(Vec3::new(20.0, 20.0, 120.0)),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_xp_buckets_follow_gmst_thresholds() {
        // FalloutNV.esm values: creature thresholds 1/3/6/9/12, rewards 1/5/10/25/50.
        assert_eq!(kill_xp_reward(None, 1, true), 1);
        assert_eq!(kill_xp_reward(None, 3, true), 5);
        assert_eq!(kill_xp_reward(None, 6, true), 10);
        assert_eq!(kill_xp_reward(None, 9, true), 25);
        assert_eq!(kill_xp_reward(None, 20, true), 50);
        // NPC thresholds 0/1/7/10/13.
        assert_eq!(kill_xp_reward(None, 2, false), 5);
        assert_eq!(kill_xp_reward(None, 7, false), 10);
        assert_eq!(kill_xp_reward(None, 13, false), 50);
    }

    #[test]
    fn skill_damage_and_spread_use_fnv_gmsts() {
        assert!((skill_damage_mult(None, 0.0) - 0.5).abs() < 1e-6);
        assert!((skill_damage_mult(None, 100.0) - 1.0).abs() < 1e-6);
        assert!((mitigate_dt(None, 10.0, 50.0) - 2.0).abs() < 1e-6);
        let dir = Vec3::new(0.0, 1.0, 0.0);
        let p = perturb_dir(dir, 10.0, 1.0, 0.25);
        let ang = p.dot(dir).clamp(-1.0, 1.0).acos().to_degrees();
        assert!(ang <= 5.0 + 1e-3 && ang > 4.0, "cone half-angle respected: {ang}");
    }

    use super::test_support::{actor, esm_with, npc, FAC_PG, FAC_TOWN, WEAP_PISTOL};
    use openbryo_formats::factions::PLAYER_FACTION_ID;

    const PG: u32 = 0x00C0_0001;
    const TOWN: u32 = 0x00C0_0002;
    const DOC: u32 = 0x00C0_0003;

    fn world() -> (EsmIndex, Vec<ActorInstance>) {
        let esm = esm_with(vec![
            npc(PG, &[FAC_PG], 1, false, Some(WEAP_PISTOL)),
            npc(TOWN, &[FAC_TOWN], 1, false, None),
            npc(DOC, &[FAC_TOWN], 0, true, None),
        ]);
        let actors = vec![
            actor(PG, Vec3::new(0.0, 500.0, 0.0), Some(WEAP_PISTOL)),
            actor(TOWN, Vec3::new(200.0, 0.0, 0.0), None),
            actor(DOC, Vec3::new(-200.0, 0.0, 0.0), None),
        ];
        (esm, actors)
    }

    #[test]
    fn essential_acbs_actor_is_knocked_unconscious_instead_of_dying() {
        let (esm, actors) = world();
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        let out = apply_lethal(Some(&esm), &mut rpg, &actors[2], &mut rts[2], PLAYER_REF_ID);
        assert_eq!(out, LethalOutcome::Unconscious);
        assert!(!matches!(rts[2].state, ActorAiState::Dead));
        assert!(rts[2].hp >= 1.0 && rts[2].unconscious_timer > 0.0);
        assert!(!rpg.dead_actors.contains(&DOC));
        assert!(rpg.pending_deaths.is_empty(), "no OnDeath for an essential knockdown");

        // `SetEssential 0` (script override) lets the same actor die.
        rpg.script_locals.insert((DOC, SET_ESSENTIAL_SLOT), 0.0);
        rts[2].unconscious_timer = 0.0;
        let out = apply_lethal(Some(&esm), &mut rpg, &actors[2], &mut rts[2], PLAYER_REF_ID);
        assert!(matches!(out, LethalOutcome::Killed(_)));
    }

    #[test]
    fn kill_records_death_killer_xp_and_queues_on_death_then_resurrect_restores() {
        let (esm, actors) = world();
        let mut rpg = RpgState::default();
        let xp0 = rpg.xp;
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        let LethalOutcome::Killed(ev) = apply_lethal(Some(&esm), &mut rpg, &actors[0], &mut rts[0], PLAYER_REF_ID)
        else {
            panic!("non-essential actor must die");
        };
        assert!(matches!(rts[0].state, ActorAiState::Dead));
        assert_eq!(rts[0].hp, 0.0);
        assert!(rpg.dead_actors.contains(&PG));
        assert_eq!(rpg.dead_ref_bases.get(&PG), Some(&PG));
        // NPC level 5 -> FNV `iXPLevelKillOpponent` bucket (1..7) -> `iXPRewardKillOpponent` 5.
        assert_eq!(ev.xp_awarded, kill_xp_reward(Some(&esm), 5, false));
        assert_eq!(rpg.xp, xp0 + ev.xp_awarded);
        assert_eq!(rpg.pending_deaths.len(), 1);
        assert_eq!(rpg.pending_deaths[0].victim_ref, PG);
        // A second lethal hit on a corpse is ignored.
        assert_eq!(
            apply_lethal(Some(&esm), &mut rpg, &actors[0], &mut rts[0], PLAYER_REF_ID),
            LethalOutcome::Ignored
        );

        resurrect_actor(&mut rpg, &actors[0], &mut rts[0]);
        assert!(!matches!(rts[0].state, ActorAiState::Dead));
        assert!(rts[0].hp > 0.0);
        assert!(!rpg.dead_actors.contains(&PG));
    }

    #[test]
    fn kill_by_non_player_awards_no_xp() {
        let (esm, actors) = world();
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        let LethalOutcome::Killed(ev) = apply_lethal(Some(&esm), &mut rpg, &actors[1], &mut rts[1], PG) else {
            panic!("must die");
        };
        assert_eq!(ev.xp_awarded, 0);
        assert_eq!(ev.killer_ref, PG);
    }

    #[test]
    fn faction_reactions_drive_hostility_and_set_enemy_flips_it() {
        let (esm, actors) = world();
        let mut rpg = RpgState::default();
        let env = CombatEnv::new(Some(&esm), &rpg, &actors);
        // FACT XNAM: Powder Gangers -> PlayerFaction = Enemy, AIDT aggression 1 (Aggressive).
        assert!(env.attacks_player(0));
        // Town -> PlayerFaction = Ally: never attacks.
        assert!(!env.attacks_player(1));
        // Town <-> Powder Gangers are enemies: they fight each other.
        assert!(env.attacks_actor(1, 0));
        assert!(env.attacks_actor(0, 1));
        // Same faction members assist each other (AIDT assistance 1 = helps allies).
        assert!(env.assists(1, 2));

        // `SetEnemy TownFaction PlayerFaction` (script runtime) turns the town hostile.
        rpg.faction_runtime.set_enemy(FAC_TOWN, PLAYER_FACTION_ID, false, false);
        let env = CombatEnv::new(Some(&esm), &rpg, &actors);
        assert!(env.attacks_player(1));
        // Unaggressive (0) members never start combat even with an enemy faction.
        assert!(!env.attacks_player(2));

        // `SetAlly PowderGangers PlayerFaction` pacifies the gangers.
        rpg.faction_runtime.set_ally(FAC_PG, PLAYER_FACTION_ID, false, false);
        let env = CombatEnv::new(Some(&esm), &rpg, &actors);
        assert!(!env.attacks_player(0));

        // `RemoveFromAllFactions` + `AddToFaction` moves a ganger into the town.
        rpg.faction_runtime.clear_all(PG);
        rpg.faction_runtime.set_membership(PG, FAC_TOWN, Some(0));
        let env = CombatEnv::new(Some(&esm), &rpg, &actors);
        assert!(!env.attacks_actor(0, 1));
    }

    #[test]
    fn npc_weapon_damage_comes_from_weap_and_skill() {
        let (esm, actors) = world();
        let env = CombatEnv::without_rpg(Some(&esm), &actors);
        let prof = env.profile(0);
        let weap = esm.weapons.get(&WEAP_PISTOL).unwrap();
        let dmg = npc_weapon_projectile_damage(Some(&esm), weap, &prof);
        // 16 base damage scaled by fDamageSkillBase + Guns * fDamageSkillMult / 100 (NPC_ DNAM Guns).
        assert!(prof.weapon_skill >= 50.0, "Guns skill from NPC_ DNAM: {}", prof.weapon_skill);
        assert!((dmg - 16.0 * skill_damage_mult(Some(&esm), prof.weapon_skill)).abs() < 1e-3, "dmg={dmg}");
        assert!(dmg > 0.0 && dmg < 16.0);
    }

    #[test]
    fn has_los_is_blocked_by_collider_wall() {
        use crate::physics::{ColliderTri, SpatialCollider};
        use crate::terrain::TerrainHeightMap;
        // Vertical wall in the plane y = 100 spanning x -200..200, z 0..300.
        let a = Vec3::new(-200.0, 100.0, 0.0);
        let b = Vec3::new(200.0, 100.0, 0.0);
        let c = Vec3::new(200.0, 100.0, 300.0);
        let d = Vec3::new(-200.0, 100.0, 300.0);
        let wall = SpatialCollider::from_triangles_and_terrain(
            vec![ColliderTri::from_vertices(a, b, c), ColliderTri::from_vertices(a, c, d)],
            TerrainHeightMap::default(),
        );
        let eye = Vec3::new(0.0, 0.0, 100.0);
        assert!(!has_los(&wall, eye, Vec3::new(0.0, 300.0, 100.0)), "wall blocks LOS");
        // Crosses y = 100 at z = 400 (> 300 wall top).
        assert!(has_los(&wall, eye, Vec3::new(0.0, 300.0, 1000.0)), "over the wall is visible");
        assert!(has_los(&wall, eye, Vec3::new(0.0, 90.0, 100.0)), "target in front of the wall");
    }

    #[test]
    fn conditions_read_the_live_world_snapshot() {
        use openbryo_formats::esm::{
            eval_conditions_with_esm, ActorConditionState, Condition, ConditionContext, WorldSnapshot,
            CTDA_GET_CURRENT_AI_PACKAGE, CTDA_GET_DETECTED, CTDA_GET_FACTION_RELATION, CTDA_GET_HEALTH_PERCENTAGE,
            CTDA_GET_IS_CURRENT_PACKAGE, CTDA_GET_LOCKED, CTDA_GET_LOS, CTDA_GET_RANDOM_PERCENT,
        };
        const PACK_SANDBOX: u32 = 0x00D0_0001;
        const DOOR: u32 = 0x00D0_0100;
        let (esm, _) = world();
        let mut snap = WorldSnapshot { loaded: true, ..Default::default() };
        snap.actors.insert(
            PG,
            ActorConditionState {
                base_id: PG,
                health: 20.0,
                max_health: 80.0,
                detects_player: true,
                los_to_player: true,
                los_refs: vec![TOWN],
                current_package: PACK_SANDBOX,
                current_package_type: 12,
                factions: vec![(FAC_PG, 0)],
                ..Default::default()
            },
        );
        snap.actors.insert(
            TOWN,
            ActorConditionState {
                base_id: TOWN,
                health: 50.0,
                max_health: 50.0,
                detects_player: false,
                los_to_player: false,
                factions: vec![(FAC_TOWN, 0)],
                ..Default::default()
            },
        );
        snap.locks.insert(DOOR, (50, true));
        let ctx_for = |speaker: u32| ConditionContext {
            speaker_ref_id: speaker,
            speaker_base_id: speaker,
            world: std::sync::Arc::new(snap.clone()),
            random_percent: Some(42.0),
            ..Default::default()
        };
        // operator byte: comparison in bits 5..7 (0 = ==), so `== 1` is `0x00`.
        let eq = |func_id: u16, param1: u32, v: f32| Condition {
            operator: 0x00,
            comp_val: v,
            func_id,
            param1,
            param2: 0,
            run_on: 0,
            reference: 0,
        };
        let ok = |speaker: u32, c: Condition| eval_conditions_with_esm(&[c], &ctx_for(speaker), &esm);

        assert!(ok(PG, eq(CTDA_GET_DETECTED, PLAYER_REF_ID, 1.0)));
        assert!(ok(TOWN, eq(CTDA_GET_DETECTED, PLAYER_REF_ID, 0.0)));
        assert!(ok(PG, eq(CTDA_GET_LOS, TOWN, 1.0)));
        assert!(ok(TOWN, eq(CTDA_GET_LOS, PLAYER_REF_ID, 0.0)));
        assert!(ok(PG, eq(CTDA_GET_IS_CURRENT_PACKAGE, PACK_SANDBOX, 1.0)));
        assert!(ok(TOWN, eq(CTDA_GET_IS_CURRENT_PACKAGE, PACK_SANDBOX, 0.0)));
        assert!(ok(PG, eq(CTDA_GET_CURRENT_AI_PACKAGE, 0, 12.0)));
        assert!(ok(PG, eq(CTDA_GET_HEALTH_PERCENTAGE, 0, 0.25)));
        assert!(ok(PG, eq(CTDA_GET_RANDOM_PERCENT, 0, 42.0)));
        // FACT XNAM: Powder Gangers -> Town = Enemy (1).
        assert!(ok(PG, eq(CTDA_GET_FACTION_RELATION, TOWN, 1.0)));
        assert!(ok(TOWN, eq(CTDA_GET_FACTION_RELATION, PG, 1.0)));
        // REFR XLOC lock on a loaded door.
        let mut lock = eq(CTDA_GET_LOCKED, 0, 1.0);
        lock.run_on = 2;
        lock.reference = DOOR;
        assert!(ok(PG, lock));
    }

    #[test]
    fn ray_capsule_hits_and_misses() {
        let foot = Vec3::new(0.0, 100.0, 0.0);
        let hit = ray_capsule(Vec3::new(0.0, 0.0, 60.0), Vec3::new(0.0, 1.0, 0.0), 500.0, foot, 20.0, 120.0);
        assert!((hit.unwrap() - 80.0).abs() < 1e-3);
        assert!(ray_capsule(Vec3::new(50.0, 0.0, 60.0), Vec3::new(0.0, 1.0, 0.0), 500.0, foot, 20.0, 120.0).is_none());
        assert!(ray_capsule(Vec3::new(0.0, 0.0, 200.0), Vec3::new(0.0, 1.0, 0.0), 500.0, foot, 20.0, 120.0).is_none());
    }
}
