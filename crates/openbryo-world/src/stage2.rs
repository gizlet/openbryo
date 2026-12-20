//! Generic Engine Stage 2 Subsystems (PR #23):
//! 1. Real ESM Weapon Mod Installation (`IMOD` + `WEAP::WMI1..3` + `WEAP::DNAM[140..164]`)
//! 2. Real ESM Special Ammo Types (`AMEF` + `AMMO::DAT2`/`ONAM`/`QNAM`/`RCIL` + Live Swapping)
//! 3. Generic Faction Armor Disguise (`ARMO::SCRI` + `FLST` + `FACT::XNAM` + Sniffer/Guard Blow-Cover)
//! 4. Native Hardcore Mode Survival Engine (`GMST` rates, `H2O`/`FOD`/`SLP` 0..=1000 tiers,
//!    ESM stage `SPEL` debuffs, gradual Stimpak HoT, ammo carry weight, Doctor's Bag limb heal)

use std::collections::HashSet;

use openbryo_formats::esm::{
    AmmoRecord, EsmIndex, WeaponRecord, WEAP_MOD_DECREASE_EQUIP_TIME, WEAP_MOD_DECREASE_SPREAD,
    WEAP_MOD_DECREASE_WEIGHT, WEAP_MOD_INCREASE_CLIP, WEAP_MOD_INCREASE_DAMAGE,
    WEAP_MOD_INCREASE_FIRE_RATE, WEAP_MOD_INCREASE_MAX_COND, WEAP_MOD_INCREASE_PROJ_SPEED,
    WEAP_MOD_INCREASE_ZOOM, WEAP_MOD_REGENERATE_AMMO, WEAP_MOD_REGENERATE_AMMO_ALT,
    WEAP_MOD_SILENCE, WEAP_MOD_SPLIT_BEAM, WEAP_MOD_VATS_BONUS,
};
use openbryo_formats::math::Vec3;

use crate::actors::ActorInstance;
use crate::layer3::ActorStatModifiers;
use crate::rpg::{actor_perception, compute_damage, ActorAiState, ActorRuntime, RpgState};
use crate::scene::Scene;

// ============================================================================
// 1. Real ESM Weapon Mod Engine (`IMOD` + `WEAP::WMI1..3` + `DNAM`)
// ============================================================================

/// Live effective weapon parameters after applying installed `IMOD` modifications (`WMI1..3`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectiveWeaponStats {
    pub base_damage: f32,
    pub clip_size: u32,
    pub min_spread: f32,
    pub spread: f32,
    pub weight: f32,
    pub anim_mult: f32,
    pub fire_cooldown_secs: f32,
    pub max_condition_hp: f32,
    pub projectile_speed_mult: f32,
    pub split_beam_count: u32,
    pub zoom_fov_deg: Option<f32>,
    pub is_silenced: bool,
    pub regenerates_ammo: bool,
    pub equip_time_mult: f32,
    pub vats_hit_bonus: f32,
    pub installed_count: usize,
}

/// Slot descriptor for the Pip-Boy / Weapon Mod Overlay (`WMI1..3`).
#[derive(Clone, Debug, PartialEq)]
pub struct WeaponModSlotInfo {
    pub slot_index: usize,
    pub imod_id: u32,
    pub name: String,
    pub desc: String,
    pub effect_code: u32,
    pub effect_value: f32,
    pub effect_summary_en: String,
    pub effect_summary_zh: String,
    pub installed: bool,
    pub owned_count: u32,
}

/// Outcome returned when installing an `IMOD` onto a weapon.
#[derive(Clone, Debug, PartialEq)]
pub struct WeaponModInstallOutcome {
    pub weapon_id: u32,
    pub weapon_name: String,
    pub imod_id: u32,
    pub imod_name: String,
    pub slot_index: usize,
    pub effect_code: u32,
    pub effect_value: f32,
    pub before: EffectiveWeaponStats,
    pub after: EffectiveWeaponStats,
}

/// Human-readable EN/ZH description of a single `WEAP::DNAM` weapon mod effect code.
pub fn weapon_mod_effect_label(code: u32, val: f32, is_zh: bool) -> String {
    match code {
        WEAP_MOD_INCREASE_DAMAGE => {
            if is_zh {
                format!("伤害 +{:.0}", val)
            } else {
                format!("Damage +{:.0}", val)
            }
        }
        WEAP_MOD_INCREASE_CLIP => {
            if is_zh {
                format!("弹匣容量 +{:.0}", val)
            } else {
                format!("Clip Capacity +{:.0}", val)
            }
        }
        WEAP_MOD_DECREASE_SPREAD => {
            if is_zh {
                format!("散布 -{:.2}", val)
            } else {
                format!("Spread -{:.2}", val)
            }
        }
        WEAP_MOD_DECREASE_WEIGHT => {
            if is_zh {
                format!("重量 -{:.1} lb", val)
            } else {
                format!("Weight -{:.1} lb", val)
            }
        }
        WEAP_MOD_REGENERATE_AMMO | WEAP_MOD_REGENERATE_AMMO_ALT => {
            if is_zh {
                "弹药回收 (1/4 返还)".into()
            } else {
                "Ammo Recycler (1/4 refund)".into()
            }
        }
        WEAP_MOD_DECREASE_EQUIP_TIME => {
            if is_zh {
                "拔枪速度提升".into()
            } else {
                "Faster Equip Time".into()
            }
        }
        WEAP_MOD_INCREASE_FIRE_RATE => {
            let pct = (val * 100.0).round();
            if is_zh {
                format!("射速 +{:.0}%", pct)
            } else {
                format!("Fire Rate +{:.0}%", pct)
            }
        }
        WEAP_MOD_INCREASE_PROJ_SPEED => {
            if is_zh {
                format!("弹速/射程 {:.1}x", val.max(1.0))
            } else {
                format!("Proj. Speed {:.1}x", val.max(1.0))
            }
        }
        WEAP_MOD_INCREASE_MAX_COND => {
            if is_zh {
                format!("最大耐久 +{:.0}", val)
            } else {
                format!("Max Condition +{:.0}", val)
            }
        }
        WEAP_MOD_SILENCE => {
            if is_zh {
                "消音 (大幅降低潜行枪声)".into()
            } else {
                "Silenced (Stealth Acoustic)".into()
            }
        }
        WEAP_MOD_SPLIT_BEAM => {
            if is_zh {
                format!("分光束 (+{:.0} 束)", val.max(1.0))
            } else {
                format!("Split Beam (+{:.0} beams)", val.max(1.0))
            }
        }
        WEAP_MOD_VATS_BONUS => {
            if is_zh {
                format!("V.A.T.S. 命中 +{:.0}%", val)
            } else {
                format!("V.A.T.S. Hit +{:.0}%", val)
            }
        }
        WEAP_MOD_INCREASE_ZOOM => {
            if is_zh {
                format!("瞄准镜缩放 ({:.0}° FOV)", val.clamp(12.0, 45.0))
            } else {
                format!("Scope Zoom ({:.0}° FOV)", val.clamp(12.0, 45.0))
            }
        }
        _ => {
            if is_zh {
                "武器改装".into()
            } else {
                "Weapon Mod".into()
            }
        }
    }
}

/// Compute effective weapon statistics for `weap` given a slice of installed `IMOD` FormIDs.
pub fn compute_weapon_stats_with_mods(
    weap: &WeaponRecord,
    installed_mods: &[u32],
) -> EffectiveWeaponStats {
    let mut base_damage = weap.base_damage as f32;
    let mut clip_size = (weap.clip_size as u32).max(if weap.is_melee() { 0 } else { 1 });
    let mut min_spread = weap.min_spread.max(0.0);
    let mut spread = weap.spread.max(0.0);
    let mut weight = weap.weight.max(0.0);
    let mut anim_mult = weap.anim_mult.clamp(0.4, 3.0);
    let mut max_condition_hp = weap.health.max(1) as f32;
    let mut projectile_speed_mult = 1.0f32;
    let mut split_beam_count = 1u32;
    let mut zoom_fov_deg: Option<f32> = None;
    let mut is_silenced = false;
    let mut regenerates_ammo = false;
    let mut equip_time_mult = 1.0f32;
    let mut vats_hit_bonus = 0.0f32;
    let mut installed_count = 0usize;

    for slot in 0..3 {
        let Some(slot_imod) = weap.mod_ids[slot] else {
            continue;
        };
        if !installed_mods.contains(&slot_imod) {
            continue;
        }
        installed_count += 1;
        let (code, val) = weap.mod_effects[slot];
        match code {
            WEAP_MOD_INCREASE_DAMAGE => {
                base_damage = (base_damage + val).max(0.0);
            }
            WEAP_MOD_INCREASE_CLIP => {
                clip_size = ((clip_size as f32) + val).round().max(1.0) as u32;
            }
            WEAP_MOD_DECREASE_SPREAD => {
                min_spread = (min_spread - val.abs()).max(0.0);
                spread = (spread * (1.0 - (val.abs() * 0.5).clamp(0.0, 0.70))).max(0.0);
            }
            WEAP_MOD_DECREASE_WEIGHT => {
                weight = (weight - val.abs()).max(0.5);
            }
            WEAP_MOD_REGENERATE_AMMO | WEAP_MOD_REGENERATE_AMMO_ALT => {
                regenerates_ammo = true;
            }
            WEAP_MOD_DECREASE_EQUIP_TIME => {
                equip_time_mult *= (1.0 - val.clamp(0.05, 0.60)).clamp(0.4, 1.0);
            }
            WEAP_MOD_INCREASE_FIRE_RATE => {
                anim_mult = (anim_mult * (1.0 + val.clamp(0.0, 2.0))).clamp(0.4, 5.0);
            }
            WEAP_MOD_INCREASE_PROJ_SPEED => {
                projectile_speed_mult *= val.clamp(1.0, 4.0);
            }
            WEAP_MOD_INCREASE_MAX_COND => {
                max_condition_hp += val.max(0.0);
            }
            WEAP_MOD_SILENCE => {
                is_silenced = true;
            }
            WEAP_MOD_SPLIT_BEAM => {
                let extra = val.round().max(1.0) as u32;
                split_beam_count = split_beam_count.saturating_add(extra);
                // Beam Splitter adds ~30% total damage spread across beams (authentic FNV)
                base_damage *= 1.30;
            }
            WEAP_MOD_VATS_BONUS => {
                vats_hit_bonus += val.clamp(0.0, 50.0);
            }
            WEAP_MOD_INCREASE_ZOOM => {
                let fov = if val > 1.0 && val < 60.0 {
                    val
                } else {
                    20.0
                };
                zoom_fov_deg = Some(match zoom_fov_deg {
                    Some(prev) => prev.min(fov),
                    None => fov,
                });
            }
            _ => {}
        }
    }

    // Authored rates already describe the base animation. Only scale by the installed mod delta.
    let fire_cooldown_secs = crate::combat::refire_interval(weap)
        * weap.anim_mult.clamp(0.4, 3.0) / anim_mult;

    EffectiveWeaponStats {
        base_damage,
        clip_size,
        min_spread,
        spread,
        weight,
        anim_mult,
        fire_cooldown_secs,
        max_condition_hp,
        projectile_speed_mult,
        split_beam_count,
        zoom_fov_deg,
        is_silenced,
        regenerates_ammo,
        equip_time_mult,
        vats_hit_bonus,
        installed_count,
    }
}

