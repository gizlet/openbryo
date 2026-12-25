//! Route A · Phase 3 Layer-3 Data-Driven RPG, Combat, Crafting & World Subsystems:
//! - `GmstRules`: live `FalloutNV.esm` `GMST` formula engine (HP/AP/Carry/Barter/XP/Condition/Sneak).
//! - `ActiveEffect`, `RadiationStage`, `ENCH` bonuses & real `PERK` (`PRKE` EntryPoint + Ability `SPEL`).
//! - 6-Limb `BPTD` damage multipliers & crippling (`Head`, `Torso`, `LeftArm`, `RightArm`, `LeftLeg`, `RightLeg`).
//! - Live simulated `PROJ` ballistic/energy projectiles & `EXPL` AOE detonation.
//! - Weapon/Armor condition degradation & Pip-Boy `Skill::Repair` field repair (`REPL` `FLST` / spare copy).
//! - Dynamic `WeatherEngine` (`WTHR::NAM0`/`FNAM`/`DATA` + `CLMT::WLST`, wired to `ForceWeather`/`ReleaseWeatherOverride`).

use openbryo_formats::esm::{
    eval_conditions_with_esm, EsmIndex, PerkEntryKind, PerkRecord, ProjRecord, SpellEffectEntry,
    WthrColorSlots, WthrRecord,
};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::rpg::{ActorRuntime, RpgState, Skill};
use crate::scene::Scene;
use crate::stage2::{
    compute_effective_weapon_stats, hardcore_stage_modifiers,
};

// ============================================================================
// 1. GMST Formula Engine (`GmstRules`)
// ============================================================================

/// Live Fallout: New Vegas game-rule constants resolved from `FalloutNV.esm` `GMST` records,
/// with authentic engine fallback constants for GMSTs that keep their executable default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GmstRules {
    pub health_start: f32,
    pub health_endurance_mult: f32,
    pub health_level_mult: f32,
    pub ap_base: f32,
    pub ap_agility_mult: f32,
    pub ap_level_mult: f32,
    pub carry_weight_base: f32,
    pub carry_weight_mult: f32,
    pub barter_buy_base: f32,
    pub barter_buy_mult: f32,
    pub barter_sell_base: f32,
    pub barter_sell_mult: f32,
    pub weapon_cond_base: f32,
    pub weapon_cond_mult: f32,
    pub melee_cond_base: f32,
    pub armor_cond_base: f32,
    pub armor_cond_mult: f32,
    pub sneak_crit_mult: f32,
    pub melee_sneak_crit_mult: f32,
    pub xp_base: u32,
    pub xp_bump_base: u32,
    pub level_up_skill_base: u32,
    pub tag_skill_bonus: u8,
    pub medicine_skill_mult: f32,
    pub weapon_wear_gun_mult: f32,
    pub move_leg_cond_mult: f32,
    pub vats_crit_bonus: f32,
    // Engine Stage 1: Real Stealth & Pickpocket `GMST` constants
    pub pickpocket_actor_skill_base: f32,
    pub pickpocket_actor_skill_mult: f32,
    pub pickpocket_target_skill_mult: f32,
    pub pickpocket_amount_mult: f32,
    pub pickpocket_max_chance: f32,
    pub sneak_base_value: f32,
    pub sneak_action_mult: f32,
    pub sneak_skill_mult: f32,
    pub sneak_light_mult: f32,
    pub sneak_max_distance: f32,
    pub sneak_running_mult: f32,
    pub sneak_boot_weight_base: f32,
    pub sneak_boot_weight_mult: f32,
    pub sneak_sound_los_mult: f32,
    pub sneak_exterior_dist_mult: f32,
    // Engine Stage 2: Native Hardcore survival need progression rates (`GMST`)
    pub hc_dehydration_rate: f32,
    pub hc_starvation_rate: f32,
    pub hc_sleep_deprivation_rate: f32,
    // Engine Phase B3: Generic cell respawn `GMST` intervals (hours)
    pub hours_to_respawn_cell: u32,
    pub hours_to_respawn_cell_cleared: u32,
}

impl Default for GmstRules {
    fn default() -> Self {
        Self::authentic_fnv_defaults()
    }
}

impl GmstRules {
    pub(crate) fn detection_range(&self, interior: bool) -> f32 {
        self.sneak_max_distance * if interior { 1.0 } else { self.sneak_exterior_dist_mult }
    }

    /// Authentic Fallout: New Vegas defaults (matching `FalloutNV.esm` + engine defaults).
    pub fn authentic_fnv_defaults() -> Self {
        Self {
            health_start: 100.0,
            health_endurance_mult: 20.0,
            health_level_mult: 5.0,
            ap_base: 65.0,
            ap_agility_mult: 3.0,
            ap_level_mult: 0.0,
            carry_weight_base: 150.0,
            carry_weight_mult: 10.0,
            barter_buy_base: 1.55,
            barter_buy_mult: -0.45,
            barter_sell_base: 0.45,
            barter_sell_mult: 0.45,
            weapon_cond_base: 0.66,
            weapon_cond_mult: 0.34,
            melee_cond_base: 0.50,
            armor_cond_base: 0.50,
            armor_cond_mult: 0.50,
            sneak_crit_mult: 2.0,
            melee_sneak_crit_mult: 2.0,
            xp_base: 200,
            xp_bump_base: 150,
            level_up_skill_base: 11,
            tag_skill_bonus: 15,
            medicine_skill_mult: 2.0,
            weapon_wear_gun_mult: 0.03,
            move_leg_cond_mult: 0.90,
            vats_crit_bonus: 5.0,
            pickpocket_actor_skill_base: 40.0,
            pickpocket_actor_skill_mult: 0.60,
            pickpocket_target_skill_mult: -0.60,
            pickpocket_amount_mult: -0.50,
            pickpocket_max_chance: 85.0,
            sneak_base_value: -35.0,
            sneak_action_mult: 2.0,
            sneak_skill_mult: 0.50,
            sneak_light_mult: 1.40,
            sneak_max_distance: 2500.0,
            sneak_running_mult: 1.50,
            sneak_boot_weight_base: 12.0,
            sneak_boot_weight_mult: 0.50,
            sneak_sound_los_mult: 0.10,
            sneak_exterior_dist_mult: 2.0,
            hc_dehydration_rate: 32.0,
            hc_starvation_rate: 25.0,
            hc_sleep_deprivation_rate: 50.0,
            hours_to_respawn_cell: 72,
            hours_to_respawn_cell_cleared: 720,
        }
    }

    /// Legacy unit-test defaults used ONLY by `RpgState::default()` without an `EsmIndex`.
    pub fn legacy_default() -> Self {
        Self {
            health_start: 95.0,
            health_endurance_mult: 5.0,
            health_level_mult: 15.0,
            ap_base: 65.0,
            ap_agility_mult: 4.0,
            ap_level_mult: 5.0,
            carry_weight_base: 150.0,
            carry_weight_mult: 10.0,
            barter_buy_base: 1.35,
            barter_buy_mult: -0.45,
            barter_sell_base: 0.45,
            barter_sell_mult: 0.45,
            weapon_cond_base: 0.66,
            weapon_cond_mult: 0.34,
            melee_cond_base: 0.50,
            armor_cond_base: 0.50,
            armor_cond_mult: 0.50,
            sneak_crit_mult: 2.0,
            melee_sneak_crit_mult: 2.0,
            xp_base: 200,
            xp_bump_base: 0,
            level_up_skill_base: 10,
            tag_skill_bonus: 15,
            medicine_skill_mult: 2.0,
            weapon_wear_gun_mult: 0.03,
            move_leg_cond_mult: 0.90,
            vats_crit_bonus: 5.0,
            pickpocket_actor_skill_base: 40.0,
            pickpocket_actor_skill_mult: 0.60,
            pickpocket_target_skill_mult: -0.60,
            pickpocket_amount_mult: -0.50,
            pickpocket_max_chance: 85.0,
            sneak_base_value: -35.0,
            sneak_action_mult: 2.0,
            sneak_skill_mult: 0.50,
            sneak_light_mult: 1.40,
            sneak_max_distance: 2500.0,
            sneak_running_mult: 1.50,
            sneak_boot_weight_base: 12.0,
            sneak_boot_weight_mult: 0.50,
            sneak_sound_los_mult: 0.10,
            sneak_exterior_dist_mult: 2.0,
            hc_dehydration_rate: 32.0,
            hc_starvation_rate: 25.0,
            hc_sleep_deprivation_rate: 50.0,
            hours_to_respawn_cell: 72,
            hours_to_respawn_cell_cleared: 720,
        }
    }

    /// Resolve all formulas live from `esm.gmsts` / `esm.gmst_by_name` with authentic FNV fallbacks.
    pub fn from_esm(esm: &EsmIndex) -> Self {
        let def = Self::authentic_fnv_defaults();
        let wcond_base = esm.gmst_float(
            "fDamageWeaponConditionBase",
            esm.gmst_float("fDamageGunWeapCondBase", def.weapon_cond_base),
        );
        let wcond_mult = esm.gmst_float(
            "fDamageWeaponConditionMult",
            esm.gmst_float("fDamageGunWeapCondMult", def.weapon_cond_mult),
        );
        let sneak_mult = esm.gmst_float("fCombatDamageBonusSneakingMult", def.sneak_crit_mult);
        let melee_sneak = esm.gmst_float("fCombatDamageBonusMeleeSneakMult", sneak_mult);
        Self {
            health_start: esm.gmst_float("fAVDHealthStart", def.health_start),
            health_endurance_mult: esm.gmst_float("fAVDHealthEnduranceMult", def.health_endurance_mult),
            health_level_mult: esm.gmst_float("fAVDHealthLevelMult", def.health_level_mult),
            ap_base: esm.gmst_float("fAVDActionPointsBase", def.ap_base),
            ap_agility_mult: esm.gmst_float("fAVDActionPointsMult", def.ap_agility_mult),
            ap_level_mult: 0.0,
            carry_weight_base: esm.gmst_float("fAVDCarryWeightsBase", def.carry_weight_base),
            carry_weight_mult: esm.gmst_float("fAVDCarryWeightMult", def.carry_weight_mult),
            barter_buy_base: esm.gmst_float("fBarterBuyBase", def.barter_buy_base),
            barter_buy_mult: esm.gmst_float("fBarterBuyMult", def.barter_buy_mult),
            barter_sell_base: esm.gmst_float("fBarterSellBase", def.barter_sell_base),
            barter_sell_mult: esm.gmst_float("fBarterSellMult", def.barter_sell_mult),
            weapon_cond_base: wcond_base.max(0.0),
            weapon_cond_mult: wcond_mult.max(0.0),
            melee_cond_base: esm
                .gmst_float("fDamageMeleeWeapCondBase", def.melee_cond_base)
                .max(0.0),
            armor_cond_base: esm
                .gmst_float("fArmorRatingConditionBase", def.armor_cond_base)
                .clamp(0.25, 1.0),
            armor_cond_mult: esm
                .gmst_float("fArmorRatingConditionMult", def.armor_cond_mult)
                .clamp(0.0, 1.0),
            sneak_crit_mult: sneak_mult.max(0.0),
            melee_sneak_crit_mult: melee_sneak.max(0.0),
            xp_base: esm.gmst_int("iXPBase", def.xp_base as i32).max(50) as u32,
            xp_bump_base: esm.gmst_int("iXPBumpBase", def.xp_bump_base as i32).max(0) as u32,
            level_up_skill_base: esm
                .gmst_int("iLevelUpSkillPointsBase", def.level_up_skill_base as i32)
                .clamp(5, 25) as u32,
            tag_skill_bonus: esm
                .gmst_float("fAVDTagSkillBonus", def.tag_skill_bonus as f32)
                .round()
                .clamp(5.0, 30.0) as u8,
            medicine_skill_mult: esm
                .gmst_float("fMagicMedicineSkillMult", def.medicine_skill_mult)
                .clamp(0.5, 4.0),
            weapon_wear_gun_mult: esm
                .gmst_float("fDamageToWeaponGunMult", def.weapon_wear_gun_mult)
                .max(0.0),
            move_leg_cond_mult: esm
                .gmst_float("fMoveLegConditionMult", def.move_leg_cond_mult)
                .max(0.0),
            vats_crit_bonus: esm
                .gmst_float("fVATSCriticalChanceBonus", def.vats_crit_bonus),
            pickpocket_actor_skill_base: esm
                .gmst_float("fPickPocketActorSkillBase", def.pickpocket_actor_skill_base)
                .clamp(0.0, 80.0),
            pickpocket_actor_skill_mult: esm
                .gmst_float("fPickPocketActorSkillMult", def.pickpocket_actor_skill_mult)
                .clamp(0.1, 2.0),
            pickpocket_target_skill_mult: esm
                .gmst_float("fPickPocketTargetSkillMult", def.pickpocket_target_skill_mult)
                .clamp(-2.0, -0.05),
            pickpocket_amount_mult: esm
                .gmst_float("fPickPocketAmountMult", def.pickpocket_amount_mult)
                .clamp(-5.0, 0.0),
            pickpocket_max_chance: esm
                .gmst_float("fPickPocketMaxChance", def.pickpocket_max_chance)
                .clamp(50.0, 95.0),
            sneak_action_mult: esm.gmst_float("fSneakActionMult", def.sneak_action_mult),
            sneak_base_value: esm.gmst_float("fSneakBaseValue", def.sneak_base_value),
            sneak_skill_mult: esm.gmst_float("fSneakSkillMult", def.sneak_skill_mult),
            sneak_light_mult: esm.gmst_float("fSneakLightMult", def.sneak_light_mult),
            sneak_max_distance: esm.gmst_float("fSneakMaxDistance", def.sneak_max_distance),
            sneak_running_mult: esm.gmst_float("fSneakRunningMult", def.sneak_running_mult),
            sneak_boot_weight_base: esm.gmst_float("fSneakBootWeightBase", def.sneak_boot_weight_base),
            sneak_boot_weight_mult: esm.gmst_float("fSneakBootWeightMult", def.sneak_boot_weight_mult),
            sneak_sound_los_mult: esm.gmst_float("fSneakSoundLosMult", def.sneak_sound_los_mult),
            sneak_exterior_dist_mult: esm.gmst_float("fSneakExteriorDistanceMult", def.sneak_exterior_dist_mult),
            hc_dehydration_rate: esm
                .gmst_float("fHCDehydrationRate", def.hc_dehydration_rate)
                .clamp(5.0, 120.0),
            hc_starvation_rate: esm
                .gmst_float("fHCStarvationRate", def.hc_starvation_rate)
                .clamp(5.0, 120.0),
            hc_sleep_deprivation_rate: esm
                .gmst_float("fHCSleepDeprivationRate", def.hc_sleep_deprivation_rate)
                .clamp(5.0, 120.0),
            hours_to_respawn_cell: esm
                .gmst_int("iHoursToRespawnCell", def.hours_to_respawn_cell as i32)
                .max(1) as u32,
            hours_to_respawn_cell_cleared: esm
                .gmst_int(
                    "iHoursToRespawnCellCleared",
                    def.hours_to_respawn_cell_cleared as i32,
                )
                .max(1) as u32,
        }
    }

    pub fn max_hp(&self, endurance: u8, level: u32, bonus_hp: f32) -> f32 {
        let lvl_bonus = level.saturating_sub(1) as f32;
        (self.health_start
            + (endurance as f32) * self.health_endurance_mult
            + lvl_bonus * self.health_level_mult
            + bonus_hp)
            .max(20.0)
    }

    pub fn max_ap(&self, agility: u8, level: u32, bonus_ap: f32) -> f32 {
        let lvl_bonus = level.saturating_sub(1) as f32;
        (self.ap_base
            + (agility as f32) * self.ap_agility_mult
            + lvl_bonus * self.ap_level_mult
            + bonus_ap)
            .max(20.0)
    }

    pub fn max_carry_weight(&self, strength: u8, bonus_weight: f32) -> f32 {
        (self.carry_weight_base + (strength as f32) * self.carry_weight_mult + bonus_weight)
            .max(50.0)
    }

    /// Barter buy price multiplier from `fBarterBuyBase` + `fBarterBuyMult * (Barter / 100)`.
    pub fn barter_buy_factor(&self, barter_skill: u8) -> f32 {
        let frac = (barter_skill.min(100) as f32) / 100.0;
        (self.barter_buy_base + self.barter_buy_mult * frac).clamp(0.85, 1.85)
    }

    /// Barter sell price multiplier from `fBarterSellBase` + `fBarterSellMult * (Barter / 100)`.
    pub fn barter_sell_factor(&self, barter_skill: u8) -> f32 {
        let frac = (barter_skill.min(100) as f32) / 100.0;
        (self.barter_sell_base + self.barter_sell_mult * frac).clamp(0.35, 0.95)
    }

