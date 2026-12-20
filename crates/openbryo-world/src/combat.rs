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
use crate::rpg::{ActorAiState, ActorRuntime, RpgState};
use crate::script::PLAYER_REF_ID;

/// Seconds an essential actor stays unconscious after reaching `0` health.
///
/// `FalloutNV.esm` overrides no essential-recovery `GMST`, so this reuses the engine's companion
/// knock-out duration (`companion::COMPANION_UNCONSCIOUS_DURATION`).
pub const ESSENTIAL_UNCONSCIOUS_SECS: f32 = crate::companion::COMPANION_UNCONSCIOUS_DURATION;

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
    if let Some(&v) = rpg.script_locals.get(&(actor.form_id, SET_ESSENTIAL_SLOT)) {
        return v != 0.0;
    }
    if rpg.companions.is_companion(actor.form_id) && !rpg.is_hardcore {
        return true;
    }
    actor_profile(esm, actor).map(|p| p.is_essential()).unwrap_or(false)
}

/// Effective level of a scene actor (PC-level-mult aware).
pub fn actor_level(esm: Option<&EsmIndex>, rpg: &RpgState, actor: &ActorInstance) -> u32 {
    actor_profile(esm, actor)
        .map(|p| p.effective_level(rpg.level.max(1)))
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
        let victim_karma = actor_profile(esm, actor).map(|p| p.stats.karma).unwrap_or(0.0);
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
#[derive(Clone, Debug, Default)]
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
            player_factions: rpg.faction_runtime.player_factions(PLAYER_REF_ID),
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

    #[test]
    fn ray_capsule_hits_and_misses() {
        let foot = Vec3::new(0.0, 100.0, 0.0);
        let hit = ray_capsule(Vec3::new(0.0, 0.0, 60.0), Vec3::new(0.0, 1.0, 0.0), 500.0, foot, 20.0, 120.0);
        assert!((hit.unwrap() - 80.0).abs() < 1e-3);
        assert!(ray_capsule(Vec3::new(50.0, 0.0, 60.0), Vec3::new(0.0, 1.0, 0.0), 500.0, foot, 20.0, 120.0).is_none());
        assert!(ray_capsule(Vec3::new(0.0, 0.0, 200.0), Vec3::new(0.0, 1.0, 0.0), 500.0, foot, 20.0, 120.0).is_none());
    }
}