/// Compute live effective stats for `weapon_id` including all mods installed in `rpg`.
pub fn compute_effective_weapon_stats(
    esm: &EsmIndex,
    rpg: &RpgState,
    weapon_id: u32,
) -> Option<EffectiveWeaponStats> {
    let weap = esm.weapons.get(&weapon_id)?;
    let installed = rpg
        .installed_weapon_mods
        .get(&weapon_id)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    Some(compute_weapon_stats_with_mods(weap, installed))
}

/// Enumerate all ESM `WMI1..3` modification slots for `weapon_id` along with ownership/install status.
pub fn weapon_mod_slots(
    esm: &EsmIndex,
    rpg: &RpgState,
    weapon_id: u32,
) -> Vec<WeaponModSlotInfo> {
    let Some(weap) = esm.weapons.get(&weapon_id) else {
        return Vec::new();
    };
    let installed = rpg
        .installed_weapon_mods
        .get(&weapon_id)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    let mut slots = Vec::new();
    for slot_index in 0..3 {
        let Some(imod_id) = weap.mod_ids[slot_index] else {
            continue;
        };
        let (name, desc) = esm
            .item_mods
            .get(&imod_id)
            .map(|im| {
                let n = if !im.full_name.trim().is_empty() {
                    im.full_name.clone()
                } else {
                    im.edid.clone()
                };
                (n, im.desc.clone())
            })
            .unwrap_or_else(|| (format!("Mod 0x{imod_id:08x}"), String::new()));
        let (effect_code, effect_value) = weap.mod_effects[slot_index];
        slots.push(WeaponModSlotInfo {
            slot_index,
            imod_id,
            name,
            desc,
            effect_code,
            effect_value,
            effect_summary_en: weapon_mod_effect_label(effect_code, effect_value, false),
            effect_summary_zh: weapon_mod_effect_label(effect_code, effect_value, true),
            installed: installed.contains(&imod_id),
            owned_count: rpg.item_count(imod_id),
        });
    }
    slots
}

/// Returns `true` when `weapon_id` has at least one ESM `WMI1..3` mod slot.
pub fn weapon_is_moddable(esm: &EsmIndex, weapon_id: u32) -> bool {
    esm.weapons
        .get(&weapon_id)
        .map(|w| w.mod_ids.iter().any(|m| m.is_some()))
        .unwrap_or(false)
}

/// Returns `true` when player owns at least one compatible uninstalled `IMOD` for `weapon_id`.
pub fn has_installable_weapon_mod(esm: &EsmIndex, rpg: &RpgState, weapon_id: u32) -> bool {
    weapon_mod_slots(esm, rpg, weapon_id)
        .iter()
        .any(|s| !s.installed && s.owned_count > 0)
}

/// Install a compatible `IMOD` from player inventory onto `weapon_id` (permanent Bethesda upgrade).
pub fn install_weapon_mod(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    weapon_id: u32,
    imod_id: u32,
) -> Result<WeaponModInstallOutcome, String> {
    let Some(weap) = esm.weapons.get(&weapon_id) else {
        return Err("Unknown weapon".into());
    };
    if rpg.item_count(weapon_id) == 0 && rpg.equipped_weapon != Some(weapon_id) {
        return Err("Weapon not in inventory".into());
    }
    let Some(slot_index) = weap.mod_ids.iter().position(|&m| m == Some(imod_id)) else {
        return Err("Mod is not compatible with this weapon".into());
    };
    let already_installed = rpg
        .installed_weapon_mods
        .get(&weapon_id)
        .map(|v| v.contains(&imod_id))
        .unwrap_or(false);
    if already_installed {
        return Err("Mod is already installed".into());
    }
    if rpg.item_count(imod_id) == 0 {
        return Err("Mod not found in inventory".into());
    }

    let before = compute_effective_weapon_stats(esm, rpg, weapon_id)
        .ok_or_else(|| "Unable to compute weapon stats".to_string())?;
    if !rpg.remove_item(imod_id, 1) {
        return Err("Failed to consume mod from inventory".into());
    }
    let entry = rpg.installed_weapon_mods.entry(weapon_id).or_default();
    if entry.len() < 3 && !entry.contains(&imod_id) {
        entry.push(imod_id);
    }
    let after = compute_effective_weapon_stats(esm, rpg, weapon_id)
        .ok_or_else(|| "Unable to compute updated weapon stats".to_string())?;
    let (effect_code, effect_value) = weap.mod_effects[slot_index];

    Ok(WeaponModInstallOutcome {
        weapon_id,
        weapon_name: esm.item_display_name(weapon_id),
        imod_id,
        imod_name: esm.item_display_name(imod_id),
        slot_index,
        effect_code,
        effect_value,
        before,
        after,
    })
}

/// Acoustic gunfire sound level (`0..=100`) fed into Stage-1 Stealth detection:
/// silenced firearms drop dramatically (`82.0 -> 14.0`)!
pub fn weapon_fire_noise_level(
    esm: &EsmIndex,
    rpg: &RpgState,
    weapon_id: Option<u32>,
    is_melee: bool,
) -> f32 {
    if is_melee {
        return 22.0;
    }
    if let Some(wid) = weapon_id {
        if compute_effective_weapon_stats(esm, rpg, wid)
            .map(|s| s.is_silenced)
            .unwrap_or(false)
        {
            return 14.0;
        }
    }
    82.0
}

// ============================================================================
// 2. Real ESM Special Ammo Engine (`AMEF` + `AMMO::RCIL` + Live Swapping)
// ============================================================================

/// Combined combat modifiers derived from an `AMMO` record's `RCIL` `AMEF` effects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AmmoCombatModifiers {
    pub damage_mult: f32,
    pub damage_add: f32,
    pub dr_mult: f32,
    pub dr_add: f32,
    pub dt_mult: f32,
    pub dt_add: f32,
    pub spread_mult: f32,
    pub spread_add: f32,
    pub condition_wear_mult: f32,
    pub fatigue_damage: f32,
}

impl Default for AmmoCombatModifiers {
    fn default() -> Self {
        Self {
            damage_mult: 1.0,
            damage_add: 0.0,
            dr_mult: 1.0,
            dr_add: 0.0,
            dt_mult: 1.0,
            dt_add: 0.0,
            spread_mult: 1.0,
            spread_add: 0.0,
            condition_wear_mult: 1.0,
            fatigue_damage: 0.0,
        }
    }
}

/// Result returned when cycling or selecting an active ammo variant for the equipped weapon.
#[derive(Clone, Debug, PartialEq)]
pub struct AmmoSwapOutcome {
    pub weapon_id: u32,
    pub ammo_id: u32,
    pub full_name: String,
    pub short_name: String,
    pub abbr: String,
    pub loaded_in_clip: u32,
    pub reserve: u32,
    pub modifiers: AmmoCombatModifiers,
}

/// Evaluate all `AMEF` records attached via `RCIL` to `ammo_id`.
pub fn compute_ammo_combat_modifiers(esm: &EsmIndex, ammo_id: u32) -> AmmoCombatModifiers {
    let mut mods = AmmoCombatModifiers::default();
    let Some(ammo) = esm.ammos.get(&ammo_id) else {
        return mods;
    };
    for &amef_id in &ammo.ammo_effect_ids {
        let Some(ef) = esm.ammo_effects.get(&amef_id) else {
            continue;
        };
        if !ef.value.is_finite() {
            continue;
        }
        match ef.type_code {
            0 => match ef.operation {
                0 => mods.damage_add += ef.value,
                1 => mods.damage_mult *= ef.value.clamp(0.05, 5.0),
                2 => mods.damage_add -= ef.value,
                _ => {}
            },
            1 => match ef.operation {
                0 => mods.dr_add += ef.value,
                1 => mods.dr_mult *= ef.value.clamp(0.0, 5.0),
                2 => mods.dr_add -= ef.value,
                _ => {}
            },
            2 => match ef.operation {
                0 => mods.dt_add += ef.value,
                1 => mods.dt_mult *= ef.value.clamp(0.0, 6.0),
                2 => mods.dt_add -= ef.value,
                _ => {}
            },
            3 => match ef.operation {
                0 => mods.spread_add += ef.value,
                1 => mods.spread_mult *= ef.value.clamp(0.1, 4.0),
                2 => mods.spread_add -= ef.value,
                _ => {}
            },
            4 => match ef.operation {
                0 => mods.condition_wear_mult = (mods.condition_wear_mult + ef.value).clamp(0.1, 6.0),
                1 => mods.condition_wear_mult = (mods.condition_wear_mult * ef.value).clamp(0.1, 6.0),
                2 => mods.condition_wear_mult = (mods.condition_wear_mult - ef.value).clamp(0.1, 6.0),
                _ => {}
            },
            5 => match ef.operation {
                0 => mods.fatigue_damage += ef.value.max(0.0),
                1 => mods.fatigue_damage *= ef.value.max(0.0),
                2 => mods.fatigue_damage = (mods.fatigue_damage - ef.value).max(0.0),
                _ => {}
            },
            _ => {}
        }
    }
    mods
}

/// Authentic Fallout: New Vegas combat damage equation with `AMEF` damage & DT modifiers:
/// - `mod_dmg = max(0.0, base_dmg * ammo.damage_mult + ammo.damage_add)`
/// - `eff_dt  = max(0.0, target_dt * ammo.dt_mult + ammo.dt_add)`
/// - `final   = compute_damage(mod_dmg, eff_dt, headshot)`
pub fn compute_damage_with_ammo(
    base_dmg: f32,
    target_dt: f32,
    headshot: bool,
    ammo_mods: &AmmoCombatModifiers,
) -> f32 {
    let (damage, dt) = ammo_mods.adjusted(base_dmg, target_dt);
    compute_damage(damage, dt, headshot)
}

impl AmmoCombatModifiers {
    pub(crate) fn adjusted(&self, damage: f32, dt: f32) -> (f32, f32) {
        ((damage * self.damage_mult + self.damage_add).max(0.0), (dt * self.dt_mult + self.dt_add).max(0.0))
    }
}

/// Concise bottom-right HUD badge for an `AMMO` record (prefers `ONAM`, e.g. `"5.56mm AP"`, `"9mm +P"`).
pub fn ammo_short_badge(ammo: &AmmoRecord) -> String {
    if !ammo.short_name.trim().is_empty() {
        ammo.short_name.clone()
    } else if !ammo.abbr.trim().is_empty() {
        ammo.abbr.clone()
    } else if !ammo.full_name.trim().is_empty() {
        ammo.full_name.clone()
    } else {
        ammo.edid.clone()
    }
}

/// Human-readable summary of non-default `AMEF` modifiers for HUD toasts and Pip-Boy item details.
pub fn ammo_modifiers_summary(mods: &AmmoCombatModifiers, is_zh: bool) -> String {
    let mut parts = Vec::new();
    if (mods.damage_mult - 1.0).abs() > 0.01 {
        parts.push(if is_zh {
            format!("伤害 {:.2}x", mods.damage_mult)
        } else {
            format!("DMG {:.2}x", mods.damage_mult)
        });
    }
    if mods.damage_add.abs() > 0.1 {
        parts.push(if is_zh {
            format!("伤害 {:+.0}", mods.damage_add)
        } else {
            format!("DMG {:+.0}", mods.damage_add)
        });
    }
    if (mods.dt_mult - 1.0).abs() > 0.01 {
        parts.push(if is_zh {
            format!("目标DT {:.1}x", mods.dt_mult)
        } else {
            format!("Target DT {:.1}x", mods.dt_mult)
        });
    }
    if mods.dt_add.abs() > 0.1 {
        parts.push(if is_zh {
            format!("穿甲 {:+.0} DT", mods.dt_add)
        } else {
            format!("DT {:+.0}", mods.dt_add)
        });
    }
    if (mods.spread_mult - 1.0).abs() > 0.01 {
        parts.push(if is_zh {
            format!("散布 {:.2}x", mods.spread_mult)
        } else {
            format!("Spread {:.2}x", mods.spread_mult)
        });
    }
    if (mods.condition_wear_mult - 1.0).abs() > 0.01 {
        parts.push(if is_zh {
            format!("损耗 {:.2}x", mods.condition_wear_mult)
        } else {
            format!("Wear {:.2}x", mods.condition_wear_mult)
        });
    }
    if mods.fatigue_damage > 0.5 {
        parts.push(if is_zh {
            format!("击晕 +{:.0}", mods.fatigue_damage)
        } else {
            format!("Fatigue +{:.0}", mods.fatigue_damage)
        });
    }
    parts.join(", ")
}