    /// Interpret the leg GMST as the fraction of speed governed by mean leg health.
    pub(crate) fn leg_speed(&self, limbs: &[f32; 6]) -> f32 {
        let condition = (limbs[Limb::LeftLeg.index()] + limbs[Limb::RightLeg.index()]) / 200.0;
        (1.0 - self.move_leg_cond_mult * (1.0 - condition)).clamp(0.0, 1.0)
    }

    /// Weapon damage condition scalar for `cond` in `0.0..=100.0`.
    pub fn weapon_condition_damage_mult(&self, cond: f32, is_melee: bool) -> f32 {
        let c = (cond / 100.0).clamp(0.0, 1.0);
        if is_melee {
            (self.melee_cond_base + (1.0 - self.melee_cond_base) * c).max(0.0)
        } else {
            (self.weapon_cond_base + self.weapon_cond_mult * c).max(0.0)
        }
    }

    /// Armor DT condition scalar for `cond` in `0.0..=100.0`.
    pub fn armor_condition_dt_mult(&self, cond: f32) -> f32 {
        let c = (cond / 100.0).clamp(0.0, 1.0);
        (self.armor_cond_base + self.armor_cond_mult * c).clamp(0.35, 1.0)
    }

    /// XP required to advance past `level` (`iXPBase + (level - 1) * iXPBumpBase` when `xp_bump_base > 0`,
    /// or `level * xp_base` for legacy mode).
    pub fn xp_for_next_level(&self, level: u32) -> u32 {
        let lv = level.max(1);
        if self.xp_bump_base == 0 {
            lv.saturating_mul(self.xp_base)
        } else {
            self.xp_base
                .saturating_add(lv.saturating_sub(1).saturating_mul(self.xp_bump_base))
        }
    }
}

// ============================================================================
// 2. Active Effects (`MGEF`/`ALCH`/`ENCH`), Radiation Sickness & Real `PERK`s
// ============================================================================

/// Timed active magic/ingestible effect persisted across frames and saves (`SaveData` v6).
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveEffect {
    pub source_form_id: u32,
    pub source_name: String,
    pub mgef_id: u32,
    pub effect_name: String,
    /// FNV Actor Value index (`5..=11`=SPECIAL, `12`=AP, `13`=CarryWeight, `16`=HP, `20`=RadResist, `32/34..=45`=Skills, `54`=Rads, `76`=DT).
    pub actor_value: i32,
    /// Magnitude per second (for HoT) or flat stat delta (for timed buffs).
    pub magnitude: f32,
    pub remaining_secs: f32,
    pub duration_secs: f32,
    /// True for Heal-over-Time (`RestoreHealth` / `RestoreAP` over `duration_secs`).
    pub is_restore_over_time: bool,
    pub is_detrimental: bool,
}

/// Authentic Fallout: New Vegas Radiation Sickness progression tiers (`0..=1000` RADs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RadiationStage {
    #[default]
    None = 0,
    Minor = 1,
    Advanced = 2,
    Critical = 3,
    Deadly = 4,
    Fatal = 5,
}

impl RadiationStage {
    pub fn from_rads(rads: f32) -> Self {
        if rads >= 1000.0 {
            Self::Fatal
        } else if rads >= 800.0 {
            Self::Deadly
        } else if rads >= 600.0 {
            Self::Critical
        } else if rads >= 400.0 {
            Self::Advanced
        } else if rads >= 200.0 {
            Self::Minor
        } else {
            Self::None
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::None => "Clear",
            Self::Minor => "Minor Rad Poisoning (-1 END)",
            Self::Advanced => "Advanced Rad Poisoning (-2 END, -1 AGI)",
            Self::Critical => "Critical Rad Poisoning (-3 END, -2 AGI, -1 STR)",
            Self::Deadly => "Deadly Rad Poisoning (-3 END, -2 AGI, -2 STR)",
            Self::Fatal => "Fatal Radiation!",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::None => "正常",
            Self::Minor => "轻微辐射病 (-1 耐力)",
            Self::Advanced => "中度辐射病 (-2 耐力, -1 敏捷)",
            Self::Critical => "重度辐射病 (-3 耐力, -2 敏捷, -1 力量)",
            Self::Deadly => "致命辐射病 (-3 耐力, -2 敏捷, -2 力量)",
            Self::Fatal => "辐射致死!",
        }
    }

    /// S.P.E.C.I.A.L. penalties `[STR, PER, END, CHA, INT, AGI, LCK]`.
    pub fn special_penalties(self) -> [i32; 7] {
        match self {
            Self::None => [0, 0, 0, 0, 0, 0, 0],
            Self::Minor => [0, 0, -1, 0, 0, 0, 0],
            Self::Advanced => [0, 0, -2, 0, 0, -1, 0],
            Self::Critical => [-1, 0, -3, 0, 0, -2, 0],
            Self::Deadly | Self::Fatal => [-2, 0, -3, 0, 0, -2, 0],
        }
    }
}

/// Aggregated stat deltas from equipped `ENCH` items, timed `ActiveEffect`s, Radiation Sickness, and `PERK` Abilities.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ActorStatModifiers {
    pub special_delta: [i32; 7],
    pub skill_delta: [i32; 13],
    pub dt_bonus: f32,
    pub dr_bonus: f32,
    pub carry_weight_bonus: f32,
    pub rad_resist_bonus: f32,
    pub max_hp_bonus: f32,
    pub max_ap_bonus: f32,
    pub crit_chance_bonus: f32,
}

impl ActorStatModifiers {
    pub fn add_assign(&mut self, other: &Self) {
        for i in 0..7 {
            self.special_delta[i] += other.special_delta[i];
        }
        for i in 0..13 {
            self.skill_delta[i] += other.skill_delta[i];
        }
        self.dt_bonus += other.dt_bonus;
        self.dr_bonus += other.dr_bonus;
        self.carry_weight_bonus += other.carry_weight_bonus;
        self.rad_resist_bonus += other.rad_resist_bonus;
        self.max_hp_bonus += other.max_hp_bonus;
        self.max_ap_bonus += other.max_ap_bonus;
        self.crit_chance_bonus += other.crit_chance_bonus;
    }

    pub fn apply_av_delta(&mut self, av: i32, delta: f32) {
        match av {
            5..=11 => {
                self.special_delta[(av - 5) as usize] += delta.round() as i32;
            }
            12 => self.max_ap_bonus += delta,
            13 => self.carry_weight_bonus += delta,
            14 => self.crit_chance_bonus += delta,
            16 => self.max_hp_bonus += delta,
            18 => self.dr_bonus += delta,
            20 => self.rad_resist_bonus += delta,
            76 => self.dt_bonus += delta,
            _ => {
                if av >= 0 {
                    if let Some(sk) = Skill::from_av_index(av as u32) {
                        self.skill_delta[sk.index()] += delta.round() as i32;
                    }
                }
            }
        }
    }
}

/// Aggregated mechanical entry-point modifiers from owned real ESM `PERK`s (`PRKE` type 2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerkModifiers {
    pub weapon_damage_mult: f32,
    pub crit_chance_add: f32,
    pub crit_damage_mult: f32,
    pub incoming_damage_mult: f32,
    pub incoming_limb_damage_mult: f32,
    pub vats_hit_mult: f32,
    pub vats_ap_cost_mult: f32,
    pub xp_mult: f32,
    pub level_up_skill_pts_add: i32,
    pub reload_speed_mult: f32,
    pub run_speed_mult: f32,
    pub ingested_rad_mult: f32,
    pub dt_add: f32,
    pub barter_buy_mult: f32,
    pub barter_sell_mult: f32,
    pub explosion_radius_mult: f32,
    pub carry_weight_add: f32,
    /// Milestone M11: true when the player owns the `BloodyMess` perk (full-body gore explosions).
    pub bloody_mess: bool,
}

impl Default for PerkModifiers {
    fn default() -> Self {
        Self {
            weapon_damage_mult: 1.0,
            crit_chance_add: 0.0,
            crit_damage_mult: 1.0,
            incoming_damage_mult: 1.0,
            incoming_limb_damage_mult: 1.0,
            vats_hit_mult: 1.0,
            vats_ap_cost_mult: 1.0,
            xp_mult: 1.0,
            level_up_skill_pts_add: 0,
            reload_speed_mult: 1.0,
            run_speed_mult: 1.0,
            ingested_rad_mult: 1.0,
            dt_add: 0.0,
            barter_buy_mult: 1.0,
            barter_sell_mult: 1.0,
            explosion_radius_mult: 1.0,
            carry_weight_add: 0.0,
            bloody_mess: false,
        }
    }
}

/// Candidate real ESM playable `PERK` returned by `eligible_esm_perks` for Level-Up UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EligibleEsmPerk {
    pub form_id: u32,
    pub edid: String,
    pub name: String,
    pub desc: String,
    pub min_level: u8,
    pub current_rank: u8,
    pub max_ranks: u8,
}

/// Apply one `EFID`/`EFIT` entry from an `ENCH` or `SPEL` into `ActorStatModifiers`.
fn accumulate_passive_effect(esm: &EsmIndex, ef: &SpellEffectEntry, mods: &mut ActorStatModifiers) {
    let mgef = esm.magic_effects.get(&ef.mgef_id);
    let av = if ef.actor_value >= 0 {
        ef.actor_value
    } else {
        mgef.map(|m| m.actor_value).unwrap_or(-1)
    };
    if av < 0 {
        return;
    }
    let detrimental = mgef.map(|m| m.is_detrimental()).unwrap_or(false);
    let signed = if detrimental {
        -ef.magnitude.abs()
    } else {
        ef.magnitude
    };
    mods.apply_av_delta(av, signed);
}

/// Collect passive stat bonuses from equipped `ARMO`/`WEAP` `EITM` `ENCH` records.
pub fn collect_equipment_enchantment_bonuses(esm: &EsmIndex, rpg: &RpgState) -> ActorStatModifiers {
    let mut mods = ActorStatModifiers::default();
    let mut ench_ids = Vec::new();
    if let Some(aid) = rpg.equipped_armor {
        if let Some(eid) = esm.armors.get(&aid).and_then(|a| a.enchantment_id) {
            ench_ids.push(eid);
        }
    }
    if let Some(wid) = rpg.equipped_weapon {
        if let Some(eid) = esm.weapons.get(&wid).and_then(|w| w.enchantment_id) {
            ench_ids.push(eid);
        }
    }
    for eid in ench_ids {
        if let Some(ench) = esm.enchantments.get(&eid) {
            for ef in &ench.effects {
                accumulate_passive_effect(esm, ef, &mut mods);
            }
        }
    }
    mods
}

/// Evaluate all owned real ESM `PERK`s (`rpg.esm_perks`) and legacy starter `Perk`s into
/// `(PerkModifiers, ActorStatModifiers)`.
pub fn compute_perk_modifiers(esm: &EsmIndex, rpg: &RpgState) -> (PerkModifiers, ActorStatModifiers) {
    let mut pm = PerkModifiers::default();
    let mut sm = ActorStatModifiers::default();

    for (&perk_id, &rank) in &rpg.esm_perks {
        if rank == 0 {
            continue;
        }
        let Some(perk) = esm.perks.get(&perk_id) else {
            continue;
        };
        if perk.edid.eq_ignore_ascii_case("bloodymess")
            || perk.edid.to_ascii_lowercase().contains("bloodymess")
        {
            pm.bloody_mess = true;
        }
        let active_rank_idx = rank.saturating_sub(1);
        for entry in &perk.entries {
            match entry.kind {
                PerkEntryKind::Ability { spell_id } => {
                    // Apply ability entries up to the current rank
                    if entry.rank <= active_rank_idx {
                        if let Some(spel) = esm.spells.get(&spell_id) {
                            for ef in &spel.effects {
                                accumulate_passive_effect(esm, ef, &mut sm);
                            }
                        }
                    }
                }
                PerkEntryKind::EntryPoint {
                    entry_point,
                    function,
                    value,
                } => {
                    // For multi-rank EntryPoint perks (e.g. SwiftLearner rank 0=1.1, rank 1=1.2, Toughness rank 0=3, rank 1=6),
                    // apply the highest entry whose `entry.rank <= active_rank_idx` for this `(perk_id, entry_point)`!
                    let has_higher_same_ep = perk.entries.iter().any(|other| {
                        other.rank <= active_rank_idx
                            && other.rank > entry.rank
                            && matches!(
                                other.kind,
                                PerkEntryKind::EntryPoint {
                                    entry_point: ep2,
                                    ..
                                } if ep2 == entry_point
                            )
                    });
                    if entry.rank > active_rank_idx || has_higher_same_ep {
                        continue;
                    }
                    apply_perk_entry_point(&mut pm, entry_point, function, value);
                }
                PerkEntryKind::Quest { .. } => {}
            }
        }
    }

    sm.carry_weight_bonus += pm.carry_weight_add;
    sm.dt_bonus += pm.dt_add;
    sm.crit_chance_bonus += pm.crit_chance_add;
    (pm, sm)
}

fn apply_perk_entry_point(pm: &mut PerkModifiers, ep: u8, func: u8, val: f32) {
    if !val.is_finite() {
        return;
    }
    match ep {
        0x00 => {
            // Calculate Weapon Damage
            match func {
                2 => pm.weapon_damage_mult += val * 0.01,
                3 => pm.weapon_damage_mult *= val.clamp(0.25, 3.0),
                _ => {}
            }
        }
        0x01 => {
            // Calculate My Critical Hit Chance
            match func {
                2 => pm.crit_chance_add += val,
                3 => pm.crit_chance_add += (val - 1.0) * 15.0,
                _ => {}
            }
        }
        0x02 => {
            // Calculate My Critical Hit Damage
            match func {
                3 => pm.crit_damage_mult *= val.clamp(0.5, 3.0),
                2 => pm.crit_damage_mult += val * 0.01,
                _ => {}
            }
        }
        0x05 => {
            // Incoming Damage
            if func == 3 {
                pm.incoming_damage_mult *= val.clamp(0.1, 2.0);
            }
        }
        0x06 => {
            // Incoming Limb Damage (e.g. Adamantium Skeleton = 0.5)
            if func == 3 {
                pm.incoming_limb_damage_mult *= val.clamp(0.1, 2.0);
            }
        }
        0x08 => {
            // V.A.T.S. Hit Chance (e.g. Gunslinger / Commando = 1.25)
            match func {
                3 => pm.vats_hit_mult *= val.clamp(0.5, 2.0),
                2 => pm.vats_hit_mult += val * 0.01,
                _ => {}
            }
        }
        0x09 => {
            // Modify Experience (e.g. Swift Learner = 1.1 / 1.2 / 1.3)
            if func == 3 {
                pm.xp_mult *= val.clamp(0.5, 2.5);
            }
        }
        0x0a => {
            // Modify Level-Up Skill Points (e.g. Educated = +2)
            if func == 2 {
                pm.level_up_skill_pts_add += val.round() as i32;
            }
        }
        0x16 => {
            // Barter Buy Mult
            if func == 3 {
                pm.barter_buy_mult *= val.clamp(0.5, 1.5);
            }
        }
        0x17 => {
            // Barter Sell Mult
            if func == 3 {
                pm.barter_sell_mult *= val.clamp(0.5, 1.5);
            }
        }
        0x25 => {
            // Reload Speed (Rapid Reload = 1.25)
            if func == 3 {
                pm.reload_speed_mult *= val.clamp(0.5, 2.5);
            }
        }
        0x28 => {
            // V.A.T.S. AP Cost (Math Wrath = 0.9)
            if func == 3 {
                pm.vats_ap_cost_mult *= val.clamp(0.4, 1.5);
            }
        }
        0x2a => {
            // Run Speed (Travel Light = 1.1)
            if func == 3 {
                pm.run_speed_mult *= val.clamp(0.5, 1.8);
            }
        }
        0x2c => {
            // Ingested Radiation (Lead Belly = 0.5)
            if func == 3 {
                pm.ingested_rad_mult *= val.clamp(0.0, 1.5);
            }
        }
        0x38 => {
            // Modify Damage Threshold (Toughness = +3 / +6, Stonewall = +5)
            match func {
                2 => pm.dt_add += val,
                3 => pm.dt_add += (val - 1.0) * 5.0,
                _ => {}
            }
        }
        0x48 => {
            // Explosion Radius (Splash Damage = 1.25)
            if func == 3 {
                pm.explosion_radius_mult *= val.clamp(0.5, 2.5);
            }
        }
        _ => {}
    }
}

