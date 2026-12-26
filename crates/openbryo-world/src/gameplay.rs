//! M4 interactive RPG gameplay systems:
//! - V.A.T.S. (Vault-Tec Assisted Targeting System)
//! - Barter / Merchant Trading (`AIDT` services + `CONT` vendor chests)
//! - Lockpicking Mini-Game (`XLOC` lock cylinder + bobby pin physics)

use openbryo_formats::esm::{
    eval_conditions_with_esm, EsmIndex, LockData, PlacedGrenadeRef, RcpeRecord, TerminalMenuItem,
    AIDT_SERVICE_REPAIR,
};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::layer3::{
    bptd_part_entry, resolve_dismemberment,
    DismemberOutcome, Limb,
};
use crate::rpg::{
    apply_dismemberment_to_actor, compute_damage, ActorRuntime, InventoryItem, Perk,
    RpgState, Skill,
};
use crate::combat::{combat_roll, has_los, PlayerAttack};
use crate::scene::{Scene, TerminalInstance};

// ============================================================================
// 1. V.A.T.S. (Vault-Tec Assisted Targeting System)
// ============================================================================

pub const VATS_MAX_RANGE: f32 = 1800.0;
pub const VATS_MAX_QUEUED_SHOTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VatsBodyPart {
    Head,
    Torso,
    LeftArm,
    RightArm,
    Legs,
}