// ============================================================================
// 3. Generic Faction Armor Disguise System (`ARMO` + `FLST` + `FACT::XNAM`)
// ============================================================================

/// Close-range distance (world units) within which a guard/officer/sniffer sees through a disguise.
pub const DISGUISE_DETECTOR_RADIUS: f32 = 450.0;

/// Resolved ESM disguise affiliation for a faction armor piece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisguiseFactionInfo {
    pub armor_id: u32,
    pub faction_id: u32,
    pub armor_faction_id: Option<u32>,
    pub enemy_armor_faction_id: Option<u32>,
    pub sniffer_faction_id: Option<u32>,
    pub faction_name_en: String,
    pub faction_name_zh: String,
}

/// Event emitted when equipping or unequipping a faction disguise armor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisguiseChangeEvent {
    Entered {
        faction_id: u32,
        name_en: String,
        name_zh: String,
    },
    Exited {
        faction_id: u32,
        name_en: String,
        name_zh: String,
    },
}

impl DisguiseChangeEvent {
    pub fn toast(&self, is_zh: bool) -> String {
        match self {
            Self::Entered {
                name_en, name_zh, ..
            } => {
                if is_zh {
                    format!("你现在伪装成了「{name_zh}」成员。")
                } else {
                    format!("You are now dressed as a member of {name_en}.")
                }
            }
            Self::Exited {
                name_en, name_zh, ..
            } => {
                if is_zh {
                    format!("你不再伪装成「{name_zh}」成员。")
                } else {
                    format!("You are no longer dressed as a member of {name_en}.")
                }
            }
        }
    }
}

/// Reaction outcome of an actor toward a disguised Courier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisguiseReaction {
    Unaffected,
    DisguisedFriendly,
    DisguisedHostile,
}

/// Event emitted when a close-range guard / officer / sniffer sees through the Courier's disguise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisguiseBlownEvent {
    pub detector_idx: usize,
    pub detector_name: String,
    pub faction_id: u32,
    pub faction_name_en: String,
    pub faction_name_zh: String,
}

impl DisguiseBlownEvent {
    pub fn toast(&self, is_zh: bool) -> String {
        if is_zh {
            format!(
                "{} 识破了你的「{}」伪装！",
                self.detector_name, self.faction_name_zh
            )
        } else {
            format!(
                "{} saw through your {} disguise!",
                self.detector_name, self.faction_name_en
            )
        }
    }
}

/// Extract a canonical lowercase faction stem from a Bethesda `FACT` or `FLST` EDID
/// (e.g. `ArmorPowderGangerFactionNV` -> `"powderganger"`, `NCRFactionNV` -> `"ncr"`).
fn faction_edid_stem(edid: &str) -> String {
    let mut s = edid.to_ascii_lowercase();
    for pref in [
        "factionarmor",
        "armorv",
        "armor",
        "vnv",
        "nv",
        "v",
    ] {
        if s.starts_with(pref) && s.len() > pref.len() + 2 {
            s = s[pref.len()..].to_string();
        }
    }
    for suf in [
        "outfitwarningscript",
        "factionoutfitwarningscript",
        "armorlist",
        "list",
        "snifferfaction",
        "factionnvenemy",
        "factionenemy",
        "factionnv",
        "faction",
        "enemy",
    ] {
        if s.ends_with(suf) && s.len() > suf.len() + 1 {
            s.truncate(s.len() - suf.len());
        }
    }
    // Normalize common Bethesda variants (`powdergang` == `powderganger`, `bos` == `brotherhoodsteel`, `khan` == `greatkhans`)
    match s.as_str() {
        "powdergang" | "goodspringspowdergang" | "ncrcfpowderganger" => "powderganger".into(),
        "bos" | "brotherhood" => "brotherhoodsteel".into(),
        "khan" | "greatkhan" => "greatkhans".into(),
        "legion" => "caesarslegion".into(),
        _ => s,
    }
}

/// Resolve clean bilingual `(en, zh)` display names for a `FACT` FormID from ESM `FACT::FULL` & `REPU::FULL`.
fn resolve_faction_display_names(esm: &EsmIndex, faction_id: u32) -> (String, String) {
    let edid = esm
        .faction_records
        .get(&faction_id)
        .map(|f| f.edid.as_str())
        .or_else(|| esm.factions.get(&faction_id).map(|s| s.as_str()))
        .unwrap_or("");
    let stem = faction_edid_stem(edid);
    let rec_full = esm
        .faction_records
        .get(&faction_id)
        .map(|f| f.full_name.trim())
        .unwrap_or("");

    // Check matching `REPU` record (often has cleaner localized faction names like `火药帮` / `新加州共和国`!)
    let repu_name = esm
        .reputations
        .values()
        .find(|r| {
            let rl = r.edid.to_ascii_lowercase();
            !stem.is_empty()
                && (rl.contains(&stem)
                    || (stem == "brotherhoodsteel" && rl.contains("brotherhood"))
                    || (stem == "caesarslegion" && rl.contains("legion")))
        })
        .map(|r| r.full_name.trim().to_string())
        .filter(|s| !s.is_empty());

    let (fallback_en, fallback_zh) = match stem.as_str() {
        "powderganger" => ("Powder Gangers", "火药帮"),
        "ncr" => ("NCR", "新加州共和国"),
        "caesarslegion" => ("Caesar's Legion", "凯撒军团"),
        "brotherhoodsteel" => ("Brotherhood of Steel", "钢铁兄弟会"),
        "greatkhans" => ("Great Khans", "大汗帮"),
        "whiteglovesociety" => ("White Glove Society", "白手套协会"),
        _ => ("", ""),
    };

    let clean_full = if !rec_full.is_empty() && !rec_full.eq_ignore_ascii_case(edid) {
        Some(rec_full.to_string())
    } else {
        None
    };

    let name_en = if !fallback_en.is_empty() {
        fallback_en.to_string()
    } else if let Some(ref f) = clean_full {
        if f.is_ascii() {
            f.clone()
        } else if let Some(ref r) = repu_name {
            r.clone()
        } else {
            f.clone()
        }
    } else if let Some(ref r) = repu_name {
        r.clone()
    } else if !edid.is_empty() {
        edid.to_string()
    } else {
        format!("Faction 0x{faction_id:08x}")
    };

    let name_zh = if let Some(ref r) = repu_name {
        if crate::identity::has_non_ascii(r) {
            r.clone()
        } else if let Some(ref f) = clean_full {
            if crate::identity::has_non_ascii(f) {
                f.clone()
            } else if !fallback_zh.is_empty() {
                fallback_zh.to_string()
            } else {
                r.clone()
            }
        } else if !fallback_zh.is_empty() {
            fallback_zh.to_string()
        } else {
            r.clone()
        }
    } else if let Some(ref f) = clean_full {
        if crate::identity::has_non_ascii(f) {
            f.clone()
        } else if !fallback_zh.is_empty() {
            fallback_zh.to_string()
        } else {
            f.clone()
        }
    } else if !fallback_zh.is_empty() {
        fallback_zh.to_string()
    } else {
        name_en.clone()
    };

    (name_en, name_zh)
}