/// Combine `ENCH` equipment bonuses, timed `ActiveEffect`s, Radiation Sickness penalties,
/// and real ESM `PERK` effects into one snapshot cached on `RpgState`.
pub fn compute_combined_modifiers(
    esm: &EsmIndex,
    rpg: &RpgState,
) -> (ActorStatModifiers, PerkModifiers) {
    let mut mods = collect_equipment_enchantment_bonuses(esm, rpg);
    let (pm, perk_sm) = compute_perk_modifiers(esm, rpg);
    mods.add_assign(&perk_sm);

    // Timed `ActiveEffect` stat modifiers
    for eff in &rpg.active_effects {
        if eff.remaining_secs <= 0.0 || eff.is_restore_over_time {
            continue;
        }
        let signed = if eff.is_detrimental {
            -eff.magnitude.abs()
        } else {
            eff.magnitude
        };
        mods.apply_av_delta(eff.actor_value, signed);
    }

    // Radiation Sickness SPECIAL penalties driven by real `RADS -> SPEL -> MGEF` records when present
    // (falling back cleanly to standard `200/400/600/800/1000` penalties on synthetic ESMs).
    if !esm.radiation_stages.is_empty() {
        let mut rad_stages: Vec<&openbryo_formats::esm::NeedStageRecord> =
            esm.radiation_stages.values().collect();
        rad_stages.sort_by_key(|s| s.trigger_threshold);
        let active_stage = rad_stages
            .iter()
            .rev()
            .find(|s| rpg.rads >= s.trigger_threshold as f32)
            .copied();
        if let Some(st) = active_stage {
            if let Some(spel) = st.effect_spell_id.and_then(|sid| esm.spells.get(&sid)) {
                for ef in &spel.effects {
                    accumulate_passive_effect(esm, ef, &mut mods);
                }
            } else {
                let rad_pen = RadiationStage::from_rads(rpg.rads).special_penalties();
                for i in 0..7 {
                    mods.special_delta[i] += rad_pen[i];
                }
            }
        }
    } else {
        let rad_pen = RadiationStage::from_rads(rpg.rads).special_penalties();
        for i in 0..7 {
            mods.special_delta[i] += rad_pen[i];
        }
    }

    // Engine Stage 2: Native Hardcore survival stage SPECIAL debuffs (`H2O` / `FOD` / `SLP`)
    if rpg.is_hardcore {
        let hc_mods = hardcore_stage_modifiers(esm, rpg);
        mods.add_assign(&hc_mods);
    }

    (mods, pm)
}

/// Query all eligible real ESM playable `PERK`s (`is_playable && !is_trait && !is_hidden`,
/// `min_level <= rpg.level`, `rank < num_ranks`, and `CTDA` requirements satisfied!).
pub fn eligible_esm_perks(
    esm: &EsmIndex,
    rpg: &RpgState,
    current_cell_id: Option<u32>,
) -> Vec<EligibleEsmPerk> {
    let ctx = rpg.build_condition_context(0x0000_0007, None, false, current_cell_id);
    let mut out: Vec<EligibleEsmPerk> = Vec::new();

    for perk in esm.perks.values() {
        if !perk.is_playable || perk.is_trait || perk.is_hidden {
            continue;
        }
        // Exclude Lv.0 challenge-reward perks from regular level-up picker (authentic FNV perks start at Lv.2+)
        if perk.min_level < 2 || (perk.min_level as u32) > rpg.level {
            continue;
        }
        let cur_rank = rpg.esm_perks.get(&perk.form_id).copied().unwrap_or(0);
        let max_ranks = perk.num_ranks.max(1);
        if cur_rank >= max_ranks {
            continue;
        }
        if !perk.conditions.is_empty()
            && !eval_conditions_with_esm(&perk.conditions, &ctx, esm)
        {
            continue;
        }
        let name = if !perk.full_name.trim().is_empty() {
            perk.full_name.clone()
        } else {
            perk.edid.clone()
        };
        out.push(EligibleEsmPerk {
            form_id: perk.form_id,
            edid: perk.edid.clone(),
            name,
            desc: perk.desc.clone(),
            min_level: perk.min_level,
            current_rank: cur_rank,
            max_ranks,
        });
    }

    // Sort by `(min_level ASC, name ASC)` so iconic low-level perks appear right at the top.
    out.sort_by(|a, b| {
        a.min_level
            .cmp(&b.min_level)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.form_id.cmp(&b.form_id))
    });
    out
}

/// Playable real ESM trait (`PERK` where `is_trait && is_playable && !is_hidden`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EligibleEsmTrait {
    pub form_id: u32,
    pub edid: String,
    pub name: String,
    pub desc: String,
}

/// Query all playable real ESM `PERK` traits (10 base FNV traits in `FalloutNV.esm`).
pub fn eligible_esm_traits(esm: &EsmIndex) -> Vec<EligibleEsmTrait> {
    let mut out: Vec<EligibleEsmTrait> = esm
        .perks
        .values()
        .filter(|p| p.is_trait && p.is_playable && !p.is_hidden)
        .map(|p| EligibleEsmTrait {
            form_id: p.form_id,
            edid: p.edid.clone(),
            name: if !p.full_name.trim().is_empty() {
                p.full_name.clone()
            } else {
                p.edid.clone()
            },
            desc: p.desc.clone(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.form_id.cmp(&b.form_id)));
    out
}

/// Format a concise localized display name for an ESM `PerkRecord` (in ZH mode, extracts the
/// authentic Chinese title inside `“...”` from localized `DESC` if `FULL` is still English!).
pub fn localized_esm_perk_name(perk: &PerkRecord, is_zh: bool) -> String {
    let base = if !perk.full_name.trim().is_empty() {
        perk.full_name.as_str()
    } else {
        perk.edid.as_str()
    };
    if !is_zh || crate::identity::has_non_ascii(base) {
        return base.to_string();
    }
    if let Some(zh_trait) = match perk.edid.trim().to_ascii_lowercase().as_str() {
        "wildwasteland" => Some("狂野废土"),
        "triggerdiscipline" => Some("严控扳机"),
        "foureyes" => Some("四眼"),
        "goodnatured" => Some("天性善良"),
        "heavyhanded" => Some("重手"),
        "smallframe" => Some("娇小体型"),
        "fastshot" => Some("快枪手"),
        "builttodestroy" => Some("为毁而生"),
        "kamikaze" => Some("神风特攻"),
        "loosecannon" => Some("火药桶"),
        _ => None,
    } {
        return zh_trait.to_string();
    }
    // Many community ZH ESMs preserve English `PERK::FULL` while translating `DESC` as `“坚韧”专长...`
    if let Some(start) = perk.desc.find('“') {
        let rest = &perk.desc[start + '“'.len_utf8()..];
        if let Some(end) = rest.find('”') {
            let zh_title = rest[..end].trim();
            if !zh_title.is_empty() && zh_title.chars().count() <= 14 {
                return format!("{zh_title} ({base})");
            }
        }
    }
    base.to_string()
}

/// Result summary of consuming an `ALCH` ingestible via real ESM `EFID`/`EFIT` effects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlchApplyOutcome {
    pub hp_restored: f32,
    pub hot_heal_total: f32,
    pub ap_restored: f32,
    pub rads_delta: f32,
    pub h2o_delta: f32,
    pub fod_delta: f32,
    pub slp_delta: f32,
    pub added_buffs: Vec<String>,
    pub limbs_healed: bool,
    pub addiction_cured: bool,
    pub spawned_script_effects: usize,
}

/// Execute ALL real `FalloutNV.esm` `EFID`/`EFIT` effects on an `ALCH` item!
pub fn apply_alch_effects(esm: &EsmIndex, form_id: u32, rpg: &mut RpgState) -> AlchApplyOutcome {
    let mut out = AlchApplyOutcome::default();
    let Some(alch) = esm.alchs.get(&form_id) else {
        return out;
    };
    rpg.record_item_use(crate::script::PLAYER_REF_ID, form_id, false);
    let source_name = if !alch.full_name.is_empty() {
        alch.full_name.clone()
    } else {
        alch.edid.clone()
    };
    let edid_low = alch.edid.to_ascii_lowercase();
    let is_stimpak = edid_low.contains("stimpak");
    let is_doctors_bag = edid_low.contains("doctorbag")
        || edid_low.contains("doctorsbag")
        || edid_low.contains("hydra");

    // Authentic Fallout: New Vegas Medicine scaling (`fMagicMedicineSkillMult = 2.0`):
    // `30.0 * (1.0 + (Medicine / 100.0) * 2.0) == 30.0 + Medicine * 0.6`!
    let medicine_scale =
        1.0 + ((rpg.skill(Skill::Medicine) as f32) / 100.0) * rpg.gmst.medicine_skill_mult;
    let survival_need_scale = 2.0 + (rpg.skill(Skill::Survival) as f32) * 0.02;

    if let Some(effects) = esm.alch_effects.get(&form_id).cloned() {
        let mut applied_heal_instant = false;
        let mut applied_rad_cure = false;
        let mut restored_limbs_via_mgef = false;
        for ef in &effects {
            let mgef = esm.magic_effects.get(&ef.mgef_id);
            let mgef_edid = mgef.map(|m| m.edid.as_str()).unwrap_or("");
            let mgef_low = mgef_edid.to_ascii_lowercase();
            let mgef_name = mgef
                .map(|m| {
                    if !m.full_name.is_empty() {
                        m.full_name.clone()
                    } else {
                        m.edid.clone()
                    }
                })
                .unwrap_or_else(|| source_name.clone());
            let archetype = mgef.map(|m| m.archetype).unwrap_or(0);
            let detrimental = mgef.map(|m| m.is_detrimental()).unwrap_or(false);
            let av = if ef.actor_value >= 0 {
                ef.actor_value
            } else {
                mgef.map(|m| m.actor_value).unwrap_or(-1)
            };

            // 0. Limb Restoration archetype (`NVRestoreLimbs` = 35, `RestoreAllLimbs`, `RestoreLimb*`)
            if archetype == 35
                || mgef_low.contains("restorelimb")
                || mgef_low.contains("restorealllimbs")
            {
                restored_limbs_via_mgef = true;
                continue;
            }

            // 1. Scripted MGEF archetype (`Begin ScriptEffectStart`/`Update`/`Finish`)
            if archetype == 1 {
                if let Some(sc_id) = mgef.and_then(|m| m.script_id) {
                    rpg.active_script_effects.push(crate::rpg::ActiveScriptEffect {
                        target_ref_id: crate::script::PLAYER_REF_ID,
                        target_base_id: 0x0000_0007,
                        source_form_id: form_id,
                        mgef_id: ef.mgef_id,
                        script_id: sc_id,
                        duration_secs: (ef.duration as f32).max(0.5),
                        elapsed_secs: 0.0,
                        started: false,
                    });
                    out.spawned_script_effects += 1;
                }
                continue;
            }

            // 2. Cure Addiction (`archetype == 31` or `CureAddiction`)
            if archetype == 31 || mgef_low.contains("cureaddiction") {
                let before = rpg.active_effects.len();
                rpg.active_effects.retain(|ae| !ae.is_detrimental);
                if rpg.active_effects.len() < before || mgef_low.contains("cureaddiction") {
                    out.addiction_cured = true;
                }
                continue;
            }

            // 2b. Engine Stage 2: Native Hardcore survival AVs (`73=H2O`, `74=FOD`, `75=SLP`)
            if (73..=75).contains(&av) {
                if !rpg.is_hardcore {
                    continue;
                }
                let raw = ef.magnitude.abs() * (ef.duration.max(1) as f32);
                let is_damage = detrimental || mgef_low.contains("damage");
                let signed_delta = if is_damage {
                    raw
                } else {
                    -(raw * survival_need_scale)
                };
                match av {
                    73 => {
                        let prev = rpg.dehydration_h2o;
                        rpg.dehydration_h2o = (rpg.dehydration_h2o + signed_delta).clamp(0.0, 1000.0);
                        out.h2o_delta += rpg.dehydration_h2o - prev;
                    }
                    74 => {
                        let prev = rpg.starvation_fod;
                        rpg.starvation_fod = (rpg.starvation_fod + signed_delta).clamp(0.0, 1000.0);
                        out.fod_delta += rpg.starvation_fod - prev;
                    }
                    75 => {
                        let prev = rpg.sleep_deprivation_slp;
                        rpg.sleep_deprivation_slp =
                            (rpg.sleep_deprivation_slp + signed_delta).clamp(0.0, 1000.0);
                        out.slp_delta += rpg.sleep_deprivation_slp - prev;
                    }
                    _ => {}
                }
                continue;
            }

            // 3. Health (`AV 16` or `RestoreHealth` / `RestoreHealthStimpak`)
            if av == 16 || ef.mgef_id == 0x0000_014e || ef.mgef_id == 0x0009_fe63 {
                let is_max_hp_buff = mgef_low.contains("increasehealth")
                    || (ef.duration >= 30 && !mgef_low.contains("restore"));
                if is_max_hp_buff {
                    upsert_active_effect(
                        &mut rpg.active_effects,
                        ActiveEffect {
                            source_form_id: form_id,
                            source_name: source_name.clone(),
                            mgef_id: ef.mgef_id,
                            effect_name: mgef_name.clone(),
                            actor_value: 16,
                            magnitude: ef.magnitude,
                            remaining_secs: (ef.duration as f32).max(15.0),
                            duration_secs: (ef.duration as f32).max(15.0),
                            is_restore_over_time: false,
                            is_detrimental: detrimental,
                        },
                    );
                    out.added_buffs.push(format!("{mgef_name} +{:.0}", ef.magnitude));
                } else if !applied_heal_instant {
                    // Instant in Normal mode; gradual Heal-over-Time in Hardcore mode for Stimpaks!
                    let raw = if ef.duration > 1 && ef.duration <= 30 {
                        ef.magnitude * (ef.duration as f32)
                    } else {
                        ef.magnitude.max(1.0)
                    };
                    let scaled = if is_stimpak {
                        raw * medicine_scale
                    } else {
                        raw
                    };
                    if is_stimpak && rpg.is_hardcore {
                        let dur = 6.0f32;
                        let rate = scaled / dur;
                        upsert_active_effect(
                            &mut rpg.active_effects,
                            ActiveEffect {
                                source_form_id: form_id,
                                source_name: source_name.clone(),
                                mgef_id: ef.mgef_id,
                                effect_name: mgef_name.clone(),
                                actor_value: 16,
                                magnitude: rate,
                                remaining_secs: dur,
                                duration_secs: dur,
                                is_restore_over_time: true,
                                is_detrimental: false,
                            },
                        );
                        out.hot_heal_total += scaled;
                    } else {
                        let before = rpg.hp;
                        rpg.hp = (rpg.hp + scaled).min(rpg.max_hp);
                        out.hp_restored += (rpg.hp - before).max(0.0);
                    }
                    applied_heal_instant = true;
                }
                continue;
            }

            if av == crate::rpg::breath::WATER_BREATHING {
                rpg.apply_water_effect(esm, form_id, &source_name, ef, None);
                continue;
            }

            // 4. Radiation (`AV 54`)
            if av == 54 {
                let is_radaway = ef.mgef_id == 0x0001_517a || mgef_low.contains("restorerad");
                if is_radaway {
                    if !applied_rad_cure {
                        let cure = (ef.magnitude * (ef.duration.max(1) as f32)) * medicine_scale;
                        let before = rpg.rads;
                        rpg.rads = (rpg.rads - cure).max(0.0);
                        out.rads_delta += rpg.rads - before;
                        applied_rad_cure = true;
                    }
                } else {
                    // Incoming ingested radiation (mitigated by RadResist & LeadBelly perk)
                    let rad_res = rpg.rad_resistance().clamp(0.0, 85.0) / 100.0;
                    let perk_mult = rpg.cached_perk_mods.ingested_rad_mult;
                    let gain = (ef.magnitude * (ef.duration.max(1) as f32))
                        * (1.0 - rad_res)
                        * perk_mult;
                    let before = rpg.rads;
                    rpg.rads = (rpg.rads + gain).clamp(0.0, 1000.0);
                    out.rads_delta += rpg.rads - before;
                }
                continue;
            }

            // 5. Action Points (`AV 12`)
            if av == 12 {
                if ef.duration >= 15 {
                    upsert_active_effect(
                        &mut rpg.active_effects,
                        ActiveEffect {
                            source_form_id: form_id,
                            source_name: source_name.clone(),
                            mgef_id: ef.mgef_id,
                            effect_name: mgef_name.clone(),
                            actor_value: 12,
                            magnitude: ef.magnitude,
                            remaining_secs: ef.duration as f32,
                            duration_secs: ef.duration as f32,
                            is_restore_over_time: false,
                            is_detrimental: detrimental,
                        },
                    );
                    out.added_buffs.push(format!("{mgef_name} +{:.0}", ef.magnitude));
                } else {
                    let before = rpg.ap;
                    rpg.ap = (rpg.ap + ef.magnitude).min(rpg.max_ap);
                    out.ap_restored += (rpg.ap - before).max(0.0);
                }
                continue;
            }

            // 6. Timed ModAV buffs (SPECIAL 5..=11, CarryWeight 13, RadResist 20, Skills 32/34..=45, DT 76)
            let is_stat_av = (5..=11).contains(&av)
                || av == 13
                || av == 20
                || av == 76
                || (av >= 0 && Skill::from_av_index(av as u32).is_some());
            if is_stat_av && ef.magnitude > 0.0 {
                let dur = (ef.duration as f32).max(30.0);
                upsert_active_effect(
                    &mut rpg.active_effects,
                    ActiveEffect {
                        source_form_id: form_id,
                        source_name: source_name.clone(),
                        mgef_id: ef.mgef_id,
                        effect_name: mgef_name.clone(),
                        actor_value: av,
                        magnitude: ef.magnitude,
                        remaining_secs: dur,
                        duration_secs: dur,
                        is_restore_over_time: false,
                        is_detrimental: detrimental,
                    },
                );
                let sign = if detrimental { "-" } else { "+" };
                out.added_buffs
                    .push(format!("{mgef_name} {sign}{:.0}", ef.magnitude));
            }
        }
        if restored_limbs_via_mgef && rpg.limb_conditions.iter().any(|&c| c < 100.0) {
            rpg.limb_conditions = [100.0; 6];
            out.limbs_healed = true;
        }
    } else {
        // Fallback for minimal synthetic test `AlchRecord`s without `alch_effects`
        let heal = if is_stimpak {
            rpg.stimpak_heal_amount()
        } else if alch.heal_hp > 0.0 {
            alch.heal_hp
        } else {
            15.0
        };
        if is_stimpak && rpg.is_hardcore {
            let dur = 6.0f32;
            upsert_active_effect(
                &mut rpg.active_effects,
                ActiveEffect {
                    source_form_id: form_id,
                    source_name: source_name.clone(),
                    mgef_id: 0x0009_fe63,
                    effect_name: "Stimpak HoT".into(),
                    actor_value: 16,
                    magnitude: heal / dur,
                    remaining_secs: dur,
                    duration_secs: dur,
                    is_restore_over_time: true,
                    is_detrimental: false,
                },
            );
            out.hot_heal_total = heal;
        } else {
            let before = rpg.hp;
            rpg.hp = (rpg.hp + heal).min(rpg.max_hp);
            out.hp_restored = (rpg.hp - before).max(0.0);
        }
        if alch.rad_delta.abs() > 0.01 {
            let before_r = rpg.rads;
            rpg.rads = (rpg.rads + alch.rad_delta).clamp(0.0, 1000.0);
            out.rads_delta = rpg.rads - before_r;
        }
    }

    // Doctor's Bag / Hydra always restores all 6 limbs; Stimpaks cure limbs ONLY outside Hardcore mode!
    if is_doctors_bag {
        if rpg.limb_conditions.iter().any(|&c| c < 100.0) {
            rpg.limb_conditions = [100.0; 6];
            out.limbs_healed = true;
        }
    } else if is_stimpak && !rpg.is_hardcore {
        if rpg.limb_conditions.iter().any(|&c| c < 100.0) {
            heal_limbs(&mut rpg.limb_conditions, 35.0);
            out.limbs_healed = true;
        }
    }

    rpg.refresh_modifiers(esm);
    out
}