impl VatsBodyPart {
    pub const ALL: [Self; 5] = [
        Self::Head,
        Self::Torso,
        Self::LeftArm,
        Self::RightArm,
        Self::Legs,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Head => "HEAD",
            Self::Torso => "TORSO",
            Self::LeftArm => "LEFT ARM",
            Self::RightArm => "RIGHT ARM",
            Self::Legs => "LEGS",
        }
    }

    fn default_weight(self) -> u8 {
        match self {
            Self::Head => 30,
            Self::Torso => 60,
            Self::LeftArm | Self::RightArm => 45,
            Self::Legs => 50,
        }
    }

    /// Relative vertical height factor inside the target's world AABB (`0.0 = feet, 1.0 = crown`).
    pub fn height_fraction(self) -> f32 {
        match self {
            Self::Head => 0.86,
            Self::Torso => 0.58,
            Self::LeftArm | Self::RightArm => 0.54,
            Self::Legs => 0.24,
        }
    }

    pub fn to_limb(self) -> Limb {
        match self {
            Self::Head => Limb::Head,
            Self::Torso => Limb::Torso,
            Self::LeftArm => Limb::LeftArm,
            Self::RightArm => Limb::RightArm,
            Self::Legs => Limb::LeftLeg,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VatsPartStat {
    pub part: VatsBodyPart,
    pub hit_chance: u8,
    pub projected_damage: f32,
    pub damage_mult: f32,
    pub limb: Limb,
}

#[derive(Clone, Copy, Debug)]
pub struct VatsQueuedShot {
    pub actor_idx: usize,
    pub part: VatsBodyPart,
    pub hit_chance: u8,
    pub ap_cost: f32,
    pub expected_damage: f32,
    pub limb: Limb,
    origin: Vec3,
}

#[derive(Clone, Debug)]
pub struct VatsShotEvent {
    /// The resolved attack, retained across last-item removal and OnFire equipment changes.
    pub weapon: Option<u32>,
    /// GetVATSValue selector 6. Ordinary lethal hits retain their original action.
    pub action: Option<u32>,
    pub actor_idx: usize,
    pub actor_name: String,
    pub hit_point: Vec3,
    pub part: VatsBodyPart,
    pub hit: bool,
    pub crit: bool,
    pub damage: f32,
    pub crippled_legs: bool,
    pub killed: bool,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
    /// Milestone M11: `BPTD::BPND` dismemberment outcome on a lethal V.A.T.S. shot.
    pub dismemberment: DismemberOutcome,
}

/// FNV WEAP::DNAM weapon animation type and GetVATSValue's VATS Action
/// are distinct enums. This execution path handles ordinary attacks only.
fn ordinary_vats_action(attack: PlayerAttack, esm: &EsmIndex) -> Option<u32> {
    let Some(id) = attack.weapon else { return attack.melee.then_some(0) };
    let anim = esm.weapons.get(&id)?.anim_type;
    Some(match anim {
        0..=2 => anim,  // hand-to-hand, one- and two-handed melee
        3 | 4 => 3,    // pistol
        5..=7 => 4,    // rifle
        8 => 5,        // handle weapon
        9 => 6,        // launcher
        10 => 7,       // grenade
        11 | 12 => 8,  // placed or dropped mine
        13 => 19,      // thrown weapon
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub struct VatsSession {
    /// Candidate living target indices into `scene.actors` / `runtimes`, sorted by priority.
    pub targets: Vec<usize>,
    pub selected_target: usize,
    pub selected_part: usize,
    pub ap_cost_per_shot: f32,
    pub weapon_name: String,
    aim: VatsAim,
    attack: PlayerAttack,
    pub is_melee: bool,
    pub queued: Vec<VatsQueuedShot>,
    /// True once player pressed Execute (`E`/`X`/`R2`) and slow-motion playback is running.
    pub executing: bool,
    pub exec_index: usize,
    pub exec_timer: f32,
}

/// DNAM AP override wins. Older packs retain the attack category and its GMST.
pub fn weapon_vats_ap_cost(esm: &EsmIndex, rpg: &RpgState) -> f32 {
    let weapon = rpg.equipped_weapon.and_then(|id| esm.weapons.get(&id));
    let (name, fallback) = match weapon.map_or(0, |w| w.anim_type) {
        0 => ("fActionPointsAttackUnarmed", 22.0),
        1 => ("fActionPointsAttackOneHandMelee", 15.0),
        2 => ("fActionPointsAttackTwoHandMelee", 30.0),
        3 | 4 => ("fActionPointsAttackPistol", 20.0),
        9 => ("fActionPointsAttackLauncher", 40.0),
        10 | 13 => ("fActionPointsAttackGrenade", 35.0),
        11 | 12 => ("fActionPointsAttackMine", 10.0),
        _ => ("fActionPointsAttackRifle", 25.0),
    };
    let mut raw = weapon
        .map(|w| w.combat.ap_override)
        .filter(|&v| v > 0.0)
        .unwrap_or_else(|| esm.gmst_float(name, fallback));
    if weapon.is_none_or(|w| w.is_melee()) {
        raw *= esm.gmst_float("fActionPointsVATSMeleeMult", 1.0);
    }
    (raw * rpg.cached_perk_mods.vats_ap_cost_mult).max(0.0)
}

/// Legacy callers without an index use the default humanoid part weights.
pub fn compute_vats_hit_chance(
    dist: f32,
    weapon_spread: f32,
    perception: u8,
    part: VatsBodyPart,
    is_melee: bool,
) -> u8 {
    compute_vats_hit_chance_with_skills(dist, weapon_spread, perception, 25, false, part, is_melee)
}

pub fn compute_vats_hit_chance_with_skills(
    dist: f32,
    weapon_spread: f32,
    perception: u8,
    combat_skill: u8,
    has_gunslinger: bool,
    part: VatsBodyPart,
    is_melee: bool,
) -> u8 {
    let aim = VatsAim {
        range: if is_melee {
            crate::combat::melee_reach(None)
        } else {
            VATS_MAX_RANGE
        },
        spread: weapon_spread,
        bonus: if has_gunslinger { 15.0 } else { 0.0 },
        skill: combat_skill,
        ..Default::default()
    };
    aim.chance(dist, perception, part.default_weight(), 1.0)
}

#[derive(Clone, Copy, Debug)]
struct VatsAim {
    range: f32,
    spread: f32,
    bonus: f32,
    skill: u8,
    distance_factor: f32,
    spread_mult: f32,
    uncertainty: f32,
    max_penalty: f32,
}

impl Default for VatsAim {
    fn default() -> Self {
        Self {
            range: VATS_MAX_RANGE,
            spread: 0.0,
            bonus: 0.0,
            skill: 0,
            distance_factor: 2.0,
            spread_mult: 1.1,
            uncertainty: 0.01,
            max_penalty: 100.0,
        }
    }
}

impl VatsAim {
    fn new(esm: &EsmIndex, rpg: &RpgState, attack: PlayerAttack) -> Self {
        let w = attack.weapon.and_then(|id| esm.weapons.get(&id));
        let range = if attack.melee {
            let warp = if w.is_none_or(|w| w.anim_type == 0) {
                esm.gmst_float("fVATSH2HWarpDistanceMult", 0.27)
            } else {
                esm.gmst_float("fVATSMeleeWarpDistanceMult", 0.32)
            };
            attack.range * (1.0 + warp)
        } else {
            w.map(|w| w.combat.max_range)
                .filter(|&r| r > 0.0)
                .map(|r| r * esm.gmst_float("fCombatCurrentWeaponAbsoluteMaxRangeMult", 1.25))
                .unwrap_or(VATS_MAX_RANGE)
                .min(attack.range)
        };
        let pistol = w.is_some_and(|w| matches!(w.anim_type, 3 | 4));
        let bonus = w.map_or(0.0, |w| w.combat.vats_to_hit as f32)
            + attack.vats_bonus
            + rpg.vats_accuracy_bonus(attack.melee)
            + if pistol && rpg.has_perk(Perk::Gunslinger) {
                15.0
            } else {
                0.0
            };
        let def = Self::default();
        Self {
            range,
            spread: attack.spread,
            skill: attack.skill,
            bonus,
            distance_factor: esm.gmst_float("fVATSDistanceFactor", def.distance_factor),
            spread_mult: esm.gmst_float("fVATSSpreadMult", def.spread_mult),
            uncertainty: esm.gmst_float("fVATSRangeSpreadUncertainty", def.uncertainty),
            max_penalty: esm.gmst_float("fVATSRangeSpreadMax", def.max_penalty),
        }
    }

    // Approximate the range falloff from the authored part weight and projected spread.
    fn chance(self, dist: f32, per: u8, weight: u8, perk: f32) -> u8 {
        if weight == 0 || dist > self.range || self.range <= 0.0 {
            return 0;
        }
        let base = weight as f32 * (1.0 + self.skill as f32 / 100.0) + self.bonus + per as f32;
        let penalty = (self.spread * self.spread_mult * dist * self.uncertainty).min(self.max_penalty);
        let falloff = 1.0 + (dist / self.range).powf(self.distance_factor);
        ((base - penalty) * perk / falloff).round().clamp(0.0, 95.0) as u8
    }
}

fn limb_point(rt: &ActorRuntime, part: VatsBodyPart, limb: Limb, creature: bool) -> Vec3 {
    let bounds = rt.world_aabb;
    let mut point = bounds.center();
    point.z = bounds.min.z + (bounds.max.z - bounds.min.z) * part.height_fraction();
    let side = match limb {
        Limb::LeftArm => -0.75,
        Limb::RightArm => 0.75,
        Limb::LeftLeg => -0.35,
        Limb::RightLeg => 0.35,
        _ => return point,
    };
    let (x, y) = crate::radiant::actor_right_xy(rt.yaw_rad, creature);
    let radius = (bounds.max.x - bounds.min.x).min(bounds.max.y - bounds.min.y) * 0.5;
    point.add(Vec3::new(x, y, 0.0).scale(side * radius))
}

fn exposed_limb(scene: &Scene, rt: &ActorRuntime, part: VatsBodyPart, cam_pos: Vec3, creature: bool) -> (Limb, bool) {
    let limb = part.to_limb();
    let visible = |l| has_los(&scene.collider, cam_pos, limb_point(rt, part, l, creature));
    let exposed = visible(limb);
    if part == VatsBodyPart::Legs && (!exposed || rt.limb_conditions[limb.index()] <= 0.0) && visible(Limb::RightLeg) {
        (Limb::RightLeg, true)
    } else {
        (limb, exposed)
    }
}

impl VatsSession {
    /// Scan for living targets with an exposed body part inside the weapon targeting range.
    /// Prefers hostile creatures/enemies; falls back to any visible living actor in range.
    pub fn try_open(
        cam_pos: Vec3,
        cam_fwd: Vec3,
        esm: &EsmIndex,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        rpg: &RpgState,
    ) -> Option<Self> {
        let attack = PlayerAttack::equipped(esm, rpg, true, crate::rpg::StealthMovementKind::Still);
        if attack.pellets == 0 {
            return None;
        }
        let aim = VatsAim::new(esm, rpg, attack);
        let mut front_candidates: Vec<(bool, f32, usize)> = Vec::new();
        let mut any_candidates: Vec<(bool, f32, usize)> = Vec::new();

        for (idx, (actor, rt)) in scene.actors.iter().zip(runtimes).enumerate() {
            if !rt.is_alive_active() || rt.unconscious_timer > 0.0 || crate::combat::is_player_side(rpg, actor.form_id) {
                continue;
            }
            let center = rt.world_aabb.center();
            let to = center.sub(cam_pos);
            let dist = to.length();
            if dist > aim.range || dist < 1.0 {
                continue;
            }
            let dir = to.scale(1.0 / dist);
            let dot = dir.dot(cam_fwd);
            if !VatsBodyPart::ALL.iter().any(|part| {
                exposed_limb(scene, rt, *part, cam_pos, actor.is_creature).1
            }) {
                continue;
            }
            let not_hostile = !rt.hostile;
            any_candidates.push((not_hostile, dist, idx));
            if dot >= 0.15 {
                front_candidates.push((not_hostile, dist, idx));
            }
        }

        let mut chosen = if !front_candidates.is_empty() {
            front_candidates
        } else {
            any_candidates
        };
        if chosen.is_empty() {
            return None;
        }
        chosen.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        let targets: Vec<usize> = chosen.into_iter().map(|(_, _, idx)| idx).collect();

        let weapon_name = attack.weapon.map(|id| esm.item_display_name(id)).unwrap_or_else(|| "Unarmed".into());
        let ap_cost_per_shot = weapon_vats_ap_cost(esm, rpg);

        Some(Self {
            targets,
            selected_target: 0,
            selected_part: 1, // Default to TORSO
            ap_cost_per_shot,
            weapon_name,
            attack,
            aim,
            is_melee: attack.melee,
            queued: Vec::new(),
            executing: false,
            exec_index: 0,
            exec_timer: 0.0,
        })
    }

    pub fn current_actor_idx(&self) -> usize {
        self.targets[self.selected_target.min(self.targets.len().saturating_sub(1))]
    }

    pub fn cycle_target(&mut self, delta: i32) {
        if self.targets.len() <= 1 || self.executing {
            return;
        }
        let n = self.targets.len() as i32;
        self.selected_target = (self.selected_target as i32 + delta).rem_euclid(n) as usize;
    }

    pub fn cycle_part(&mut self, delta: i32) {
        if self.executing {
            return;
        }
        let n = VatsBodyPart::ALL.len() as i32;
        self.selected_part = (self.selected_part as i32 + delta).rem_euclid(n) as usize;
    }

    pub fn committed_ap(&self) -> f32 {
        self.queued.iter().map(|s| s.ap_cost).sum()
    }

    pub fn remaining_ap(&self, rpg: &RpgState) -> f32 {
        if rpg.god_mode {
            return rpg.max_ap;
        }
        (rpg.ap - self.committed_ap()).max(0.0)
    }

    pub fn projected_damage_on_target(&self, actor_idx: usize) -> f32 {
        self.queued
            .iter()
            .filter(|q| q.actor_idx == actor_idx)
            .map(|q| q.expected_damage)
            .sum()
    }

    pub fn part_stats(
        &self,
        cam_pos: Vec3,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        rpg: &RpgState,
    ) -> [VatsPartStat; 5] {
        self.part_stats_with_esm(None, cam_pos, scene, runtimes, rpg)
    }

    /// Compute V.A.T.S. per-body-part hit chance & projected damage using real `BPTD` multipliers
    /// and real ESM `PERK` `vats_hit_mult` when `esm` is supplied!
    pub fn part_stats_with_esm(
        &self,
        esm: Option<&EsmIndex>,
        cam_pos: Vec3,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        rpg: &RpgState,
    ) -> [VatsPartStat; 5] {
        let aidx = self.current_actor_idx();
        let rt = &runtimes[aidx];
        let actor = &scene.actors[aidx];
        let dist = rt.world_aabb.center().sub(cam_pos).length();
        let perc = rpg.effective_special()[1];
        VatsBodyPart::ALL.map(|part| {
            let (limb, exposed) = exposed_limb(scene, rt, part, cam_pos, actor.is_creature);
            let entry = esm.and_then(|e| bptd_part_entry(e, actor.base_id, actor.is_creature, limb));
            let weight = entry.map_or_else(|| part.default_weight(), |p| p.to_hit_chance);
            let damage_mult = entry.map_or_else(|| crate::layer3::default_part_stats(limb).0, |p| p.damage_mult.max(0.0));
            let hit_chance = if exposed && rt.is_alive_active() && rt.unconscious_timer <= 0.0 {
                if entry.is_some_and(|p| p.flags & openbryo_formats::esm::BPND_FLAG_TO_HIT_ABSOLUTE != 0) {
                    weight.min(100)
                } else {
                    self.aim.chance(dist, perc, weight, rpg.cached_perk_mods.vats_hit_mult)
                }
            } else { 0 };
            let projected_damage = self.attack.damage.resolve(esm, actor.dt, damage_mult) * self.attack.pellets as f32;
            VatsPartStat { part, limb, hit_chance, projected_damage, damage_mult }
        })
    }

    /// Compute camera `(yaw_deg, pitch_deg)` smoothly aimed at the currently selected target.
    pub fn aim_angles_for_current(&self, cam_pos: Vec3, runtimes: &[ActorRuntime]) -> (f32, f32) {
        let rt = &runtimes[self.current_actor_idx()];
        let part = VatsBodyPart::ALL[self.selected_part.min(4)];
        let target_pt = limb_point(rt, part, part.to_limb(), false);
        Self::aim_angles(cam_pos, target_pt)
    }

    pub fn aim_in_scene(&self, cam_pos: Vec3, scene: &Scene, runtimes: &[ActorRuntime]) -> (f32, f32) {
        let current = self.current_actor_idx();
        let queued = self.queued.get(self.exec_index).filter(|_| self.executing);
        let idx = queued.map_or(current, |q| q.actor_idx);
        let part = queued.map_or(VatsBodyPart::ALL[self.selected_part.min(4)], |q| q.part);
        let rt = &runtimes[idx];
        let creature = scene.actors[idx].is_creature;
        let limb = queued.map_or_else(|| exposed_limb(scene, rt, part, cam_pos, creature).0, |q| q.limb);
        Self::aim_angles(cam_pos, limb_point(rt, part, limb, creature))
    }

    fn aim_angles(cam_pos: Vec3, target_pt: Vec3) -> (f32, f32) {
        let dir = target_pt.sub(cam_pos).normalize_or_z();
        let yaw = dir.x.atan2(dir.y).to_degrees();
        let pitch = dir.z.clamp(-1.0, 1.0).asin().to_degrees();
        (yaw, pitch)
    }

    /// Maximum total V.A.T.S. attacks supported by the equipped ranged weapon's
    /// remaining clip + reserve ammo, or `None` when melee, god mode, or
    /// ammunition is unconstrained.
    pub fn max_ammo_shots(&self, esm: &EsmIndex, rpg: &RpgState) -> Option<u32> {
        if rpg.god_mode || self.is_melee {
            return None;
        }
        let (_, clip, reserve, _) = rpg.equipped_weapon_ammo_status(esm)?;
        let cost = self
            .attack
            .weapon
            .and_then(|id| esm.weapons.get(&id))
            .map_or(1, crate::combat::rounds_per_attack);
        (cost > 0).then(|| clip.saturating_add(reserve) / cost)
    }

    /// Queue a shot at the currently highlighted body part if AP and queue capacity permit.
    pub fn queue_selected(
        &mut self,
        cam_pos: Vec3,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        rpg: &RpgState,
    ) -> Result<VatsQueuedShot, &'static str> {
        self.queue_selected_with_esm(None, cam_pos, scene, runtimes, rpg)
    }

    pub fn queue_selected_with_esm(
        &mut self,
        esm: Option<&EsmIndex>,
        cam_pos: Vec3,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        rpg: &RpgState,
    ) -> Result<VatsQueuedShot, &'static str> {
        if self.executing {
            return Err("Already executing");
        }
        if self.queued.len() >= VATS_MAX_QUEUED_SHOTS {
            return Err("Max V.A.T.S. shots queued");
        }
        if !rpg.god_mode && self.remaining_ap(rpg) < self.ap_cost_per_shot {
            return Err("Not enough AP");
        }
        if let Some(e) = esm.filter(|_| !rpg.god_mode && !self.is_melee) {
            if self.max_ammo_shots(e, rpg).is_some_and(|cap| cap <= self.queued.len() as u32) {
                return Err("Not enough ammunition");
            }
        }
        let stats = self.part_stats_with_esm(esm, cam_pos, scene, runtimes, rpg);
        let st = stats[self.selected_part.min(4)];
        if st.hit_chance == 0 {
            return Err("No clear shot");
        }
        let shot = VatsQueuedShot {
            actor_idx: self.current_actor_idx(),
            part: st.part,
            hit_chance: st.hit_chance,
            ap_cost: self.ap_cost_per_shot,
            expected_damage: st.projected_damage,
            limb: st.limb,
            origin: cam_pos,
        };
        self.queued.push(shot);
        Ok(shot)
    }

    /// Remove the last queued shot; returns `true` if a shot was removed, `false` if queue was empty.
    pub fn pop_last_shot(&mut self) -> bool {
        if self.executing {
            return false;
        }
        self.queued.pop().is_some()
    }

    /// Begin cinematic slow-motion execution of all queued shots.
    pub fn start_execution(&mut self) -> bool {
        if self.queued.is_empty() || self.executing {
            return false;
        }
        self.executing = true;
        self.exec_index = 0;
        self.exec_timer = 0.05; // Fire first shot nearly immediately
        true
    }

    /// Advance slow-motion V.A.T.S. shot execution by `dt` seconds.
    /// Returns `(optional_fired_shot_event, finished_all_shots)`.
    pub fn step_execution(
        &mut self,
        dt: f32,
        esm: &EsmIndex,
        scene: &Scene,
        runtimes: &mut [ActorRuntime],
        rpg: &mut RpgState,
    ) -> (Option<VatsShotEvent>, bool) {
        if !self.executing {
            return (None, false);
        }
        if self.exec_index >= self.queued.len() {
            self.executing = false;
            return (None, true);
        }

        self.exec_timer -= dt;
        if self.exec_timer > 0.0 {
            return (None, false);
        }

        let shot = self.queued[self.exec_index];
        self.exec_index += 1;
        self.exec_timer = self.attack.cooldown;

        // Skip shots on already-dead targets cleanly
        if shot.actor_idx >= runtimes.len() || shot.actor_idx >= scene.actors.len()
            || !runtimes[shot.actor_idx].is_alive_active() || runtimes[shot.actor_idx].unconscious_timer > 0.0
        {
            let done = self.exec_index >= self.queued.len();
            if done {
                self.executing = false;
            }
            return (None, done);
        }

        // Focus camera target index onto the shot's target during execution
        if let Some(tpos) = self.targets.iter().position(|&i| i == shot.actor_idx) {
            self.selected_target = tpos;
        }

        self.selected_part = VatsBodyPart::ALL.iter().position(|&p| p == shot.part).unwrap_or(1);
        let actor = &scene.actors[shot.actor_idx];
        let rt = &mut runtimes[shot.actor_idx];
        let point = limb_point(rt, shot.part, shot.limb, actor.is_creature);
        let clear = has_los(&scene.collider, shot.origin, point)
            && rt.world_aabb.center().sub(shot.origin).length() <= self.aim.range;
        let attack = PlayerAttack::equipped(esm, rpg, true, crate::rpg::StealthMovementKind::Still);
        if attack.weapon != self.attack.weapon || (!rpg.god_mode && rpg.ap < shot.ap_cost) {
            self.executing = false;
            return (None, true);
        }
        let action = ordinary_vats_action(attack, esm);
        if !attack.consume(esm, rpg) {
            if rpg.reload_equipped(esm) == 0 || !attack.consume(esm, rpg) {
                self.executing = false;
                return (None, true);
            }
        }
        rpg.spend_ap(shot.ap_cost);
        let sneak = self.exec_index == 1 && rpg.player_sneaking && rt.combat_target != Some(crate::script::PLAYER_REF_ID)
            && rt.observation.map(|o| !o.seen && o.heard.is_none()).unwrap_or_else(|| {
                rpg.world_snapshot.actors.get(&actor.form_id).is_some_and(|o| !o.detects_player && !o.alerted)
            });
        let noise = crate::stage2::weapon_fire_noise_level(esm, rpg, attack.weapon, attack.melee);
        rpg.push_noise_event(shot.origin, crate::script::PLAYER_REF_ID, noise, 3.0);
        let mut hit = false;
        let mut crit = false;
        let mut dmg = 0.0;
        let mut crippled_legs = false;
        let mut killed = false;
        let mut xp_awarded = 0;
        let mut level_up_toast = None;
        let quest_toast = None;
        let mut dismemberment = DismemberOutcome::None;
        for _ in 0..attack.pellets {
            if !clear || combat_roll(rpg) * 100.0 >= shot.hit_chance as f32 { continue; }
            let damage = attack.roll_damage(esm, rpg, sneak, true);
            let impact = crate::rpg::apply_player_hit(Some(esm), rpg, shot.actor_idx, actor, rt, point, shot.limb, damage);
            hit = true;
            crit |= impact.critical;
            dmg += impact.damage;
            crippled_legs |= shot.part == VatsBodyPart::Legs && impact.crippled_limb;
            if impact.killed || rt.unconscious_timer > 0.0 {
                killed = impact.killed;
                xp_awarded = impact.xp_awarded;
                level_up_toast = impact.level_up_toast;
                dismemberment = impact.dismemberment;
                break;
            }
        }

        let done = self.exec_index >= self.queued.len();
        if done {
            self.executing = false;
        }

        (
            Some(VatsShotEvent {
                weapon: attack.weapon,
                action,
                actor_idx: shot.actor_idx,
                actor_name: actor.name.clone(),
                hit_point: point,
                part: shot.part,
                hit,
                crit,
                damage: dmg,
                crippled_legs,
                killed,
                xp_awarded,
                level_up_toast,
                quest_toast,
                dismemberment,
            }),
            done,
        )
    }
}

// ============================================================================
// 2. Barter / Merchant Trading
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarterPane {
    Player,
    Merchant,
}

#[derive(Clone, Debug)]
pub struct BarterSession {
    pub merchant_base_id: u32,
    pub merchant_name: String,
    /// Discount percentage from `ShowBarterMenu` (e.g. `75` means 75% of normal price; `0` = standard 100%).
    pub price_scale_pct: i32,
    pub active_pane: BarterPane,
    pub player_selected: usize,
    pub merchant_selected: usize,
}

#[derive(Clone, Debug)]
pub enum BarterActionOutcome {
    Bought { item_name: String, price: u32 },
    Sold { item_name: String, price: u32 },
    InsufficientPlayerCaps { needed: u32, have: u32 },
    InsufficientMerchantCaps { needed: u32, have: u32 },
    Empty,
}

impl BarterSession {
    /// Open a barter trading session with a merchant NPC, populating their stock & caps from
    /// `FalloutNV.esm` vendor `CONT` chests + `NPC_` inventory on first trade.
    pub fn open(
        esm: &EsmIndex,
        rpg: &mut RpgState,
        merchant_base_id: u32,
        merchant_name: &str,
        script_discount: i32,
    ) -> Self {
        ensure_merchant_initialized(esm, rpg, merchant_base_id, merchant_name);
        let price_scale_pct = if script_discount > 0 && script_discount < 100 {
            script_discount
        } else {
            100
        };
        Self {
            merchant_base_id,
            merchant_name: merchant_name.to_string(),
            price_scale_pct,
            active_pane: BarterPane::Merchant,
            player_selected: 0,
            merchant_selected: 0,
        }
    }

    pub fn buy_price(&self, esm: &EsmIndex, rpg: &RpgState, form_id: u32) -> u32 {
        let base = esm.item_value(form_id).max(1) as f32;
        let barter = rpg.skill(Skill::Barter);
        let barter_factor = rpg.gmst.barter_buy_factor(barter) * rpg.cached_perk_mods.barter_buy_mult;
        let disc = (self.price_scale_pct as f32 / 100.0).clamp(0.5, 1.0);
        (base * barter_factor * disc).round().max(1.0) as u32
    }

    pub fn sell_price(&self, esm: &EsmIndex, rpg: &RpgState, form_id: u32) -> u32 {
        let base = esm.item_value(form_id).max(1) as f32;
        let barter = rpg.skill(Skill::Barter);
        let barter_factor =
            rpg.gmst.barter_sell_factor(barter) * rpg.cached_perk_mods.barter_sell_mult;
        let buy = self.buy_price(esm, rpg, form_id);
        let sell = (base * barter_factor).round().max(1.0) as u32;
        sell.min(buy)
    }

    pub fn merchant_caps(&self, rpg: &RpgState) -> u32 {
        *rpg.merchant_caps.get(&self.merchant_base_id).unwrap_or(&0)
    }

    pub fn merchant_stock<'a>(&self, rpg: &'a RpgState) -> &'a [InventoryItem] {
        rpg.merchant_stock
            .get(&self.merchant_base_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn move_selection(&mut self, delta: i32, rpg: &RpgState) {
        let len = match self.active_pane {
            BarterPane::Player => rpg.inventory.len(),
            BarterPane::Merchant => self.merchant_stock(rpg).len(),
        };
        if len == 0 {
            return;
        }
        let cur = match self.active_pane {
            BarterPane::Player => &mut self.player_selected,
            BarterPane::Merchant => &mut self.merchant_selected,
        };
        if *cur >= len {
            *cur = len - 1;
        }
        *cur = (*cur as i32 + delta).rem_euclid(len as i32) as usize;
    }

    pub fn toggle_pane(&mut self) {
        self.active_pane = match self.active_pane {
            BarterPane::Player => BarterPane::Merchant,
            BarterPane::Merchant => BarterPane::Player,
        };
    }

    /// Execute one buy or sell transaction on the currently highlighted row.
    pub fn trade_selected(&mut self, esm: &EsmIndex, rpg: &mut RpgState) -> BarterActionOutcome {
        self.trade_selected_qty(esm, rpg, 1)
    }

    /// Execute up to `qty` buy/sell units on the currently highlighted row.
    pub fn trade_selected_qty(
        &mut self,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        qty: u32,
    ) -> BarterActionOutcome {
        let req_qty = qty.max(1);
        match self.active_pane {
            BarterPane::Merchant => {
                let stock_len = self.merchant_stock(rpg).len();
                if stock_len == 0 {
                    return BarterActionOutcome::Empty;
                }
                if self.merchant_selected >= stock_len {
                    self.merchant_selected = stock_len - 1;
                }
                let row = &self.merchant_stock(rpg)[self.merchant_selected];
                let form_id = row.form_id;
                let avail = row.count.max(1);
                let count = req_qty.min(avail);
                let unit_price = self.buy_price(esm, rpg, form_id);
                let price = unit_price.saturating_mul(count);
                if rpg.caps < price {
                    return BarterActionOutcome::InsufficientPlayerCaps {
                        needed: price,
                        have: rpg.caps,
                    };
                }
                rpg.caps -= price;
                *rpg.merchant_caps.entry(self.merchant_base_id).or_insert(0) += price;
                if let Some(list) = rpg.merchant_stock.get_mut(&self.merchant_base_id) {
                    if let Some(entry) = list.get_mut(self.merchant_selected) {
                        entry.count = entry.count.saturating_sub(count);
                        if entry.count == 0 {
                            list.remove(self.merchant_selected);
                            if !list.is_empty() && self.merchant_selected >= list.len() {
                                self.merchant_selected = list.len() - 1;
                            }
                        }
                    }
                }
                rpg.add_item(esm, form_id, count);
                let base_name = esm.item_display_name(form_id);
                let item_name = if count > 1 {
                    format!("{base_name} x{count}")
                } else {
                    base_name
                };
                BarterActionOutcome::Bought { item_name, price }
            }
            BarterPane::Player => {
                if rpg.inventory.is_empty() {
                    return BarterActionOutcome::Empty;
                }
                if self.player_selected >= rpg.inventory.len() {
                    self.player_selected = rpg.inventory.len() - 1;
                }
                let row = &rpg.inventory[self.player_selected];
                let form_id = row.form_id;
                let avail = row.count.max(1);
                let count = req_qty.min(avail);
                let unit_price = self.sell_price(esm, rpg, form_id);
                let price = unit_price.saturating_mul(count);
                let mcaps = self.merchant_caps(rpg);
                if mcaps < price {
                    return BarterActionOutcome::InsufficientMerchantCaps {
                        needed: price,
                        have: mcaps,
                    };
                }
                if !rpg.remove_item(form_id, count) {
                    return BarterActionOutcome::Empty;
                }
                if !rpg.inventory.is_empty() && self.player_selected >= rpg.inventory.len() {
                    self.player_selected = rpg.inventory.len() - 1;
                }
                rpg.caps = rpg.caps.saturating_add(price);
                *rpg.merchant_caps.entry(self.merchant_base_id).or_insert(0) =
                    mcaps.saturating_sub(price);
                let list = rpg.merchant_stock.entry(self.merchant_base_id).or_default();
                if let Some(ex) = list.iter_mut().find(|it| it.form_id == form_id) {
                    ex.count = ex.count.saturating_add(count);
                } else {
                    list.push(InventoryItem::new(form_id, count));
                }
                let base_name = esm.item_display_name(form_id);
                let item_name = if count > 1 {
                    format!("{base_name} x{count}")
                } else {
                    base_name
                };
                BarterActionOutcome::Sold { item_name, price }
            }
        }
    }
}

/// True when `npc_id` (or its `CLAS` class record) advertises the `AIDT` Repair service flag (`0x0002_0000`).
pub fn npc_offers_repair(esm: &EsmIndex, npc_id: u32) -> bool {
    let Some(npc) = esm.npcs.get(&npc_id) else {
        return false;
    };
    if npc.offers_repair() {
        return true;
    }
    npc.class_id
        .and_then(|cid| esm.classes.get(&cid))
        .map(|c| (c.services & AIDT_SERVICE_REPAIR) != 0)
        .unwrap_or(false)
}

/// Resolve an NPC's effective Repair skill cap (`10..=100`), reading parsed `DNAM` (`base + offset`)
/// when present and falling back to class tag / level-scaled defaults (`50..=100`) on Pack v24 / auto-calc NPCs.
pub fn npc_repair_skill(esm: &EsmIndex, npc_id: u32) -> u8 {
    let Some(npc) = esm.npcs.get(&npc_id) else {
        return 60;
    };
    if npc.repair_skill >= 20 {
        return npc.repair_skill.clamp(10, 100);
    }
    let repair_tagged = npc
        .class_id
        .and_then(|cid| esm.classes.get(&cid))
        .map(|c| c.tag_skills.iter().any(|&av| av == 7 || av == 39))
        .unwrap_or(false);
    let base: i32 = if repair_tagged { 75 } else { 60 };
    let bonus = (npc.level.max(0) as i32) / 2;
    (base + bonus).clamp(50, 100) as u8
}

/// Compute FNV-style NPC repair fee proportional to base value × condition delta, discounted up to 25% by Barter.
pub fn npc_repair_cost(
    esm: &EsmIndex,
    rpg: &RpgState,
    form_id: u32,
    cur_cond: f32,
    target_cond: f32,
) -> u32 {
    let delta = ((target_cond - cur_cond) / 100.0).clamp(0.0, 1.0);
    if delta <= 0.001 {
        return 0;
    }
    let base = esm.item_value(form_id).max(10) as f32;
    let barter = rpg.skill(Skill::Barter) as f32;
    let barter_disc = (1.0 - (barter / 100.0) * 0.25).clamp(0.75, 1.0);
    (base * delta * 1.15 * barter_disc).round().max(1.0) as u32
}

#[derive(Clone, Debug)]
pub struct NpcRepairEntry {
    pub form_id: u32,
    pub name: String,
    pub equipped: bool,
    pub cur_cond: f32,
    pub target_cond: f32,
    pub cost: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NpcRepairOutcome {
    Repaired {
        item_name: String,
        old_cond: f32,
        new_cond: f32,
        cost: u32,
    },
    InsufficientCaps {
        needed: u32,
        have: u32,
    },
    AlreadyAtMax {
        item_name: String,
        cap: u8,
    },
    Empty,
}

/// Paid NPC Repair Service session (`FN_SHOW_REPAIR_MENU` `0x117A` / Barter repair shortcut, `MenuMode 1034`).
#[derive(Clone, Debug)]
pub struct NpcRepairSession {
    pub merchant_base_id: u32,
    pub merchant_name: String,
    pub repair_cap: u8,
    pub selected: usize,
    pub status: String,
}

impl NpcRepairSession {
    pub fn open(esm: &EsmIndex, merchant_base_id: u32, merchant_name: &str) -> Self {
        let cap = npc_repair_skill(esm, merchant_base_id).clamp(10, 100);
        Self {
            merchant_base_id,
            merchant_name: merchant_name.to_string(),
            repair_cap: cap,
            selected: 0,
            status: String::new(),
        }
    }

    pub fn open_with_cap(merchant_base_id: u32, merchant_name: &str, repair_cap: u8) -> Self {
        Self {
            merchant_base_id,
            merchant_name: merchant_name.to_string(),
            repair_cap: repair_cap.clamp(10, 100),
            selected: 0,
            status: String::new(),
        }
    }

    /// Return all player weapons/armor whose current condition is below `self.repair_cap`.
    pub fn repairable_items(&self, esm: &EsmIndex, rpg: &RpgState) -> Vec<NpcRepairEntry> {
        let cap_f = self.repair_cap as f32;
        let mut out: Vec<NpcRepairEntry> = rpg
            .inventory
            .iter()
            .filter(|it| {
                (esm.weapons.contains_key(&it.form_id) || esm.armors.contains_key(&it.form_id))
                    && it.condition + 0.5 < cap_f
            })
            .map(|it| {
                let cur = it.condition.clamp(0.0, 100.0);
                let target = cap_f.min(100.0);
                let cost = npc_repair_cost(esm, rpg, it.form_id, cur, target);
                NpcRepairEntry {
                    form_id: it.form_id,
                    name: esm.item_display_name(it.form_id),
                    equipped: rpg.equipped_weapon == Some(it.form_id)
                        || rpg.equipped_armor == Some(it.form_id),
                    cur_cond: cur,
                    target_cond: target,
                    cost,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.equipped
                .cmp(&a.equipped)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.form_id.cmp(&b.form_id))
        });
        out
    }

    pub fn move_selection(&mut self, delta: i32, esm: &EsmIndex, rpg: &RpgState) {
        let len = self.repairable_items(esm, rpg).len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let cur = self.selected.min(len - 1);
        self.selected = (cur as i32 + delta).rem_euclid(len as i32) as usize;
    }

    pub fn repair_selected(&mut self, esm: &EsmIndex, rpg: &mut RpgState) -> NpcRepairOutcome {
        let entries = self.repairable_items(esm, rpg);
        if entries.is_empty() {
            self.selected = 0;
            return NpcRepairOutcome::Empty;
        }
        let idx = self.selected.min(entries.len() - 1);
        let entry = &entries[idx];
        if entry.cur_cond + 0.5 >= entry.target_cond {
            return NpcRepairOutcome::AlreadyAtMax {
                item_name: entry.name.clone(),
                cap: self.repair_cap,
            };
        }
        if rpg.caps < entry.cost {
            return NpcRepairOutcome::InsufficientCaps {
                needed: entry.cost,
                have: rpg.caps,
            };
        }
        rpg.caps -= entry.cost;
        *rpg.merchant_caps.entry(self.merchant_base_id).or_insert(0) += entry.cost;
        if let Some(it) = rpg.inventory.iter_mut().find(|i| i.form_id == entry.form_id) {
            it.condition = entry.target_cond;
        }
        rpg.item_conditions.insert(entry.form_id, entry.target_cond);
        let remaining = entries.len().saturating_sub(1);
        if remaining == 0 {
            self.selected = 0;
        } else if self.selected >= remaining {
            self.selected = remaining - 1;
        }
        NpcRepairOutcome::Repaired {
            item_name: entry.name.clone(),
            old_cond: entry.cur_cond,
            new_cond: entry.target_cond,
            cost: entry.cost,
        }
    }
}

/// Initialize a merchant's stock and caps from `FalloutNV.esm` data only:
/// the merchant reference's `ACHR::XMRC` vendor chest (`CONT::CNTO` rolled through `LVLI` with
/// `LVLO` counts / `LVLD` chance-none), with `Caps001` entries becoming the merchant's caps and
/// `ACBS` barter gold as the fallback caps when the chest has none.
pub fn ensure_merchant_initialized(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    merchant_base_id: u32,
    _merchant_name: &str,
) {
    if rpg.merchant_stock.contains_key(&merchant_base_id) {
        return;
    }
    const CAPS: u32 = 0x0000_000f;
    // `XMRC` links are per placed reference; pick the (lowest) ref of this base that has one.
    let mut chest: Option<(u32, u32)> = None;
    for (&actor_ref, &(chest_ref, chest_base)) in &esm.merchant_containers {
        let base = esm.persistent_actors.get(&actor_ref).map(|m| m.base_id);
        if (base == Some(merchant_base_id) || actor_ref == merchant_base_id)
            && chest.map(|(r, _)| chest_ref < r).unwrap_or(true)
        {
            chest = Some((chest_ref, chest_base));
        }
    }
    let mut rolled: Vec<(u32, u32)> = Vec::new();
    if let Some((chest_ref, chest_base)) = chest {
        if let Some(cont) = esm.containers.get(&chest_base) {
            let mut rng = chest_ref.wrapping_mul(0x9E37_79B1) | 1;
            for &(item_id, count) in &cont.items {
                esm.roll_leveled_items(item_id, count.max(1) as u32, rpg.level.max(1), &mut rng, &mut rolled);
            }
        }
    }
    let mut caps = 0u32;
    let mut stock: Vec<InventoryItem> = Vec::new();
    for (fid, qty) in rolled {
        if fid == CAPS {
            caps = caps.saturating_add(qty);
        } else if qty > 0 {
            stock.push(InventoryItem::new(fid, qty));
        }
    }
    if caps == 0 {
        caps = esm
            .actor_base_profile(merchant_base_id)
            .map(|p| p.stats.barter_gold as u32)
            .unwrap_or(0);
    }
    rpg.merchant_caps.insert(merchant_base_id, caps);
    rpg.merchant_stock.insert(merchant_base_id, stock);
}

// ============================================================================
// 3. Lockpicking Mini-Game (`XLOC`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockpickTargetKind {
    Door(usize),
    SwingDoor(usize),
    Container(usize),
}

#[derive(Clone, Debug)]
pub struct LockpickSession {
    pub target: LockpickTargetKind,
    pub ref_id: u32,
    pub target_name: String,
    pub lock: LockData,
    /// Deterministic sweet-spot angle in degrees (`-72.0..=+72.0`) per lock `ref_id`.
    pub sweet_spot_deg: f32,
    /// Half-width in degrees inside which the cylinder turns to 100% and unlocks.
    pub sweet_half_width: f32,
    /// Current bobby pin angle (`-90.0..=+90.0`).
    pub pin_angle_deg: f32,
    /// Current lock cylinder rotation (`0.0..=1.0`, `1.0` = unlocked).
    pub cylinder_turn: f32,
    /// Stress accumulated while pushing against a bound lock (`0.0..=1.0`; `>= 1.0` snaps pin).
    pub pin_stress: f32,
    /// Visual rattle/shake amplitude when bound (`0.0..=1.0`).
    pub shake: f32,
    pub is_binding: bool,
    pub status_hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockpickOutcome {
    InProgress,
    Unlocked { xp_awarded: u32 },
    PinBroken { pins_left: u32 },
    OutOfPins,
}

/// Minimum FNV `Lockpick` skill required to attempt a lock of the given `XLOC` level.
pub fn required_lockpick_skill(lock_level: u8) -> u8 {
    match lock_level {
        0..=24 => 0,
        25..=49 => 25,
        50..=74 => 50,
        75..=99 => 75,
        _ => 100,
    }
}

/// Resolve the reward for one of the five authored difficulty tiers. Use the
/// unsuffixed GMST when a data set has no per-tier entry.
fn access_reward(esm: &EsmIndex, prefix: &str, difficulty: u8) -> u32 {
    let Some(suffix) = ["VeryEasy", "Easy", "Average", "Hard", "VeryHard"].get(difficulty as usize) else {
        return 0;
    };
    let default = esm.gmst_int(prefix, 20);
    esm.gmst_int(&format!("{prefix}{suffix}"), default).max(0) as u32
}

/// Display a *present* XLOC or Lock command, including level zero.
pub fn lock_label(level: u8, zh: bool) -> &'static str {
    let (en, cn) = if level >= 250 {
        ("Requires Key", "需要钥匙")
    } else {
        match required_lockpick_skill(level) {
            0 => ("Very Easy", "非常简单"),
            25 => ("Easy", "简单"),
            50 => ("Average", "中等"),
            75 => ("Hard", "困难"),
            _ => ("Very Hard", "非常困难"),
        }
    };
    if zh {
        cn
    } else {
        en
    }
}

impl LockpickSession {
    pub fn open(
        target: LockpickTargetKind,
        ref_id: u32,
        target_name: &str,
        lock: LockData,
    ) -> Self {
        Self::open_with_skill(target, ref_id, target_name, lock, 15)
    }

    /// Open a lockpicking session with sweet-spot width scaled by the player's `Lockpick` skill.
    pub fn open_with_skill(
        target: LockpickTargetKind,
        ref_id: u32,
        target_name: &str,
        lock: LockData,
        lockpick_skill: u8,
    ) -> Self {
        Self::open_with_skill_localized(target, ref_id, target_name, lock, lockpick_skill, false)
    }

    pub fn open_with_skill_localized(
        target: LockpickTargetKind,
        ref_id: u32,
        target_name: &str,
        lock: LockData,
        lockpick_skill: u8,
        is_zh: bool,
    ) -> Self {
        let sweet_spot_deg = deterministic_sweet_spot(ref_id);
        let base_width = match required_lockpick_skill(lock.level) {
            0 => 20.0,
            25 => 15.0,
            50 => 11.5,
            75 => 9.0,
            _ => 7.0,
        };
        let skill_bonus = ((lockpick_skill as f32 - 15.0).max(0.0) * 0.14).min(12.0);
        let sweet_half_width = (base_width + skill_bonus).clamp(6.5, 32.0);
        Self {
            target,
            ref_id,
            target_name: target_name.to_string(),
            lock,
            sweet_spot_deg,
            sweet_half_width,
            pin_angle_deg: 0.0,
            cylinder_turn: 0.0,
            pin_stress: 0.0,
            shake: 0.0,
            is_binding: false,
            status_hint: if is_zh {
                "调整发卡 [A/D/左摇杆]，转动锁芯 [A/R2/W/Space]".to_string()
            } else {
                "Rotate pin [A/D], turn lock [A/R2/W/Space]".to_string()
            },
        }
    }

    /// Maximum lock cylinder turn (`0.08..=1.0`) permitted at the given bobby pin angle.
    pub fn max_turn_for_angle(&self, angle_deg: f32) -> f32 {
        let dist = (angle_deg - self.sweet_spot_deg).abs();
        if dist <= self.sweet_half_width {
            1.0
        } else {
            let outside = dist - self.sweet_half_width;
            (0.92 - outside / 58.0).clamp(0.08, 0.92)
        }
    }

    /// Advance lockpicking simulation by `dt` seconds.
    /// `rotate_axis`: `-1.0..=+1.0` (rotate bobby pin when not turning cylinder).
    /// `turning`: `true` while holding torque input (`W`/`Space`/`R2`/`A`).
    pub fn step(
        &mut self,
        dt: f32,
        rotate_axis: f32,
        turning: bool,
        esm: &EsmIndex,
        rpg: &mut RpgState,
    ) -> LockpickOutcome {
        self.step_localized(dt, rotate_axis, turning, esm, rpg, false)
    }

    pub fn step_localized(
        &mut self,
        dt: f32,
        rotate_axis: f32,
        turning: bool,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        is_zh: bool,
    ) -> LockpickOutcome {
        let dt = dt.clamp(0.001, 0.05);
        if rpg.bobby_pin_count(esm) == 0 {
            self.status_hint = if is_zh {
                "发卡已用尽！".to_string()
            } else {
                "No Bobby Pins remaining!".to_string()
            };
            return LockpickOutcome::OutOfPins;
        }

        if turning {
            let max_turn = self.max_turn_for_angle(self.pin_angle_deg);
            if self.cylinder_turn < max_turn {
                self.cylinder_turn = (self.cylinder_turn + dt * 1.45).min(max_turn);
                self.is_binding = false;
                self.shake = (self.shake - dt * 5.0).max(0.0);
                self.status_hint = if max_turn >= 0.99 {
                    if is_zh {
                        "快开了——继续转动！".to_string()
                    } else {
                        "Almost there - keep turning!".to_string()
                    }
                } else if is_zh {
                    "正在转动锁芯……".to_string()
                } else {
                    "Cylinder turning...".to_string()
                };
            }

            if self.cylinder_turn >= 0.995 {
                let xp = if rpg.unlocked_refs.insert(self.ref_id) {
                    access_reward(esm, "iXPRewardPickLock", required_lockpick_skill(self.lock.level) / 25)
                } else {
                    0
                };
                if xp > 0 { let _ = rpg.award_xp(xp); }
                self.status_hint = if is_zh {
                    format!("开锁成功！(+{xp} 经验)")
                } else {
                    format!("UNLOCKED! (+{xp} XP)")
                };
                return LockpickOutcome::Unlocked { xp_awarded: xp };
            }

            if self.cylinder_turn >= max_turn - 0.005 && max_turn < 0.995 {
                self.is_binding = true;
                self.shake = 1.0;
                self.pin_stress += dt * 1.15;
                self.status_hint = if is_zh {
                    "卡住了！松开并调整发卡角度！".to_string()
                } else {
                    "Binding! Release and adjust bobby pin!".to_string()
                };
                if self.pin_stress >= 1.0 {
                    let _ = rpg.consume_bobby_pin(esm);
                    self.pin_stress = 0.0;
                    self.cylinder_turn = 0.0;
                    self.is_binding = false;
                    self.shake = 1.0;
                    let left = rpg.bobby_pin_count(esm);
                    self.status_hint = if is_zh {
                        format!("发卡折断！(剩余 {left} 根)")
                    } else {
                        format!("Bobby Pin snapped! ({left} left)")
                    };
                    return if left == 0 {
                        LockpickOutcome::OutOfPins
                    } else {
                        LockpickOutcome::PinBroken { pins_left: left }
                    };
                }
            }
        } else {
            self.is_binding = false;
            self.cylinder_turn = (self.cylinder_turn - dt * 2.4).max(0.0);
            self.pin_stress = (self.pin_stress - dt * 0.85).max(0.0);
            self.shake = (self.shake - dt * 6.0).max(0.0);
            if rotate_axis.abs() > 0.05 {
                self.pin_angle_deg = (self.pin_angle_deg + rotate_axis * 105.0 * dt).clamp(-90.0, 90.0);
                self.status_hint = if is_zh {
                    "调整发卡 [A/D/左摇杆]，测试锁芯 [A/R2/W/Space]".to_string()
                } else {
                    "Rotate pin [A/D], test lock [A/R2/W/Space]".to_string()
                };
            }
        }

        LockpickOutcome::InProgress
    }
}

pub fn deterministic_sweet_spot(ref_id: u32) -> f32 {
    let mut x = ref_id ^ 0x5A3C_96F1;
    x = x.wrapping_mul(0x27D4_EB2D);
    x ^= x >> 15;
    ((x % 145) as f32) - 72.0
}

// ============================================================================
// 4. ROBCO Industries Termlink Computer Hacking (`TERM`)
// ============================================================================

const WORDS_5: &[&str] = &[
    "VAULT", "LASER", "RADAR", "MOJAV", "SALVO", "GHOST", "STEEL", "POWER", "SPARK", "CRYPT",
    "LOCKS", "GUARD", "ROBOT", "SHIFT", "BRAIN", "SOLAR", "CRATE", "STORM", "PATCH", "ENTRY",
];
const WORDS_6: &[&str] = &[
    "MOJAVE", "DESERT", "PIPBOY", "SIERRA", "RANGER", "SAFETY", "ACCESS", "CIPHER", "SYSTEM",
    "MEMORY", "SECURE", "MATRIX", "TARGET", "SIGNAL", "PLASMA", "LOCKED",
];
const WORDS_7: &[&str] = &[
    "NUCLEAR", "FALLOUT", "ROBCOOS", "SECURON", "COURIER", "TERMLNK", "PASSKEY", "COMMAND",
    "DEFENSE", "PROGRAM", "CIRCUIT", "ARCHIVE", "NETWORK", "REACTOR",
];

/// Compute authentic Fallout Termlink positional likeness (`0..=min(a.len(), b.len())`).
pub fn word_likeness(a: &str, b: &str) -> usize {
    a.bytes()
        .zip(b.bytes())
        .filter(|(ca, cb)| ca.eq_ignore_ascii_case(cb))
        .count()
}

/// Minimum `Science` skill required for a `TERM` `DNAM[0]` lock difficulty.
pub fn required_science_skill(difficulty: u8) -> u8 {
    match difficulty {
        0 => 0,
        1 => 25,
        2 => 50,
        3 => 75,
        4 => 100,
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalGuessOutcome {
    Wrong { likeness: usize, word_len: usize, attempts_left: u8 },
    Unlocked { xp_awarded: u32 },
    LockedOut,
    AlreadyUnlocked,
}

#[derive(Clone, Debug)]
pub struct TerminalHackSession {
    pub terminal_ref_id: u32,
    pub terminal_base_id: u32,
    pub terminal_name: String,
    pub difficulty: u8,
    pub required_science: u8,
    pub unlock_xp: u32,
    pub player_science: u8,
    pub linked_ref_id: Option<u32>,
    pub attempts_left: u8,
    pub max_attempts: u8,
    pub words: Vec<String>,
    pub password_idx: usize,
    pub tried: Vec<bool>,
    pub selected: usize,
    pub history: Vec<(String, usize, usize)>,
    pub unlocked: bool,
    pub locked_out: bool,
    pub header_desc: String,
    pub entries: Vec<(String, String)>,
    /// Form providing the current page. Self and GetLinkedRef still use the placed root.
    pub menu_id: u32,
    pub menu_stack: Vec<(u32, usize)>,
    /// Visible row -> index in the current TERM, before applying CTDA filters.
    pub entry_indices: Vec<usize>,
    pub selected_entry: usize,
    pub active_entry_body: Option<String>,
    pub body_scroll: usize,
    pub safe_unlocked: bool,
    pub status_line: String,
}

impl TerminalHackSession {
    pub fn is_unlocked(term: &TerminalInstance, rpg: &RpgState) -> bool {
        !rpg.lock_state(term.form_id, None).1 && (term.unlocked_by_default
            || rpg.hacked_terminals.contains(&term.form_id)
            || rpg.unlocked_refs.contains(&term.form_id))
    }

    pub fn open(
        term_inst: &TerminalInstance,
        esm: &EsmIndex,
        rpg: &RpgState,
        cell_id: Option<u32>,
    ) -> Self {
        let term_rec = esm.terminals.get(&term_inst.base_id);
        let player_science = rpg.skill(Skill::Science);
        let difficulty = term_rec.map(|r| r.difficulty).unwrap_or(term_inst.difficulty);
        let required_science = required_science_skill(difficulty);
        let already_unlocked = Self::is_unlocked(term_inst, rpg);

        let bank: &[&str] = match difficulty {
            0 | 1 => WORDS_5,
            2 => WORDS_6,
            _ => WORDS_7,
        };
        // Higher Science trims dud candidate words for authentic RPG progression!
        let base_count: usize = match difficulty {
            0 => 6,
            1 => 8,
            2 => 9,
            _ => 10,
        };
        let science_trim = ((player_science.saturating_sub(required_science)) / 25) as usize;
        let word_count = base_count.saturating_sub(science_trim).clamp(4, bank.len());

        // Deterministic shuffle from terminal_ref_id
        let mut seed = term_inst.form_id ^ 0x9E37_79B9;
        let mut indices: Vec<usize> = (0..bank.len()).collect();
        for i in (1..indices.len()).rev() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let j = ((seed >> 16) as usize) % (i + 1);
            indices.swap(i, j);
        }
        let words: Vec<String> = indices
            .into_iter()
            .take(word_count)
            .map(|idx| bank[idx].to_string())
            .collect();
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let password_idx = ((seed >> 16) as usize) % words.len().max(1);

        let mut session = Self {
            terminal_ref_id: term_inst.form_id,
            terminal_base_id: term_inst.base_id,
            terminal_name: term_inst.name.clone(),
            difficulty,
            required_science,
            unlock_xp: access_reward(esm, "iXPRewardHackComputer", difficulty),
            player_science,
            linked_ref_id: term_inst.linked_ref_id,
            attempts_left: 4,
            max_attempts: 4,
            tried: vec![false; words.len()],
            words,
            password_idx,
            selected: 0,
            history: Vec::new(),
            unlocked: already_unlocked,
            locked_out: false,
            header_desc: String::new(),
            entries: Vec::new(),
            menu_id: term_inst.base_id,
            menu_stack: Vec::new(),
            entry_indices: Vec::new(),
            selected_entry: 0,
            active_entry_body: None,
            body_scroll: 0,
            safe_unlocked: false,
            status_line: if already_unlocked {
                "ACCESS GRANTED — Select a terminal command.".to_string()
            } else {
                "ENTER PASSWORD NOW".to_string()
            },
        };
        session.refresh_menu(esm, rpg, cell_id);
        session
    }

    pub fn password(&self) -> &str {
        self.words
            .get(self.password_idx)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.unlocked {
            if self.entries.is_empty() {
                return;
            }
            let n = self.entries.len() as i32;
            self.selected_entry = (self.selected_entry as i32 + delta).rem_euclid(n) as usize;
        } else if !self.locked_out && !self.words.is_empty() {
            let n = self.words.len() as i32;
            self.selected = (self.selected as i32 + delta).rem_euclid(n) as usize;
        }
    }

    /// Submit the currently selected candidate password word.
    pub fn submit_guess(&mut self, rpg: &mut RpgState) -> TerminalGuessOutcome {
        if self.unlocked {
            return TerminalGuessOutcome::AlreadyUnlocked;
        }
        if self.locked_out || self.words.is_empty() {
            return TerminalGuessOutcome::LockedOut;
        }
        let idx = self.selected.min(self.words.len() - 1);
        let guess = self.words[idx].clone();
        let target = self.password().to_string();
        let likeness = word_likeness(&guess, &target);
        let wlen = target.len();
        self.tried[idx] = true;
        self.history.push((guess.clone(), likeness, wlen));

        if idx == self.password_idx || likeness == wlen {
            self.unlocked = true;
            let first_hack = rpg.hacked_terminals.insert(self.terminal_ref_id);
            let xp = if first_hack { self.unlock_xp } else { 0 };
            if xp > 0 { let _ = rpg.award_xp(xp); }
            // Only the terminal is hacked. A linked object may be a door, actor or
            // another device and changes only if an authored script acts on it.
            rpg.script_locals.remove(&(self.terminal_ref_id, 0xFF04));
            rpg.unlocked_refs.insert(self.terminal_ref_id);
            self.status_line = if xp > 0 {
                format!("EXACT MATCH! Access Granted (+{xp} XP)")
            } else {
                "EXACT MATCH! Access Granted.".to_string()
            };
            TerminalGuessOutcome::Unlocked { xp_awarded: xp }
        } else {
            self.attempts_left = self.attempts_left.saturating_sub(1);
            if self.attempts_left == 0 {
                self.locked_out = true;
                self.status_line = "TERMINAL LOCKED — Exit and retry.".to_string();
                TerminalGuessOutcome::LockedOut
            } else {
                self.status_line = format!(
                    "Entry denied. Likeness={likeness}/{wlen} ({} left)",
                    self.attempts_left
                );
                TerminalGuessOutcome::Wrong {
                    likeness,
                    word_len: wlen,
                    attempts_left: self.attempts_left,
                }
            }
        }
    }

    pub fn refresh_menu(&mut self, esm: &EsmIndex, rpg: &RpgState, cell_id: Option<u32>) {
        let previous = self.entry_indices.get(self.selected_entry).copied();
        self.entries.clear();
        self.entry_indices.clear();
        self.safe_unlocked = self.linked_ref_id.is_some_and(|id| rpg.unlocked_refs.contains(&id));
        let Some(page) = esm.terminals.get(&self.menu_id) else { return };
        self.header_desc = page.desc.trim().to_string();
        // The user supplies skills/inventory for Subject conditions. Run On Linked
        // Reference still points to the device wired to this terminal placement.
        let mut ctx = rpg.build_condition_context(crate::polish::PLAYER_BASE_ID, None, false, cell_id);
        ctx.linked_ref_id = self.linked_ref_id;
        for (index, item) in page.items.iter().enumerate() {
            if item.label.trim().is_empty() || !eval_conditions_with_esm(&item.conditions, &ctx, esm) {
                continue;
            }
            let mut body = item.result_text.trim().to_string();
            if let Some(note) = item.item_id.or(item.note_id).and_then(|id| esm.notes.get(&id)) {
                let text = note.text.trim();
                if !text.is_empty() {
                    if !body.is_empty() { body.push_str("\n\n"); }
                    body.push_str(text);
                }
            }
            self.entries.push((item.label.trim().to_string(), body));
            self.entry_indices.push(index);
        }
        self.selected_entry = previous
            .and_then(|index| self.entry_indices.iter().position(|&i| i == index))
            .unwrap_or_else(|| self.selected_entry.min(self.entries.len().saturating_sub(1)));
    }

    /// Recheck the selected command before dispatch. If a MenuMode script hid it,
    /// cancel this press instead of running the next visible row by mistake.
    pub(crate) fn selected_item<'a>(
        &mut self, esm: &'a EsmIndex, rpg: &RpgState, cell_id: Option<u32>,
    ) -> Option<&'a TerminalMenuItem> {
        if !self.unlocked { return None; }
        let index = self.entry_indices.get(self.selected_entry).copied();
        self.refresh_menu(esm, rpg, cell_id);
        let index = index?;
        if self.entry_indices.get(self.selected_entry) != Some(&index) { return None; }
        esm.terminals.get(&self.menu_id)?.items.get(index)
    }

    pub(crate) fn show_result(
        &mut self, item: &TerminalMenuItem, esm: &EsmIndex, rpg: &mut RpgState, cell_id: Option<u32>,
    ) {
        if item.flags & 1 != 0 {
            if let Some(id) = item.item_id.or(item.note_id).filter(|id| esm.notes.contains_key(id)) {
                rpg.notes.insert(id);
            }
        }
        let (label, body) = &self.entries[self.selected_entry];
        self.status_line = label.clone();
        self.active_entry_body = (!body.is_empty()).then(|| body.clone());
        self.body_scroll = 0;
        // Old packs only carried note_id and could store TNAM there.
        if let Some(next) = item.sub_menu_id.or(item.note_id).filter(|id| esm.terminals.contains_key(id)) {
            if next != self.menu_id {
                if let Some(index) = self.menu_stack.iter().position(|&(id, _)| id == next) {
                    self.selected_entry = self.menu_stack[index].1;
                    self.menu_stack.truncate(index);
                } else {
                    self.menu_stack.push((self.menu_id, self.selected_entry));
                    self.selected_entry = 0;
                }
                self.menu_id = next;
                self.entry_indices.clear();
            }
        }
        // Includes ANAM Force Redraw, as well as any new eligibility after a script.
        self.refresh_menu(esm, rpg, cell_id);
    }

    /// Return false at the root so the caller can close the terminal.
    pub fn back(&mut self, esm: &EsmIndex, rpg: &RpgState, cell_id: Option<u32>) -> bool {
        let Some((parent, selected)) = self.menu_stack.pop() else { return false };
        self.menu_id = parent;
        self.selected_entry = selected;
        self.entry_indices.clear();
        self.active_entry_body = None;
        self.body_scroll = 0;
        self.status_line.clear();
        self.refresh_menu(esm, rpg, cell_id);
        true
    }
}

// ============================================================================
// 5. Data-Driven ESM `RCPE` / `RCCT` Crafting (Campfire / Workbench / Reloading Bench)
// ============================================================================

/// Crafting station category mapped live to `FalloutNV.esm` `RCCT` records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CraftStationKind {
    #[default]
    Campfire,
    Workbench,
    ReloadingBench,
    Category(u32),
}

impl CraftStationKind {
    pub fn rcct_edid(self) -> &'static str {
        match self {
            Self::Campfire => "CampfireRecipes",
            Self::Workbench => "WorkbenchRecipes",
            Self::ReloadingBench => "ReloadingBenchRecipes",
            Self::Category(_) => "",
        }
    }

    pub fn title_en(self) -> &'static str {
        match self {
            Self::Campfire => "CAMPFIRE CRAFTING",
            Self::Workbench => "WORKBENCH CRAFTING",
            Self::ReloadingBench => "RELOADING BENCH",
            Self::Category(_) => "CRAFTING",
        }
    }

    pub fn title_zh(self) -> &'static str {
        match self {
            Self::Campfire => "篝火制作台",
            Self::Workbench => "工作台制作",
            Self::ReloadingBench => "弹药复装台",
            Self::Category(_) => "制作",
        }
    }

    /// ShowRecipeMenu passes an RCCT FormID. Never infer it from the activator name.
    pub fn from_menu(esm: &EsmIndex, category_id: u32) -> Self {
        [Self::Campfire, Self::Workbench, Self::ReloadingBench]
            .into_iter()
            .find(|kind| {
                esm.find_recipe_category_by_edid(kind.rcct_edid()).is_some_and(|c| c.form_id == category_id)
            })
            .unwrap_or(Self::Category(category_id))
    }

    fn category_id(self, esm: &EsmIndex) -> Option<u32> {
        match self {
            Self::Category(id) => esm.recipe_categories.get(&id),
            _ => esm.find_recipe_category_by_edid(self.rcct_edid()),
        }
        .map(|c| c.form_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicCraftIngredient {
    pub form_id: u32,
    pub qty: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicCraftRecipe {
    pub form_id: u32,
    pub edid: String,
    pub raw_full_name: String,
    pub skill_av: i32,
    pub skill_level: u8,
    pub category_id: u32,
    pub inputs: Vec<DynamicCraftIngredient>,
    pub outputs: Vec<(u32, u32)>,
}

impl DynamicCraftRecipe {
    pub fn from_esm_record(r: &RcpeRecord) -> Self {
        Self {
            form_id: r.form_id,
            edid: r.edid.clone(),
            raw_full_name: r.full_name.clone(),
            skill_av: r.skill_av,
            skill_level: r.skill_level.min(100) as u8,
            category_id: r.category_id,
            inputs: r
                .inputs
                .iter()
                .map(|&(form_id, qty)| DynamicCraftIngredient {
                    form_id,
                    qty: qty.max(1),
                })
                .collect(),
            outputs: r
                .outputs
                .iter()
                .map(|&(fid, q)| (fid, q.max(1)))
                .collect(),
        }
    }

    /// Resolve localized recipe name from `EsmIndex` (in ZH mode, prefers the output item's
    /// localized `FULL` name when `RCPE::FULL` is still English ASCII!).
    pub fn display_name(&self, esm: &EsmIndex, is_zh: bool) -> String {
        let out_name = self
            .outputs
            .first()
            .map(|&(fid, _)| esm.item_display_name(fid))
            .unwrap_or_default();
        if is_zh && crate::identity::has_non_ascii(&out_name) && !crate::identity::has_non_ascii(&self.raw_full_name) {
            return out_name;
        }
        if !self.raw_full_name.trim().is_empty() {
            return self.raw_full_name.clone();
        }
        if !out_name.is_empty() {
            return out_name;
        }
        self.edid.clone()
    }

    /// Concise effect/output summary derived directly from the output item's ESM record (`ALCH`/`WEAP`/`AMMO`/`MISC`).
    pub fn effect_summary(&self, esm: &EsmIndex, is_zh: bool) -> String {
        let Some(&(out_id, out_qty)) = self.outputs.first() else {
            return String::new();
        };
        if let Some(alch) = esm.alchs.get(&out_id) {
            if alch.heal_hp > 0.5 {
                return if is_zh {
                    format!("产出 x{} · 恢复 {:.0} 生命", out_qty, alch.heal_hp)
                } else {
                    format!("Yields x{} · Restores {:.0} HP", out_qty, alch.heal_hp)
                };
            }
            if alch.rad_delta < -0.5 {
                return if is_zh {
                    format!("产出 x{} · 清除 {:.0} 辐射", out_qty, -alch.rad_delta)
                } else {
                    format!("Yields x{} · Cures {:.0} RADs", out_qty, -alch.rad_delta)
                };
            }
        }
        let val = esm.item_value(out_id);
        let name = esm.item_display_name(out_id);
        if is_zh {
            format!("产出 {name} x{out_qty} (价值 {val})")
        } else {
            format!("Yields {name} x{out_qty} (Val {val})")
        }
    }

    pub fn required_skill(&self) -> Option<(Skill, u8)> {
        if self.skill_level == 0 || self.skill_av < 0 {
            return None;
        }
        Skill::from_av_index(self.skill_av as u32).map(|sk| (sk, self.skill_level))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CraftOutcome {
    Crafted {
        item_name: String,
        quest_completed: bool,
        toast: String,
    },
    MissingIngredients(String),
    SurvivalTooLow { required: u8, current: u8 },
}

#[derive(Clone, Debug)]
pub struct CampfireCraftSession {
    pub station: CraftStationKind,
    pub recipes: Vec<DynamicCraftRecipe>,
    pub selected: usize,
    pub status_line: String,
}

impl Default for CampfireCraftSession {
    fn default() -> Self {
        Self::new()
    }
}

impl CampfireCraftSession {
    /// Create a lazy Campfire crafting session (auto-loads real ESM `RCPE` records on first use).
    pub fn new() -> Self {
        Self {
            station: CraftStationKind::Campfire,
            recipes: Vec::new(),
            selected: 0,
            status_line: String::new(),
        }
    }

    /// Open a live data-driven crafting session for `station` (`Campfire`, `Workbench`, `ReloadingBench`)
    /// directly querying `esm.recipes` (`RCPE`) & `esm.recipe_categories` (`RCCT`)!
    pub fn from_esm(esm: &EsmIndex, rpg: &RpgState, station: CraftStationKind) -> Self {
        let mut s = Self {
            station,
            recipes: Vec::new(),
            selected: 0,
            status_line: String::new(),
        };
        s.refresh_recipes(esm, rpg);
        s
    }

    /// Populate/refresh live `RCPE` recipe list from `esm.recipes` filtered by `self.station`'s `RCCT` category.
    pub fn refresh_recipes(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        let target_cat_id = self.station.category_id(esm);
        let ctx = rpg.build_condition_context(0x0000_0007, None, false, None);

        let mut list: Vec<DynamicCraftRecipe> = esm
            .recipes
            .values()
            .filter(|r| {
                if r.inputs.is_empty() || r.outputs.is_empty() {
                    return false;
                }
                if Some(r.category_id) != target_cat_id {
                    return false;
                }
                r.conditions.is_empty() || eval_conditions_with_esm(&r.conditions, &ctx, esm)
            })
            .map(DynamicCraftRecipe::from_esm_record)
            .collect();

        // Sort: craftable recipes first, then lowest required skill level, then EDID for clean deterministic UX
        list.sort_by(|a, b| {
            let ca = Self::can_craft_recipe(rpg, a);
            let cb = Self::can_craft_recipe(rpg, b);
            cb.cmp(&ca)
                .then_with(|| a.skill_level.cmp(&b.skill_level))
                .then_with(|| a.edid.cmp(&b.edid))
        });

        self.recipes = list;
        if !self.recipes.is_empty() && self.selected >= self.recipes.len() {
            self.selected = self.recipes.len() - 1;
        }
    }

    pub fn ensure_loaded(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        if self.recipes.is_empty() && !esm.recipes.is_empty() {
            self.refresh_recipes(esm, rpg);
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.recipes.is_empty() {
            return;
        }
        let n = self.recipes.len() as i32;
        self.selected = (self.selected as i32 + delta).rem_euclid(n) as usize;
    }

    pub fn can_craft_recipe(rpg: &RpgState, recipe: &DynamicCraftRecipe) -> bool {
        if let Some((sk, req)) = recipe.required_skill() {
            if rpg.skill(sk) < req {
                return false;
            }
        }
        recipe
            .inputs
            .iter()
            .all(|ing| rpg.item_count(ing.form_id) >= ing.qty)
    }

    pub fn craft_selected(&mut self, esm: &EsmIndex, rpg: &mut RpgState) -> CraftOutcome {
        self.craft_selected_localized(esm, rpg, false)
    }

    pub fn craft_selected_localized(
        &mut self,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        is_zh: bool,
    ) -> CraftOutcome {
        self.ensure_loaded(esm, rpg);
        if self.recipes.is_empty() {
            let msg = if is_zh {
                "暂无可用配方".to_string()
            } else {
                "No recipes available".to_string()
            };
            self.status_line = msg.clone();
            return CraftOutcome::MissingIngredients(msg);
        }
        let recipe = self.recipes[self.selected.min(self.recipes.len() - 1)].clone();
        if let Some((sk, req)) = recipe.required_skill() {
            let cur = rpg.skill(sk);
            if cur < req {
                let msg = if is_zh {
                    format!("需要 {} {}（当前：{cur}）", sk.name_zh(), req)
                } else {
                    format!("Requires {} {} (current: {cur})", sk.name(), req)
                };
                self.status_line = msg;
                return CraftOutcome::SurvivalTooLow {
                    required: req,
                    current: cur,
                };
            }
        }
        for ing in &recipe.inputs {
            let have = rpg.item_count(ing.form_id);
            if have < ing.qty {
                let ing_name = esm.item_display_name(ing.form_id);
                let msg = if is_zh {
                    format!("需要 {}x {ing_name}（当前：{have}）", ing.qty)
                } else {
                    format!("Need {}x {ing_name} (have {have})", ing.qty)
                };
                self.status_line = msg.clone();
                return CraftOutcome::MissingIngredients(msg);
            }
        }

        for ing in &recipe.inputs {
            rpg.remove_item(ing.form_id, ing.qty);
        }
        for &(out_id, qty) in &recipe.outputs {
            rpg.add_item(esm, out_id, qty);
        }
        let crafted_name = recipe.display_name(esm, is_zh);
        let toast = if self.station == CraftStationKind::Campfire {
            rpg.on_campfire_crafted_localized(esm, &crafted_name, is_zh)
        } else if is_zh {
            format!("已制作 {crafted_name}")
        } else {
            format!("Crafted {crafted_name}")
        };
        self.status_line = toast.clone();
        CraftOutcome::Crafted {
            item_name: crafted_name,
            // Quest advancement belongs to the authored scripts.
            quest_completed: false,
            toast,
        }
    }
}

// ============================================================================
// 6. Throwable Dynamite Ballistics & Area-of-Effect Explosion (`WeapNVDynamite`)
// ============================================================================

pub const DYNAMITE_FUSE_SECS: f32 = 1.8;
pub const DYNAMITE_BLAST_RADIUS: f32 = 320.0;
pub const DYNAMITE_BASE_DAMAGE: f32 = 80.0;
pub const MINE_ARM_DELAY_SECS: f32 = 1.5;
pub const MINE_DEFAULT_TRIGGER_RADIUS: f32 = 100.0;
const DYNAMITE_GRAVITY: f32 = -680.0;
const EXPLOSIVE_SPHERE_RADIUS: f32 = 4.5;

/// Classification of a thrown/placed explosive derived generically from ESM `PROJ` flags/fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ExplosiveKind {
    #[default]
    TimedGrenade,
    ProximityMine,
    RemoteCharge,
}

/// One physical wall/floor bounce emitted by [`step_explosives`].
#[derive(Clone, Copy, Debug)]
pub struct ExplosiveBounceEvent {
    pub pos: Vec3,
    pub normal: Vec3,
    pub speed: f32,
}

/// Combined simulation output for one tick of [`step_explosives`].
#[derive(Clone, Debug, Default)]
pub struct ExplosiveStepEvents {
    pub detonations: Vec<DynamiteDetonation>,
    pub bounces: Vec<ExplosiveBounceEvent>,
    pub mine_armed: Vec<Vec3>,
    pub mine_beeps: Vec<Vec3>,
}

/// Active thrown/bouncing/resting explosive (dynamite, frag/plasma grenade, proximity mine, or C-4).
#[derive(Clone, Debug)]
pub struct ActiveDynamite {
    pub pos: Vec3,
    pub vel: Vec3,
    pub fuse_remaining: f32,
    pub max_fuse: f32,
    pub radius: f32,
    pub base_damage: f32,
    pub bounced: bool,
    pub bounce_count: u32,
    pub resting: bool,
    pub kind: ExplosiveKind,
    pub weapon_id: Option<u32>,
    pub expl_id: Option<u32>,
    pub owner_ref_id: u32,
    pub rot_euler: Vec3,
    pub ang_vel: Vec3,
    pub restitution: f32,
    pub friction: f32,
    pub gravity: f32,
    pub proximity_radius: f32,
    pub arm_delay: f32,
    pub armed: bool,
    pub beep_timer: f32,
    pub beep_flash: f32,
    pub blast_force: f32,
}

/// Generic alias for [`ActiveDynamite`].
pub type ActiveExplosive = ActiveDynamite;

#[derive(Clone, Debug)]
pub struct ExplosionEffect {
    pub pos: Vec3,
    pub max_radius: f32,
    pub age: f32,
    pub duration: f32,
}

impl ExplosionEffect {
    pub fn progress(&self) -> f32 {
        (self.age / self.duration.max(0.01)).clamp(0.0, 1.0)
    }

    pub fn current_radius(&self) -> f32 {
        let p = self.progress();
        // Fast fiery expansion, lingering glow
        let curve = 1.0 - (1.0 - p).powi(3);
        self.max_radius * (0.18 + 0.82 * curve)
    }

    pub fn alpha(&self) -> f32 {
        (1.0 - self.progress()).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug)]
pub struct DynamiteDetonation {
    pub pos: Vec3,
    pub radius: f32,
    pub hits: Vec<(usize, String, f32, bool)>,
    pub bottles_shattered: Vec<(u32, String)>,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
}

/// Spawn a thrown stick of Dynamite with ballistic upward arc scaled by Explosives skill!
pub fn throw_dynamite(eye_pos: Vec3, aim_dir: Vec3, explosives_skill: u8) -> ActiveDynamite {
    let dir = aim_dir.normalize_or_z();
    let launch_pos = eye_pos.add(dir.scale(26.0));
    let vel = Vec3::new(
        dir.x * 500.0,
        dir.y * 500.0,
        dir.z * 500.0 + 165.0,
    );
    let skill_mult = 1.0 + (explosives_skill.min(100) as f32) * 0.005;
    ActiveDynamite {
        pos: launch_pos,
        vel,
        fuse_remaining: DYNAMITE_FUSE_SECS,
        max_fuse: DYNAMITE_FUSE_SECS,
        radius: DYNAMITE_BLAST_RADIUS,
        base_damage: DYNAMITE_BASE_DAMAGE * skill_mult,
        bounced: false,
        bounce_count: 0,
        resting: false,
        kind: ExplosiveKind::TimedGrenade,
        weapon_id: None,
        expl_id: None,
        owner_ref_id: crate::script::PLAYER_REF_ID,
        rot_euler: Vec3::ZERO,
        ang_vel: Vec3::new(11.5, 4.2, 6.8),
        restitution: 0.40,
        friction: 0.56,
        gravity: DYNAMITE_GRAVITY,
        proximity_radius: 0.0,
        arm_delay: 0.0,
        armed: false,
        beep_timer: 0.0,
        beep_flash: 0.0,
        blast_force: 12.0,
    }
}

/// Spawn a generic thrown explosive or placed mine using authentic ESM `WEAP` -> `PROJ` -> `EXPL` data.
#[allow(clippy::too_many_arguments)]
pub fn throw_explosive_from_esm(
    esm: &EsmIndex,
    weapon_id: u32,
    owner_ref_id: u32,
    eye_pos: Vec3,
    aim_dir: Vec3,
    explosives_skill: u8,
) -> ActiveExplosive {
    let mut ex = throw_dynamite(eye_pos, aim_dir, explosives_skill);
    ex.weapon_id = Some(weapon_id);
    ex.owner_ref_id = owner_ref_id;
    let Some(weap) = esm.weapons.get(&weapon_id) else {
        return ex;
    };
    let proj = weap.projectile_id.and_then(|pid| esm.projectiles.get(&pid));
    let expl = proj
        .and_then(|p| p.explosion_id)
        .and_then(|eid| esm.explosions.get(&eid));
    let skill_mult = 1.0 + (explosives_skill.min(100) as f32) * 0.005;

    if let Some(p) = proj {
        ex.expl_id = p.explosion_id;
        if p.is_proximity_mine() {
            ex.kind = ExplosiveKind::ProximityMine;
            ex.proximity_radius = p.explosion_proximity.max(MINE_DEFAULT_TRIGGER_RADIUS);
            ex.arm_delay = MINE_ARM_DELAY_SECS;
            ex.fuse_remaining = f32::INFINITY;
            ex.max_fuse = f32::INFINITY;
            ex.restitution = 0.14;
            ex.friction = 0.72;
            ex.ang_vel = Vec3::new(0.0, 0.0, 3.5);
            // Mines are tossed gently forward onto the floor.
            let dir = aim_dir.normalize_or_z();
            ex.vel = Vec3::new(dir.x * 210.0, dir.y * 210.0, dir.z * 140.0 + 75.0);
        } else if p.is_remote_explosive() {
            ex.kind = ExplosiveKind::RemoteCharge;
            ex.fuse_remaining = f32::INFINITY;
            ex.max_fuse = f32::INFINITY;
            ex.restitution = 0.12;
            ex.friction = 0.78;
            let dir = aim_dir.normalize_or_z();
            ex.vel = Vec3::new(dir.x * 240.0, dir.y * 240.0, dir.z * 160.0 + 90.0);
        } else if p.explosion_timer > 0.1 {
            ex.fuse_remaining = p.explosion_timer.clamp(0.6, 8.0);
            ex.max_fuse = ex.fuse_remaining;
        }
    }
    if let Some(rec) = expl {
        ex.radius = rec.radius.max(160.0);
        let dmg = rec.damage.max(weap.base_damage as f32).max(50.0);
        ex.base_damage = dmg * skill_mult;
        ex.blast_force = (rec.force * 0.12).clamp(6.0, 22.0);
    } else if weap.base_damage > 0 {
        ex.base_damage = (weap.base_damage as f32).max(60.0) * skill_mult;
    }
    ex
}

/// Immediately reflect a 3D velocity vector `vel` off unit surface normal `normal` with
/// `restitution` (`e`) and tangential friction `mu` (`0..=1`), returning the new velocity.
#[inline]
pub fn reflect_velocity_3d(vel: Vec3, normal: Vec3, restitution: f32, mu: f32) -> Vec3 {
    let n = normal.normalize_or_z();
    let vn = vel.dot(n);
    if vn >= 0.0 {
        return vel;
    }
    let v_norm = n.scale(vn);
    let v_tan = vel.sub(v_norm);
    let e = restitution.clamp(0.0, 0.98);
    let tang_keep = (1.0 - mu.clamp(0.0, 1.0)).max(0.0);
    v_tan.scale(tang_keep).sub(v_norm.scale(e))
}

/// Advance all flying/resting explosives with true 3D normal reflection, tangential friction,
/// angular spin/tumble, settling, proximity mine arming/beeping/triggering, and AOE detonation.
pub fn step_explosives(
    dt: f32,
    explosives: &mut Vec<ActiveExplosive>,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> ExplosiveStepEvents {
    step_explosives_with_esm(None, dt, explosives, scene, actors, runtimes, rpg)
}

pub fn step_explosives_with_esm(
    esm: Option<&EsmIndex>,
    dt: f32,
    explosives: &mut Vec<ActiveExplosive>,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> ExplosiveStepEvents {
    let dt = dt.clamp(0.0001, 0.05);
    let mut events = ExplosiveStepEvents::default();
    let mut i = 0;
    while i < explosives.len() {
        let d = &mut explosives[i];
        if d.beep_flash > 0.0 {
            d.beep_flash = (d.beep_flash - dt * 4.5).max(0.0);
        }

        if !d.resting {
            d.vel.z += d.gravity * dt;
            let mut rem_dt = dt;
            for _bounce_iter in 0..2 {
                let step_vec = d.vel.scale(rem_dt);
                let step_len = step_vec.length();
                if step_len <= 1e-4 {
                    break;
                }
                let dir = step_vec.scale(1.0 / step_len);
                let hit = scene
                    .collider
                    .sphere_sweep(d.pos, dir, step_len, EXPLOSIVE_SPHERE_RADIUS);
                if let Some((hit_pt, normal, center_t)) = hit {
                    let frac = (center_t / step_len).clamp(0.0, 1.0);
                    d.pos = d
                        .pos
                        .add(dir.scale(center_t))
                        .add(normal.scale(0.35));
                    let impact_speed = (-d.vel.dot(normal)).max(0.0);
                    let (eff_e, mu) = if normal.z > 0.65 {
                        (d.restitution, d.friction)
                    } else {
                        ((d.restitution * 1.25).min(0.85), d.friction * 0.32)
                    };
                    let new_vel = reflect_velocity_3d(d.vel, normal, eff_e, mu);
                    let v_tan = new_vel.sub(normal.scale(new_vel.dot(normal)));
                    d.vel = new_vel;
                    d.bounced = true;
                    d.bounce_count = d.bounce_count.saturating_add(1);
                    if impact_speed > 32.0 {
                        events.bounces.push(ExplosiveBounceEvent {
                            pos: hit_pt,
                            normal,
                            speed: impact_speed,
                        });
                    }
                    if d.kind == ExplosiveKind::ProximityMine {
                        // Mines settle flat upright against the supporting surface.
                        d.rot_euler.x = 0.0;
                        d.rot_euler.y = 0.0;
                        d.ang_vel = Vec3::new(0.0, 0.0, d.ang_vel.z * 0.35);
                    } else {
                        // Induce physical spin from tangential velocity cross normal.
                        d.ang_vel = normal.cross(v_tan).scale(0.075);
                    }
                    if normal.z > 0.65 && d.vel.length() < 34.0 {
                        d.vel = Vec3::ZERO;
                        d.ang_vel = Vec3::ZERO;
                        d.resting = true;
                        break;
                    }
                    rem_dt *= 1.0 - frac;
                    if rem_dt <= 1e-4 {
                        break;
                    }
                } else {
                    d.pos = d.pos.add(step_vec);
                    break;
                }
            }
            d.rot_euler = d.rot_euler.add(d.ang_vel.scale(dt));
            let spin_damp = (1.0 - dt * 1.4).max(0.0);
            d.ang_vel = d.ang_vel.scale(spin_damp);
        }

        let mut should_detonate = false;
        match d.kind {
            ExplosiveKind::TimedGrenade => {
                d.fuse_remaining -= dt;
                if d.fuse_remaining <= 0.0 {
                    should_detonate = true;
                }
            }
            ExplosiveKind::ProximityMine => {
                if !d.armed {
                    if d.resting || d.bounce_count > 0 {
                        d.arm_delay -= dt;
                        if d.arm_delay <= 0.0 {
                            d.armed = true;
                            d.beep_timer = 0.25;
                            d.beep_flash = 1.0;
                            events.mine_armed.push(d.pos);
                        }
                    }
                } else {
                    let trig_r = d.proximity_radius.max(40.0);
                    let warn_r = trig_r * 1.65;
                    let mut nearest = f32::INFINITY;
                    for (actor, rt) in actors.iter().zip(runtimes.iter()) {
                        if !rt.is_alive_active() {
                            continue;
                        }
                        if d.owner_ref_id != 0 && actor.form_id == d.owner_ref_id {
                            continue;
                        }
                        let dist = rt.pos.sub(d.pos).length();
                        if dist < nearest {
                            nearest = dist;
                        }
                    }
                    d.beep_timer -= dt;
                    if d.beep_timer <= 0.0 {
                        d.beep_timer = if nearest <= warn_r { 0.22 } else { 0.95 };
                        d.beep_flash = 1.0;
                        events.mine_beeps.push(d.pos);
                    }
                    if nearest <= trig_r {
                        should_detonate = true;
                    }
                }
            }
            ExplosiveKind::RemoteCharge => {
                // Detonated externally via `DetonatePlacedExplosives` / owner trigger.
            }
        }

        if should_detonate {
            let det = detonate_dynamite_with_esm(
                esm,
                d.pos,
                d.radius,
                d.base_damage,
                d.blast_force,
                d.owner_ref_id,
                scene,
                actors,
                runtimes,
                rpg,
            );
            events.detonations.push(det);
            explosives.swap_remove(i);
        } else {
            i += 1;
        }
    }
    events
}

/// Detonate all active `ProximityMine` / `RemoteCharge` entries owned by `owner_ref_id` (or all if `0`).
pub fn detonate_active_explosives_for_owner(
    owner_ref_id: u32,
    explosives: &mut Vec<ActiveExplosive>,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Vec<DynamiteDetonation> {
    detonate_active_explosives_for_owner_with_esm(None, owner_ref_id, explosives, scene, actors, runtimes, rpg)
}

pub fn detonate_active_explosives_for_owner_with_esm(
    esm: Option<&EsmIndex>,
    owner_ref_id: u32,
    explosives: &mut Vec<ActiveExplosive>,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Vec<DynamiteDetonation> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < explosives.len() {
        let is_detonatable = matches!(
            explosives[i].kind,
            ExplosiveKind::ProximityMine | ExplosiveKind::RemoteCharge
        );
        if is_detonatable && (owner_ref_id == 0 || explosives[i].owner_ref_id == owner_ref_id) {
            let d = explosives.swap_remove(i);
            out.push(detonate_dynamite_with_esm(
                esm,
                d.pos,
                d.radius,
                d.base_damage,
                d.blast_force,
                d.owner_ref_id,
                scene,
                actors,
                runtimes,
                rpg,
            ));
        } else {
            i += 1;
        }
    }
    out
}

/// Advance all flying dynamite sticks with gravity, `SpatialCollider` 3D bounce, fuse countdown,
/// and AOE splash detonation (back-compatible wrapper around [`step_explosives`]).
pub fn step_dynamite_projectiles(
    dt: f32,
    dynamites: &mut Vec<ActiveDynamite>,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Vec<DynamiteDetonation> {
    step_explosives(dt, dynamites, scene, actors, runtimes, rpg).detonations
}

pub fn detonate_dynamite(
    blast_pos: Vec3,
    radius: f32,
    base_damage: f32,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> DynamiteDetonation {
    detonate_dynamite_ex(
        blast_pos,
        radius,
        base_damage,
        12.0,
        crate::script::PLAYER_REF_ID,
        scene,
        actors,
        runtimes,
        rpg,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn detonate_dynamite_ex(
    blast_pos: Vec3,
    radius: f32,
    base_damage: f32,
    blast_force: f32,
    owner_ref_id: u32,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> DynamiteDetonation {
    detonate_dynamite_with_esm(
        None, blast_pos, radius, base_damage, blast_force, owner_ref_id, scene, actors, runtimes, rpg,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn detonate_dynamite_with_esm(
    esm: Option<&EsmIndex>,
    blast_pos: Vec3,
    radius: f32,
    base_damage: f32,
    blast_force: f32,
    owner_ref_id: u32,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> DynamiteDetonation {
    rpg.push_noise_event(blast_pos, owner_ref_id, 100.0, 4.0);
    let mut hits = Vec::new();
    let mut xp_awarded = 0u32;
    let mut level_up_toast = None;
    let quest_toast: Option<String> = None;

    for (idx, (actor, rt)) in actors.iter().zip(runtimes.iter_mut()).enumerate() {
        if !rt.is_alive_active() {
            continue;
        }
        // `SetGhost 1` (`0xFF18`) actors are immune to explosion damage, knockback, and aggro.
        if rpg
            .script_locals
            .get(&(actor.form_id, 0xFF18))
            .is_some_and(|&v| v != 0.0)
        {
            continue;
        }
        let center = rt.world_aabb.center();
        let dist = center.sub(blast_pos).length();
        if dist > radius {
            continue;
        }
        let falloff = (1.0 - 0.65 * (dist / radius.max(1.0))).clamp(0.35, 1.0);
        let dmg = if base_damage > 0.0 {
            compute_damage(
                base_damage * rpg.explosive_damage_multiplier() * falloff,
                actor.dt,
                false,
            )
        } else {
            0.0
        };
        if dmg > 0.0 {
            rt.hp = (rt.hp - dmg).max(0.0);
            if owner_ref_id != 0 && owner_ref_id != actor.form_id {
                let is_player_blast = owner_ref_id == crate::script::PLAYER_REF_ID;
                if is_player_blast
                    && !crate::combat::is_player_side(rpg, actor.form_id)
                    && !rt.following_player
                {
                    rt.hostile = true;
                    rt.combat_target = Some(owner_ref_id);
                } else if !is_player_blast
                    && actors.iter().any(|other| other.form_id == owner_ref_id)
                {
                    rt.combat_target = Some(owner_ref_id);
                }
            }
            rt.hurt_flash = 1.0;
            rt.flinch_timer = 0.40;
        }
        let away = center.sub(blast_pos);
        if blast_force > 0.0 {
            rt.apply_knockback(away, (blast_force * falloff).max(4.0));
        }
        let mut killed = false;
        if dmg > 0.0 && rt.hp <= 0.0 {
            match crate::combat::apply_lethal(esm, rpg, actor, rt, owner_ref_id) {
                crate::combat::LethalOutcome::Killed(ev) => {
                    killed = true;
                    xp_awarded = xp_awarded.saturating_add(ev.xp_awarded);
                    if ev.level_up_toast.is_some() {
                        level_up_toast = ev.level_up_toast;
                    }
                }
                _ => {}
            }
            if !rpg.gore_disabled && (rpg.cached_perk_mods.bloody_mess || dmg >= actor.max_hp.max(20.0) * 0.45) {
                let bits = if rpg.cached_perk_mods.bloody_mess {
                    0x3F
                } else {
                    openbryo_formats::esm::LIMB_MASK_TORSO
                        | openbryo_formats::esm::LIMB_MASK_LEFT_LEG
                        | openbryo_formats::esm::LIMB_MASK_RIGHT_LEG
                };
                rt.dismembered_mask |= bits;
                rpg.dismembered_actors
                    .entry(actor.form_id)
                    .and_modify(|m| *m |= bits)
                    .or_insert(bits);
            }
        }
        if dmg > 0.0 || killed {
            hits.push((idx, actor.name.clone(), dmg, killed));
        }
    }

    // Dynamite blast also shatters nearby Sunset Sarsaparilla target bottles!
    let mut bottles_shattered = Vec::new();
    for b in &scene.target_bottles {
        if rpg.destroyed_refs.contains(&b.form_id) {
            continue;
        }
        if b.pos.sub(blast_pos).length() <= radius {
            if let Some(toast) = rpg.on_bottle_shattered(b.form_id) {
                bottles_shattered.push((b.form_id, toast));
            }
        }
    }

    DynamiteDetonation {
        pos: blast_pos,
        radius,
        hits,
        bottles_shattered,
        xp_awarded,
        level_up_toast,
        quest_toast,
    }
}

/// Active placed mine, C-4 charge, or live reverse-pickpocketed explosive in the scene.
/// Detonates automatically on fuse expiry OR immediately via `DetonatePlacedExplosives` (`0x124D`)
/// using real `FalloutNV.esm` `EXPL` radius & damage.
#[derive(Clone, Debug)]
pub struct PlacedExplosive {
    pub pos: Vec3,
    pub owner_ref_id: u32,
    pub weapon_id: Option<u32>,
    pub expl_id: Option<u32>,
    pub radius: f32,
    pub base_damage: f32,
    /// Optional countdown fuse in seconds (`Some` for planted live explosives; `None` for remote C-4/mines).
    pub fuse_remaining: Option<f32>,
    /// When reverse-pickpocketed onto an actor, tracks their live ref FormID & explodes right on them.
    pub attached_actor_ref_id: Option<u32>,
    /// Milestone M11: original world `PGRE` reference FormID (when spawned from a cell's `PGRE` mine).
    pub ref_form_id: Option<u32>,
    /// Milestone M11: proximity trigger radius (`PROJ::explosion_proximity`, >0 for armed landmines).
    pub proximity_radius: f32,
    /// Milestone M11: `PROJ::explosion_timer` armed beep delay (seconds) once proximity is tripped.
    pub arm_delay_secs: f32,
    /// Milestone M11: true while armed and capable of detonating (false once disarmed).
    pub armed: bool,
}

impl PlacedExplosive {
    /// Spawn a live armed mine / satchel charge from a Bethesda `PGRE` placed grenade reference.
    pub fn from_pgre(esm: &EsmIndex, pgre: &PlacedGrenadeRef) -> Self {
        let proj = esm.projectiles.get(&pgre.base_id);
        let expl_id = proj
            .and_then(|p| p.explosion_id)
            .or_else(|| esm.default_mine_explosion_id());
        let (radius, base_damage) = expl_id
            .and_then(|eid| esm.explosions.get(&eid))
            .map(|ex| (ex.radius.max(180.0), ex.damage.max(75.0)))
            .unwrap_or((DYNAMITE_BLAST_RADIUS, 100.0));
        let proximity_radius = proj
            .map(|p| p.explosion_proximity)
            .filter(|&r| r > 1.0)
            .unwrap_or(96.0);
        let arm_delay_secs = proj
            .map(|p| p.explosion_timer)
            .filter(|&t| t > 0.05)
            .unwrap_or(1.0);
        Self {
            pos: Vec3::new(pgre.pos[0], pgre.pos[1], pgre.pos[2]),
            owner_ref_id: pgre.owner_id.unwrap_or(0),
            weapon_id: None,
            expl_id,
            radius,
            base_damage,
            fuse_remaining: None,
            attached_actor_ref_id: None,
            ref_form_id: Some(pgre.form_id),
            proximity_radius,
            arm_delay_secs,
            armed: true,
        }
    }

    /// Resolve authentic `EXPL` radius & damage from `EsmIndex` (via `expl_id` or `weapon_id` -> `PROJ` -> `EXPL`).
    pub fn from_weapon_esm(
        esm: &EsmIndex,
        pos: Vec3,
        owner_ref_id: u32,
        weapon_id: u32,
        fuse_remaining: Option<f32>,
        attached_actor_ref_id: Option<u32>,
    ) -> Self {
        let weap = esm.weapons.get(&weapon_id);
        let expl_id = weap
            .and_then(|w| w.projectile_id)
            .and_then(|pid| esm.projectiles.get(&pid))
            .and_then(|p| p.explosion_id);
        let (radius, base_damage) = expl_id
            .and_then(|eid| esm.explosions.get(&eid))
            .map(|ex| (ex.radius.max(180.0), ex.damage.max(75.0)))
            .unwrap_or_else(|| {
                let w_dmg = weap.map(|w| w.base_damage.max(55) as f32).unwrap_or(85.0);
                (DYNAMITE_BLAST_RADIUS, w_dmg.max(95.0))
            });
        // Reverse-pickpocketed live explosive in someone's pants deals iconic lethal damage!
        let final_dmg = if attached_actor_ref_id.is_some() {
            base_damage.max(160.0)
        } else {
            base_damage
        };
        Self {
            pos,
            owner_ref_id,
            weapon_id: Some(weapon_id),
            expl_id,
            radius,
            base_damage: final_dmg,
            fuse_remaining,
            attached_actor_ref_id,
            ref_form_id: None,
            proximity_radius: 0.0,
            arm_delay_secs: 0.0,
            armed: true,
        }
    }
}

/// Detonate one `PlacedExplosive` with real `EXPL` radius & damage (always hitting an attached
/// reverse-pickpocket target and emitting a `100.0` loud Stealth noise pulse!).
#[allow(clippy::too_many_arguments)]
pub fn detonate_placed_explosive(
    ex: &PlacedExplosive,
    esm: &EsmIndex,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> DynamiteDetonation {
    let blast_pos = ex
        .attached_actor_ref_id
        .and_then(|aid| {
            actors
                .iter()
                .zip(runtimes.iter())
                .find(|(a, _)| a.form_id == aid)
                .map(|(_, rt)| rt.world_aabb.center())
        })
        .unwrap_or(ex.pos);
    let (radius, base_damage) = ex
        .expl_id
        .and_then(|eid| esm.explosions.get(&eid))
        .map(|rec| (rec.radius.max(ex.radius), rec.damage.max(ex.base_damage)))
        .unwrap_or((ex.radius.max(140.0), ex.base_damage.max(60.0)));

    // Emit loud 3D acoustic detection pulse (`100.0`)
    rpg.push_noise_event(blast_pos, ex.owner_ref_id, 100.0, 4.0);

    let mut hits = Vec::new();
    let mut xp_awarded = 0u32;
    let mut level_up_toast = None;
    let quest_toast: Option<String> = None;

    for (idx, (actor, rt)) in actors.iter().zip(runtimes.iter_mut()).enumerate() {
        if !rt.is_alive_active() {
            continue;
        }
        let is_attached = ex.attached_actor_ref_id == Some(actor.form_id);
        let center = rt.world_aabb.center();
        let dist = center.sub(blast_pos).length();
        if !is_attached && dist > radius {
            continue;
        }
        let falloff = if is_attached {
            1.25
        } else {
            (1.0 - 0.65 * (dist / radius.max(1.0))).clamp(0.35, 1.0)
        };
        let dmg = compute_damage(
            base_damage * rpg.explosive_damage_multiplier() * falloff,
            actor.dt,
            false,
        );
        rt.hp = (rt.hp - dmg).max(0.0);
        if ex.owner_ref_id != 0 && ex.owner_ref_id != actor.form_id {
            rt.combat_target = Some(ex.owner_ref_id);
            rt.hostile = ex.owner_ref_id == crate::script::PLAYER_REF_ID;
        }
        rt.hurt_flash = 1.0;
        rt.flinch_timer = 0.45;
        let away = center.sub(blast_pos);
        rt.apply_knockback(away, (12.0 * falloff).max(4.0));
        let mut killed = false;
        if rt.hp <= 0.0 {
            match crate::combat::apply_lethal(Some(esm), rpg, actor, rt, ex.owner_ref_id) {
                crate::combat::LethalOutcome::Killed(ev) => {
                    killed = true;
                    xp_awarded = xp_awarded.saturating_add(ev.xp_awarded);
                    if ev.level_up_toast.is_some() {
                        level_up_toast = ev.level_up_toast;
                    }
                }
                _ => {}
            }
            let mut rng_seed = (actor.form_id as u64)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (dmg.to_bits() as u64);
            let outcome = resolve_dismemberment(
                esm,
                rpg,
                actor.base_id,
                actor.is_creature,
                actor.max_hp,
                Limb::Torso,
                dmg,
                true,
                true,
                &mut rng_seed,
            );
            apply_dismemberment_to_actor(rpg, rt, actor.form_id, &outcome);
        }
        hits.push((idx, actor.name.clone(), dmg, killed));
    }

    let mut bottles_shattered = Vec::new();
    for b in &scene.target_bottles {
        if rpg.destroyed_refs.contains(&b.form_id) {
            continue;
        }
        if b.pos.sub(blast_pos).length() <= radius {
            if let Some(toast) = rpg.on_bottle_shattered(b.form_id) {
                bottles_shattered.push((b.form_id, toast));
            }
        }
    }

    DynamiteDetonation {
        pos: blast_pos,
        radius,
        hits,
        bottles_shattered,
        xp_awarded,
        level_up_toast,
        quest_toast,
    }
}

/// Step timed placed explosives (such as reverse-pickpocketed live dynamite/grenades).
#[allow(clippy::too_many_arguments)]
pub fn step_placed_explosives(
    dt: f32,
    placed: &mut Vec<PlacedExplosive>,
    esm: &EsmIndex,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Vec<DynamiteDetonation> {
    let dt = dt.clamp(0.0, 0.1);
    let mut out = Vec::new();
    let mut i = 0;
    while i < placed.len() {
        // Keep attached explosive synced to the moving NPC
        if let Some(aid) = placed[i].attached_actor_ref_id {
            if let Some((_, rt)) = actors.iter().zip(runtimes.iter()).find(|(a, _)| a.form_id == aid)
            {
                placed[i].pos = rt.world_aabb.center();
            }
        }
        // Milestone M11: Armed world `PGRE` proximity mines arm their countdown fuse when any
        // living actor enters `proximity_radius`.
        if placed[i].armed
            && placed[i].fuse_remaining.is_none()
            && placed[i].proximity_radius > 1.0
        {
            let mpos = placed[i].pos;
            let pr = placed[i].proximity_radius;
            let tripped = runtimes
                .iter()
                .any(|rt| rt.is_alive_active() && rt.pos.sub(mpos).length() <= pr);
            if tripped {
                placed[i].fuse_remaining = Some(placed[i].arm_delay_secs.max(0.1));
            }
        }
        let expired = if placed[i].armed {
            if let Some(f) = placed[i].fuse_remaining.as_mut() {
                *f -= dt;
                *f <= 0.0
            } else {
                false
            }
        } else {
            false
        };
        if expired {
            let ex = placed.swap_remove(i);
            out.push(detonate_placed_explosive(&ex, esm, scene, actors, runtimes, rpg));
        } else {
            i += 1;
        }
    }
    out
}

/// Immediately detonate all placed explosives owned by `owner_ref_id` (or all when `owner_ref_id == 0`),
/// backing `DetonatePlacedExplosives` (`0x124D`)!
#[allow(clippy::too_many_arguments)]
pub fn detonate_placed_explosives_for_owner(
    owner_ref_id: u32,
    placed: &mut Vec<PlacedExplosive>,
    esm: &EsmIndex,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Vec<DynamiteDetonation> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < placed.len() {
        if owner_ref_id == 0 || placed[i].owner_ref_id == owner_ref_id {
            let ex = placed.swap_remove(i);
            out.push(detonate_placed_explosive(&ex, esm, scene, actors, runtimes, rpg));
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use openbryo_formats::esm::{AlchRecord, MiscRecord};

    fn test_esm() -> EsmIndex {
        let mut alchs = HashMap::new();
        alchs.insert(
            0x0001_5169,
            AlchRecord {
                form_id: 0x0001_5169,
                edid: "Stimpak".into(),
                full_name: "Stimpak".into(),
                model: None,
                weight: 0.0,
                value: 75,
                heal_hp: 36.0,
                rad_delta: 0.0,
                enit_flags: 0,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        let mut miscs = HashMap::new();
        miscs.insert(
            0x0000_000a,
            MiscRecord {
                form_id: 0x0000_000a,
                edid: "BobbyPin".into(),
                full_name: "Bobby Pin".into(),
                model: None,
                value: 5,
                weight: 0.0,
            },
        );
        miscs.insert(
            0x0000_000f,
            MiscRecord {
                form_id: 0x0000_000f,
                edid: "Caps001".into(),
                full_name: "Bottle Cap".into(),
                model: None,
                value: 1,
                weight: 0.0,
            },
        );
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
            alchs,
            HashMap::new(),
            miscs,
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

    #[test]
    fn vats_ordinary_action_follows_the_fired_weapon_animation_enum() {
        use crate::combat::test_support::{esm_with, WEAP_PISTOL};
        let mut esm = esm_with(vec![]);
        let mut rpg = RpgState::default();
        let equipped = |esm: &EsmIndex, rpg: &RpgState| {
            PlayerAttack::equipped(esm, rpg, true, crate::rpg::StealthMovementKind::Still)
        };
        assert_eq!(ordinary_vats_action(equipped(&esm, &rpg), &esm), Some(0));
        rpg.add_item(&esm, WEAP_PISTOL, 1);
        rpg.equipped_weapon = Some(WEAP_PISTOL);
        for (anim, action) in [0, 1, 2, 3, 3, 4, 4, 4, 5, 6, 7, 8, 8, 19].into_iter().enumerate() {
            esm.weapons.get_mut(&WEAP_PISTOL).unwrap().anim_type = anim as u32;
            let attack = equipped(&esm, &rpg);
            assert_eq!(attack.weapon, Some(WEAP_PISTOL));
            assert_eq!(ordinary_vats_action(attack, &esm), Some(action), "animation {anim}");
        }
        esm.weapons.get_mut(&WEAP_PISTOL).unwrap().anim_type = 99;
        let unknown = equipped(&esm, &rpg);
        assert_eq!(ordinary_vats_action(unknown, &esm), None);
        esm.weapons.clear();
        assert_eq!(ordinary_vats_action(unknown, &esm), None);
    }

    #[test]
    fn vats_hit_chance_scales_with_distance_perception_and_body_part() {
        let torso_close = compute_vats_hit_chance(150.0, 0.5, 5, VatsBodyPart::Torso, false);
        let head_close = compute_vats_hit_chance(150.0, 0.5, 5, VatsBodyPart::Head, false);
        let torso_far = compute_vats_hit_chance(1400.0, 0.5, 5, VatsBodyPart::Torso, false);
        let torso_high_per = compute_vats_hit_chance(1400.0, 0.5, 9, VatsBodyPart::Torso, false);
        assert!(torso_close > head_close);
        assert!(torso_close > torso_far);
        assert!(torso_high_per > torso_far);
        assert!((5..=95).contains(&head_close));
    }

    /// Give `merchant_base` a placed reference whose `ACHR::XMRC` links a vendor chest holding
    /// 4 Stimpaks and 250 `Caps001` (the real FNV merchant data path).
    fn with_vendor_chest(esm: &mut EsmIndex, merchant_ref: u32, merchant_base: u32) {
        let chest_ref = merchant_ref + 0x100;
        let chest_base = merchant_ref + 0x200;
        esm.persistent_actors.insert(
            merchant_ref,
            openbryo_formats::esm::PersistentActorMeta {
                ref_id: merchant_ref,
                base_id: merchant_base,
                is_creature: false,
                edid: "TestVendorRef".into(),
                home_owner: openbryo_formats::esm::DoorOwner::World { world_idx: 0 },
                home_pos: [0.0; 3],
                home_rot_z: 0.0,
            },
        );
        esm.merchant_containers.insert(merchant_ref, (chest_ref, chest_base));
        esm.containers.insert(
            chest_base,
            openbryo_formats::esm::ContRecord {
                form_id: chest_base,
                edid: "TestVendorChest".into(),
                full_name: String::new(),
                model: None,
                items: vec![(0x0001_5169, 4), (0x0000_000f, 250)],
                open_sound_id: None,
                flags: 0,
            },
        );
    }

    /// M12: merchant stock/caps come from the `ACHR::XMRC` vendor chest's `CONT` items
    /// (`Caps001` becomes merchant caps), never from name matching or curated lists.
    #[test]
    fn merchant_stock_comes_from_xmrc_vendor_chest() {
        const MERCHANT_BASE: u32 = 0x0010_F002;
        let mut esm = test_esm();
        with_vendor_chest(&mut esm, 0x0010_F001, MERCHANT_BASE);
        let mut rpg = RpgState::default();
        // The display name is irrelevant: a name of a "known" merchant must not change anything.
        ensure_merchant_initialized(&esm, &mut rpg, MERCHANT_BASE, "Chet");
        assert_eq!(rpg.merchant_caps.get(&MERCHANT_BASE), Some(&250));
        let stock = &rpg.merchant_stock[&MERCHANT_BASE];
        assert_eq!(stock.len(), 1);
        assert_eq!((stock[0].form_id, stock[0].count), (0x0001_5169, 4));

        // A base without an XMRC chest gets no curated stock.
        ensure_merchant_initialized(&esm, &mut rpg, 0x0010_F0FF, "Chet");
        assert!(rpg.merchant_stock[&0x0010_F0FF].is_empty());
        assert_eq!(rpg.merchant_caps.get(&0x0010_F0FF), Some(&0));
    }

    #[test]
    fn barter_buy_and_sell_transfer_items_and_caps() {
        // Stock comes from the merchant's XMRC vendor chest (M12: no curated per-name stock).
        let mut esm = test_esm();
        with_vendor_chest(&mut esm, 0x0010_4C00, 0x104c78);
        let mut rpg = RpgState::default();
        rpg.caps = 300;
        let mut sess = BarterSession::open(&esm, &mut rpg, 0x104c78, "Chet", 100);
        assert!(!sess.merchant_stock(&rpg).is_empty());
        let start_mcaps = sess.merchant_caps(&rpg);

        // Buy 1 item from merchant
        sess.active_pane = BarterPane::Merchant;
        let out = sess.trade_selected(&esm, &mut rpg);
        let bought_price = match out {
            BarterActionOutcome::Bought { price, .. } => price,
            other => panic!("expected Bought, got {other:?}"),
        };
        assert_eq!(rpg.caps, 300 - bought_price);
        assert_eq!(sess.merchant_caps(&rpg), start_mcaps + bought_price);
        assert_eq!(rpg.inventory.len(), 1);

        // Sell it back
        sess.active_pane = BarterPane::Player;
        let out2 = sess.trade_selected(&esm, &mut rpg);
        let sold_price = match out2 {
            BarterActionOutcome::Sold { price, .. } => price,
            other => panic!("expected Sold, got {other:?}"),
        };
        assert!(sold_price <= bought_price);
        assert_eq!(rpg.caps, 300 - bought_price + sold_price);
        assert!(rpg.inventory.is_empty());
    }

    #[test]
    fn lockpick_unlocks_at_sweet_spot_and_snaps_pin_far_away() {
        let esm = test_esm();
        let mut rpg = RpgState::default();
        rpg.add_item(&esm, 0x0000_000a, 3);

        let lock = LockData {
            level: 25,
            key_form_id: None,
            flags: 0,
        };
        let mut sess = LockpickSession::open(
            LockpickTargetKind::Container(0),
            0x0011_64c0,
            "Safe",
            lock,
        );

        // Put pin far away from sweet spot and hold turn until it snaps
        sess.pin_angle_deg = if sess.sweet_spot_deg > 0.0 { -85.0 } else { 85.0 };
        let mut broke = false;
        for _ in 0..80 {
            if let LockpickOutcome::PinBroken { pins_left } =
                sess.step(0.04, 0.0, true, &esm, &mut rpg)
            {
                assert_eq!(pins_left, 2);
                broke = true;
                break;
            }
        }
        assert!(broke, "expected bobby pin to snap when forced far from sweet spot");

        // Now dial directly into sweet spot and unlock
        sess.pin_angle_deg = sess.sweet_spot_deg;
        let mut unlocked = false;
        for _ in 0..40 {
            if let LockpickOutcome::Unlocked { xp_awarded } =
                sess.step(0.04, 0.0, true, &esm, &mut rpg)
            {
                assert_eq!(xp_awarded, 20);
                unlocked = true;
                break;
            }
        }
        assert!(unlocked, "expected lock to unlock inside sweet spot");
        assert!(rpg.unlocked_refs.contains(&0x0011_64c0));
        assert_eq!(rpg.xp, 20);
        assert_eq!(sess.step(0.04, 0.0, true, &esm, &mut rpg), LockpickOutcome::Unlocked { xp_awarded: 0 });
        assert_eq!(rpg.xp, 20);
    }

    #[test]
    fn skills_and_perks_scale_vats_barter_and_lockpick() {
        let esm = test_esm();
        // V.A.T.S. Guns + Gunslinger scaling
        let low_guns =
            compute_vats_hit_chance_with_skills(1200.0, 0.5, 5, 15, false, VatsBodyPart::Torso, false);
        let high_guns =
            compute_vats_hit_chance_with_skills(1200.0, 0.5, 5, 75, false, VatsBodyPart::Torso, false);
        let with_perk =
            compute_vats_hit_chance_with_skills(1200.0, 0.5, 5, 75, true, VatsBodyPart::Torso, false);
        assert!(high_guns > low_guns);
        assert!(with_perk > high_guns);

        // Barter pricing improves with Barter skill
        let mut rpg_low = RpgState::default();
        let mut rpg_high = RpgState::default();
        rpg_high.skill_points_spent[Skill::Barter.index()] = 60;
        let sess = BarterSession::open(&esm, &mut rpg_low, 0x104c78, "Chet", 100);
        let buy_low = sess.buy_price(&esm, &rpg_low, 0x0001_5169);
        let buy_high = sess.buy_price(&esm, &rpg_high, 0x0001_5169);
        let sell_low = sess.sell_price(&esm, &rpg_low, 0x0001_5169);
        let sell_high = sess.sell_price(&esm, &rpg_high, 0x0001_5169);
        assert!(buy_high < buy_low);
        assert!(sell_high > sell_low);

        // Lockpick sweet-spot widens with Lockpick skill & required skill tiers work
        let lock = LockData {
            level: 50,
            key_form_id: None,
            flags: 0,
        };
        for level in [0, 25, 50, 75, 100] {
            assert_eq!(required_lockpick_skill(level), level);
            if level != 0 {
                assert_eq!(required_lockpick_skill(level - 1), level - 25);
            }
        }
        let s_low = LockpickSession::open_with_skill(LockpickTargetKind::Door(0), 1, "Door", lock, 15);
        let s_high = LockpickSession::open_with_skill(LockpickTargetKind::Door(0), 1, "Door", lock, 75);
        assert!(s_high.sweet_half_width > s_low.sweet_half_width);
    }

    #[test]
    fn terminal_hacking_grants_access_without_touching_the_linked_ref() {
        assert_eq!(word_likeness("VAULT", "VAULT"), 5);
        assert_eq!(word_likeness("VAULT", "FAULT"), 4);
        assert_eq!(word_likeness("POWER", "GHOST"), 0);

        use openbryo_formats::esm::{TerminalMenuItem, TerminalRecord};
        use openbryo_formats::math::Aabb;
        let inst = TerminalInstance {
            form_id: 0x0011_a30a,
            base_id: 0x0006_4b87,
            edid: "DefaultUnlockTermDESK1Easy".into(),
            name: "Terminal".into(),
            pos: Vec3::ZERO,
            aabb: Aabb::EMPTY,
            difficulty: 1,
            unlocked_by_default: false,
            linked_ref_id: Some(0x0011_64c0),
        };
        let rec = TerminalRecord {
            form_id: 0x0006_4b87,
            edid: "DefaultUnlockTermDESK1Easy".into(),
            full_name: "Terminal".into(),
            desc: "SoftLock Solutions, Inc".into(),
            difficulty: 1,
            flags: 0,
            items: vec![TerminalMenuItem {
                label: "Disengage Lock".into(),
                result_text: "Clearance granted, Unlocking...".into(),
                note_id: None,
                result_script: [crate::script::FN_UNLOCK.to_le_bytes(), [0, 0]].concat(),
                ..Default::default()
            }],
        };

        let mut rpg = RpgState::default();
        let mut esm = test_esm();
        esm.terminals.insert(rec.form_id, rec);
        esm.gmst_by_name.insert("ixprewardhackcomputereasy".into(), openbryo_formats::esm::GmstValue::Int(37));
        assert_eq!(access_reward(&esm, "iXPRewardHackComputer", 5), 0);
        let mut sess = TerminalHackSession::open(&inst, &esm, &rpg, None);
        assert_eq!(sess.attempts_left, 4);
        assert!(!sess.unlocked);

        // Wrong guess decrements attempts and returns accurate likeness
        let wrong_idx = (sess.password_idx + 1) % sess.words.len();
        sess.selected = wrong_idx;
        let wrong = sess.submit_guess(&mut rpg);
        match wrong {
            TerminalGuessOutcome::Wrong { attempts_left, .. } => assert_eq!(attempts_left, 3),
            other => panic!("expected Wrong, got {other:?}"),
        }

        // A correct password grants terminal access. Linked locks require a command.
        sess.selected = sess.password_idx;
        let ok = sess.submit_guess(&mut rpg);
        assert_eq!(
            ok,
            TerminalGuessOutcome::Unlocked { xp_awarded: 37 }
        );
        assert!(sess.unlocked);
        assert!(rpg.hacked_terminals.contains(&0x0011_a30a));
        assert!(!rpg.unlocked_refs.contains(&0x0011_64c0));
        let item = sess.selected_item(&esm, &rpg, None).unwrap();
        sess.show_result(item, &esm, &mut rpg, None);
        assert!(!rpg.unlocked_refs.contains(&0x0011_64c0), "text is not a command");
        assert_eq!(rpg.xp, 37);
        assert_eq!(sess.submit_guess(&mut rpg), TerminalGuessOutcome::AlreadyUnlocked);
        assert_eq!(rpg.xp, 37);
    }

    #[test]
    fn crafting_respects_menu_category_and_leaves_quest_state_to_scripts() {
        let mut alchs = HashMap::new();
        for (fid, edid, name, heal) in [
            (0x0013_b2ba, "BrocFlower", "Broc Flower", 2.0),
            (0x0013_b2b9, "XanderRoot", "Xander Root", 2.0),
            (0x0013_6a1d, "NVHealingPowder", "Healing Powder", 36.0),
            (0x0011_b9ae, "NVGeckoMeat", "Gecko Meat", 5.0),
            (0x000e_2f65, "NVGeckoSteak", "Gecko Steak", 45.0),
        ] {
            alchs.insert(
                fid,
                AlchRecord {
                    form_id: fid,
                    edid: edid.into(),
                    full_name: name.into(),
                    model: None,
                    weight: 0.2,
                    value: 10,
                    heal_hp: heal,
                    rad_delta: 0.0,
                    enit_flags: 0,
                    addiction_id: None,
                    addiction_chance: 0.0,
                    withdrawal_effect_id: None,
                },
            );
        }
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
            alchs,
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
        esm.recipe_categories.insert(
            0x0013_b2c0,
            openbryo_formats::esm::RcctRecord {
                form_id: 0x0013_b2c0,
                edid: "CampfireRecipes".into(),
                full_name: "Campfire".into(),
                flags: 0,
            },
        );
        esm.recipes.insert(
            0x0013_b2c2,
            RcpeRecord {
                form_id: 0x0013_b2c2,
                edid: "RecipeHealingPowder".into(),
                full_name: "Healing Powder".into(),
                skill_av: -1,
                skill_level: 0,
                category_id: 0x0013_b2c0,
                subcategory_id: 0,
                conditions: Vec::new(),
                inputs: vec![(0x0013_b2ba, 1), (0x0013_b2b9, 1)],
                outputs: vec![(0x0013_6a1d, 1)],
            },
        );
        let mut rpg = RpgState::default();
        rpg.add_item(&esm, 0x0013_b2ba, 1);
        rpg.add_item(&esm, 0x0013_b2b9, 1);

        let unknown = CraftStationKind::from_menu(&esm, 77);
        assert!(CampfireCraftSession::from_esm(&esm, &rpg, unknown).recipes.is_empty());
        assert!(CampfireCraftSession::from_esm(&esm, &rpg, CraftStationKind::Workbench).recipes.is_empty());
        assert_eq!(CraftStationKind::from_menu(&esm, 0x0013_b2c0), CraftStationKind::Campfire);
        let mut other = esm.recipes[&0x0013_b2c2].clone();
        other.category_id = 77;
        other.form_id = 88;
        esm.recipes.insert(88, other);
        esm.recipe_categories.insert(77, openbryo_formats::esm::RcctRecord {
            form_id: 77, edid: "ModRecipes".into(), full_name: "Mod".into(), flags: 0,
        });
        let mut separate = CampfireCraftSession::from_esm(&esm, &rpg, unknown);
        assert_eq!(separate.recipes.len(), 1);
        assert_eq!(separate.recipes[0].form_id, 88);
        let mut other_state = rpg.clone();
        assert!(matches!(separate.craft_selected(&esm, &mut other_state),
            CraftOutcome::Crafted { quest_completed: false, .. }));
        assert!(!other_state.campfire_crafted);
        let mut craft = CampfireCraftSession::from_esm(&esm, &rpg, CraftStationKind::Campfire);
        assert!(CampfireCraftSession::can_craft_recipe(&rpg, &craft.recipes[0]));
        let res = craft.craft_selected(&esm, &mut rpg);
        match res {
            CraftOutcome::Crafted { item_name, .. } => {
                assert_eq!(item_name, "Healing Powder");
            }
            other => panic!("expected Crafted, got {other:?}"),
        }
        assert!(rpg.campfire_crafted);
        assert_eq!(rpg.item_count(0x0013_6a1d), 1);
        assert_eq!(rpg.item_count(0x0013_b2ba), 0);
    }

    #[test]
    fn dynamite_ballistic_arc_bounces_and_deals_aoe_splash_damage() {
        use openbryo_formats::math::{Aabb, Mat3, Transform};
            use crate::physics::SpatialCollider;
        use crate::scene::{CameraSpawn, SceneStats};

        let mut collider = SpatialCollider::default();
        collider.add_triangle(
            Vec3::new(-500.0, -500.0, 0.0),
            Vec3::new(500.0, -500.0, 0.0),
            Vec3::new(500.0, 500.0, 0.0),
        );
        collider.add_triangle(
            Vec3::new(-500.0, -500.0, 0.0),
            Vec3::new(500.0, 500.0, 0.0),
            Vec3::new(-500.0, 500.0, 0.0),
        );
        let raider = ActorInstance {
            form_id: 0x7F00_0002,
            base_id: 0x0015_F312,
            race_id: None,
            name: "Powder Ganger".into(),
            edid: "GoodspringsPowderGangerHM".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 65.0,
            attack_damage: 10.0,
            dt: 2.0,
            has_ranged_weapon: true, equipped_weapon_id: None, initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform {
                translation: Vec3::new(0.0, 420.0, 0.0),
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb: Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 120.0),
            },
            local_height: 120.0,
            aabb: Aabb {
                min: Vec3::new(-20.0, 400.0, 0.0),
                max: Vec3::new(20.0, 440.0, 120.0),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        };
        let scene = Scene {
            name: "Test".into(),
            display_name: "Test".into(),
            cell_form_id: None,
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: false,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.5; 3],
            sky_color: [0.5; 3],
            ground_color: [0.5; 3],
            fog_color: [0.5; 3],
            fog_near: 1000.0,
            fog_far: 5000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            actors: vec![raider],
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(), swing_doors: Vec::new(),
            collider,
            default_camera: CameraSpawn {
                pos: Vec3::new(0.0, 0.0, 100.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };
        let mut rpg = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dyns = vec![throw_dynamite(
            Vec3::new(0.0, 0.0, 100.0),
            Vec3::new(0.0, 1.0, -0.15),
            25,
        )];
        let mut dets = Vec::new();
        for _ in 0..80 {
            dets.extend(step_dynamite_projectiles(
                0.03,
                &mut dyns,
                &scene,
                &scene.actors,
                &mut runtimes,
                &mut rpg,
            ));
            if !dets.is_empty() {
                break;
            }
        }
        assert_eq!(dets.len(), 1);
        assert!(!dets[0].hits.is_empty(), "dynamite AOE should hit nearby Powder Ganger");
        assert!(runtimes[0].hp < 65.0);
    }

    #[test]
    fn reflect_velocity_3d_handles_angled_wall_and_friction() {
        let v = Vec3::new(100.0, 200.0, 0.0);
        let n = Vec3::new(0.0, -1.0, 0.0);
        let out = reflect_velocity_3d(v, n, 0.5, 0.25);
        assert!((out.x - 75.0).abs() < 1e-3);
        assert!((out.y + 100.0).abs() < 1e-3);
        assert!(out.z.abs() < 1e-3);
    }

    #[test]
    fn knockback_wall_slides_cycles_states_and_tumbles_directionally() {
        use crate::physics::SpatialCollider;
        let mut col = SpatialCollider::default();
        // Floor at z = 0
        col.add_triangle(Vec3::new(-400.0, -400.0, 0.0), Vec3::new(400.0, -400.0, 0.0), Vec3::new(400.0, 400.0, 0.0));
        col.add_triangle(Vec3::new(-400.0, -400.0, 0.0), Vec3::new(400.0, 400.0, 0.0), Vec3::new(-400.0, 400.0, 0.0));
        // Wall at y = 120
        col.add_triangle(Vec3::new(-400.0, 120.0, 0.0), Vec3::new(400.0, 120.0, 0.0), Vec3::new(400.0, 120.0, 250.0));
        col.add_triangle(Vec3::new(-400.0, 120.0, 0.0), Vec3::new(400.0, 120.0, 250.0), Vec3::new(-400.0, 120.0, 250.0));

        let actor = ActorInstance {
            form_id: 0x2001,
            base_id: 0x2002,
            race_id: None,
            name: "Target".into(),
            edid: "Target".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 200.0,
            attack_damage: 10.0,
            dt: 0.0,
            has_ranged_weapon: false, equipped_weapon_id: None, initially_dead: false,
            loot_items: Vec::new(),
            transform: openbryo_formats::math::Transform {
                translation: Vec3::new(0.0, 80.0, 0.0),
                rotation: openbryo_formats::math::Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb: openbryo_formats::math::Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 120.0),
            },
            local_height: 120.0,
            aabb: openbryo_formats::math::Aabb {
                min: Vec3::new(-20.0, 60.0, 0.0),
                max: Vec3::new(20.0, 100.0, 120.0),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        };
        let rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&[actor], &rpg);
        let rt = &mut rts[0];
        rt.yaw_rad = 0.0;
        assert_eq!(rt.knocked_state(), 0);
        rt.apply_knockback(Vec3::new(0.5, 0.86, 0.0), 15.0);
        assert!(rt.knock_dir_pitch < -0.5, "pushed forward -> negative pitch");
        assert!(rt.knock_dir_roll > 0.3, "pushed right -> positive roll");

        let mut seen = vec![0u8];
        for _ in 0..160 {
            rt.step_knockback(1.0 / 30.0, &col);
            assert!(rt.pos.y <= 112.0, "tunneled past wall: y={}", rt.pos.y);
            let s = rt.knocked_state();
            if seen.last().copied() != Some(s) {
                seen.push(s);
            }
        }
        assert_eq!(seen, vec![0, 1, 2, 0]);
        assert!(rt.pos.x > 10.0, "should slide along +X wall tangent, x={}", rt.pos.x);
        assert!(rt.pos.z.abs() < 1.5, "should settle on floor z=0, z={}", rt.pos.z);
    }

    #[test]
    fn scripted_marker_explosion_does_not_provoke_player_or_knock_ghosts() {
        let make_actor = |form_id: u32, x: f32| ActorInstance {
            form_id,
            base_id: 0x2002,
            race_id: None,
            name: "Ranger".into(),
            edid: "Ranger".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 200.0,
            attack_damage: 10.0,
            dt: 0.0,
            has_ranged_weapon: false,
            equipped_weapon_id: None,
            initially_dead: false,
            loot_items: Vec::new(),
            transform: openbryo_formats::math::Transform {
                translation: Vec3::new(x, 0.0, 0.0),
                rotation: openbryo_formats::math::Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb: openbryo_formats::math::Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 120.0),
            },
            local_height: 120.0,
            aabb: openbryo_formats::math::Aabb {
                min: Vec3::new(x - 20.0, -20.0, 0.0),
                max: Vec3::new(x + 20.0, 20.0, 120.0),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        };
        let scene = Scene {
            name: "Test".into(),
            display_name: "Test".into(),
            cell_form_id: None,
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: false,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.5; 3],
            sky_color: [0.5; 3],
            ground_color: [0.5; 3],
            fog_color: [0.5; 3],
            fog_near: 1000.0,
            fog_far: 5000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            actors: vec![make_actor(0x3001, 200.0), make_actor(0x3002, 240.0)],
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(),
            swing_doors: Vec::new(),
            collider: crate::physics::SpatialCollider::default(),
            default_camera: crate::scene::CameraSpawn {
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: crate::scene::SceneStats::default(),
        };
        let mut rpg = RpgState::default();
        // Actor 0x3001 has SetGhost 1 (like Oliver & his guards during gate breach).
        rpg.script_locals.insert((0x3001, 0xFF18), 1.0);
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);

        // Zero-damage theatrical marker explosion (e.g. vHDHooverDamExplosion anchored at XMarker).
        let det = detonate_dynamite_with_esm(
            None,
            Vec3::ZERO,
            1200.0,
            0.0,
            800.0,
            0x0014_83F2,
            &scene,
            &scene.actors,
            &mut rts,
            &mut rpg,
        );
        assert!(det.hits.is_empty());
        assert!(!rts[0].hostile && rts[0].combat_target.is_none());
        assert_eq!(rts[0].knocked_timer, 0.0, "SetGhost actor must not be knocked down");
        assert!(!rts[1].hostile && rts[1].combat_target.is_none());
        assert_eq!(rts[1].hp, 200.0);

        // Damaging player explosion must still provoke non-ghost actors while leaving ghosts intact.
        let det2 = detonate_dynamite_with_esm(
            None,
            Vec3::ZERO,
            1200.0,
            60.0,
            12.0,
            crate::script::PLAYER_REF_ID,
            &scene,
            &scene.actors,
            &mut rts,
            &mut rpg,
        );
        assert_eq!(det2.hits.len(), 1);
        assert!(!rts[0].hostile && rts[0].hp == 200.0);
        assert!(rts[1].hostile && rts[1].combat_target == Some(crate::script::PLAYER_REF_ID));
        assert!(rts[1].hp < 200.0);
    }
}