/// Resolve a faction disguise affiliation 100% generically from `FalloutNV.esm`:
/// 1. Checks `ARMO::SCRI` (falling back to `base_objects[armor_id].script_id` for Pack v13 compat)
///    and inspects the script's `SCRO` refs for `Armor*Faction` & `Armor*Faction*Enemy` `FACT` records.
/// 2. Checks `FLST` form lists whose EDID names a faction armor list (e.g. `FactionArmor*List`).
/// 3. Links the canonical `FACT` record and its paired `*SnifferFaction` watchdog faction!
pub fn resolve_armor_disguise(esm: &EsmIndex, armor_id: u32) -> Option<DisguiseFactionInfo> {
    let script_id = esm
        .armors
        .get(&armor_id)
        .and_then(|a| a.script_id)
        .or_else(|| esm.base_objects.get(&armor_id).and_then(|b| b.script_id));

    let mut armor_faction_id: Option<u32> = None;
    let mut enemy_armor_faction_id: Option<u32> = None;
    let mut canonical_faction_id: Option<u32> = None;

    // Strategy 1: Official FNV `ARMO::SCRI` (`*OutfitWarningScript` -> `Armor*Faction` `SCRO` refs)
    if let Some(sid) = script_id {
        if let Some(sc) = esm.scripts.get(&sid) {
            let sc_low = sc.edid.to_ascii_lowercase();
            let is_disguise_script = sc_low.contains("outfit")
                || sc_low.contains("disguise")
                || sc_low.contains("factionarmor");
            if is_disguise_script {
                let sc_stem = faction_edid_stem(&sc.edid);
                // First pass: find the `Armor*Faction*` (non-Enemy) matching the script stem (or first `Armor*Faction*`)
                let mut first_armor_fact = None;
                for &r in &sc.refs {
                    let Some(fedid) = esm.factions.get(&r) else {
                        continue;
                    };
                    let fl = fedid.to_ascii_lowercase();
                    if fl.starts_with("armor") && fl.contains("faction") && !fl.ends_with("enemy") {
                        if first_armor_fact.is_none() {
                            first_armor_fact = Some(r);
                        }
                        if !sc_stem.is_empty() && faction_edid_stem(fedid) == sc_stem {
                            armor_faction_id = Some(r);
                            break;
                        }
                    }
                }
                if armor_faction_id.is_none() {
                    armor_faction_id = first_armor_fact;
                }

                // Match the paired `Armor*Faction*Enemy` in the same script's `SCRO` refs
                if let Some(afid) = armor_faction_id {
                    let target_stem = esm
                        .factions
                        .get(&afid)
                        .map(|s| faction_edid_stem(s))
                        .unwrap_or_default();
                    for &r in &sc.refs {
                        let Some(fedid) = esm.factions.get(&r) else {
                            continue;
                        };
                        let fl = fedid.to_ascii_lowercase();
                        if fl.starts_with("armor")
                            && fl.ends_with("enemy")
                            && faction_edid_stem(fedid) == target_stem
                        {
                            enemy_armor_faction_id = Some(r);
                            break;
                        }
                    }

                    // Derive canonical main `FACT` by stripping `"Armor"` prefix from `Armor<MainFact>`
                    if let Some(af_edid) = esm.factions.get(&afid) {
                        if let Some(stripped) = af_edid
                            .strip_prefix("Armor")
                            .or_else(|| af_edid.strip_prefix("armor"))
                        {
                            if let Some(cid) = esm.find_faction_by_edid(stripped) {
                                canonical_faction_id = Some(cid);
                            }
                        }
                        if canonical_faction_id.is_none() {
                            // Find a non-Armor, non-Sniffer `FACT` with the same stem
                            canonical_faction_id = esm
                                .factions
                                .iter()
                                .find(|(_, e)| {
                                    let el = e.to_ascii_lowercase();
                                    !el.starts_with("armor")
                                        && !el.contains("sniffer")
                                        && !el.ends_with("enemy")
                                        && faction_edid_stem(e) == target_stem
                                })
                                .map(|(&fid, _)| fid);
                        }
                    }
                } else {
                    // Script has direct non-Player FACT reference (e.g. custom/synthetic mod script)
                    for &r in &sc.refs {
                        if let Some(fedid) = esm.factions.get(&r) {
                            if !fedid.eq_ignore_ascii_case("PlayerFaction") {
                                canonical_faction_id = Some(r);
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    // Strategy 2: Generic `FLST` faction armor list lookup (`FactionArmor*List` / `*Disguise*`)
    if canonical_faction_id.is_none() && armor_faction_id.is_none() {
        for flst in esm.form_lists.values() {
            if !flst.entries.contains(&armor_id) {
                continue;
            }
            let fl = flst.edid.to_ascii_lowercase();
            if !(fl.contains("factionarmor") || fl.contains("disguise")) {
                continue;
            }
            let stem = faction_edid_stem(&flst.edid);
            if stem.is_empty() {
                continue;
            }
            if let Some((&fid, _)) = esm.factions.iter().find(|(_, e)| {
                let el = e.to_ascii_lowercase();
                !el.starts_with("armor")
                    && !el.contains("sniffer")
                    && !el.ends_with("enemy")
                    && faction_edid_stem(e) == stem
            }) {
                canonical_faction_id = Some(fid);
                break;
            }
        }
    }

    let faction_id = canonical_faction_id.or(armor_faction_id)?;
    let main_stem = esm
        .factions
        .get(&faction_id)
        .map(|e| faction_edid_stem(e))
        .unwrap_or_default();

    // Locate paired `*SnifferFaction` (Bethesda's guard/watchdog faction that sees through disguises!)
    let sniffer_faction_id = esm
        .factions
        .iter()
        .find(|(&fid, e)| {
            let el = e.to_ascii_lowercase();
            if !el.contains("sniffer") {
                return false;
            }
            if let Some(rec) = esm.faction_records.get(&fid) {
                if rec.reactions.iter().any(|rx| rx.faction_id == faction_id) {
                    return true;
                }
            }
            !main_stem.is_empty() && faction_edid_stem(e) == main_stem
        })
        .map(|(&fid, _)| fid);

    // Also locate paired `Armor*Faction*Enemy` if Strategy 2 was used
    if enemy_armor_faction_id.is_none() && !main_stem.is_empty() {
        enemy_armor_faction_id = esm
            .factions
            .iter()
            .find(|(_, e)| {
                let el = e.to_ascii_lowercase();
                el.starts_with("armor")
                    && el.ends_with("enemy")
                    && faction_edid_stem(e) == main_stem
            })
            .map(|(&fid, _)| fid);
    }

    let (faction_name_en, faction_name_zh) = resolve_faction_display_names(esm, faction_id);
    Some(DisguiseFactionInfo {
        armor_id,
        faction_id,
        armor_faction_id,
        enemy_armor_faction_id,
        sniffer_faction_id,
        faction_name_en,
        faction_name_zh,
    })
}

/// Collect all ESM `SNAM` faction FormIDs attached to `actor` (`NPC_` or `CREA`).
pub fn actor_esm_factions(esm: &EsmIndex, actor: &ActorInstance) -> Vec<u32> {
    if actor.is_creature {
        esm.creatures
            .get(&actor.base_id)
            .map(|c| c.factions.iter().map(|&(fid, _)| fid).collect())
            .unwrap_or_default()
    } else {
        esm.npcs
            .get(&actor.base_id)
            .map(|n| n.factions.iter().map(|&(fid, _)| fid).collect())
            .unwrap_or_default()
    }
}

/// Evaluate how `actor` reacts to the Courier's active faction disguise using real ESM `FACT::XNAM` tables!
pub fn evaluate_disguise_faction_reaction(
    esm: &EsmIndex,
    rpg: &RpgState,
    actor: &ActorInstance,
) -> DisguiseReaction {
    if rpg.disguise_blown {
        return DisguiseReaction::Unaffected;
    }
    let Some(armor_id) = rpg.equipped_armor else {
        return DisguiseReaction::Unaffected;
    };
    let Some(disg) = resolve_armor_disguise(esm, armor_id) else {
        return DisguiseReaction::Unaffected;
    };
    if rpg.active_disguise_faction_id != Some(disg.faction_id) {
        return DisguiseReaction::Unaffected;
    }

    let actor_facts = actor_esm_factions(esm, actor);
    if actor_facts.is_empty() {
        return DisguiseReaction::Unaffected;
    }

    let disg_stem = esm
        .factions
        .get(&disg.faction_id)
        .map(|s| faction_edid_stem(s))
        .unwrap_or_default();

    // 1. Direct membership or ally/friend in `FACT::XNAM` -> DisguisedFriendly!
    for &afid in &actor_facts {
        if afid == disg.faction_id || Some(afid) == disg.armor_faction_id {
            return DisguiseReaction::DisguisedFriendly;
        }
        if let Some(af_edid) = esm.factions.get(&afid) {
            if !disg_stem.is_empty()
                && !af_edid.to_ascii_lowercase().contains("enemy")
                && faction_edid_stem(af_edid) == disg_stem
            {
                return DisguiseReaction::DisguisedFriendly;
            }
        }
        if let Some(frec) = esm.faction_records.get(&disg.faction_id) {
            if frec
                .reactions
                .iter()
                .any(|rx| rx.faction_id == afid && (rx.group_combat_reaction == 2 || rx.group_combat_reaction == 3))
            {
                return DisguiseReaction::DisguisedFriendly;
            }
        }
        if let Some(arec) = esm.faction_records.get(&afid) {
            if arec.reactions.iter().any(|rx| {
                rx.faction_id == disg.faction_id
                    && (rx.group_combat_reaction == 2 || rx.group_combat_reaction == 3)
            }) {
                return DisguiseReaction::DisguisedFriendly;
            }
        }
    }

    // 2. Enemy reaction (`group_combat_reaction == 1`) in `FACT::XNAM` -> DisguisedHostile!
    let mut check_sources = vec![disg.faction_id];
    if let Some(efid) = disg.enemy_armor_faction_id {
        check_sources.push(efid);
    }
    for &afid in &actor_facts {
        for &src in &check_sources {
            if let Some(srec) = esm.faction_records.get(&src) {
                if srec
                    .reactions
                    .iter()
                    .any(|rx| rx.faction_id == afid && rx.group_combat_reaction == 1)
                {
                    return DisguiseReaction::DisguisedHostile;
                }
            }
            if let Some(arec) = esm.faction_records.get(&afid) {
                if arec
                    .reactions
                    .iter()
                    .any(|rx| rx.faction_id == src && rx.group_combat_reaction == 1)
                {
                    return DisguiseReaction::DisguisedHostile;
                }
            }
        }
    }

    DisguiseReaction::Unaffected
}

/// Returns `true` when `actor` is a guard / officer / watchdog capable of seeing through `disg` at close range:
/// - Member of the faction's real ESM `*SnifferFaction` (250+ FNV guards, veteran rangers, centurions, guard dogs), OR
/// - Member of the disguised faction with guard/officer/dog role or high Perception (`>= 7`).
pub fn is_disguise_detector_actor(
    esm: &EsmIndex,
    actor: &ActorInstance,
    disg: &DisguiseFactionInfo,
) -> bool {
    let actor_facts = actor_esm_factions(esm, actor);
    if let Some(snif) = disg.sniffer_faction_id {
        if actor_facts.contains(&snif) {
            return true;
        }
    }
    // Any generic `*SnifferFaction` matching the disguised faction's stem
    let disg_stem = esm
        .factions
        .get(&disg.faction_id)
        .map(|s| faction_edid_stem(s))
        .unwrap_or_default();
    for &afid in &actor_facts {
        if let Some(ed) = esm.factions.get(&afid) {
            if ed.to_ascii_lowercase().contains("sniffer")
                && !disg_stem.is_empty()
                && faction_edid_stem(ed) == disg_stem
            {
                return true;
            }
        }
    }

    let in_disguised_faction = actor_facts.iter().any(|&afid| {
        afid == disg.faction_id
            || esm
                .factions
                .get(&afid)
                .map(|e| !disg_stem.is_empty() && faction_edid_stem(e) == disg_stem)
                .unwrap_or(false)
    });
    if !in_disguised_faction {
        return false;
    }

    let per = actor_perception(Some(esm), actor);
    if per >= 7 {
        return true;
    }
    let id_low = format!("{} {}", actor.edid, actor.name).to_ascii_lowercase();
    let is_guard_role = id_low.contains("guard")
        || id_low.contains("officer")
        || id_low.contains("ranger")
        || id_low.contains("veteran")
        || id_low.contains("centurion")
        || id_low.contains("praetorian")
        || id_low.contains("paladin")
        || id_low.contains("commander")
        || id_low.contains("captain")
        || id_low.contains("warden")
        || id_low.contains("dog")
        || id_low.contains("hound")
        || id_low.contains("boss")
        || id_low.contains("守卫")
        || id_low.contains("军官")
        || id_low.contains("游骑兵");
    is_guard_role && per >= 5
}

/// Apply current faction armor disguise reactions onto living scene actor runtimes,
/// cleanly restoring previously pacified/provoked actors when a disguise ends or is blown.
pub fn sync_scene_disguise_reactions(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
) {
    let mut still_pacified = HashSet::new();
    let mut still_provoked = HashSet::new();

    for (actor, rt) in scene.actors.iter().zip(runtimes.iter_mut()) {
        if !rt.is_alive_active() {
            continue;
        }
        let react = evaluate_disguise_faction_reaction(esm, rpg, actor);
        match react {
            DisguiseReaction::DisguisedFriendly => {
                if rt.hostile {
                    rt.hostile = false;
                    if rt.combat_target == Some(crate::script::PLAYER_REF_ID) {
                        rt.combat_target = None;
                    }
                    if matches!(rt.state, ActorAiState::Chase | ActorAiState::Attack) {
                        rt.state = ActorAiState::Idle;
                    }
                    rpg.disguise_pacified_refs.insert(actor.form_id);
                }
                if rpg.disguise_pacified_refs.contains(&actor.form_id) {
                    still_pacified.insert(actor.form_id);
                }
            }
            DisguiseReaction::DisguisedHostile => {
                if !rt.hostile {
                    rt.hostile = true;
                    rt.combat_target = Some(crate::script::PLAYER_REF_ID);
                    rpg.disguise_provoked_refs.insert(actor.form_id);
                }
                if rpg.disguise_provoked_refs.contains(&actor.form_id) {
                    still_provoked.insert(actor.form_id);
                }
            }
            DisguiseReaction::Unaffected => {
                // Hostility is re-derived from faction reactions by the combat AI each tick.
                let _ = rpg.disguise_pacified_refs.remove(&actor.form_id);
                if rpg.disguise_provoked_refs.remove(&actor.form_id) {
                    if rt.combat_target == Some(crate::script::PLAYER_REF_ID) {
                        rt.combat_target = None;
                    }
                    rt.hostile = false;
                    if !rt.hostile && matches!(rt.state, ActorAiState::Chase | ActorAiState::Attack) {
                        rt.state = ActorAiState::Idle;
                    }
                }
            }
        }
    }

    rpg.disguise_pacified_refs.retain(|id| still_pacified.contains(id));
    rpg.disguise_provoked_refs.retain(|id| still_provoked.contains(id));
}

/// Check if any living guard / officer / sniffer spots the disguised player within `< 450u` with LOS.
/// When spotted, sets `rpg.disguise_blown = true`, alerts nearby faction actors, and returns `Some(DisguiseBlownEvent)`.
pub fn step_faction_disguise_detection(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    player_foot_pos: Vec3,
    player_eye_pos: Vec3,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
) -> Option<DisguiseBlownEvent> {
    if rpg.disguise_blown {
        return None;
    }
    let armor_id = rpg.equipped_armor?;
    let disg = resolve_armor_disguise(esm, armor_id)?;
    if rpg.active_disguise_faction_id != Some(disg.faction_id) {
        return None;
    }

    let mut detector_hit: Option<(usize, String)> = None;
    for (idx, (actor, rt)) in scene.actors.iter().zip(runtimes.iter()).enumerate() {
        if !rt.is_alive_active() {
            continue;
        }
        if !is_disguise_detector_actor(esm, actor, &disg) {
            continue;
        }
        let dist = rt.pos.sub(player_foot_pos).length();
        if dist >= DISGUISE_DETECTOR_RADIUS {
            continue;
        }
        let actor_eye = Vec3::new(
            rt.pos.x,
            rt.pos.y,
            rt.pos.z + (actor.local_height * 0.82).max(40.0),
        );
        let delta = player_eye_pos.sub(actor_eye);
        let eye_dist = delta.length().max(1.0);
        let dir = delta.scale(1.0 / eye_dist);
        let has_los = scene
            .collider
            .raycast_distance(actor_eye, dir, (eye_dist - 24.0).max(1.0))
            .map(|hit_d| hit_d >= eye_dist - 26.0)
            .unwrap_or(true);
        if has_los {
            detector_hit = Some((idx, rpg.actor_display_name(actor).to_string()));
            break;
        }
    }

    let (detector_idx, detector_name) = detector_hit?;
    rpg.disguise_blown = true;

    // Alert the spotting guard and nearby disguised-faction members (within 900u)
    let disg_stem = esm
        .factions
        .get(&disg.faction_id)
        .map(|s| faction_edid_stem(s))
        .unwrap_or_default();
    for (idx, (actor, rt)) in scene.actors.iter().zip(runtimes.iter_mut()).enumerate() {
        if !rt.is_alive_active() {
            continue;
        }
        let is_same_faction = idx == detector_idx
            || actor_esm_factions(esm, actor).iter().any(|&afid| {
                afid == disg.faction_id
                    || Some(afid) == disg.sniffer_faction_id
                    || esm
                        .factions
                        .get(&afid)
                        .map(|e| !disg_stem.is_empty() && faction_edid_stem(e) == disg_stem)
                        .unwrap_or(false)
            });
        if is_same_faction && rt.pos.sub(player_foot_pos).length() <= 900.0 {
            rt.hostile = true;
            rt.combat_target = Some(crate::script::PLAYER_REF_ID);
            rt.state = ActorAiState::Chase;
        }
    }
    sync_scene_disguise_reactions(esm, rpg, scene, runtimes);

    Some(DisguiseBlownEvent {
        detector_idx,
        detector_name,
        faction_id: disg.faction_id,
        faction_name_en: disg.faction_name_en,
        faction_name_zh: disg.faction_name_zh,
    })
}

// ============================================================================
// 4. Native Hardcore Mode Survival Engine (`H2O` / `FOD` / `SLP`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardcoreNeedKind {
    Dehydration,
    Starvation,
    SleepDeprivation,
}

impl HardcoreNeedKind {
    pub fn short_code(self) -> &'static str {
        match self {
            Self::Dehydration => "H2O",
            Self::Starvation => "FOD",
            Self::SleepDeprivation => "SLP",
        }
    }

    pub fn name_en(self) -> &'static str {
        match self {
            Self::Dehydration => "Dehydration",
            Self::Starvation => "Starvation",
            Self::SleepDeprivation => "Sleep Deprivation",
        }
    }

    pub fn name_zh(self) -> &'static str {
        match self {
            Self::Dehydration => "脱水",
            Self::Starvation => "饥饿",
            Self::SleepDeprivation => "失眠",
        }
    }

    fn esm_spell_prefix(self) -> &'static str {
        match self {
            Self::Dehydration => "Dehydration",
            Self::Starvation => "Starvation",
            Self::SleepDeprivation => "SleepDeprivation",
        }
    }
}

/// Authentic Fallout: New Vegas 5-stage Hardcore survival severity (`200 / 400 / 600 / 800 / 1000=Fatal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum HardcoreNeedStage {
    #[default]
    None = 0,
    Minor = 1,
    Advanced = 2,
    Critical = 3,
    Deadly = 4,
    Fatal = 5,
}

impl HardcoreNeedStage {
    pub fn from_value(v: f32) -> Self {
        if v >= 1000.0 {
            Self::Fatal
        } else if v >= 800.0 {
            Self::Deadly
        } else if v >= 600.0 {
            Self::Critical
        } else if v >= 400.0 {
            Self::Advanced
        } else if v >= 200.0 {
            Self::Minor
        } else {
            Self::None
        }
    }

    pub fn threshold_num(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Minor => 200,
            Self::Advanced => 400,
            Self::Critical => 600,
            Self::Deadly => 800,
            Self::Fatal => 1000,
        }
    }

    pub fn label_en(self, kind: HardcoreNeedKind) -> &'static str {
        match (kind, self) {
            (_, Self::None) => "OK",
            (HardcoreNeedKind::Dehydration, Self::Minor) => "Minor Dehydration",
            (HardcoreNeedKind::Dehydration, Self::Advanced) => "Adv. Dehydration",
            (HardcoreNeedKind::Dehydration, Self::Critical) => "Crit. Dehydration",
            (HardcoreNeedKind::Dehydration, Self::Deadly) => "Deadly Dehydration",
            (HardcoreNeedKind::Dehydration, Self::Fatal) => "Fatal Dehydration!",
            (HardcoreNeedKind::Starvation, Self::Minor) => "Minor Starvation",
            (HardcoreNeedKind::Starvation, Self::Advanced) => "Adv. Starvation",
            (HardcoreNeedKind::Starvation, Self::Critical) => "Crit. Starvation",
            (HardcoreNeedKind::Starvation, Self::Deadly) => "Deadly Starvation",
            (HardcoreNeedKind::Starvation, Self::Fatal) => "Fatal Starvation!",
            (HardcoreNeedKind::SleepDeprivation, Self::Minor) => "Minor Sleep Dep.",
            (HardcoreNeedKind::SleepDeprivation, Self::Advanced) => "Adv. Sleep Dep.",
            (HardcoreNeedKind::SleepDeprivation, Self::Critical) => "Crit. Sleep Dep.",
            (HardcoreNeedKind::SleepDeprivation, Self::Deadly) => "Deadly Sleep Dep.",
            (HardcoreNeedKind::SleepDeprivation, Self::Fatal) => "Fatal Sleep Dep.!",
        }
    }

    pub fn label_zh(self, kind: HardcoreNeedKind) -> &'static str {
        match (kind, self) {
            (_, Self::None) => "正常",
            (HardcoreNeedKind::Dehydration, Self::Minor) => "轻微脱水",
            (HardcoreNeedKind::Dehydration, Self::Advanced) => "中度脱水",
            (HardcoreNeedKind::Dehydration, Self::Critical) => "重度脱水",
            (HardcoreNeedKind::Dehydration, Self::Deadly) => "致命脱水",
            (HardcoreNeedKind::Dehydration, Self::Fatal) => "脱水致死!",
            (HardcoreNeedKind::Starvation, Self::Minor) => "轻微饥饿",
            (HardcoreNeedKind::Starvation, Self::Advanced) => "中度饥饿",
            (HardcoreNeedKind::Starvation, Self::Critical) => "重度饥饿",
            (HardcoreNeedKind::Starvation, Self::Deadly) => "致命饥饿",
            (HardcoreNeedKind::Starvation, Self::Fatal) => "饥饿致死!",
            (HardcoreNeedKind::SleepDeprivation, Self::Minor) => "轻微失眠",
            (HardcoreNeedKind::SleepDeprivation, Self::Advanced) => "中度失眠",
            (HardcoreNeedKind::SleepDeprivation, Self::Critical) => "重度失眠",
            (HardcoreNeedKind::SleepDeprivation, Self::Deadly) => "致命失眠",
            (HardcoreNeedKind::SleepDeprivation, Self::Fatal) => "失眠致死!",
        }
    }

    /// Authentic Bethesda `FalloutNV.esm` SPECIAL penalties `[STR, PER, END, CHA, INT, AGI, LCK]`
    /// used when synthetic test ESMs omit the 15 `Dehydration*`/`Starvation*`/`SleepDeprivation*` `SPEL` records.
    pub fn fallback_special_penalties(self, kind: HardcoreNeedKind) -> [i32; 7] {
        match (kind, self) {
            (_, Self::None) => [0; 7],
            (HardcoreNeedKind::Dehydration, Self::Minor) => [0, 0, -1, 0, 0, 0, 0],
            (HardcoreNeedKind::Dehydration, Self::Advanced) => [0, -1, -2, 0, 0, 0, 0],
            (HardcoreNeedKind::Dehydration, Self::Critical) => [0, -2, -3, 0, -1, 0, 0],
            (HardcoreNeedKind::Dehydration, Self::Deadly | Self::Fatal) => [0, -2, -3, 0, 0, -2, 0],
            (HardcoreNeedKind::Starvation, Self::Minor) => [-1, 0, 0, 0, 0, 0, 0],
            (HardcoreNeedKind::Starvation, Self::Advanced) => [-2, 0, 0, -1, 0, 0, 0],
            (HardcoreNeedKind::Starvation, Self::Critical) => [-3, -1, 0, -2, 0, 0, 0],
            (HardcoreNeedKind::Starvation, Self::Deadly | Self::Fatal) => [-3, -2, 0, -2, 0, 0, 0],
            (HardcoreNeedKind::SleepDeprivation, Self::Minor) => [0, 0, 0, 0, 0, -1, 0],
            (HardcoreNeedKind::SleepDeprivation, Self::Advanced) => [0, 0, 0, 0, -1, -2, 0],
            (HardcoreNeedKind::SleepDeprivation, Self::Critical) => [0, 0, -1, 0, -2, -3, 0],
            (HardcoreNeedKind::SleepDeprivation, Self::Deadly | Self::Fatal) => [0, 0, -2, 0, -2, -3, 0],
        }
    }
}