pub(crate) fn upsert_active_effect(list: &mut Vec<ActiveEffect>, eff: ActiveEffect) {
    if let Some(ex) = list
        .iter_mut()
        .find(|e| e.source_form_id == eff.source_form_id && e.mgef_id == eff.mgef_id && e.actor_value == eff.actor_value)
    {
        ex.magnitude = eff.magnitude;
        ex.remaining_secs = eff.remaining_secs.max(ex.remaining_secs);
        ex.duration_secs = eff.duration_secs.max(ex.duration_secs);
    } else {
        list.push(eff);
    }
}

// ============================================================================
// 3. 6-Limb Health & Crippling (`BPTD`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Limb {
    Head = 0,
    Torso = 1,
    LeftArm = 2,
    RightArm = 3,
    LeftLeg = 4,
    RightLeg = 5,
}

impl Limb {
    pub const ALL: [Self; 6] = [
        Self::Head,
        Self::Torso,
        Self::LeftArm,
        Self::RightArm,
        Self::LeftLeg,
        Self::RightLeg,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Exact FNV Actor Value index (`25..=30`) matching `BPTD::BPND[7]`.
    #[inline]
    pub const fn actor_value(self) -> u8 {
        match self {
            Self::Head => 25,
            Self::Torso => 26,
            Self::LeftArm => 27,
            Self::RightArm => 28,
            Self::LeftLeg => 29,
            Self::RightLeg => 30,
        }
    }

    pub const fn from_actor_value(av: u32) -> Option<Self> {
        match av {
            25 => Some(Self::Head),
            26 => Some(Self::Torso),
            27 => Some(Self::LeftArm),
            28 => Some(Self::RightArm),
            29 => Some(Self::LeftLeg),
            30 => Some(Self::RightLeg),
            _ => None,
        }
    }

    pub const fn short_en(self) -> &'static str {
        match self {
            Self::Head => "HEAD",
            Self::Torso => "TORSO",
            Self::LeftArm => "L.ARM",
            Self::RightArm => "R.ARM",
            Self::LeftLeg => "L.LEG",
            Self::RightLeg => "R.LEG",
        }
    }

    pub const fn short_zh(self) -> &'static str {
        match self {
            Self::Head => "头部",
            Self::Torso => "躯干",
            Self::LeftArm => "左臂",
            Self::RightArm => "右臂",
            Self::LeftLeg => "左腿",
            Self::RightLeg => "右腿",
        }
    }
}

/// Resolve a world-space hit point against an actor's AABB into one of the 6 `Limb`s.
pub fn resolve_hit_limb(
    hit_point: Vec3,
    world_aabb: openbryo_formats::math::Aabb,
    actor_yaw_rad: f32,
    is_creature: bool,
) -> Limb {
    let h = (world_aabb.max.z - world_aabb.min.z).max(16.0);
    let rel_z = ((hit_point.z - world_aabb.min.z) / h).clamp(0.0, 1.0);
    let center_x = (world_aabb.min.x + world_aabb.max.x) * 0.5;
    let center_y = (world_aabb.min.y + world_aabb.max.y) * 0.5;
    let half_w = ((world_aabb.max.x - world_aabb.min.x)
        .hypot(world_aabb.max.y - world_aabb.min.y)
        * 0.25)
        .max(6.0);
    let (rx, ry) = crate::radiant::actor_right_xy(actor_yaw_rad, is_creature);
    let lat = (hit_point.x - center_x) * rx + (hit_point.y - center_y) * ry;

    if rel_z >= 0.72 {
        Limb::Head
    } else if rel_z <= 0.36 {
        if lat < 0.0 {
            Limb::LeftLeg
        } else {
            Limb::RightLeg
        }
    } else if lat.abs() > half_w * 0.55 {
        if lat < 0.0 {
            Limb::LeftArm
        } else {
            Limb::RightArm
        }
    } else {
        Limb::Torso
    }
}

/// Resolve the matching `BodyPartEntry` inside an actor's `BPTD` record for `limb`.
pub fn bptd_part_entry<'a>(
    esm: &'a EsmIndex,
    base_id: u32,
    is_creature: bool,
    limb: Limb,
) -> Option<&'a openbryo_formats::esm::BodyPartEntry> {
    let bptd = esm.resolve_actor_bptd(base_id, is_creature)?;
    let wanted_av = limb.actor_value();
    if let Some(part) = bptd.parts.iter().find(|p| p.actor_value == wanted_av) {
        return Some(part);
    }
    let wanted_pt = match limb {
        Limb::Torso => 0,
        Limb::Head => 1,
        Limb::LeftArm => 3,
        Limb::RightArm => 5,
        Limb::LeftLeg => 7,
        Limb::RightLeg => 10,
    };
    bptd.parts.iter().find(|p| p.part_type == wanted_pt)
}

/// Convert a combat `Limb` to our compact 6-bit dismemberment bitmask (`esm::LIMB_MASK_*`).
#[inline]
pub const fn limb_to_mask_bit(limb: Limb) -> u8 {
    match limb {
        Limb::Head => openbryo_formats::esm::LIMB_MASK_HEAD,
        Limb::Torso => openbryo_formats::esm::LIMB_MASK_TORSO,
        Limb::LeftArm => openbryo_formats::esm::LIMB_MASK_LEFT_ARM,
        Limb::RightArm => openbryo_formats::esm::LIMB_MASK_RIGHT_ARM,
        Limb::LeftLeg => openbryo_formats::esm::LIMB_MASK_LEFT_LEG,
        Limb::RightLeg => openbryo_formats::esm::LIMB_MASK_RIGHT_LEG,
    }
}

/// Result of evaluating Bethesda `BPTD::BPND` dismemberment / gore on a lethal hit.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DismemberOutcome {
    #[default]
    None,
    Severed {
        limb: Limb,
        decal_count: u8,
        debris_id: Option<u32>,
        debris_count: u16,
        debris_scale: f32,
        impact_dataset_id: Option<u32>,
        explosion_id: Option<u32>,
        replacement_model: Option<String>,
        replacement_scale: f32,
    },
    Exploded {
        limb: Limb,
        decal_count: u8,
        debris_id: Option<u32>,
        debris_count: u16,
        debris_scale: f32,
        impact_dataset_id: Option<u32>,
        explosion_id: Option<u32>,
        replacement_model: Option<String>,
        replacement_scale: f32,
    },
    BloodyMessFull {
        decal_count: u8,
        debris_id: Option<u32>,
        debris_count: u16,
        debris_scale: f32,
        impact_dataset_id: Option<u32>,
        explosion_id: Option<u32>,
    },
}

impl DismemberOutcome {
    #[inline]
    pub fn is_dismembered(&self) -> bool {
        !matches!(self, Self::None)
    }

    /// Compact `LIMB_MASK_*` bits removed by this dismemberment event.
    #[inline]
    pub fn limb_mask_bits(&self) -> u8 {
        match *self {
            Self::None => 0,
            Self::Severed { limb, .. } | Self::Exploded { limb, .. } => limb_to_mask_bit(limb),
            Self::BloodyMessFull { .. } => {
                openbryo_formats::esm::LIMB_MASK_HEAD
                    | openbryo_formats::esm::LIMB_MASK_TORSO
                    | openbryo_formats::esm::LIMB_MASK_LEFT_ARM
                    | openbryo_formats::esm::LIMB_MASK_RIGHT_ARM
                    | openbryo_formats::esm::LIMB_MASK_LEFT_LEG
                    | openbryo_formats::esm::LIMB_MASK_RIGHT_LEG
            }
        }
    }

    #[inline]
    pub fn debris_id(&self) -> Option<u32> {
        match *self {
            Self::None => None,
            Self::Severed { debris_id, .. }
            | Self::Exploded { debris_id, .. }
            | Self::BloodyMessFull { debris_id, .. } => debris_id,
        }
    }

    #[inline]
    pub fn decal_count(&self) -> u8 {
        match *self {
            Self::None => 0,
            Self::Severed { decal_count, .. }
            | Self::Exploded { decal_count, .. }
            | Self::BloodyMessFull { decal_count, .. } => decal_count,
        }
    }

    #[inline]
    pub fn impact_dataset_id(&self) -> Option<u32> {
        match *self {
            Self::None => None,
            Self::Severed {
                impact_dataset_id, ..
            }
            | Self::Exploded {
                impact_dataset_id, ..
            }
            | Self::BloodyMessFull {
                impact_dataset_id, ..
            } => impact_dataset_id,
        }
    }

    #[inline]
    pub fn debris_scale(&self) -> f32 {
        match *self {
            Self::None => 1.0,
            Self::Severed { debris_scale, .. }
            | Self::Exploded { debris_scale, .. }
            | Self::BloodyMessFull { debris_scale, .. } => debris_scale,
        }
    }

    #[inline]
    pub fn replacement_model(&self) -> Option<(&str, f32)> {
        match self {
            Self::Severed {
                replacement_model: Some(m),
                replacement_scale,
                ..
            }
            | Self::Exploded {
                replacement_model: Some(m),
                replacement_scale,
                ..
            } => Some((m.as_str(), *replacement_scale)),
            _ => None,
        }
    }

    #[inline]
    pub fn debris_count(&self) -> u16 {
        match *self {
            Self::None => 0,
            Self::Severed { debris_count, .. }
            | Self::Exploded { debris_count, .. }
            | Self::BloodyMessFull { debris_count, .. } => debris_count,
        }
    }
}

/// Resolve physical gore gib `(model_path, scale)` pairs from a [`DismemberOutcome`]:
/// picks `BPTD::NAM1` (`replacement_model`) first, then weighted `DEBR::models` entries by `pct`.
/// Falls back to empty-path entries (procedural crimson meat chunks) when ESM lacks `DEBR` models.
pub fn resolve_gib_models(
    esm: &EsmIndex,
    outcome: &DismemberOutcome,
    rng: &mut u32,
) -> Vec<(String, f32)> {
    if !outcome.is_dismembered() {
        return Vec::new();
    }
    let mut out: Vec<(String, f32)> = Vec::new();
    if let Some((rep_path, rep_scale)) = outcome.replacement_model() {
        if !rep_path.is_empty() {
            out.push((rep_path.to_string(), rep_scale.clamp(0.45, 2.5)));
        }
    }
    let desired = (outcome.debris_count() as usize).clamp(2, 7);
    let d_scale = outcome.debris_scale().clamp(0.45, 2.5);
    let debr_models = outcome
        .debris_id()
        .and_then(|id| esm.debris.get(&id))
        .map(|d| d.models.as_slice())
        .filter(|m| !m.is_empty());

    if let Some(entries) = debr_models {
        let total_weight: u32 = entries.iter().map(|e| (e.pct.max(1)) as u32).sum::<u32>().max(1);
        for _ in 0..desired {
            let mut x = *rng;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            if x == 0 {
                x = 0x6D2B_79F5;
            }
            *rng = x;
            let mut pick = x % total_weight;
            let mut chosen = &entries[0];
            for e in entries {
                let w = (e.pct.max(1)) as u32;
                if pick < w {
                    chosen = e;
                    break;
                }
                pick -= w;
            }
            out.push((chosen.model.clone(), d_scale));
        }
    } else {
        while out.len() < desired {
            out.push((String::new(), d_scale));
        }
    }
    out
}

