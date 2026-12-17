//! M4 interactive RPG gameplay systems:
//! - V.A.T.S. (Vault-Tec Assisted Targeting System)
//! - Barter / Merchant Trading (`AIDT` services + `CONT` vendor chests)
//! - Lockpicking Mini-Game (`XLOC` lock cylinder + bobby pin physics)

use openbryo_formats::esm::{EsmIndex, LockData};
use openbryo_formats::math::Vec3;

use crate::rpg::{compute_damage, ActorAiState, ActorRuntime, InventoryItem, Perk, RpgState, Skill};
use crate::scene::Scene;

// ============================================================================
// 1. V.A.T.S. (Vault-Tec Assisted Targeting System)
// ============================================================================

pub const VATS_MAX_RANGE: f32 = 1800.0;
pub const VATS_MAX_QUEUED_SHOTS: usize = 8;
pub const VATS_SHOT_INTERVAL_SECS: f32 = 0.35;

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

    pub fn damage_mult(self) -> f32 {
        match self {
            Self::Head => 2.0,
            Self::Torso => 1.0,
            Self::LeftArm | Self::RightArm | Self::Legs => 0.85,
        }
    }

    pub fn hit_chance_mod(self) -> f32 {
        match self {
            Self::Head => -18.0,
            Self::Torso => 12.0,
            Self::LeftArm | Self::RightArm => -6.0,
            Self::Legs => -4.0,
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
}

#[derive(Clone, Copy, Debug)]
pub struct VatsPartStat {
    pub part: VatsBodyPart,
    pub hit_chance: u8,
    pub projected_damage: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct VatsQueuedShot {
    pub actor_idx: usize,
    pub part: VatsBodyPart,
    pub hit_chance: u8,
    pub ap_cost: f32,
    pub expected_damage: f32,
}

#[derive(Clone, Debug)]
pub struct VatsShotEvent {
    pub actor_idx: usize,
    pub actor_name: String,
    pub part: VatsBodyPart,
    pub hit: bool,
    pub crit: bool,
    pub damage: f32,
    pub crippled_legs: bool,
    pub killed: bool,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
}

#[derive(Clone, Debug)]
pub struct VatsSession {
    /// Candidate living target indices into `scene.actors` / `runtimes`, sorted by priority.
    pub targets: Vec<usize>,
    pub selected_target: usize,
    pub selected_part: usize,
    pub ap_cost_per_shot: f32,
    pub weapon_name: String,
    pub weapon_base_dmg: f32,
    pub weapon_spread: f32,
    pub is_melee: bool,
    pub queued: Vec<VatsQueuedShot>,
    /// True once player pressed Execute (`E`/`X`/`R2`) and slow-motion playback is running.
    pub executing: bool,
    pub exec_index: usize,
    pub exec_timer: f32,
    /// Deterministic RNG state for hit/crit rolls.
    pub rng_state: u32,
}

/// Compute authentic FNV V.A.T.S. AP cost per shot for the player's equipped weapon.
pub fn weapon_vats_ap_cost(esm: &EsmIndex, rpg: &RpgState) -> f32 {
    let Some(wid) = rpg.equipped_weapon else {
        return 18.0; // Unarmed
    };
    let Some(w) = esm.weapons.get(&wid) else {
        return 18.0;
    };
    let edid_low = w.edid.to_ascii_lowercase();
    if edid_low.contains("9mm") {
        return 17.0;
    }
    if edid_low.contains("varmint") {
        return 25.0;
    }
    match w.anim_type {
        0..=2 => 20.0, // Melee
        3 => 17.0,     // 1H pistol
        4 => 20.0,     // 1H auto
        5 => 25.0,     // 2H rifle / shotgun
        6 => 28.0,     // 2H auto
        _ => 22.0,
    }
}

/// Compute V.A.T.S. hit percentage (`5..=95`) from distance, weapon spread, Perception, and body part.
pub fn compute_vats_hit_chance(
    dist: f32,
    weapon_spread: f32,
    perception: u8,
    part: VatsBodyPart,
    is_melee: bool,
) -> u8 {
    compute_vats_hit_chance_with_skills(dist, weapon_spread, perception, 25, false, part, is_melee)
}

/// Compute V.A.T.S. hit percentage (`5..=95`) including `Guns` / `MeleeWeapons` skill and `Gunslinger` perk.
pub fn compute_vats_hit_chance_with_skills(
    dist: f32,
    weapon_spread: f32,
    perception: u8,
    combat_skill: u8,
    has_gunslinger: bool,
    part: VatsBodyPart,
    is_melee: bool,
) -> u8 {
    if is_melee {
        let skill_bonus = (combat_skill as f32 - 20.0) * 0.15;
        let base = if dist <= 185.0 {
            95.0 + part.hit_chance_mod() * 0.4 + skill_bonus
        } else {
            (72.0 - (dist - 185.0) * 0.08 + part.hit_chance_mod() + skill_bonus).max(5.0)
        };
        return base.round().clamp(5.0, 95.0) as u8;
    }
    let perc_bonus = (perception as f32 - 5.0) * 4.0;
    let skill_bonus = (combat_skill as f32 - 25.0) * 0.25;
    let perk_bonus = if has_gunslinger { 15.0 } else { 0.0 };
    let dist_penalty = (dist / 25.0).max(0.0);
    let spread_penalty = weapon_spread.clamp(0.0, 6.0) * 6.0;
    let raw = 90.0 - dist_penalty + perc_bonus + skill_bonus + perk_bonus - spread_penalty
        + part.hit_chance_mod();
    raw.round().clamp(5.0, 95.0) as u8
}

impl VatsSession {
    /// Scan for living targets within `1,800u` in front of the camera and open V.A.T.S.
    /// Prefers hostile creatures/enemies; falls back to any visible living actor in range.
    pub fn try_open(
        cam_pos: Vec3,
        cam_fwd: Vec3,
        esm: &EsmIndex,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        rpg: &RpgState,
    ) -> Option<Self> {
        let mut front_candidates: Vec<(bool, f32, usize)> = Vec::new();
        let mut any_candidates: Vec<(bool, f32, usize)> = Vec::new();

        for (idx, rt) in runtimes.iter().enumerate() {
            if rt.state == ActorAiState::Dead || rt.hp <= 0.0 {
                continue;
            }
            let center = rt.world_aabb.center();
            let to = center.sub(cam_pos);
            let dist = to.length();
            if dist > VATS_MAX_RANGE || dist < 1.0 {
                continue;
            }
            let dir = to.scale(1.0 / dist);
            let dot = dir.dot(cam_fwd);
            // Line-of-sight check against solid scene geometry (allow slight margin for actor volume)
            if let Some(wall_d) = scene.collider.raycast_distance(cam_pos, dir, dist - 22.0) {
                if wall_d < dist - 24.0 {
                    continue;
                }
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

        let (weapon_name, raw_base_dmg, weapon_spread, is_melee) = rpg
            .equipped_weapon
            .and_then(|wid| esm.weapons.get(&wid))
            .map(|w| {
                let name = if !w.full_name.is_empty() {
                    w.full_name.clone()
                } else {
                    w.edid.clone()
                };
                (name, w.base_damage.max(8) as f32, w.spread.max(w.min_spread), w.is_melee())
            })
            .unwrap_or_else(|| ("Unarmed".to_string(), 10.0, 0.0, true));
        let weapon_base_dmg = raw_base_dmg * rpg.weapon_damage_multiplier(is_melee);

        let ap_cost_per_shot = weapon_vats_ap_cost(esm, rpg);

        Some(Self {
            targets,
            selected_target: 0,
            selected_part: 1, // Default to TORSO
            ap_cost_per_shot,
            weapon_name,
            weapon_base_dmg,
            weapon_spread,
            is_melee,
            queued: Vec::new(),
            executing: false,
            exec_index: 0,
            exec_timer: 0.0,
            rng_state: 0x7A75_2281 ^ (rpg.xp.wrapping_mul(31)),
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
        let aidx = self.current_actor_idx();
        let rt = &runtimes[aidx];
        let actor = &scene.actors[aidx];
        let dist = rt.world_aabb.center().sub(cam_pos).length();
        let perc = rpg.special[1];
        let combat_skill = if self.is_melee {
            rpg.skill(Skill::MeleeWeapons)
        } else {
            rpg.skill(Skill::Guns)
        };
        let has_gunslinger = rpg.has_perk(Perk::Gunslinger);
        let mut out = [VatsPartStat {
            part: VatsBodyPart::Torso,
            hit_chance: 50,
            projected_damage: 10.0,
        }; 5];
        for (i, &part) in VatsBodyPart::ALL.iter().enumerate() {
            let hc = compute_vats_hit_chance_with_skills(
                dist,
                self.weapon_spread,
                perc,
                combat_skill,
                has_gunslinger,
                part,
                self.is_melee,
            );
            let base = compute_damage(self.weapon_base_dmg, actor.dt, false);
            let dmg = base * part.damage_mult();
            out[i] = VatsPartStat {
                part,
                hit_chance: hc,
                projected_damage: dmg,
            };
        }
        out
    }

    /// Compute camera `(yaw_deg, pitch_deg)` smoothly aimed at the currently selected target.
    pub fn aim_angles_for_current(&self, cam_pos: Vec3, runtimes: &[ActorRuntime]) -> (f32, f32) {
        let rt = &runtimes[self.current_actor_idx()];
        let part = VatsBodyPart::ALL[self.selected_part.min(4)];
        let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(16.0);
        let target_pt = Vec3::new(
            (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
            (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
            rt.world_aabb.min.z + h * part.height_fraction(),
        );
        let dir = target_pt.sub(cam_pos).normalize_or_z();
        let yaw = dir.x.atan2(dir.y).to_degrees();
        let pitch = dir.z.clamp(-0.9, 0.9).asin().to_degrees();
        (yaw, pitch)
    }

    /// Queue a shot at the currently highlighted body part if AP and queue capacity permit.
    pub fn queue_selected(
        &mut self,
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
        if self.remaining_ap(rpg) + 0.01 < self.ap_cost_per_shot {
            return Err("Not enough AP");
        }
        let stats = self.part_stats(cam_pos, scene, runtimes, rpg);
        let st = stats[self.selected_part.min(4)];
        let shot = VatsQueuedShot {
            actor_idx: self.current_actor_idx(),
            part: st.part,
            hit_chance: st.hit_chance,
            ap_cost: self.ap_cost_per_shot,
            expected_damage: st.projected_damage,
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
        self.exec_timer = VATS_SHOT_INTERVAL_SECS;

        // Skip shots on already-dead targets cleanly
        if shot.actor_idx >= runtimes.len() || runtimes[shot.actor_idx].state == ActorAiState::Dead {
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

        // Spend AP and ammo (auto-reload from reserve if clip empty during V.A.T.S. burst)
        rpg.ap = (rpg.ap - shot.ap_cost).max(0.0);
        if !self.is_melee && !rpg.consume_equipped_shot(esm) {
            let loaded = rpg.reload_equipped(esm);
            if loaded == 0 || !rpg.consume_equipped_shot(esm) {
                self.executing = false;
                return (None, true);
            }
        }

        // Deterministic roll against hit_chance (1..=100)
        self.rng_state = self
            .rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let roll = ((self.rng_state >> 16) % 100) as u8;
        let hit = roll < shot.hit_chance;

        self.rng_state = self
            .rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let luck = rpg.special[6] as u8;
        let crit_chance = (5 + luck).min(35);
        let crit = hit && (((self.rng_state >> 16) % 100) as u8) < crit_chance;

        let actor = &scene.actors[shot.actor_idx];
        let rt = &mut runtimes[shot.actor_idx];
        rt.hostile = true;

        let mut dmg = 0.0f32;
        let mut crippled_legs = false;
        let mut killed = false;
        let mut xp_awarded = 0u32;
        let mut level_up_toast = None;
        let mut quest_toast = None;

        if hit {
            let base = compute_damage(self.weapon_base_dmg, actor.dt, false);
            dmg = base * shot.part.damage_mult() * if crit { 1.5 } else { 1.0 };
            rt.hp = (rt.hp - dmg).max(0.0);
            rt.hurt_flash = 1.0;
            if shot.part == VatsBodyPart::Legs && rt.hp > 0.0 {
                // Cripple stagger pauses enemy attack & lunge briefly
                rt.attack_cooldown = rt.attack_cooldown.max(2.2);
                crippled_legs = true;
            }
            if rt.hp <= 0.0 {
                rt.state = ActorAiState::Dead;
                rt.hostile = false;
                killed = true;
                rpg.dead_actors.insert(actor.form_id);
                xp_awarded = 25;
                level_up_toast = rpg.award_xp(xp_awarded);
                quest_toast = rpg.on_actor_killed(&actor.name);
            }
        }

        let done = self.exec_index >= self.queued.len();
        if done {
            self.executing = false;
        }

        (
            Some(VatsShotEvent {
                actor_idx: shot.actor_idx,
                actor_name: actor.name.clone(),
                part: shot.part,
                hit,
                crit,
                damage: dmg,
                crippled_legs,
                killed,
                xp_awarded,
                level_up_toast,
                quest_toast,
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
        let barter = rpg.skill(Skill::Barter) as f32;
        let barter_factor = (1.35 - barter * 0.0045).clamp(0.85, 1.35);
        let disc = (self.price_scale_pct as f32 / 100.0).clamp(0.5, 1.0);
        (base * barter_factor * disc).round().max(1.0) as u32
    }

    pub fn sell_price(&self, esm: &EsmIndex, rpg: &RpgState, form_id: u32) -> u32 {
        let base = esm.item_value(form_id).max(1) as f32;
        let barter = rpg.skill(Skill::Barter) as f32;
        let barter_factor = (0.45 + barter * 0.0045).clamp(0.45, 0.90);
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
        match self.active_pane {
            BarterPane::Merchant => {
                let stock_len = self.merchant_stock(rpg).len();
                if stock_len == 0 {
                    return BarterActionOutcome::Empty;
                }
                if self.merchant_selected >= stock_len {
                    self.merchant_selected = stock_len - 1;
                }
                let form_id = self.merchant_stock(rpg)[self.merchant_selected].form_id;
                let price = self.buy_price(esm, rpg, form_id);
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
                        entry.count = entry.count.saturating_sub(1);
                        if entry.count == 0 {
                            list.remove(self.merchant_selected);
                            if !list.is_empty() && self.merchant_selected >= list.len() {
                                self.merchant_selected = list.len() - 1;
                            }
                        }
                    }
                }
                rpg.add_item(esm, form_id, 1);
                BarterActionOutcome::Bought {
                    item_name: esm.item_display_name(form_id),
                    price,
                }
            }
            BarterPane::Player => {
                if rpg.inventory.is_empty() {
                    return BarterActionOutcome::Empty;
                }
                if self.player_selected >= rpg.inventory.len() {
                    self.player_selected = rpg.inventory.len() - 1;
                }
                let form_id = rpg.inventory[self.player_selected].form_id;
                let price = self.sell_price(esm, rpg, form_id);
                let mcaps = self.merchant_caps(rpg);
                if mcaps < price {
                    return BarterActionOutcome::InsufficientMerchantCaps {
                        needed: price,
                        have: mcaps,
                    };
                }
                if !rpg.remove_item(form_id, 1) {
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
                    ex.count = ex.count.saturating_add(1);
                } else {
                    list.push(InventoryItem { form_id, count: 1 });
                }
                BarterActionOutcome::Sold {
                    item_name: esm.item_display_name(form_id),
                    price,
                }
            }
        }
    }
}

pub fn ensure_merchant_initialized(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    merchant_base_id: u32,
    merchant_name: &str,
) {
    if rpg.merchant_stock.contains_key(&merchant_base_id) {
        return;
    }

    let npc_edid = esm
        .npcs
        .get(&merchant_base_id)
        .map(|n| n.edid.to_ascii_lowercase())
        .unwrap_or_default();
    let name_low = merchant_name.to_ascii_lowercase();

    // 1. Resolve matching vendor container (`VendorContainerChet`, `VendorContainerTrudy`,
    //    `VendorContainerDocMitchell`, etc.) from `EsmIndex::containers`.
    let mut stock: Vec<InventoryItem> = Vec::new();
    let push_item = |stock: &mut Vec<InventoryItem>, fid: u32, qty: u32| {
        if fid == 0x0000_000f || qty == 0 {
            return;
        }
        if let Some(ex) = stock.iter_mut().find(|it| it.form_id == fid) {
            ex.count = ex.count.saturating_add(qty);
        } else {
            stock.push(InventoryItem { form_id: fid, count: qty });
        }
    };

    let vendor_cont = esm.containers.values().find(|c| {
        let ce = c.edid.to_ascii_lowercase();
        if !ce.contains("vendor") {
            return false;
        }
        if (npc_edid.contains("chet") || name_low.contains("chet")) && ce.contains("chet") {
            return true;
        }
        if (npc_edid.contains("trudy") || name_low.contains("trudy")) && ce.contains("trudy") {
            return true;
        }
        if (npc_edid.contains("mitchell") || name_low.contains("mitchell"))
            && ce.contains("mitchell")
        {
            return true;
        }
        let short_name = name_low.split_whitespace().last().unwrap_or("");
        !short_name.is_empty() && short_name.len() >= 4 && ce.contains(short_name)
    });

    let mut initial_caps = 450u32;
    if let Some(vc) = vendor_cont {
        for &(item_id, count) in &vc.items {
            if item_id == 0x0000_000f {
                initial_caps = (count.max(100) as u32).clamp(200, 2000);
                continue;
            }
            if let Some(concrete) = esm.resolve_leveled_item(item_id, 4) {
                push_item(&mut stock, concrete, count.clamp(1, 30) as u32);
            }
        }
    }

    // 2. Supplement with concrete Mojave supplies so merchants always offer recognizable goods.
    let curated: &[(&str, u32)] = if name_low.contains("mitchell") {
        initial_caps = initial_caps.max(350);
        &[
            ("Stimpak", 6),
            ("RadAway", 3),
            ("RadX", 3),
            ("WaterPurified", 4),
            ("DoctorBag", 2),
        ]
    } else if name_low.contains("trudy") {
        initial_caps = initial_caps.max(450);
        &[
            ("SunsetSarsaparilla", 6),
            ("NukaCola", 4),
            ("WaterPurified", 5),
            ("Whiskey", 3),
            ("BrahminSteak", 3),
            ("Stimpak", 2),
        ]
    } else {
        initial_caps = initial_caps.max(650);
        &[
            ("Stimpak", 5),
            ("BobbyPin", 8),
            ("Ammo9mm", 40),
            ("Ammo556mm", 25),
            ("ArmorLeather", 1),
            ("WeapNVVarmintRifle", 1),
            ("WaterPurified", 4),
            ("SunsetSarsaparilla", 4),
        ]
    };

    for &(edid, qty) in curated {
        let found = esm
            .find_alch_by_edid(edid)
            .map(|r| r.form_id)
            .or_else(|| esm.find_ammo_by_edid(edid).map(|r| r.form_id))
            .or_else(|| esm.find_misc_by_edid(edid).map(|r| r.form_id))
            .or_else(|| esm.find_armor_by_edid(edid).map(|r| r.form_id))
            .or_else(|| esm.find_weapon_by_edid(edid).map(|r| r.form_id));
        if let Some(fid) = found {
            if !stock.iter().any(|it| it.form_id == fid) {
                push_item(&mut stock, fid, qty);
            }
        }
    }

    rpg.merchant_caps.insert(merchant_base_id, initial_caps);
    rpg.merchant_stock.insert(merchant_base_id, stock);
}

// ============================================================================
// 3. Lockpicking Mini-Game (`XLOC`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockpickTargetKind {
    Door(usize),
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
        0..=25 => 0,
        26..=50 => 25,
        51..=75 => 50,
        76..=99 => 75,
        _ => 100,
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
        let sweet_spot_deg = deterministic_sweet_spot(ref_id);
        let base_width = match lock.level {
            0..=25 => 20.0,
            26..=50 => 15.0,
            51..=75 => 11.5,
            76..=99 => 9.0,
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
            status_hint: "Rotate pin [A/D], turn lock [W/Space/A]".to_string(),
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
        let dt = dt.clamp(0.001, 0.05);
        if rpg.bobby_pin_count(esm) == 0 {
            self.status_hint = "No Bobby Pins remaining!".to_string();
            return LockpickOutcome::OutOfPins;
        }

        if turning {
            let max_turn = self.max_turn_for_angle(self.pin_angle_deg);
            if self.cylinder_turn < max_turn {
                self.cylinder_turn = (self.cylinder_turn + dt * 1.45).min(max_turn);
                self.is_binding = false;
                self.shake = (self.shake - dt * 5.0).max(0.0);
                self.status_hint = if max_turn >= 0.99 {
                    "Almost there - keep turning!".to_string()
                } else {
                    "Cylinder turning...".to_string()
                };
            }

            if self.cylinder_turn >= 0.995 {
                rpg.unlocked_refs.insert(self.ref_id);
                let _ = rpg.award_xp(15);
                self.status_hint = "UNLOCKED! (+15 XP)".to_string();
                return LockpickOutcome::Unlocked { xp_awarded: 15 };
            }

            if self.cylinder_turn >= max_turn - 0.005 && max_turn < 0.995 {
                self.is_binding = true;
                self.shake = 1.0;
                self.pin_stress += dt * 1.15;
                self.status_hint = "Binding! Release and adjust bobby pin!".to_string();
                if self.pin_stress >= 1.0 {
                    let _ = rpg.consume_bobby_pin(esm);
                    self.pin_stress = 0.0;
                    self.cylinder_turn = 0.0;
                    self.is_binding = false;
                    self.shake = 1.0;
                    let left = rpg.bobby_pin_count(esm);
                    self.status_hint = format!("Bobby Pin snapped! ({left} left)");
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
                self.status_hint = "Rotate pin [A/D], test lock [W/Space]".to_string();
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

    #[test]
    fn barter_buy_and_sell_transfer_items_and_caps() {
        let esm = test_esm();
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
                assert_eq!(xp_awarded, 15);
                unlocked = true;
                break;
            }
        }
        assert!(unlocked, "expected lock to unlock inside sweet spot");
        assert!(rpg.unlocked_refs.contains(&0x0011_64c0));
        assert_eq!(rpg.xp, 15);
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
        assert_eq!(required_lockpick_skill(25), 0);
        assert_eq!(required_lockpick_skill(50), 25);
        assert_eq!(required_lockpick_skill(75), 50);
        let s_low = LockpickSession::open_with_skill(LockpickTargetKind::Door(0), 1, "Door", lock, 15);
        let s_high = LockpickSession::open_with_skill(LockpickTargetKind::Door(0), 1, "Door", lock, 75);
        assert!(s_high.sweet_half_width > s_low.sweet_half_width);
    }
}