/// Resolve the active `NeedStageRecord` threshold index (`0..=5`) and optional effect `SPEL`
/// from real `FalloutNV.esm` `DEHY` / `HUNG` / `SLPD` records (falling back to classic `200..=1000`
/// thresholds when synthetic ESMs omit those tables).
fn resolve_need_stage_from_esm(
    stages: &std::collections::HashMap<u32, openbryo_formats::esm::NeedStageRecord>,
    value: f32,
) -> Option<(HardcoreNeedStage, Option<u32>)> {
    if stages.is_empty() {
        return None;
    }
    let mut sorted: Vec<&openbryo_formats::esm::NeedStageRecord> = stages.values().collect();
    sorted.sort_by_key(|s| s.trigger_threshold);
    let mut active_idx: Option<usize> = None;
    for (idx, st) in sorted.iter().enumerate() {
        if value >= st.trigger_threshold as f32 {
            active_idx = Some(idx);
        }
    }
    let Some(idx) = active_idx else {
        return Some((HardcoreNeedStage::None, None));
    };
    let stage = if idx + 1 >= sorted.len() && sorted.len() >= 5 {
        HardcoreNeedStage::Fatal
    } else {
        match idx {
            0 => HardcoreNeedStage::Minor,
            1 => HardcoreNeedStage::Advanced,
            2 => HardcoreNeedStage::Critical,
            3 => HardcoreNeedStage::Deadly,
            _ => HardcoreNeedStage::Fatal,
        }
    };
    Some((stage, sorted[idx].effect_spell_id))
}