/// Evaluate authentic `BPTD::BPND` limb severing, limb explosion, or `BloodyMess` full-body
/// explosion on a lethal kill (respecting `rpg.gore_disabled`, `BPND_FLAG_SEVERABLE`,
/// `BPND_FLAG_EXPLODABLE`, `explodable_chance`, `PerkModifiers::bloody_mess`, and overkill).
#[allow(clippy::too_many_arguments)]
pub fn resolve_dismemberment(
    esm: &EsmIndex,
    rpg: &RpgState,
    base_id: u32,
    is_creature: bool,
    max_hp: f32,
    limb: Limb,
    dmg: f32,
    is_crit: bool,
    is_explosive: bool,
    rng: &mut u64,
) -> DismemberOutcome {
    if rpg.gore_disabled {
        return DismemberOutcome::None;
    }
    *rng = rng
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let roll_100 = ((*rng >> 33) % 100) as u8;
    let hp_ref = max_hp.max(20.0);
    let overkill_ratio = dmg.max(0.0) / hp_ref;
    let part = bptd_part_entry(esm, base_id, is_creature, limb);

    if rpg.cached_perk_mods.bloody_mess {
        let triggers = is_crit || is_explosive || overkill_ratio >= 0.35 || roll_100 < 55;
        if triggers {
            return DismemberOutcome::BloodyMessFull {
                decal_count: part
                    .map(|p| p.explodable_decal_count.max(6))
                    .unwrap_or(6),
                debris_id: part.and_then(|p| p.explodable_debris_id.or(p.severable_debris_id)),
                debris_count: part
                    .map(|p| p.explodable_debris_count.max(5))
                    .unwrap_or(5),
                debris_scale: part
                    .map(|p| p.explodable_debris_scale)
                    .filter(|s| s.is_finite() && *s > 0.1)
                    .unwrap_or(1.0),
                impact_dataset_id: part.and_then(|p| {
                    p.explodable_impact_dataset_id
                        .or(p.severable_impact_dataset_id)
                }),
                explosion_id: part
                    .and_then(|p| p.explodable_explosion_id.or(p.severable_explosion_id)),
            };
        }
    }

    if let Some(p) = part {
        if p.is_explodable() {
            let eff_chance = p.explodable_chance.max(if is_explosive { 80 } else { 0 });
            let triggers = is_explosive
                || (is_crit && overkill_ratio >= 0.55)
                || overkill_ratio >= 1.15
                || (overkill_ratio >= 0.35 && roll_100 < eff_chance);
            if triggers {
                let d_scale = if p.explodable_debris_scale.is_finite() && p.explodable_debris_scale > 0.1 {
                    p.explodable_debris_scale
                } else {
                    1.0
                };
                return DismemberOutcome::Exploded {
                    limb,
                    decal_count: p.explodable_decal_count.max(4),
                    debris_id: p.explodable_debris_id.or(p.severable_debris_id),
                    debris_count: p.explodable_debris_count.max(3),
                    debris_scale: d_scale,
                    impact_dataset_id: p
                        .explodable_impact_dataset_id
                        .or(p.severable_impact_dataset_id),
                    explosion_id: p.explodable_explosion_id,
                    replacement_model: p.replacement_model.clone(),
                    replacement_scale: d_scale,
                };
            }
        }
        if p.is_severable() {
            let triggers = is_crit
                || is_explosive
                || overkill_ratio >= 0.45
                || (limb == Limb::Head && overkill_ratio >= 0.30)
                || roll_100 < 35;
            if triggers {
                let d_scale = if p.severable_debris_scale.is_finite() && p.severable_debris_scale > 0.1 {
                    p.severable_debris_scale
                } else {
                    1.0
                };
                return DismemberOutcome::Severed {
                    limb,
                    decal_count: p.severable_decal_count.max(3),
                    debris_id: p.severable_debris_id.or(p.explodable_debris_id),
                    debris_count: (p.severable_debris_count.max(1) as u16)
                        .max(p.explodable_debris_count.min(2)),
                    debris_scale: d_scale,
                    impact_dataset_id: p
                        .severable_impact_dataset_id
                        .or(p.explodable_impact_dataset_id),
                    explosion_id: p.severable_explosion_id,
                    replacement_model: p.replacement_model.clone(),
                    replacement_scale: 1.0,
                };
            }
        }
        return DismemberOutcome::None;
    }

    // Fallback for minimal synthetic ESMs lacking a `BPTD` record.
    if is_explosive && overkill_ratio >= 0.45 {
        DismemberOutcome::Exploded {
            limb,
            decal_count: 5,
            debris_id: None,
            debris_count: 3,
            debris_scale: 1.0,
            impact_dataset_id: None,
            explosion_id: None,
            replacement_model: None,
            replacement_scale: 1.0,
        }
    } else if limb != Limb::Torso && (is_crit || overkill_ratio >= 0.55) {
        DismemberOutcome::Severed {
            limb,
            decal_count: 3,
            debris_id: None,
            debris_count: 1,
            debris_scale: 1.0,
            impact_dataset_id: None,
            explosion_id: None,
            replacement_model: None,
            replacement_scale: 1.0,
        }
    } else {
        DismemberOutcome::None
    }
}

/// Query real `FalloutNV.esm` `BPTD` `(damage_mult, health_percent)` for `(base_id, is_creature, limb)`.
pub fn bptd_part_stats(
    esm: &EsmIndex,
    base_id: u32,
    is_creature: bool,
    limb: Limb,
) -> (f32, f32) {
    if let Some(part) = bptd_part_entry(esm, base_id, is_creature, limb) {
        return (
            part.damage_mult.max(0.0),
            part.health_percent as f32,
        );
    }
    default_part_stats(limb)
}

pub(crate) fn default_part_stats(limb: Limb) -> (f32, f32) {
    match limb {
        Limb::Head => (2.0, 20.0),
        Limb::Torso => (1.0, 60.0),
        Limb::LeftArm | Limb::RightArm | Limb::LeftLeg | Limb::RightLeg => (1.0, 25.0),
    }
}

/// Apply limb damage to `limb_conds[limb]`; returns `true` if this hit freshly crippled the limb (`>0` -> `0`).
pub fn apply_limb_damage(
    limb_conds: &mut [f32; 6],
    limb: Limb,
    dmg: f32,
    max_hp: f32,
    limb_health_pct: f32,
    incoming_limb_mult: f32,
) -> bool {
    let idx = limb.index();
    let was_intact = limb_conds[idx] > 0.0;
    let pool = max_hp * limb_health_pct / 100.0;
    if pool <= 0.0 || !was_intact {
        return false;
    }
    let pct_loss = dmg.max(0.0) * incoming_limb_mult.max(0.0) / pool * 100.0;
    limb_conds[idx] = (limb_conds[idx] - pct_loss).clamp(0.0, 100.0);
    was_intact && limb_conds[idx] <= 0.0
}

/// Restore all 6 limbs by `amount` percentage points (capped at `100.0`).
pub fn heal_limbs(limb_conds: &mut [f32; 6], amount: f32) {
    for c in limb_conds.iter_mut() {
        *c = (*c + amount).clamp(0.0, 100.0);
    }
}

// ============================================================================
// 4. Weapon & Armor Condition Wear + Pip-Boy Field Repair
// ============================================================================

/// Outcome of pressing `[R]` / `[X]` to field-repair a weapon or armor in Pip-Boy ITEMS.
#[derive(Clone, Debug, PartialEq)]
pub enum RepairOutcome {
    Repaired {
        item_name: String,
        donor_name: String,
        old_cond: f32,
        new_cond: f32,
    },
    AlreadyFull(String),
    NoDonorAvailable(String),
    NotRepairable,
}

/// Condition percentage spent by one attack. Snapshot the ammo modifier before draining
/// the clip, since the next available reserve variant may have different AMEF effects.
pub(crate) fn weapon_wear(
    esm: &EsmIndex, rpg: &RpgState, weapon: &openbryo_formats::esm::WeaponRecord,
    stats: &crate::stage2::EffectiveWeaponStats, ammo_wear: f32,
) -> f32 {
    if weapon.health <= 0 || rpg.god_mode { return 0.0; }
    let mult = if weapon.is_melee() {
        esm.gmst_float("fDamageToWeaponMeleeMult", 0.05)
    } else if weapon.governing_skill_av() == openbryo_formats::esm::AV_ENERGY_WEAPONS {
        esm.gmst_float("fDamageToWeaponEnergyMult", 0.04)
    } else if weapon.anim_type == 9 {
        esm.gmst_float("fDamageToWeaponLauncherMult", 0.06)
    } else {
        rpg.gmst.weapon_wear_gun_mult
    };
    let hp = esm.gmst_float("fDamageToWeaponValue", 0.2) + stats.base_damage * mult;
    (hp * ammo_wear * rpg.trait_wear_multiplier() * 100.0 / stats.max_condition_hp).max(0.0)
}

pub(crate) fn apply_weapon_wear(rpg: &mut RpgState, id: u32, wear: f32) -> f32 {
    let condition = (rpg.item_condition(id) - wear).max(0.0);
    if wear > 0.0 && rpg.item_count(id) > 0 {
        rpg.set_item_condition(id, condition);
    }
    rpg.item_condition(id)
}

pub fn degrade_weapon_condition(esm: &EsmIndex, rpg: &mut RpgState, id: u32) -> f32 {
    let Some(w) = esm.weapons.get(&id) else { return rpg.item_condition(id); };
    let Some(stats) = compute_effective_weapon_stats(esm, rpg, id) else { return rpg.item_condition(id); };
    let ammo = rpg.active_weapon_ammo_modifiers(esm, id);
    let wear = weapon_wear(esm, rpg, w, &stats, ammo.condition_wear_mult);
    apply_weapon_wear(rpg, id, wear)
}

/// Gently degrade equipped armor condition when absorbing a hit (`0.35..=0.65%`).
pub fn degrade_armor_condition(esm: &EsmIndex, rpg: &mut RpgState) -> Option<f32> {
    if rpg.god_mode {
        return None;
    }
    let aid = rpg.equipped_armor?;
    let armor_hp = esm
        .armors
        .get(&aid)
        .map(|a| a.health.max(50) as f32)
        .unwrap_or(150.0);
    let wear = (70.0 / armor_hp).clamp(0.35, 0.65);
    if let Some(it) = rpg.inventory.iter_mut().find(|i| i.form_id == aid) {
        it.condition = (it.condition - wear).clamp(5.0, 100.0);
        let c = it.condition;
        rpg.item_conditions.insert(aid, c);
        return Some(c);
    }
    None
}

/// Locate a valid repair donor item in `rpg.inventory` for `target_form_id`:
/// either a spare copy of the exact same item (`count >= 2`) or a compatible item in the
/// weapon/armor's `REPL` (`FormList`) repair list.
pub fn find_repair_donor(esm: &EsmIndex, rpg: &RpgState, target_form_id: u32) -> Option<(u32, String)> {
    let target_item = rpg.inventory.iter().find(|i| i.form_id == target_form_id)?;
    if target_item.count >= 2 {
        return Some((target_form_id, esm.item_display_name(target_form_id)));
    }
    let repl_id = esm
        .weapons
        .get(&target_form_id)
        .and_then(|w| w.repair_list_id)
        .or_else(|| esm.armors.get(&target_form_id).and_then(|a| a.repair_list_id));
    if let Some(flst_id) = repl_id {
        if let Some(flst) = esm.form_lists.get(&flst_id) {
            for &cand in &flst.entries {
                if cand == target_form_id {
                    continue;
                }
                if rpg.item_count(cand) > 0 {
                    return Some((cand, esm.item_display_name(cand)));
                }
            }
        }
    }
    None
}

/// Field-repair `target_form_id` using a matching spare item in `rpg.inventory`, restoring
/// condition scaled by `Skill::Repair` (`+18%` at Repair 0 up to `+75%` at Repair 100).
pub fn repair_inventory_item(esm: &EsmIndex, rpg: &mut RpgState, target_form_id: u32) -> RepairOutcome {
    let is_repairable =
        esm.weapons.contains_key(&target_form_id) || esm.armors.contains_key(&target_form_id);
    if !is_repairable {
        return RepairOutcome::NotRepairable;
    }
    let item_name = esm.item_display_name(target_form_id);
    let Some(cur_cond) = rpg
        .inventory
        .iter()
        .find(|i| i.form_id == target_form_id)
        .map(|i| i.condition)
    else {
        return RepairOutcome::NotRepairable;
    };
    if cur_cond >= 99.5 {
        return RepairOutcome::AlreadyFull(item_name);
    }
    let Some((donor_id, donor_name)) = find_repair_donor(esm, rpg, target_form_id) else {
        return RepairOutcome::NoDonorAvailable(item_name);
    };

    if !rpg.remove_item(donor_id, 1) {
        return RepairOutcome::NoDonorAvailable(item_name);
    }
    let repair_skill = rpg.skill(Skill::Repair) as f32;
    let gain = (18.0 + repair_skill * 0.57).clamp(18.0, 80.0);
    let new_cond = (cur_cond + gain).clamp(0.0, 100.0);
    if let Some(it) = rpg.inventory.iter_mut().find(|i| i.form_id == target_form_id) {
        it.condition = new_cond;
    }
    rpg.item_conditions.insert(target_form_id, new_cond);
    RepairOutcome::Repaired {
        item_name,
        donor_name,
        old_cond: cur_cond,
        new_cond,
    }
}

// ============================================================================
// 5. Live Ballistic / Energy Projectiles (`PROJ`) & Explosions (`EXPL`)
// ============================================================================

/// Live simulated non-hitscan/energy/explosive projectile advancing at `PROJ.speed` with `PROJ.gravity`.
#[derive(Clone, Debug)]
pub struct ActiveProjectile {
    pub pos: Vec3,
    pub prev_pos: Vec3,
    pub vel: Vec3,
    pub gravity: f32,
    pub max_range: f32,
    pub traveled: f32,
    pub base_damage: f32,
    pub weapon_id: Option<u32>,
    pub proj_id: u32,
    pub explosion_id: Option<u32>,
    pub explosion_radius: f32,
    pub explosion_damage: f32,
    pub color: [f32; 3],
    pub from_player: bool,
    pub shooter_idx: Option<usize>,
    pub sneak_crit: bool,
    pub(crate) shot: Option<crate::combat::ShotDamage>,
}

#[derive(Clone, Debug)]
pub struct ProjectileActorHit {
    pub actor_idx: usize,
    pub actor_name: String,
    pub limb: Limb,
    pub crippled_limb: bool,
    pub damage: f32,
    pub killed: bool,
}

/// One direct impact on a named collision surface. Damage and shooter refer
/// to the projectile at launch, even when the player has switched weapons.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectHit {
    pub reference: u32,
    pub attacker: u32,
    pub weapon: Option<u32>,
    pub damage: f32,
}

#[derive(Clone, Debug)]
pub struct ProjectileImpactEvent {
    pub pos: Vec3,
    pub object_hit: Option<ObjectHit>,
    pub color: [f32; 3],
    pub exploded: bool,
    pub explosion_radius: f32,
    pub hits: Vec<ProjectileActorHit>,
    pub bottles_shattered: Vec<(u32, String)>,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
}

/// Returns `Some(&ProjRecord)` when `weapon_id` uses a non-hitscan, lobbed, energy-plasma,
/// or explosive `PROJ` that should be simulated as a live flying `ActiveProjectile`.
pub fn live_projectile_for_weapon<'a>(esm: &'a EsmIndex, weapon_id: u32) -> Option<&'a ProjRecord> {
    let weap = esm.weapons.get(&weapon_id)?;
    let pid = weap.projectile_id?;
    let proj = esm.projectiles.get(&pid)?;
    (!proj.is_hitscan() || proj.has_explosion() || proj.is_lobber()).then_some(proj)
}

/// Spawn a live `ActiveProjectile` driven by real `PROJ` & `EXPL` records from `FalloutNV.esm`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_projectile_from_esm(
    esm: &EsmIndex,
    proj: &ProjRecord,
    weapon_id: Option<u32>,
    origin: Vec3,
    dir: Vec3,
    base_damage: f32,
    sneak_crit: bool,
    from_player: bool,
    shooter_idx: Option<usize>,
) -> ActiveProjectile {
    let d = dir.normalize_or_z();
    let speed = if proj.speed > 0.0 { proj.speed } else { 450.0 };
    let grav_acc = if proj.gravity > 0.01 {
        -proj.gravity * 386.0
    } else {
        0.0
    };
    let edid_low = proj.edid.to_ascii_lowercase();
    let color = if edid_low.contains("plasma") || edid_low.contains("green") {
        [0.24, 1.0, 0.36]
    } else if edid_low.contains("laser") || edid_low.contains("beam") {
        [1.0, 0.22, 0.16]
    } else if edid_low.contains("flame") || edid_low.contains("incinerator") {
        [1.0, 0.56, 0.12]
    } else {
        [1.0, 0.88, 0.42]
    };
    let (expl_rad, expl_dmg) = proj
        .explosion_id
        .and_then(|eid| esm.explosions.get(&eid))
        .map(|ex| (ex.radius.max(0.0), ex.damage.max(0.0)))
        .unwrap_or((0.0, 0.0));
    ActiveProjectile {
        pos: origin,
        prev_pos: origin,
        vel: d.scale(speed),
        gravity: grav_acc,
        max_range: if proj.range > 0.0 { proj.range } else { 3600.0 },
        traveled: 0.0,
        base_damage,
        weapon_id,
        proj_id: proj.form_id,
        explosion_id: proj.explosion_id,
        explosion_radius: expl_rad,
        explosion_damage: expl_dmg,
        color,
        from_player,
        shooter_idx,
        sneak_crit,
        shot: None,
    }
}