/// Compute combined Hardcore Mode SPECIAL penalties by reading real `FalloutNV.esm` `DEHY`/`HUNG`/`SLPD`
/// stage records -> `SPEL` -> `MGEF` directly when present (falling back cleanly on synthetic ESMs).
pub fn hardcore_stage_modifiers(esm: &EsmIndex, rpg: &RpgState) -> ActorStatModifiers {
    let mut mods = ActorStatModifiers::default();
    if !rpg.is_hardcore {
        return mods;
    }

    let needs = [
        (HardcoreNeedKind::Dehydration, rpg.dehydration_h2o, &esm.dehydration_stages),
        (HardcoreNeedKind::Starvation, rpg.starvation_fod, &esm.hunger_stages),
        (HardcoreNeedKind::SleepDeprivation, rpg.sleep_deprivation_slp, &esm.sleep_stages),
    ];

    for (kind, value, stage_table) in needs {
        let (stage, explicit_spell_id) = match resolve_need_stage_from_esm(stage_table, value) {
            Some(pair) => pair,
            None => (HardcoreNeedStage::from_value(value), None),
        };
        if stage == HardcoreNeedStage::None {
            continue;
        }
        let spel = explicit_spell_id
            .and_then(|sid| esm.spells.get(&sid))
            .or_else(|| {
                let lookup_tier = stage.threshold_num().min(800);
                let spell_edid = format!("{}{}", kind.esm_spell_prefix(), lookup_tier);
                esm.spells
                    .values()
                    .find(|s| s.edid.eq_ignore_ascii_case(&spell_edid))
            });
        if let Some(spel) = spel {
            for ef in &spel.effects {
                let mgef = esm.magic_effects.get(&ef.mgef_id);
                let av = if ef.actor_value >= 0 {
                    ef.actor_value
                } else {
                    mgef.map(|m| m.actor_value).unwrap_or(-1)
                };
                if (5..=11).contains(&av) {
                    let detrimental = mgef.map(|m| m.is_detrimental()).unwrap_or(true);
                    let signed = if detrimental {
                        -ef.magnitude.abs()
                    } else {
                        ef.magnitude
                    };
                    mods.apply_av_delta(av, signed);
                }
            }
        } else {
            let pen = stage.fallback_special_penalties(kind);
            for i in 0..7 {
                mods.special_delta[i] += pen[i];
            }
        }
    }

    mods
}

/// Notifications and mortality status emitted when Hardcore survival time advances.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HardcoreTickEvents {
    pub notifications_en: Vec<String>,
    pub notifications_zh: Vec<String>,
    pub fatal_need: Option<HardcoreNeedKind>,
    pub limbs_healed_by_sleep: bool,
}

/// Advance Hardcore `H2O`, `FOD`, and `SLP` meters over `game_hours` of elapsed in-world time.
/// - Normal time / Waiting / Fast Travel: all 3 meters rise at `GMST`-driven rates.
/// - Sleeping in a `FURN` bed (`is_sleeping == true`): `SLP` drops rapidly (`-140/hr`), while
///   `H2O` and `FOD` rise gently at resting rate (`0.45×`). Owned/safe beds also heal crippled limbs!
pub fn advance_hardcore_needs(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    game_hours: f32,
    is_sleeping: bool,
    is_owned_safe_bed: bool,
) -> HardcoreTickEvents {
    let mut out = HardcoreTickEvents::default();
    if !rpg.is_hardcore || game_hours <= 0.0 || !game_hours.is_finite() {
        return out;
    }

    let old_h2o = resolve_need_stage_from_esm(&esm.dehydration_stages, rpg.dehydration_h2o)
        .map(|(s, _)| s)
        .unwrap_or_else(|| HardcoreNeedStage::from_value(rpg.dehydration_h2o));
    let old_fod = resolve_need_stage_from_esm(&esm.hunger_stages, rpg.starvation_fod)
        .map(|(s, _)| s)
        .unwrap_or_else(|| HardcoreNeedStage::from_value(rpg.starvation_fod));
    let old_slp = resolve_need_stage_from_esm(&esm.sleep_stages, rpg.sleep_deprivation_slp)
        .map(|(s, _)| s)
        .unwrap_or_else(|| HardcoreNeedStage::from_value(rpg.sleep_deprivation_slp));

    let metabolic = if is_sleeping { 0.45 } else { 1.0 };
    let h2o_delta = rpg.gmst.hc_dehydration_rate * game_hours * metabolic;
    let fod_delta = rpg.gmst.hc_starvation_rate * game_hours * metabolic;
    let slp_delta = if is_sleeping {
        -140.0 * game_hours
    } else {
        rpg.gmst.hc_sleep_deprivation_rate * 0.40 * game_hours
    };

    rpg.dehydration_h2o = (rpg.dehydration_h2o + h2o_delta).clamp(0.0, 1000.0);
    rpg.starvation_fod = (rpg.starvation_fod + fod_delta).clamp(0.0, 1000.0);
    rpg.sleep_deprivation_slp = (rpg.sleep_deprivation_slp + slp_delta).clamp(0.0, 1000.0);

    if is_sleeping && is_owned_safe_bed && rpg.limb_conditions.iter().any(|&c| c < 100.0) {
        rpg.limb_conditions = [100.0; 6];
        out.limbs_healed_by_sleep = true;
    }

    let new_h2o = resolve_need_stage_from_esm(&esm.dehydration_stages, rpg.dehydration_h2o)
        .map(|(s, _)| s)
        .unwrap_or_else(|| HardcoreNeedStage::from_value(rpg.dehydration_h2o));
    let new_fod = resolve_need_stage_from_esm(&esm.hunger_stages, rpg.starvation_fod)
        .map(|(s, _)| s)
        .unwrap_or_else(|| HardcoreNeedStage::from_value(rpg.starvation_fod));
    let new_slp = resolve_need_stage_from_esm(&esm.sleep_stages, rpg.sleep_deprivation_slp)
        .map(|(s, _)| s)
        .unwrap_or_else(|| HardcoreNeedStage::from_value(rpg.sleep_deprivation_slp));

    for (kind, prev, cur) in [
        (HardcoreNeedKind::Dehydration, old_h2o, new_h2o),
        (HardcoreNeedKind::Starvation, old_fod, new_fod),
        (HardcoreNeedKind::SleepDeprivation, old_slp, new_slp),
    ] {
        if cur > prev {
            out.notifications_en.push(format!(
                "{}: {}!",
                kind.short_code(),
                cur.label_en(kind)
            ));
            out.notifications_zh.push(format!(
                "{}：{}！",
                kind.short_code(),
                cur.label_zh(kind)
            ));
        } else if cur < prev {
            if cur == HardcoreNeedStage::None {
                out.notifications_en
                    .push(format!("{}: {} cleared.", kind.short_code(), kind.name_en()));
                out.notifications_zh
                    .push(format!("{}：{}状态已解除。", kind.short_code(), kind.name_zh()));
            } else {
                out.notifications_en.push(format!(
                    "{}: improved to {}.",
                    kind.short_code(),
                    cur.label_en(kind)
                ));
                out.notifications_zh.push(format!(
                    "{}：缓解至{}。",
                    kind.short_code(),
                    cur.label_zh(kind)
                ));
            }
        }
        if cur == HardcoreNeedStage::Fatal && out.fatal_need.is_none() {
            out.fatal_need = Some(kind);
        }
    }

    if out.fatal_need.is_some() && !rpg.god_mode {
        rpg.hp = 0.0;
    }

    if old_h2o != new_h2o || old_fod != new_fod || old_slp != new_slp {
        rpg.refresh_modifiers(esm);
    }

    out
}