/// Step all flying `ActiveProjectile`s against terrain, walls (`SpatialCollider`), and actors
/// (applying `BPTD` limb multipliers & crippling, plus `EXPL` AOE splash on impact!).
pub fn step_active_projectiles(
    dt: f32,
    projectiles: &mut Vec<ActiveProjectile>,
    esm: &EsmIndex,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Vec<ProjectileImpactEvent> {
    let dt = dt.clamp(0.0001, 0.05);
    let mut impacts = Vec::new();
    let mut i = 0;
    while i < projectiles.len() {
        let p = &mut projectiles[i];
        p.prev_pos = p.pos;
        p.vel.z += p.gravity * dt;
        let step_vec = p.vel.scale(dt);
        let step_len = step_vec.length().min((p.max_range - p.traveled).max(0.0));
        let mut hit_pos: Option<Vec3> = None;
        let mut direct_actor: Option<(usize, f32)> = None;
        let mut direct_reference = None;

        if step_len > 1e-4 {
            let dir = step_vec.normalize_or_z();
            let surface = scene.collider.raycast_surface(p.pos, dir, step_len);
            let limit = surface.map_or(step_len, |hit| hit.distance);

            // Check actors along the segment
            for (aidx, rt) in runtimes.iter().enumerate() {
                if !rt.is_alive_active() || rt.unconscious_timer > 0.0 || p.shooter_idx == Some(aidx) {
                    continue;
                }
                if let Some(t) = rt.world_aabb.expanded(6.0).intersects_ray(p.pos, dir, limit) {
                    if direct_actor.map(|(_, bt)| t < bt).unwrap_or(true) {
                        direct_actor = Some((aidx, t));
                    }
                }
            }

            if let Some((_, at)) = direct_actor {
                hit_pos = Some(p.pos.add(dir.scale(at)));
            } else if let Some(hit) = surface {
                hit_pos = Some(hit.point);
                direct_reference = hit.reference;
            } else {
                let next = p.pos.add(dir.scale(step_len));
                if let Some(tz) = scene.collider.terrain().sample(next.x, next.y) {
                    if next.z <= tz + 2.0 {
                        hit_pos = Some(Vec3::new(next.x, next.y, tz + 2.0));
                    } else {
                        p.pos = next;
                    }
                } else {
                    p.pos = next;
                }
            }
            p.traveled += step_len;
        }

        if let Some(imp_pos) = hit_pos {
            let proj = projectiles.swap_remove(i);
            let mut ev = resolve_projectile_impact(&proj, imp_pos, direct_actor.map(|(a, _)| a), esm, scene, actors, runtimes, rpg);
            ev.object_hit = direct_reference.and_then(|reference| {
                let attacker = if proj.from_player {
                    crate::script::PLAYER_REF_ID
                } else {
                    actors.get(proj.shooter_idx?)?.form_id
                };
                Some(ObjectHit { reference, attacker, weapon: proj.weapon_id, damage: proj.base_damage })
            });
            impacts.push(ev);
        } else if p.traveled >= p.max_range {
            projectiles.swap_remove(i);
        } else {
            i += 1;
        }
    }
    impacts
}

#[allow(clippy::too_many_arguments)]
fn resolve_projectile_impact(
    proj: &ActiveProjectile,
    imp_pos: Vec3,
    direct_actor: Option<usize>,
    esm: &EsmIndex,
    scene: &Scene,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> ProjectileImpactEvent {
    let mut hits = Vec::new();
    let mut xp_awarded = 0u32;
    let mut level_up_toast = None;
    let quest_toast: Option<String> = None;
    let mut bottles_shattered = Vec::new();

    if proj.explosion_radius > 1.0 {
        let rad = proj.explosion_radius * rpg.cached_perk_mods.explosion_radius_mult;
        let base_expl = proj.explosion_damage.max(proj.base_damage);
        for (idx, (actor, rt)) in actors.iter().zip(runtimes.iter_mut()).enumerate() {
            if !rt.is_alive_active() {
                continue;
            }
            let dist = rt.world_aabb.center().sub(imp_pos).length();
            if dist > rad {
                continue;
            }
            let falloff = (1.0 - 0.65 * (dist / rad.max(1.0))).clamp(0.35, 1.0);
            if !crate::combat::has_los(&scene.collider, imp_pos, rt.world_aabb.center()) {
                continue;
            }
            let dmg = crate::combat::mitigate_dt(Some(esm),
                base_expl * rpg.explosive_damage_multiplier() * falloff, actor.dt);
            let limb = Limb::Torso;
            let (_, hpct) = bptd_part_stats(esm, actor.base_id, actor.is_creature, limb);
            let crippled = apply_limb_damage(&mut rt.limb_conditions, limb, dmg, actor.max_hp, hpct, 1.0);
            rt.hp = (rt.hp - dmg).max(0.0);
            if proj.from_player && !crate::combat::is_player_side(rpg, actor.form_id) {
                rt.hostile = true;
                rt.combat_target = Some(crate::script::PLAYER_REF_ID);
            }
            rt.hurt_flash = 1.0;
            rt.flinch_timer = 0.40;
            let mut killed = false;
            if rt.hp <= 0.0 {
                match crate::combat::apply_lethal(Some(esm), rpg, actor, rt, if proj.from_player { crate::script::PLAYER_REF_ID } else { 0 }) {
                    crate::combat::LethalOutcome::Killed(ev) => {
                        killed = true;
                        xp_awarded = xp_awarded.saturating_add(ev.xp_awarded);
                        if ev.level_up_toast.is_some() {
                            level_up_toast = ev.level_up_toast;
                        }
                    }
                    _ => {}
                }
            }
            hits.push(ProjectileActorHit {
                actor_idx: idx,
                actor_name: actor.name.clone(),
                limb,
                crippled_limb: crippled,
                damage: dmg,
                killed,
            });
        }
        for b in &scene.target_bottles {
            if rpg.destroyed_refs.contains(&b.form_id) {
                continue;
            }
            if b.pos.sub(imp_pos).length() <= rad {
                if let Some(toast) = rpg.on_bottle_shattered(b.form_id) {
                    bottles_shattered.push((b.form_id, toast));
                }
            }
        }
        return ProjectileImpactEvent {
            pos: imp_pos,
            object_hit: None,
            color: proj.color,
            exploded: true,
            explosion_radius: rad,
            hits,
            bottles_shattered,
            xp_awarded,
            level_up_toast,
            quest_toast,
        };
    }

    if let Some(idx) = direct_actor {
        if let (Some(actor), Some(rt)) = (actors.get(idx), runtimes.get_mut(idx)) {
            let limb = resolve_hit_limb(imp_pos, rt.world_aabb, rt.yaw_rad, actor.is_creature);
            let (dmg, crippled, killed) = if proj.from_player {
                let damage = proj.shot.unwrap_or_else(|| crate::combat::ShotDamage::single(
                    Some(esm), rpg, proj.weapon_id, proj.base_damage, proj.sneak_crit,
                ));
                let hit = crate::rpg::apply_player_hit(Some(esm), rpg, idx, actor, rt, imp_pos, limb, damage);
                xp_awarded = hit.xp_awarded;
                level_up_toast = hit.level_up_toast;
                (hit.damage, hit.crippled_limb, hit.killed)
            } else {
                let (part_mult, hpct) = bptd_part_stats(esm, actor.base_id, actor.is_creature, limb);
                let dmg = crate::combat::mitigate_dt(Some(esm), proj.base_damage, actor.dt) * part_mult;
                let crippled = apply_limb_damage(&mut rt.limb_conditions, limb, dmg, rt.max_hp, hpct, 1.0);
                rt.hp = (rt.hp - dmg).max(0.0);
                rt.hurt_flash = 1.0;
                rt.flinch_timer = 0.34;
                let killer = proj.shooter_idx.and_then(|i| actors.get(i)).map_or(0, |a| a.form_id);
                let killed = rt.hp <= 0.0 && matches!(crate::combat::apply_lethal(Some(esm), rpg, actor, rt, killer),
                    crate::combat::LethalOutcome::Killed(_));
                (dmg, crippled, killed)
            };
            hits.push(ProjectileActorHit {
                actor_idx: idx,
                actor_name: actor.name.clone(),
                limb,
                crippled_limb: crippled,
                damage: dmg,
                killed,
            });
        }
    }

    ProjectileImpactEvent {
        pos: imp_pos,
        object_hit: None,
        color: proj.color,
        exploded: false,
        explosion_radius: 0.0,
        hits,
        bottles_shattered,
        xp_awarded,
        level_up_toast,
        quest_toast,
    }
}

// ============================================================================
// 6. Dynamic Mojave Sky & Weather Engine (`WTHR` / `CLMT`)
// ============================================================================

/// Sampled frame-by-frame atmosphere derived directly from active `WTHR` records.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherAtmosphere {
    pub weather_id: u32,
    pub weather_edid: String,
    pub sky_top: [f32; 3],
    pub sky_mid: [f32; 3],
    pub sky_horizon: [f32; 3],
    pub clouds_lower: [f32; 3],
    pub clouds_upper: [f32; 3],
    pub cloud_speed: f32,
    pub ground_color: [f32; 3],
    pub sun_color: [f32; 3],
    pub ambient_color: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_near: f32,
    pub fog_far: f32,
    pub wind_speed: f32,
    pub is_dust_storm: bool,
    pub night_factor: f32,
}

/// Live `WTHR`/`CLMT` Weather state machine wired to `ScriptDirector`'s `ForceWeather` & `ReleaseWeatherOverride`.
#[derive(Clone, Debug)]
pub struct WeatherEngine {
    pub active_weather_id: u32,
    pub previous_weather_id: Option<u32>,
    pub override_weather_id: Option<u32>,
    pub active_climate_id: Option<u32>,
    pub active_region_id: Option<u32>,
    pub blend: f32,
    pub transition_secs: f32,
    pub default_weather_id: u32,
}

impl Default for WeatherEngine {
    fn default() -> Self {
        Self {
            active_weather_id: 0x0012_37D7, // NVWastelandGS
            previous_weather_id: None,
            override_weather_id: None,
            active_climate_id: None,
            active_region_id: None,
            blend: 1.0,
            transition_secs: 4.0,
            default_weather_id: 0x0012_37D7,
        }
    }
}

impl WeatherEngine {
    /// Initialize from `EsmIndex` (`NVWastelandGS` / `NVWastelandClear` / default climate `WLST`).
    pub fn from_esm(esm: &EsmIndex) -> Self {
        let default_id = esm
            .find_weather_by_edid("NVWastelandGS")
            .or_else(|| esm.find_weather_by_edid("NVWastelandClear"))
            .or_else(|| esm.find_weather_by_edid("NVGoodspringsWeather"))
            .or_else(|| {
                esm.find_climate_by_edid("NVDefaultClimateGSTest")
                    .or_else(|| esm.climates.values().next())
                    .and_then(|c| c.weather_chances.first())
                    .and_then(|&(wid, _)| esm.weathers.get(&wid))
            })
            .or_else(|| esm.weathers.values().next())
            .map(|w| w.form_id)
            .unwrap_or(0x0012_37D7);
        Self {
            active_weather_id: default_id,
            previous_weather_id: None,
            override_weather_id: None,
            active_climate_id: None,
            active_region_id: None,
            blend: 1.0,
            transition_secs: 4.0,
            default_weather_id: default_id,
        }
    }

    /// Apply a worldspace's resolved `CNAM` climate (following `WNAM` / `PNAM & USE_CLIMATE`),
    /// smoothly transitioning the default weather when no script override is active.
    pub fn set_world_climate(
        &mut self,
        esm: &EsmIndex,
        world: &openbryo_formats::esm::WorldMeta,
        immediate: bool,
    ) {
        let cid = esm.resolve_world_climate(world);
        if cid == self.active_climate_id {
            return;
        }
        self.active_climate_id = cid;
        let Some(clmt) = cid.and_then(|id| esm.climates.get(&id)) else {
            return;
        };
        let picked = clmt
            .weather_chances
            .iter()
            .filter(|(wid, _)| esm.weathers.contains_key(wid))
            .max_by_key(|(_, chance)| *chance)
            .map(|&(wid, _)| wid);
        let Some(wid) = picked else {
            return;
        };
        self.default_weather_id = wid;
        if self.override_weather_id.is_none() && self.active_weather_id != wid {
            self.previous_weather_id = Some(self.active_weather_id);
            self.active_weather_id = wid;
            self.blend = if immediate { 1.0 } else { 0.0 };
        }
    }

    /// Select weather from the highest-priority `REGN::RDWT` covering `(x, y)` in `world`
    /// (respecting optional non-zero `global_id` gates via `eval_global`), falling back to
    /// [`Self::set_world_climate`] (`CLMT`) when no overlapping region provides weather.
    pub fn set_region_weather<F>(
        &mut self,
        esm: &EsmIndex,
        world: &openbryo_formats::esm::WorldMeta,
        x: f32,
        y: f32,
        eval_global: F,
        immediate: bool,
    ) where
        F: Fn(u32) -> f32,
    {
        let gx = (x / 4096.0).floor() as i32;
        let gy = (y / 4096.0).floor() as i32;
        let cell_regions: &[u32] = world
            .grid_index
            .get(&(gx, gy))
            .map(|&idx| world.cells[idx].region_ids.as_slice())
            .unwrap_or(&[]);
        if !self.apply_region_weather_list(esm, world.form_id, cell_regions, x, y, eval_global, immediate) {
            let left_region = self.active_region_id.take().is_some();
            if left_region {
                self.active_climate_id = None;
            }
            self.set_world_climate(esm, world, immediate);
        }
    }

    /// Evaluate `REGN::RDWT` weather entries for an explicit `cell_regions` slice (`CELL::XCLR`).
    /// Returns `true` if a region weather was matched and applied.
    pub fn apply_region_weather_list<F>(
        &mut self,
        esm: &EsmIndex,
        world_id: u32,
        cell_regions: &[u32],
        x: f32,
        y: f32,
        eval_global: F,
        immediate: bool,
    ) -> bool
    where
        F: Fn(u32) -> f32,
    {
        let regions = esm.regions_at(world_id, cell_regions, x, y);
        let mut best: Option<(u8, u32, u32)> = None;
        for regn in regions {
            let picked = regn
                .weathers
                .iter()
                .filter(|we| {
                    we.chance > 0
                        && esm.weathers.contains_key(&we.weather_id)
                        && we
                            .global_id
                            .map(|gid| eval_global(gid).abs() > 1e-4)
                            .unwrap_or(true)
                })
                .max_by(|a, b| {
                    a.priority
                        .cmp(&b.priority)
                        .then_with(|| a.chance.cmp(&b.chance))
                        .then_with(|| b.weather_id.cmp(&a.weather_id))
                });
            if let Some(we) = picked {
                let replace = best
                    .map(|(bp, br, _)| we.priority > bp || (we.priority == bp && regn.form_id < br))
                    .unwrap_or(true);
                if replace {
                    best = Some((we.priority, regn.form_id, we.weather_id));
                }
            }
        }
        let Some((_, rid, wid)) = best else {
            return false;
        };
        if self.active_region_id == Some(rid) && self.default_weather_id == wid {
            return true;
        }
        self.active_region_id = Some(rid);
        self.default_weather_id = wid;
        if self.override_weather_id.is_none() && self.active_weather_id != wid {
            self.previous_weather_id = Some(self.active_weather_id);
            self.active_weather_id = wid;
            self.blend = if immediate { 1.0 } else { 0.0 };
        }
        true
    }

    /// Trigger a smooth (or immediate) weather override (`ForceWeather` / `SetWeather`).
    pub fn force_weather(&mut self, weather_id: u32, immediate: bool) {
        if weather_id == 0 {
            return;
        }
        self.override_weather_id = Some(weather_id);
        if self.active_weather_id != weather_id {
            self.previous_weather_id = Some(self.active_weather_id);
            self.active_weather_id = weather_id;
            self.blend = if immediate { 1.0 } else { 0.0 };
        } else if immediate {
            self.blend = 1.0;
            self.previous_weather_id = None;
        }
    }

    /// Release any forced weather override (`ReleaseWeatherOverride`) and smoothly transition back to default Mojave weather.
    pub fn release_override(&mut self) {
        self.override_weather_id = None;
        if self.active_weather_id != self.default_weather_id {
            self.previous_weather_id = Some(self.active_weather_id);
            self.active_weather_id = self.default_weather_id;
            self.blend = 0.0;
        }
    }

    /// Synchronize with `rpg.forced_weather_id` (updated by `SCDA` `ForceWeather` / `ReleaseWeatherOverride`).
    pub fn sync_from_rpg(&mut self, rpg_forced_weather: Option<u32>) {
        match rpg_forced_weather {
            Some(wid) if self.override_weather_id != Some(wid) => {
                self.force_weather(wid, false);
            }
            None if self.override_weather_id.is_some() => {
                self.release_override();
            }
            _ => {}
        }
    }

    /// Advance smooth cross-fade interpolation between previous and active `WTHR`.
    pub fn step(&mut self, dt: f32) {
        if self.blend < 1.0 {
            let rate = 1.0 / self.transition_secs.max(0.25);
            self.blend = (self.blend + dt.max(0.0) * rate).min(1.0);
            if self.blend >= 0.999 {
                self.blend = 1.0;
                self.previous_weather_id = None;
            }
        }
    }

    /// WTHR DATA[11], xEdit wbWthrDataClassification. Neither the weather's
    /// name nor its fog/particle settings identify rain. In a mixed transition
    /// the precipitation fade points are unavailable in the index.
    pub fn is_raining(&self, esm: &EsmIndex) -> Option<bool> {
        let rain = |id| match esm.weathers.get(&id)?.precip_flags & 0x3f {
            4 => Some(true),
            1 | 2 | 8 => Some(false),
            _ => None,
        };
        if !(0.0..=1.0).contains(&self.blend) {
            return None;
        }
        if self.blend == 1.0 {
            return rain(self.active_weather_id);
        }
        let previous = rain(self.previous_weather_id?)?;
        (self.blend == 0.0 || previous == rain(self.active_weather_id)?).then_some(previous)
    }

    /// Sample blended sky, sunlight, ambient, and fog parameters from `WTHR` records at `hour` (`0.0..24.0`).
    pub fn sample(&self, esm: &EsmIndex, hour: f32) -> Option<WeatherAtmosphere> {
        let active = esm
            .weathers
            .get(&self.active_weather_id)
            .or_else(|| esm.weathers.get(&self.default_weather_id))?;
        let cur = sample_single_wthr(active, hour);
        if self.blend < 0.999 {
            if let Some(prev_id) = self.previous_weather_id {
                if let Some(prev_w) = esm.weathers.get(&prev_id) {
                    let prev = sample_single_wthr(prev_w, hour);
                    let t = self.blend.clamp(0.0, 1.0);
                    let s = t * t * (3.0 - 2.0 * t);
                    return Some(WeatherAtmosphere {
                        weather_id: cur.weather_id,
                        weather_edid: cur.weather_edid,
                        sky_top: lerp3(prev.sky_top, cur.sky_top, s),
                        sky_mid: lerp3(prev.sky_mid, cur.sky_mid, s),
                        sky_horizon: lerp3(prev.sky_horizon, cur.sky_horizon, s),
                        clouds_lower: lerp3(prev.clouds_lower, cur.clouds_lower, s),
                        clouds_upper: lerp3(prev.clouds_upper, cur.clouds_upper, s),
                        cloud_speed: prev.cloud_speed + (cur.cloud_speed - prev.cloud_speed) * s,
                        ground_color: lerp3(prev.ground_color, cur.ground_color, s),
                        sun_color: lerp3(prev.sun_color, cur.sun_color, s),
                        ambient_color: lerp3(prev.ambient_color, cur.ambient_color, s),
                        fog_color: lerp3(prev.fog_color, cur.fog_color, s),
                        fog_near: prev.fog_near + (cur.fog_near - prev.fog_near) * s,
                        fog_far: prev.fog_far + (cur.fog_far - prev.fog_far) * s,
                        wind_speed: prev.wind_speed + (cur.wind_speed - prev.wind_speed) * s,
                        is_dust_storm: cur.is_dust_storm || (prev.is_dust_storm && s < 0.5),
                        night_factor: prev.night_factor + (cur.night_factor - prev.night_factor) * s,
                    });
                }
            }
        }
        Some(cur)
    }
}

fn sample_single_wthr(w: &WthrRecord, hour: f32) -> WeatherAtmosphere {
    let h = hour.rem_euclid(24.0);
    // Authentic Mojave time-of-day weights across Sunrise (6:00), Day (12:30), Sunset (18:30), Night (22:00..4:30)
    let eval_slot = |slots: WthrColorSlots| -> [f32; 3] {
        let to_f = |c: [u8; 4]| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
        let sr = to_f(slots.sunrise);
        let dy = to_f(slots.day);
        let ss = to_f(slots.sunset);
        let nt = to_f(slots.night);
        if h < 4.5 {
            nt
        } else if h < 6.5 {
            lerp3(nt, sr, smoothstep((h - 4.5) / 2.0))
        } else if h < 9.0 {
            lerp3(sr, dy, smoothstep((h - 6.5) / 2.5))
        } else if h < 16.5 {
            dy
        } else if h < 18.8 {
            lerp3(dy, ss, smoothstep((h - 16.5) / 2.3))
        } else if h < 21.0 {
            lerp3(ss, nt, smoothstep((h - 18.8) / 2.2))
        } else {
            nt
        }
    };

    let night_factor = if h < 4.5 || h >= 21.0 {
        1.0
    } else if h < 6.5 {
        1.0 - smoothstep((h - 4.5) / 2.0)
    } else if h < 18.5 {
        0.0
    } else {
        smoothstep((h - 18.5) / 2.5)
    };

    let edid_low = w.edid.to_ascii_lowercase();
    let is_dust_storm = edid_low.contains("dust")
        || edid_low.contains("sand")
        || edid_low.contains("storm")
        || edid_low.contains("hazy")
        || w.wind_speed >= 150;

    let mut sky_top = eval_slot(w.sky_upper);
    let mut sky_mid = eval_slot(w.sky_lower);
    let mut sky_horizon = eval_slot(w.horizon);
    let clouds_lower = eval_slot(w.clouds_lower);
    let clouds_upper = eval_slot(w.clouds_upper);
    let mut sun_color = eval_slot(w.sunlight);
    let mut ambient_color = eval_slot(w.ambient);
    let mut fog_color = eval_slot(w.fog);

    // Ensure readable Mojave desert brightness even for dark specialized dust storm records (e.g. HVDustStorm has 0,0,0 sky_upper)
    if is_dust_storm && sky_top[0] + sky_top[1] + sky_top[2] < 0.08 && night_factor < 0.5 {
        sky_top = [0.46, 0.34, 0.22];
        sky_mid = [0.64, 0.48, 0.30];
        sky_horizon = [0.76, 0.56, 0.34];
        fog_color = [0.72, 0.54, 0.34];
        sun_color = [0.85, 0.62, 0.36];
        ambient_color = [0.46, 0.36, 0.26];
    } else {
        // Keep ambient/sun well-balanced for Mali-G31 vertex lighting (never pitch-black during day)
        let min_amb = 0.22 + (1.0 - night_factor) * 0.16;
        for c in 0..3 {
            ambient_color[c] = ambient_color[c].max(min_amb);
        }
        if sky_mid[0] + sky_mid[1] + sky_mid[2] < 0.05 && night_factor < 0.5 {
            sky_mid = lerp3(sky_top, sky_horizon, 0.5);
        }
    }

    let ground_color = lerp3(
        [0.54, 0.42, 0.30],
        fog_color,
        if is_dust_storm { 0.65 } else { 0.30 },
    );
    let fog_near = if is_dust_storm {
        320.0
    } else {
        (w.fog_day_near * (1.0 - night_factor) + w.fog_night_near * night_factor).max(200.0)
    };
    let fog_far = if is_dust_storm {
        2600.0
    } else {
        (w.fog_day_far * (1.0 - night_factor) + w.fog_night_far * night_factor).clamp(3200.0, 20000.0)
    };

    WeatherAtmosphere {
        weather_id: w.form_id,
        weather_edid: w.edid.clone(),
        sky_top,
        sky_mid,
        sky_horizon,
        clouds_lower,
        clouds_upper,
        cloud_speed: (w.cloud_speed as f32) / 255.0,
        ground_color,
        sun_color,
        ambient_color,
        fog_color,
        fog_near,
        fog_far,
        wind_speed: (w.wind_speed as f32) / 255.0,
        is_dust_storm,
        night_factor,
    }
}

#[inline]
fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use openbryo_formats::esm::{
        AlchRecord, ArmorRecord, BodyPartEntry, BptdRecord, EnchRecord, ExplRecord, FormListRecord,
        GmstRecord, GmstValue, MagicEffectRecord, PerkEffectEntry, PerkEntryKind, PerkRecord,
        ProjRecord, SpellEffectEntry, WeaponRecord, WthrColorSlots, WthrRecord,
    };
    use openbryo_formats::math::{Aabb, Mat3, Transform};

    use crate::actors::ActorInstance;
    use crate::physics::SpatialCollider;
    use crate::save::{SaveData, SAVE_FORMAT_VERSION};
    use crate::scene::{CameraSpawn, SceneStats};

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

    #[test]
    fn gmst_rules_drive_hp_ap_carry_barter_xp_and_condition() {
        let esm = empty_esm().with_gmsts(HashMap::from([
            (1, GmstRecord { form_id: 1, edid: "fAVDHealthStart".into(), value: GmstValue::Float(100.0) }),
            (2, GmstRecord { form_id: 2, edid: "fAVDHealthEnduranceMult".into(), value: GmstValue::Float(20.0) }),
            (3, GmstRecord { form_id: 3, edid: "fAVDCarryWeightsBase".into(), value: GmstValue::Float(150.0) }),
            (4, GmstRecord { form_id: 4, edid: "fAVDCarryWeightMult".into(), value: GmstValue::Float(10.0) }),
            (5, GmstRecord { form_id: 5, edid: "fBarterBuyBase".into(), value: GmstValue::Float(1.55) }),
            (6, GmstRecord { form_id: 6, edid: "fBarterSellBase".into(), value: GmstValue::Float(0.45) }),
            (7, GmstRecord { form_id: 7, edid: "fDamageWeaponConditionBase".into(), value: GmstValue::Float(0.66) }),
            (8, GmstRecord { form_id: 8, edid: "fDamageWeaponConditionMult".into(), value: GmstValue::Float(0.34) }),
            (9, GmstRecord { form_id: 9, edid: "iXPBase".into(), value: GmstValue::Int(200) }),
            (10, GmstRecord { form_id: 10, edid: "iXPBumpBase".into(), value: GmstValue::Int(150) }),
        ]));
        let g = GmstRules::from_esm(&esm);
        assert!((g.max_hp(5, 1, 0.0) - 200.0).abs() < 1e-3);
        assert!((g.max_carry_weight(6, 0.0) - 210.0).abs() < 1e-3);
        assert!(g.barter_buy_factor(0) > g.barter_buy_factor(100));
        assert!(g.barter_sell_factor(100) > g.barter_sell_factor(0));
        assert!((g.weapon_condition_damage_mult(100.0, false) - 1.0).abs() < 1e-3);
        assert!(g.weapon_condition_damage_mult(0.0, false) < 0.70);
        assert_eq!(g.xp_for_next_level(1), 200);
        assert_eq!(g.xp_for_next_level(2), 350);
    }

    #[test]
    fn water_breathing_checks_apparel_ownership_and_resolved_value_modifiers() {
        let mut esm = empty_esm();
        let entry = SpellEffectEntry { mgef_id: 101, magnitude: 0.0, area: 0, duration: 0, actor_value: 53 };
        esm.enchantments.insert(201, EnchRecord {
            form_id: 201, edid: String::new(), full_name: String::new(), ench_type: 3, effects: vec![entry],
        });
        esm.armors.insert(301, ArmorRecord {
            form_id: 301, edid: String::new(), full_name: String::new(), biped_flags: 4,
            male_model: None, female_model: None, world_model: None, male_alt_textures: vec![],
            female_alt_textures: vec![], value: 1, health: 100, weight: 1.0, ar: 0, dt: 0.0,
            enchantment_id: Some(201), repair_list_id: None, script_id: None, biped_model_list_id: None,
        });
        let mut rpg = RpgState::default();
        rpg.equipped_armor = Some(301);
        rpg.add_item(&esm, 301, 1);
        assert!(!rpg.can_breathe_underwater(&esm)); // Missing MGEF.
        esm.magic_effects.insert(101, MagicEffectRecord {
            form_id: 101, edid: String::new(), full_name: String::new(), flags: 4,
            base_cost: 0.0, associated_item: 0, archetype: 0, actor_value: -1, script_id: None,
        });
        assert!(!rpg.can_breathe_underwater(&esm)); // Detrimental.
        esm.magic_effects.get_mut(&101).unwrap().flags = 0;
        assert!(rpg.can_breathe_underwater(&esm)); // EFIT override, zero magnitude.
        esm.enchantments.get_mut(&201).unwrap().ench_type = 2;
        assert!(!rpg.can_breathe_underwater(&esm));
        esm.enchantments.get_mut(&201).unwrap().ench_type = 3;
        esm.magic_effects.get_mut(&101).unwrap().archetype = 1;
        assert!(!rpg.can_breathe_underwater(&esm));
        esm.magic_effects.get_mut(&101).unwrap().archetype = 0;
        rpg.inventory.clear(); // A stale equipped FormID alone must grant nothing.
        assert!(!rpg.can_breathe_underwater(&esm));
        rpg.equipped_armor = None;
        let hp = rpg.hp;
        rpg.breath_secs = 0.5;
        assert!(!rpg.step_breath(&esm, true, 0.25));
        assert_eq!(rpg.breath_secs, 0.25);
        assert!(rpg.step_breath(&esm, true, 0.25));
        assert_eq!(rpg.hp, hp - 2.0);
        assert_eq!(rpg.breath_fraction(&esm), Some(0.0));
        assert!(!rpg.step_breath(&esm, false, 0.25));
        assert_eq!(rpg.breath_secs, 3.0);
        esm.alchs.insert(401, AlchRecord {
            form_id: 401, edid: String::new(), full_name: String::new(), model: None, weight: 0.1,
            value: 20, heal_hp: 0.0, rad_delta: 0.0, enit_flags: 0, addiction_id: None,
            addiction_chance: 0.0, withdrawal_effect_id: None,
        });
        esm.alch_effects.insert(401, vec![SpellEffectEntry { duration: 1, ..entry }]);
        apply_alch_effects(&esm, 401, &mut rpg);
        assert!(rpg.can_breathe_underwater(&esm));
        assert!(!rpg.step_breath(&esm, true, 0.25));
        assert_eq!(rpg.breath_secs, 6.0);
        assert_eq!(rpg.breath_fraction(&esm), None);
        for _ in 0..4 { rpg.step_active_effects(0.25, &esm); }
        assert!(!rpg.can_breathe_underwater(&esm));
        assert!(!rpg.step_breath(&esm, true, 0.25));
        assert_eq!(rpg.breath_secs, 5.75);
    }

    #[test]
    fn active_effects_radiation_tiers_and_ench_bonuses_work_end_to_end() {
        let mut esm = empty_esm();
        esm.magic_effects.insert(0x101, MagicEffectRecord { form_id: 0x101, edid: "IncreaseStr".into(), full_name: "Strength+".into(), archetype: 0, script_id: None, flags: 0, base_cost: 0.0, associated_item: 0, actor_value: 5 });
        esm.magic_effects.insert(0x102, MagicEffectRecord { form_id: 0x102, edid: "RestoreRads".into(), full_name: "RadAway".into(), archetype: 0, script_id: None, flags: 0, base_cost: 0.0, associated_item: 0, actor_value: 54 });
        esm.alchs.insert(0x201, AlchRecord { form_id: 0x201, edid: "Buffout".into(), full_name: "Buffout".into(), model: None, weight: 0.1, value: 20, heal_hp: 0.0, rad_delta: 0.0, enit_flags: 0, addiction_id: None, addiction_chance: 0.0, withdrawal_effect_id: None });
        esm.alch_effects.insert(0x201, vec![SpellEffectEntry { mgef_id: 0x101, magnitude: 2.0, area: 0, duration: 120, actor_value: 5 }]);
        esm.alchs.insert(0x202, AlchRecord { form_id: 0x202, edid: "RadAway".into(), full_name: "RadAway".into(), model: None, weight: 0.1, value: 20, heal_hp: 0.0, rad_delta: -150.0, enit_flags: 0, addiction_id: None, addiction_chance: 0.0, withdrawal_effect_id: None });
        esm.alch_effects.insert(0x202, vec![SpellEffectEntry { mgef_id: 0x102, magnitude: 150.0, area: 0, duration: 1, actor_value: 54 }]);
        esm.enchantments.insert(0x301, EnchRecord { form_id: 0x301, edid: "EnchSpeech".into(), full_name: "Speech+5".into(), ench_type: 3, effects: vec![SpellEffectEntry { mgef_id: 0, magnitude: 5.0, area: 0, duration: 0, actor_value: 43 }] });
        esm.armors.insert(0x401, ArmorRecord { form_id: 0x401, edid: "VaultSuit".into(), full_name: "Vault Suit".into(), biped_flags: 4, male_model: None, female_model: None, world_model: None, male_alt_textures: Vec::new(), female_alt_textures: Vec::new(), value: 50, health: 100, weight: 2.0, ar: 4, dt: 4.0, enchantment_id: Some(0x301), repair_list_id: None, script_id: None, biped_model_list_id: None });

        let mut rpg = RpgState::new_game(&esm);
        let str0 = rpg.effective_special()[0];
        let speech0 = rpg.skill(Skill::Speech);
        rpg.add_item(&esm, 0x201, 1);
        rpg.add_item(&esm, 0x202, 1);
        rpg.add_item(&esm, 0x401, 1);

        // Distinguish AR from the item's DT when checking the equipment snapshot.
        esm.armors.get_mut(&0x401).unwrap().ar = 12;
        let _ = rpg.equip_or_use(&esm, 0x201);
        let condition = |rpg: &RpgState, func_id, param1, comp_val| {
            use openbryo_formats::esm::{eval_condition_with_esm, Condition};
            let ctx = rpg.build_condition_context(crate::polish::PLAYER_BASE_ID, None, false, None);
            let c = Condition { func_id, param1, param2: 0, comp_val, operator: 0, run_on: 0, reference: 0 };
            eval_condition_with_esm(&c, &ctx, &esm)
        };
        assert_eq!(condition(&rpg, 246, 0x201, 1.0), Some(true));
        assert_eq!(condition(&rpg, 247, 0x2f, 1.0), Some(true));
        assert_eq!(condition(&rpg, 259, 0, 0.0), Some(true));
        assert_eq!(rpg.effective_special()[0], str0 + 2);
        assert_eq!(rpg.active_effects.len(), 1);

        // Equip ENCH armor
        let _ = rpg.equip_or_use(&esm, 0x401);
        assert_eq!(condition(&rpg, 81, 0, 12.0), Some(true));
        {
            use openbryo_formats::esm::{eval_condition_with_esm, ActorConditionState, Condition};
            let mut npc = rpg.build_condition_context(201, None, false, None);
            let state = ActorConditionState { equipped: vec![0x401], ..Default::default() };
            std::sync::Arc::make_mut(&mut npc.world).actors.insert(201, state);
            let rating = Condition { func_id: 81, param1: 0, param2: 0, comp_val: 12.0, operator: 0, run_on: 0, reference: 0 };
            assert_eq!(eval_condition_with_esm(&rating, &npc, &esm), Some(true));
        }
        assert_eq!(condition(&rpg, 246, 0x201, 0.0), Some(true));
        assert_eq!(condition(&rpg, 247, 0x18, 1.0), Some(true));
        assert_eq!(rpg.skill(Skill::Speech), speech0 + 5);

        // Radiation tiers: 220 -> Minor (-1 END), 620 -> Critical (-3 END, -2 AGI, -1 STR)
        rpg.add_rads(620.0, &esm);
        assert_eq!(rpg.radiation_stage(), RadiationStage::Critical);
        assert_eq!(rpg.effective_special()[2], 2); // 5 - 3
        let _ = rpg.equip_or_use(&esm, 0x202); // RadAway
        assert!(rpg.rads < 500.0);

        // Expire Buffout after 130s
        for _ in 0..600 {
            rpg.step_active_effects(0.25, &esm);
        }
        assert!(rpg.active_effects.is_empty());
    }

    #[test]
    fn real_esm_perks_eligibility_and_prke_modifiers_apply() {
        let mut esm = empty_esm();
        esm.perks.insert(
            0x9001,
            PerkRecord {
                form_id: 0x9001,
                edid: "Toughness".into(),
                full_name: "Toughness".into(),
                desc: "获得“坚韧”专长，护甲阈值 +3。".into(),
                is_trait: false,
                min_level: 6,
                num_ranks: 2,
                is_playable: true,
                is_hidden: false,
                conditions: Vec::new(),
                entries: vec![
                    PerkEffectEntry {
                        rank: 0,
                        priority: 0,
                        kind: PerkEntryKind::EntryPoint { entry_point: 0x38, function: 2, value: 3.0 },
                        conditions: Vec::new(),
                    },
                    PerkEffectEntry {
                        rank: 1,
                        priority: 0,
                        kind: PerkEntryKind::EntryPoint { entry_point: 0x38, function: 2, value: 6.0 },
                        conditions: Vec::new(),
                    },
                ],
            },
        );
        esm.perks.insert(
            0x9002,
            PerkRecord {
                form_id: 0x9002,
                edid: "BloodyMess".into(),
                full_name: "Bloody Mess".into(),
                desc: "+5% all damage".into(),
                is_trait: false,
                min_level: 6,
                num_ranks: 1,
                is_playable: true,
                is_hidden: false,
                conditions: Vec::new(),
                entries: vec![PerkEffectEntry {
                    rank: 0,
                    priority: 0,
                    kind: PerkEntryKind::EntryPoint { entry_point: 0x00, function: 3, value: 1.05 },
                    conditions: Vec::new(),
                }],
            },
        );

        let mut rpg = RpgState::new_game(&esm);
        assert!(eligible_esm_perks(&esm, &rpg, None).is_empty()); // Lv.1 < min_level 6
        rpg.level = 6;
        let elig = eligible_esm_perks(&esm, &rpg, None);
        assert_eq!(elig.len(), 2);
        assert!(localized_esm_perk_name(&esm.perks[&0x9001], true).contains("坚韧"));

        let dt0 = rpg.player_dt(&esm);
        let dmg0 = rpg.weapon_damage_multiplier(false);
        rpg.add_esm_perk(&esm, 0x9001);
        assert!((rpg.player_dt(&esm) - (dt0 + 3.0)).abs() < 1e-3);
        rpg.add_esm_perk(&esm, 0x9001); // Rank 2 -> +6 DT total
        assert!((rpg.player_dt(&esm) - (dt0 + 6.0)).abs() < 1e-3);
        rpg.add_esm_perk(&esm, 0x9002);
        assert!(rpg.weapon_damage_multiplier(false) > dmg0 * 1.04);
    }

    #[test]
    fn proj_expl_bptd_limbs_weapon_repair_weather_and_save_v6_roundtrip() {
        let mut esm = empty_esm();
        esm.explosions.insert(0x4002, ExplRecord { form_id: 0x4002, edid: "TestBoom".into(), full_name: "Boom".into(), force: 50.0, damage: 60.0, radius: 260.0, light_id: None, sound_id: None, flags: 2, is_radius: 100.0 });
        esm.projectiles.insert(0x4001, ProjRecord { form_id: 0x4001, edid: "TestPlasma".into(), full_name: "Plasma".into(), flags: 0x0002, proj_type: 1, gravity: 0.4, speed: 900.0, range: 3000.0, light_id: None, explosion_id: Some(0x4002), impact_force: 10.0, explosion_proximity: 0.0, explosion_timer: 0.0 });
        esm.body_part_datas.insert(0x5001, BptdRecord { form_id: 0x5001, edid: "DefaultBodyPartData".into(), model: None, parts: vec![BodyPartEntry { name: "Head".into(), node_name: "Head".into(), vats_target: "Head".into(), ik_data_start: String::new(), damage_mult: 2.0, flags: 1, part_type: 1, health_percent: 20, actor_value: 25, to_hit_chance: 60, ..BodyPartEntry::default() }], ragdoll_id: None });
        esm.form_lists.insert(0x6100, FormListRecord { form_id: 0x6100, edid: "RepairPistols".into(), entries: vec![0x7001, 0x7002] });
        esm.weapons.insert(0x7001, WeaponRecord { form_id: 0x7001, edid: "Weap9mm".into(), full_name: "9mm Pistol".into(), model: None, ammo_id: None, value: 100, health: 120, weight: 1.5, base_damage: 16, clip_size: 13, anim_type: 3, anim_mult: 1.0, reach: 1.0, min_spread: 0.5, spread: 1.0, fire_sound_id: None, dry_fire_sound_id: None, equip_sound_id: None, projectile_id: Some(0x4001), enchantment_id: None, repair_list_id: Some(0x6100), crit_damage: 16, crit_mult: 1.0, mod_ids: [None; 3], mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None, combat: Default::default(), });
        esm.weapons.insert(0x7002, WeaponRecord { form_id: 0x7002, edid: "WeapSpare".into(), full_name: "Spare Pistol".into(), model: None, ammo_id: None, value: 80, health: 100, weight: 1.5, base_damage: 12, clip_size: 10, anim_type: 3, anim_mult: 1.0, reach: 1.0, min_spread: 0.5, spread: 1.0, fire_sound_id: None, dry_fire_sound_id: None, equip_sound_id: None, projectile_id: None, enchantment_id: None, repair_list_id: Some(0x6100), crit_damage: 12, crit_mult: 1.0, mod_ids: [None; 3], mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None, combat: Default::default(), });
        esm.weathers.insert(0x8001, WthrRecord { form_id: 0x8001, edid: "NVWastelandGS".into(), sky_upper: WthrColorSlots { sunrise: [80, 90, 140, 255], day: [60, 120, 220, 255], sunset: [140, 80, 70, 255], night: [10, 16, 36, 255] }, fog: WthrColorSlots { sunrise: [180, 140, 100, 255], day: [210, 190, 160, 255], sunset: [200, 120, 80, 255], night: [20, 24, 40, 255] }, clouds_lower: WthrColorSlots::default(), ambient: WthrColorSlots::default(), sunlight: WthrColorSlots::default(), sun: WthrColorSlots::default(), stars: WthrColorSlots::default(), sky_lower: WthrColorSlots::default(), horizon: WthrColorSlots::default(), clouds_upper: WthrColorSlots::default(), fog_day_near: 400.0, fog_day_far: 9500.0, fog_night_near: 300.0, fog_night_far: 6000.0, wind_speed: 24, cloud_speed: 10, trans_delta: 8, sun_glare: 100, sun_damage: 0, precip_flags: 0 });
        esm.weathers.insert(0x8002, WthrRecord { form_id: 0x8002, edid: "HVDustStorm".into(), sky_upper: WthrColorSlots::default(), fog: WthrColorSlots::default(), clouds_lower: WthrColorSlots::default(), ambient: WthrColorSlots::default(), sunlight: WthrColorSlots::default(), sun: WthrColorSlots::default(), stars: WthrColorSlots::default(), sky_lower: WthrColorSlots::default(), horizon: WthrColorSlots::default(), clouds_upper: WthrColorSlots::default(), fog_day_near: 250.0, fog_day_far: 2400.0, fog_night_near: 200.0, fog_night_far: 2000.0, wind_speed: 220, cloud_speed: 180, trans_delta: 12, sun_glare: 40, sun_damage: 0, precip_flags: 2 });

        let mut rpg = RpgState::new_game(&esm);
        rpg.add_item(&esm, 0x7001, 1);
        rpg.add_item(&esm, 0x7002, 1); // REPL FLST donor!
        for _ in 0..40 {
            let _ = degrade_weapon_condition(&esm, &mut rpg, 0x7001);
        }
        let worn = rpg.item_condition(0x7001);
        assert!(worn < 85.0);
        match repair_inventory_item(&esm, &mut rpg, 0x7001) {
            RepairOutcome::Repaired { old_cond, new_cond, .. } => {
                assert!(new_cond > old_cond + 15.0);
            }
            other => panic!("expected Repaired, got {other:?}"),
        }
        assert_eq!(rpg.item_count(0x7002), 0);

        // Live PROJ + EXPL flight & detonation against actor
        let mut collider = SpatialCollider::default();
        collider.add_triangle(Vec3::new(-500.0, -500.0, 0.0), Vec3::new(500.0, -500.0, 0.0), Vec3::new(500.0, 500.0, 0.0));
        collider.add_triangle(Vec3::new(-500.0, -500.0, 0.0), Vec3::new(500.0, 500.0, 0.0), Vec3::new(-500.0, 500.0, 0.0));
        let raider = ActorInstance {
            form_id: 0xF100, base_id: 0xF101, race_id: None, name: "Raider".into(), edid: "Raider".into(),
            is_creature: false, is_female: false, services: 0, max_hp: 80.0, attack_damage: 10.0, dt: 2.0,
            has_ranged_weapon: true, equipped_weapon_id: None, initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform { translation: Vec3::new(0.0, 240.0, 0.0), rotation: Mat3::IDENTITY, scale: 1.0 },
            local_aabb: Aabb { min: Vec3::new(-20.0, -20.0, 0.0), max: Vec3::new(20.0, 20.0, 120.0) },
            local_height: 120.0,
            aabb: Aabb { min: Vec3::new(-20.0, 220.0, 0.0), max: Vec3::new(20.0, 260.0, 120.0) },
            triangle_count: 0, phase: 0.0, batches: Vec::new(), skin_rig: None,
        };
        let scene = Scene {
            name: "Test".into(), display_name: "Test".into(), cell_form_id: None, cell_owner_id: None, encounter_zone_id: None, acoustic_space_id: None, is_interior: false,
            sun_dir: Vec3::Z, sun_color: [1.0; 3], ambient_color: [0.5; 3], sky_color: [0.5; 3], ground_color: [0.3; 3],
            fog_color: [0.5; 3], fog_near: 1000.0, fog_far: 5000.0, batches: Vec::new(), point_lights: Vec::new(),
            doors: Vec::new(), actors: vec![raider], world_items: Vec::new(), containers: Vec::new(), activators: Vec::new(),
            terminals: Vec::new(), furniture: Vec::new(), target_bottles: Vec::new(), navmeshes: Vec::new(), markers: Vec::new(),
            triggers: Vec::new(), sound_emitters: Vec::new(), grass_patches: Vec::new(), particle_emitters: Vec::new(), placed_explosives: Vec::new(), building_footprints: Vec::new(), water: None, extra_water_planes: Vec::new(), swing_doors: Vec::new(), collider,
            default_camera: CameraSpawn { pos: Vec3::new(0.0, 0.0, 100.0), yaw_deg: 0.0, pitch_deg: 0.0 },
            stats: SceneStats::default(),
        };
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut projs = vec![spawn_projectile_from_esm(&esm, &esm.projectiles[&0x4001], Some(0x7001), Vec3::new(0.0, 0.0, 80.0), Vec3::new(0.0, 1.0, -0.05), 35.0, false, true, None)];
        let mut exploded = false;
        for _ in 0..80 {
            let imps = step_active_projectiles(0.02, &mut projs, &esm, &scene, &scene.actors, &mut runtimes, &mut rpg);
            if imps.iter().any(|e| e.exploded && !e.hits.is_empty()) {
                exploded = true;
                break;
            }
        }
        assert!(exploded, "PROJ/EXPL must impact & splash raider");
        assert!(runtimes[0].hp < 80.0);

        // A direct surface impact must remember the launch weapon, even if
        // the weapon slot changed before the projectile reached the wall.
        let mut scene = scene;
        scene.collider.add_triangle_tagged(
            Vec3::new(-125., 100., 10.), Vec3::new(125., 100., 10.),
            Vec3::new(0., 100., 190.), 8, 0x5001,
        );
        let origin = Vec3::new(0., 0., 80.);
        let mut projectile = spawn_projectile_from_esm(&esm, &esm.projectiles[&0x4001],
            Some(0x7001), origin, Vec3::Y, 35., false, true, None);
        projectile.vel = Vec3::Y.scale(2400.);
        projectile.gravity = 0.;
        projectile.explosion_radius = 0.;
        let mut active = vec![projectile];
        rpg.equipped_weapon = None;
        let hp = runtimes[0].hp;
        let impact = step_active_projectiles(0.05, &mut active, &esm, &scene, &scene.actors, &mut runtimes, &mut rpg);
        assert_eq!(impact.len(), 1);
        assert!(active.is_empty() && impact[0].hits.is_empty());
        assert_eq!(impact[0].object_hit, Some(ObjectHit {
            reference: 0x5001, attacker: crate::script::PLAYER_REF_ID, weapon: Some(0x7001), damage: 35.,
        }));
        let shot = crate::rpg::fire_hitscan_shot_with_esm(origin, Vec3::Y, 35., 600., false,
            Some(&esm), &scene, &mut runtimes, &mut rpg);
        let crate::rpg::ShotOutcome::Miss { surface: Some(hit), damage, .. } = shot else {
            panic!("the wall must intercept a hitscan shot before it reaches the actor");
        };
        assert_eq!(hit.reference, Some(0x5001));
        assert!((damage - 35.).abs() < 0.001);
        assert_eq!(runtimes[0].hp, hp);

        // WeatherEngine blending & ForceWeather / ReleaseWeatherOverride
        let mut we = WeatherEngine::from_esm(&esm);
        let c0 = we.sample(&esm, 14.0).unwrap();
        assert!(!c0.is_dust_storm);
        we.sync_from_rpg(Some(0x8002));
        for _ in 0..30 { we.step(0.2); }
        let d0 = we.sample(&esm, 14.0).unwrap();
        assert!(d0.is_dust_storm && d0.fog_far < c0.fog_far);
        assert_eq!(we.is_raining(&esm), Some(false));
        let mut rainy = esm.weathers[&0x8002].clone();
        rainy.form_id = 0x8003;
        rainy.precip_flags = 0x84;
        esm.weathers.insert(0x8003, rainy);
        we.force_weather(0x8003, false);
        assert_eq!(we.is_raining(&esm), Some(false));
        we.step(0.1);
        assert_eq!(we.is_raining(&esm), None);
        we.force_weather(0x8003, true);
        assert_eq!(we.is_raining(&esm), Some(true));
        we.force_weather(0x8004, true);
        assert_eq!(we.is_raining(&esm), None);
        we.sync_from_rpg(None);
        for _ in 0..30 { we.step(0.2); }
        assert!(!we.sample(&esm, 14.0).unwrap().is_dust_storm);

        // SaveData v6 lossless roundtrip
        rpg.rads = 240.0;
        rpg.forced_weather_id = Some(0x8002);
        rpg.limb_conditions[Limb::LeftLeg.index()] = 0.0;
        let sd = SaveData::from_runtime("Goodsprings", "WastelandNV", [0.0; 3], 0.0, 0.0, true, 14.0, &rpg);
        assert_eq!(sd.version, SAVE_FORMAT_VERSION);
        let dec = SaveData::from_json(&sd.to_json()).unwrap().into_rpg_state(&esm);
        assert!((dec.rads - 240.0).abs() < 0.2);
        assert_eq!(dec.forced_weather_id, Some(0x8002));
        assert!(dec.limb_conditions[Limb::LeftLeg.index()] <= 0.1);
    }
}