/// Format compact HUD warning badge when Hardcore mode is active (e.g. `"HC  H2O 260 · FOD 215 · SLP 120"`).
pub fn format_hardcore_hud_badge(rpg: &RpgState, is_zh: bool) -> Option<String> {
    if !rpg.is_hardcore {
        return None;
    }
    let h2o = rpg.dehydration_h2o.round() as u32;
    let fod = rpg.starvation_fod.round() as u32;
    let slp = rpg.sleep_deprivation_slp.round() as u32;
    let prefix = if is_zh { "硬核" } else { "HC" };
    Some(format!("{prefix}  H2O {h2o} · FOD {fod} · SLP {slp}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use openbryo_formats::esm::{
        AlchRecord, AmmoEffectRecord, ArmorRecord, FactionReaction, FactionRecord, FormListRecord,
        ImodRecord, MagicEffectRecord, NpcRecord, ScriptRecord, SpellEffectEntry, SpellRecord,
    };
    use openbryo_formats::math::{Aabb, Mat3, Transform};

    use crate::layer3::{degrade_weapon_condition, Limb};
    use crate::physics::SpatialCollider;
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

    fn make_actor(form_id: u32, base_id: u32, edid: &str, name: &str, pos: Vec3, _hostile: bool) -> ActorInstance {
        ActorInstance {
            form_id,
            base_id,
            race_id: None,
            name: name.into(),
            edid: edid.into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 100.0,
            attack_damage: 10.0,
            dt: 4.0,
            has_ranged_weapon: true, equipped_weapon_id: None, initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform {
                translation: pos,
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            },
            local_aabb: Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 120.0),
            },
            local_height: 120.0,
            aabb: Aabb {
                min: Vec3::new(pos.x - 20.0, pos.y - 20.0, pos.z),
                max: Vec3::new(pos.x + 20.0, pos.y + 20.0, pos.z + 120.0),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        }
    }

    fn make_scene(actors: Vec<ActorInstance>) -> Scene {
        Scene {
            name: "TestCell".into(),
            display_name: "Test Cell".into(),
            cell_form_id: None,
            cell_owner_id: None,
            encounter_zone_id: None,
            acoustic_space_id: None,
            is_interior: false,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.5; 3],
            sky_color: [0.5; 3],
            ground_color: [0.3; 3],
            fog_color: [0.5; 3],
            fog_near: 1000.0,
            fog_far: 5000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            actors,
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
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(0.0, 0.0, 100.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        }
    }

    #[test]
    fn stage2_weapon_mod_installation_modifies_stats_and_silences_gunfire() {
        let mut esm = empty_esm();
        esm.item_mods.insert(
            0x6001,
            ImodRecord {
                form_id: 0x6001,
                edid: "ModNVVarmintRifleExtMags".into(),
                full_name: "Varmint Rifle Extended Mags".into(),
                desc: "Increases ammunition capacity (+3).".into(),
                value: 100,
                weight: 0.5,
            },
        );
        esm.item_mods.insert(
            0x6002,
            ImodRecord {
                form_id: 0x6002,
                edid: "ModNVVarmintRifleNightScope".into(),
                full_name: "Varmint Rifle Night Scope".into(),
                desc: "Adds long-range night scope.".into(),
                value: 250,
                weight: 1.0,
            },
        );
        esm.item_mods.insert(
            0x6003,
            ImodRecord {
                form_id: 0x6003,
                edid: "ModNVVarmintRifleSilencer".into(),
                full_name: "Varmint Rifle Silencer".into(),
                desc: "Silences the weapon.".into(),
                value: 200,
                weight: 0.5,
            },
        );
        esm.weapons.insert(
            0x7001,
            WeaponRecord {
                form_id: 0x7001,
                edid: "WeapNVVarmintRifle".into(),
                full_name: "Varmint Rifle".into(),
                model: None,
                ammo_id: None,
                value: 75,
                health: 200,
                weight: 5.5,
                base_damage: 18,
                clip_size: 5,
                anim_type: 5,
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.3,
                spread: 0.8,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 18,
                crit_mult: 1.0,
                mod_ids: [Some(0x6001), Some(0x6002), Some(0x6003)],
                mod_effects: [
                    (WEAP_MOD_INCREASE_CLIP, 3.0),
                    (WEAP_MOD_INCREASE_ZOOM, 15.0),
                    (WEAP_MOD_SILENCE, 0.0),
                ], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );

        let mut rpg = RpgState::new_game(&esm);
        rpg.add_item(&esm, 0x7001, 1);
        rpg.add_item(&esm, 0x6001, 1);
        rpg.add_item(&esm, 0x6003, 1);
        assert!(weapon_is_moddable(&esm, 0x7001));
        assert!(has_installable_weapon_mod(&esm, &rpg, 0x7001));

        let loud_noise = weapon_fire_noise_level(&esm, &rpg, Some(0x7001), false);
        assert!(loud_noise >= 80.0);

        let out_clip = install_weapon_mod(&esm, &mut rpg, 0x7001, 0x6001).unwrap();
        assert_eq!(out_clip.before.clip_size, 5);
        assert_eq!(out_clip.after.clip_size, 8);
        assert_eq!(rpg.item_count(0x6001), 0);

        let out_sil = install_weapon_mod(&esm, &mut rpg, 0x7001, 0x6003).unwrap();
        assert!(!out_sil.before.is_silenced);
        assert!(out_sil.after.is_silenced);
        assert_eq!(rpg.item_count(0x6003), 0);
        assert!(weapon_fire_noise_level(&esm, &rpg, Some(0x7001), false) < 20.0);
        assert!(install_weapon_mod(&esm, &mut rpg, 0x7001, 0x6003).is_err());
    }

    #[test]
    fn stage2_special_ammo_amef_combat_math_wear_and_swapping() {
        let mut esm = empty_esm();
        esm.ammo_effects.insert(
            0x8001,
            AmmoEffectRecord {
                form_id: 0x8001,
                edid: "AmmoEffect556APDTReduction".into(),
                full_name: "DT Reduction".into(),
                type_code: 2, // DTMod
                operation: 2, // Subtract
                value: 15.0,
            },
        );
        esm.ammo_effects.insert(
            0x8002,
            AmmoEffectRecord {
                form_id: 0x8002,
                edid: "AmmoEffectAPDamagePenalty".into(),
                full_name: "Damage Penalty".into(),
                type_code: 0, // DamageMod
                operation: 1, // Multiply
                value: 0.95,
            },
        );
        esm.ammo_effects.insert(
            0x8003,
            AmmoEffectRecord {
                form_id: 0x8003,
                edid: "AmmoEffectHPDamageBonus".into(),
                full_name: "Damage Bonus".into(),
                type_code: 0,
                operation: 1,
                value: 1.75,
            },
        );
        esm.ammo_effects.insert(
            0x8004,
            AmmoEffectRecord {
                form_id: 0x8004,
                edid: "AmmoEffectHPDTPenalty".into(),
                full_name: "DT Increase".into(),
                type_code: 2,
                operation: 1,
                value: 3.0,
            },
        );
        esm.ammo_effects.insert(
            0x8005,
            AmmoEffectRecord {
                form_id: 0x8005,
                edid: "AmmoEffectSurplusCond".into(),
                full_name: "COND Decay".into(),
                type_code: 4, // ConditionMod
                operation: 1,
                value: 3.0,
            },
        );
        esm.ammos.insert(
            0x8101,
            AmmoRecord {
                form_id: 0x8101,
                edid: "Ammo556mm".into(),
                full_name: "5.56mm Round".into(),
                short_name: "5.56mm".into(),
                abbr: String::new(),
                model: None,
                speed: 1.0,
                flags: 0,
                value: 2,
                clip_rounds: 24,
                weight: 0.026,
                proj_per_shot: 1,
                ammo_effect_ids: Vec::new(),
            },
        );
        esm.ammos.insert(
            0x8102,
            AmmoRecord {
                form_id: 0x8102,
                edid: "Ammo556mmArmorPiercing".into(),
                full_name: "5.56mm, AP".into(),
                short_name: "5.56mm AP".into(),
                abbr: "AP".into(),
                model: None,
                speed: 1.0,
                flags: 0,
                value: 5,
                clip_rounds: 24,
                weight: 0.026,
                proj_per_shot: 1,
                ammo_effect_ids: vec![0x8001, 0x8002],
            },
        );
        esm.ammos.insert(
            0x8103,
            AmmoRecord {
                form_id: 0x8103,
                edid: "Ammo556mmHollowPoint".into(),
                full_name: "5.56mm, HP".into(),
                short_name: "5.56mm HP".into(),
                abbr: "HP".into(),
                model: None,
                speed: 1.0,
                flags: 0,
                value: 5,
                clip_rounds: 24,
                weight: 0.026,
                proj_per_shot: 1,
                ammo_effect_ids: vec![0x8003, 0x8004],
            },
        );
        esm.ammos.insert(
            0x8104,
            AmmoRecord {
                form_id: 0x8104,
                edid: "Ammo556mmSurplus".into(),
                full_name: "5.56mm, Surplus".into(),
                short_name: "5.56mm S".into(),
                abbr: "Sur".into(),
                model: None,
                speed: 1.0,
                flags: 0,
                value: 1,
                clip_rounds: 24,
                weight: 0.026,
                proj_per_shot: 1,
                ammo_effect_ids: vec![0x8005],
            },
        );
        esm.form_lists.insert(
            0x8200,
            FormListRecord {
                form_id: 0x8200,
                edid: "AmmoList556mm".into(),
                entries: vec![0x8101, 0x8102, 0x8103, 0x8104],
            },
        );
        esm.weapons.insert(
            0x8300,
            WeaponRecord {
                form_id: 0x8300,
                edid: "WeapNVVarmintRifle".into(),
                full_name: "Varmint Rifle".into(),
                model: None,
                ammo_id: Some(0x8200),
                value: 75,
                health: 200,
                weight: 5.5,
                base_damage: 20,
                clip_size: 5,
                anim_type: 5,
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.3,
                spread: 0.8,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 20,
                crit_mult: 1.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );

        let std_m = compute_ammo_combat_modifiers(&esm, 0x8101);
        let ap_m = compute_ammo_combat_modifiers(&esm, 0x8102);
        let hp_m = compute_ammo_combat_modifiers(&esm, 0x8103);

        // Against armored DT=15: AP beats Standard and HP decisively!
        let dmg_std_arm = compute_damage_with_ammo(20.0, 15.0, false, &std_m);
        let dmg_ap_arm = compute_damage_with_ammo(20.0, 15.0, false, &ap_m);
        let dmg_hp_arm = compute_damage_with_ammo(20.0, 15.0, false, &hp_m);
        assert!(dmg_ap_arm > dmg_std_arm + 10.0, "AP={dmg_ap_arm} vs STD={dmg_std_arm}");
        assert!(dmg_hp_arm < dmg_ap_arm, "HP against DT 15 should hit DT wall: {dmg_hp_arm}");

        // Against unarmored DT=0: HP deals 1.75x damage!
        let dmg_std_un = compute_damage_with_ammo(20.0, 0.0, false, &std_m);
        let dmg_hp_un = compute_damage_with_ammo(20.0, 0.0, false, &hp_m);
        assert!((dmg_hp_un - dmg_std_un * 1.75).abs() < 0.1);

        // Live swapping cycles Standard -> AP -> HP -> Surplus, returning rounds & increasing wear on Surplus!
        let mut rpg = RpgState::new_game(&esm);
        rpg.add_item(&esm, 0x8300, 1);
        rpg.add_item(&esm, 0x8101, 20);
        rpg.add_item(&esm, 0x8102, 20);
        rpg.add_item(&esm, 0x8104, 20);
        let _ = rpg.equip_or_use(&esm, 0x8300);
        assert_eq!(rpg.active_weapon_ammo_id(&esm, 0x8300), Some(0x8101));
        assert_eq!(rpg.item_count(0x8101), 15); // 5 chambered

        let sw1 = rpg.cycle_weapon_ammo(&esm).unwrap();
        assert_eq!(sw1.ammo_id, 0x8102);
        assert_eq!(sw1.abbr, "AP");
        assert_eq!(rpg.item_count(0x8101), 20); // old 5 returned cleanly!
        assert_eq!(rpg.item_count(0x8102), 15);

        let c_before_std = rpg.item_condition(0x8300);
        let c_after_ap = degrade_weapon_condition(&esm, &mut rpg, 0x8300);
        let ap_wear = c_before_std - c_after_ap;

        let sw2 = rpg.cycle_weapon_ammo(&esm).unwrap();
        assert_eq!(sw2.ammo_id, 0x8104); // Surplus (3x condition wear)
        let c_after_sur = degrade_weapon_condition(&esm, &mut rpg, 0x8300);
        let sur_wear = c_after_ap - c_after_sur;
        assert!(sur_wear > ap_wear * 2.5, "Surplus wear {sur_wear} should be ~3x AP wear {ap_wear}");
    }

    #[test]
    fn stage2_faction_armor_disguise_xnam_reactions_and_guard_detection() {
        let mut esm = empty_esm();
        esm.factions.insert(0x9001, "PowderGangerFactionNV".into());
        esm.factions.insert(0x9002, "ArmorPowderGangerFactionNV".into());
        esm.factions.insert(0x9003, "ArmorPowderGangerFactionNVEnemy".into());
        esm.factions.insert(0x9004, "VPowderGangerSnifferFaction".into());
        esm.factions.insert(0x9010, "NCRFactionNV".into());

        esm.faction_records.insert(
            0x9001,
            FactionRecord {
                form_id: 0x9001,
                edid: "PowderGangerFactionNV".into(),
                full_name: "Powder Gangers".into(),
                flags: 0,
                reactions: vec![
                    FactionReaction { faction_id: 0x9010, modifier: -50, group_combat_reaction: 1 },
                    FactionReaction { faction_id: 0x9004, modifier: 0, group_combat_reaction: 2 },
                ],
            },
        );
        esm.faction_records.insert(
            0x9003,
            FactionRecord {
                form_id: 0x9003,
                edid: "ArmorPowderGangerFactionNVEnemy".into(),
                full_name: "Powder Ganger Armor Enemy".into(),
                flags: 0,
                reactions: vec![FactionReaction {
                    faction_id: 0x9010,
                    modifier: -100,
                    group_combat_reaction: 1,
                }],
            },
        );
        esm.scripts.insert(
            0x9100,
            ScriptRecord {
                form_id: 0x9100,
                edid: "PowderGangOutfitWarningScript".into(),
                script_type: 0,
                ref_count: 2,
                compiled_size: 0,
                var_count: 0,
                bytecode: Vec::new(),
                vars: Vec::new(),
                refs: vec![0x9002, 0x9003],
            },
        );
        esm.armors.insert(
            0x9200,
            ArmorRecord {
                form_id: 0x9200,
                edid: "ArmorNVPGGuardArmor".into(),
                full_name: "Powder Gang Guard Armor".into(),
                biped_flags: 4,
                male_model: None,
                female_model: None,
                world_model: None,
                male_alt_textures: Vec::new(),
                female_alt_textures: Vec::new(),
                value: 85,
                health: 100,
                weight: 10.0,
                ar: 6,
                dt: 6.0,
                enchantment_id: None,
                repair_list_id: None,
                script_id: Some(0x9100),
                biped_model_list_id: None,
            },
        );
        esm.npcs.insert(
            0x9301,
            NpcRecord {
                form_id: 0x9301,
                edid: "PowderGangerMember".into(),
                full_name: "Powder Ganger".into(),
                is_female: false,
                acbs_flags: 0,
                level: 4,
                base_health: 80,
                aggression: 1,
                services: 0,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: vec![(0x9001, 0)],
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        esm.npcs.insert(
            0x9302,
            NpcRecord {
                form_id: 0x9302,
                edid: "PowderGangerGuard".into(),
                full_name: "Powder Ganger Warden".into(),
                is_female: false,
                acbs_flags: 0,
                level: 10,
                base_health: 110,
                aggression: 1,
                services: 0,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: vec![(0x9001, 0), (0x9004, 0)],
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        esm.npcs.insert(
            0x9303,
            NpcRecord {
                form_id: 0x9303,
                edid: "NCRTrooper".into(),
                full_name: "NCR Trooper".into(),
                is_female: false,
                acbs_flags: 0,
                level: 6,
                base_health: 100,
                aggression: 1,
                services: 0,
                race_id: None,
                voice_type_id: None,
                template_id: None,
                hair_id: None,
                hair_color: None,
                eyes_id: None,
                head_parts: Vec::new(),
                skeleton_model: None,
                inventory: Vec::new(),
                item_counts: Vec::new(),
                factions: vec![(0x9010, 0)],
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );

        let info = resolve_armor_disguise(&esm, 0x9200).expect("resolve Powder Ganger armor");
        assert_eq!(info.faction_id, 0x9001);
        assert_eq!(info.sniffer_faction_id, Some(0x9004));

        let scene = make_scene(vec![
            make_actor(0xA001, 0x9301, "PowderGangerMember", "Powder Ganger", Vec3::new(0.0, 600.0, 0.0), true),
            make_actor(0xA002, 0x9302, "PowderGangerGuard", "Powder Ganger Warden", Vec3::new(0.0, 300.0, 0.0), true),
            make_actor(0xA003, 0x9303, "NCRTrooper", "NCR Trooper", Vec3::new(0.0, 700.0, 0.0), false),
        ]);
        let mut rpg = RpgState::new_game(&esm);
        rpg.add_item(&esm, 0x9200, 1);
        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);

        // Equip Powder Ganger Guard Armor -> pacifies Powder Gangers, turns NCR hostile!
        let _ = rpg.equip_or_use(&esm, 0x9200);
        let entered = rpg.take_disguise_event().expect("entered disguise event");
        assert!(matches!(entered, DisguiseChangeEvent::Entered { faction_id: 0x9001, .. }));
        sync_scene_disguise_reactions(&esm, &mut rpg, &scene, &mut runtimes);
        assert!(!runtimes[0].hostile, "Powder Ganger should treat disguised player as neutral/friendly");
        assert!(runtimes[2].hostile, "NCR Trooper should turn hostile to Powder Ganger disguise");

        // Close-range Sniffer guard (< 450u with LOS) sees through disguise!
        let blown = step_faction_disguise_detection(
            &esm,
            &mut rpg,
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 108.0),
            &scene,
            &mut runtimes,
        )
        .expect("sniffer guard must blow disguise within 450u");
        assert_eq!(blown.detector_idx, 1);
        assert!(rpg.disguise_blown);
        assert!(runtimes[0].hostile && runtimes[1].hostile);

        // Unequip restores NCR neutrality and emits Exited notification
        let _ = rpg.equip_or_use(&esm, 0x9200);
        let exited = rpg.take_disguise_event().expect("exited disguise event");
        assert!(matches!(exited, DisguiseChangeEvent::Exited { .. }));
        sync_scene_disguise_reactions(&esm, &mut rpg, &scene, &mut runtimes);
        assert!(!runtimes[2].hostile);
    }

    #[test]
    fn stage2_hardcore_needs_tiers_gradual_stimpak_ammo_weight_and_doctors_bag() {
        let mut esm = empty_esm();
        esm.magic_effects.insert(
            0xB001,
            MagicEffectRecord {
                form_id: 0xB001,
                edid: "RestoreDehydrationLevel".into(),
                full_name: "Restore Dehydration".into(),
                flags: 0x70,
                base_cost: 0.0,
                associated_item: 0,
                archetype: 0,
                actor_value: 73,
                script_id: None,
            },
        );
        esm.magic_effects.insert(
            0xB002,
            MagicEffectRecord {
                form_id: 0xB002,
                edid: "RestoreStarvationLevel".into(),
                full_name: "Restore Starvation".into(),
                flags: 0x70,
                base_cost: 0.0,
                associated_item: 0,
                archetype: 0,
                actor_value: 74,
                script_id: None,
            },
        );
        esm.magic_effects.insert(
            0xB003,
            MagicEffectRecord {
                form_id: 0xB003,
                edid: "RestoreHealthStimpak".into(),
                full_name: "Stimpak".into(),
                flags: 0x70,
                base_cost: 0.0,
                associated_item: 0,
                archetype: 34,
                actor_value: 16,
                script_id: None,
            },
        );
        esm.magic_effects.insert(
            0xB004,
            MagicEffectRecord {
                form_id: 0xB004,
                edid: "NVRestoreLimbs".into(),
                full_name: "Restore Limb Condition".into(),
                flags: 0x2070,
                base_cost: 0.0,
                associated_item: 0,
                archetype: 35,
                actor_value: -1,
                script_id: None,
            },
        );
        esm.spells.insert(
            0xB100,
            SpellRecord {
                form_id: 0xB100,
                edid: "Dehydration200".into(),
                full_name: "Minor Dehydration".into(),
                effects: vec![SpellEffectEntry {
                    mgef_id: 0,
                    magnitude: 1.0,
                    area: 0,
                    duration: 0,
                    actor_value: 7, // Endurance
                }],
            },
        );
        esm.alchs.insert(
            0xB201,
            AlchRecord {
                form_id: 0xB201,
                edid: "WaterPurified".into(),
                full_name: "Purified Water".into(),
                model: None,
                weight: 1.0,
                value: 20,
                heal_hp: 10.0,
                rad_delta: 0.0,
                enit_flags: 2,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        esm.alch_effects.insert(
            0xB201,
            vec![SpellEffectEntry {
                mgef_id: 0xB001,
                magnitude: 50.0,
                area: 0,
                duration: 0,
                actor_value: 73,
            }],
        );
        esm.alchs.insert(
            0xB202,
            AlchRecord {
                form_id: 0xB202,
                edid: "Stimpak".into(),
                full_name: "Stimpak".into(),
                model: None,
                weight: 0.0,
                value: 75,
                heal_hp: 30.0,
                rad_delta: 0.0,
                enit_flags: 4,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        esm.alch_effects.insert(
            0xB202,
            vec![SpellEffectEntry {
                mgef_id: 0xB003,
                magnitude: 30.0,
                area: 0,
                duration: 0,
                actor_value: 16,
            }],
        );
        esm.alchs.insert(
            0xB203,
            AlchRecord {
                form_id: 0xB203,
                edid: "NVDoctorBag".into(),
                full_name: "Doctor's Bag".into(),
                model: None,
                weight: 1.0,
                value: 55,
                heal_hp: 0.0,
                rad_delta: 0.0,
                enit_flags: 4,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        esm.alch_effects.insert(
            0xB203,
            vec![SpellEffectEntry {
                mgef_id: 0xB004,
                magnitude: 100.0,
                area: 0,
                duration: 0,
                actor_value: -1,
            }],
        );
        esm.ammos.insert(
            0xB301,
            AmmoRecord {
                form_id: 0xB301,
                edid: "Ammo556mm".into(),
                full_name: "5.56mm Round".into(),
                short_name: "5.56mm".into(),
                abbr: String::new(),
                model: None,
                speed: 1.0,
                flags: 0,
                value: 2,
                clip_rounds: 24,
                weight: 0.026,
                proj_per_shot: 1,
                ammo_effect_ids: Vec::new(),
            },
        );

        let mut rpg = RpgState::new_game(&esm);
        rpg.add_item(&esm, 0xB301, 100);
        // Normal mode: ammo is weightless
        assert!((rpg.carry_weight(&esm) - 0.0).abs() < 1e-4);

        // Enable Hardcore mode: 100 x 0.026 = 2.6 lbs!
        rpg.is_hardcore = true;
        assert!((rpg.carry_weight(&esm) - 2.6).abs() < 1e-3);

        // Advance 8 hours -> crosses Minor Dehydration (256 >= 200) and Minor Starvation (200 >= 200)
        let end_before = rpg.effective_special()[2];
        let ev = advance_hardcore_needs(&esm, &mut rpg, 8.0, false, false);
        assert!(rpg.dehydration_h2o >= 200.0);
        assert!(rpg.starvation_fod >= 200.0);
        assert!(!ev.notifications_en.is_empty());
        assert!(rpg.effective_special()[2] < end_before, "Minor Dehydration must penalize END");

        // Drink Purified Water -> reduces H2O back below 200!
        rpg.add_item(&esm, 0xB201, 2);
        let _ = rpg.equip_or_use(&esm, 0xB201);
        let _ = rpg.equip_or_use(&esm, 0xB201);
        assert!(rpg.dehydration_h2o < 100.0);

        // Sleep 4 hours in bed -> drops SLP back to 0!
        rpg.sleep_deprivation_slp = 350.0;
        let _ = advance_hardcore_needs(&esm, &mut rpg, 4.0, true, true);
        assert!(rpg.sleep_deprivation_slp < 1.0);

        // Hardcore Stimpak heals gradually over time (NOT instantly) and does NOT cure crippled limbs!
        rpg.hp = 40.0;
        rpg.limb_conditions[Limb::LeftLeg.index()] = 0.0;
        rpg.add_item(&esm, 0xB202, 1);
        let _ = rpg.equip_or_use(&esm, 0xB202);
        assert!((rpg.hp - 40.0).abs() < 0.1, "Hardcore Stimpak must NOT heal instantly");
        assert!(rpg.limb_conditions[Limb::LeftLeg.index()] <= 0.1, "Hardcore Stimpak must NOT cure crippled limb");
        for _ in 0..30 {
            rpg.step_active_effects(0.25, &esm);
        }
        assert!(rpg.hp > 70.0, "Hardcore Stimpak HoT must restore HP smoothly over 6s (got {})", rpg.hp);

        // Doctor's Bag cures crippled limbs in Hardcore mode!
        rpg.add_item(&esm, 0xB203, 1);
        let _ = rpg.equip_or_use(&esm, 0xB203);
        assert!((rpg.limb_conditions[Limb::LeftLeg.index()] - 100.0).abs() < 0.1);
    }
}
