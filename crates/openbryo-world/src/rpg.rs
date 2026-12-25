//! Core Fallout RPG state: player stats, inventory/equipment, dialogue trees, quests,
//! container/corpse looting, first-person hitscan combat, and hostile creature AI.

use std::collections::{HashMap, HashSet};

use openbryo_formats::esm::{
    eval_conditions_with_esm, extract_skill_check, strip_dialogue_stage_tags, CompiledScript,
    ConditionContext, DialogueInfo, EsmIndex,
};
use openbryo_formats::lip::LipPose;
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};

use crate::actors::ActorInstance;
use crate::layer3::{
    apply_alch_effects, apply_limb_damage, bptd_part_stats, compute_combined_modifiers,
    degrade_armor_condition, degrade_weapon_condition, resolve_dismemberment, resolve_hit_limb,
    ActiveEffect, ActorStatModifiers, DismemberOutcome, GmstRules, Limb, PerkModifiers,
    RadiationStage,
};
use crate::physics::{actor_capsule_dims, SpatialCollider, PLAYER_GRAVITY};
use crate::polish::speaking_offsets_from_lip;
use crate::portal::WorldActorRegistry;
use crate::radiant::{actor_facing_yaw_rad, actor_forward_xy, slerp_yaw_rad};
use crate::scene::{ContainerInstance, Scene};
use crate::script::{ScriptContext, ScriptExecReport, ScriptVm};
use crate::stage2::{
    ammo_short_badge, compute_ammo_combat_modifiers,
    compute_effective_weapon_stats, resolve_armor_disguise, AmmoCombatModifiers, AmmoSwapOutcome,
    DisguiseChangeEvent,
};

pub(crate) mod breath;
mod doors;
mod waypoint;
#[cfg(test)]
mod weapon_order_tests;

pub const BOBBY_PIN_FORM_ID: u32 = 0x0000_000A;



/// Gamebryo world units per meter (standard Bethesda RPG scale).
pub const UNITS_PER_METER: f32 = 70.0;

/// Wrap any angle in degrees into `(-180.0, 180.0]`.
#[inline]
pub fn wrap_angle_deg(deg: f32) -> f32 {
    let mut a = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

/// World compass bearing in `[0.0, 360.0)` from `from` to `to` (`0 = N (+Y)`, `90 = E (+X)`,
/// `180 = S (-Y)`, `270 = W (-X)`), matching `Camera::forward()`.
#[inline]
pub fn bearing_deg_to(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    if dx * dx + dy * dy < 1e-6 {
        return 0.0;
    }
    dx.atan2(dy).to_degrees().rem_euclid(360.0)
}

/// Relative compass bearing in `(-180.0, 180.0]` from `player_yaw_deg` toward `to`
/// (`0` = straight ahead, `+90` = right, `-90` = left, `±180` = directly behind).
#[inline]
pub fn relative_bearing_deg(player_yaw_deg: f32, from: Vec3, to: Vec3) -> f32 {
    wrap_angle_deg(bearing_deg_to(from, to) - player_yaw_deg)
}

/// Convert Gamebryo world units to meters.
#[inline]
pub fn units_to_meters(units: f32) -> f32 {
    (units.max(0.0)) / UNITS_PER_METER
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaypointTargetKind {
    Actor,
    Door,
    Location,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuestWaypoint {
    pub quest_title: String,
    pub label: String,
    pub world_pos: Option<Vec3>,
    pub distance_meters: Option<f32>,
    pub bearing_deg: Option<f32>,
    pub rel_bearing_deg: Option<f32>,
    pub target_kind: WaypointTargetKind,
}

impl QuestWaypoint {
    /// Format compact Fallout HUD objective line, e.g. `"OBJ: Talk to Doc Mitchell (4m)"`.
    pub fn format_banner(&self) -> String {
        if let Some(m) = self.distance_meters {
            let meters = m.round().max(1.0) as u32;
            format!("OBJ: {} ({}m)", self.label, meters)
        } else {
            format!("OBJ: {}", self.label)
        }
    }
}

/// Collect relative compass bearings (`-180..=180`) for all living hostile actors within `max_range`.
pub fn collect_hostile_compass_bearings(
    player_pos: Vec3,
    player_yaw_deg: f32,
    runtimes: &[ActorRuntime],
    max_range: f32,
) -> Vec<f32> {
    let max_sq = max_range * max_range;
    let mut out = Vec::new();
    for rt in runtimes {
        if matches!(rt.state, ActorAiState::Dead | ActorAiState::Inactive) || !rt.hostile {
            continue;
        }
        let d = rt.pos.sub(player_pos);
        if d.x * d.x + d.y * d.y <= max_sq {
            out.push(relative_bearing_deg(player_yaw_deg, player_pos, rt.pos));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum StimpakOutcome {
    Healed { amount: f32, remaining: u32 },
    AlreadyFull,
    NoneLeft,
}

pub const SPECIAL_NAMES: [&str; 7] = [
    "Strength",
    "Perception",
    "Endurance",
    "Charisma",
    "Intelligence",
    "Agility",
    "Luck",
];

pub const SPECIAL_SHORT_NAMES: [&str; 7] = ["STR", "PER", "END", "CHA", "INT", "AGI", "LCK"];

/// All 13 playable Fallout: New Vegas skills mapped to their exact `FalloutNV.esm` Actor Value
/// indices (`32`, `34..=45`) and governing S.P.E.C.I.A.L. attributes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Skill {
    Barter = 0,
    EnergyWeapons = 1,
    Explosives = 2,
    Guns = 3,
    Lockpick = 4,
    Medicine = 5,
    MeleeWeapons = 6,
    Repair = 7,
    Science = 8,
    Sneak = 9,
    Speech = 10,
    Survival = 11,
    Unarmed = 12,
}

impl Skill {
    pub const COUNT: usize = 13;

    pub const ALL: [Self; 13] = [
        Self::Barter,
        Self::EnergyWeapons,
        Self::Explosives,
        Self::Guns,
        Self::Lockpick,
        Self::Medicine,
        Self::MeleeWeapons,
        Self::Repair,
        Self::Science,
        Self::Sneak,
        Self::Speech,
        Self::Survival,
        Self::Unarmed,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        if idx < Self::ALL.len() {
            Some(Self::ALL[idx])
        } else {
            None
        }
    }

    /// Exact `FalloutNV.esm` `CTDA` `GetActorValue` (`func_id == 14`) index.
    pub const fn av_index(self) -> u32 {
        match self {
            Self::Barter => 32,
            Self::EnergyWeapons => 34,
            Self::Explosives => 35,
            Self::Lockpick => 36,
            Self::Medicine => 37,
            Self::MeleeWeapons => 38,
            Self::Repair => 39,
            Self::Science => 40,
            Self::Guns => 41,
            Self::Sneak => 42,
            Self::Speech => 43,
            Self::Survival => 44,
            Self::Unarmed => 45,
        }
    }

    pub const fn from_av_index(av: u32) -> Option<Self> {
        match av {
            32 => Some(Self::Barter),
            34 => Some(Self::EnergyWeapons),
            35 => Some(Self::Explosives),
            36 => Some(Self::Lockpick),
            37 => Some(Self::Medicine),
            38 => Some(Self::MeleeWeapons),
            39 => Some(Self::Repair),
            40 => Some(Self::Science),
            41 => Some(Self::Guns),
            42 => Some(Self::Sneak),
            43 => Some(Self::Speech),
            44 => Some(Self::Survival),
            45 => Some(Self::Unarmed),
            _ => None,
        }
    }

    /// Governing S.P.E.C.I.A.L. index (`0=STR, 1=PER, 2=END, 3=CHA, 4=INT, 5=AGI, 6=LCK`).
    pub const fn governing_special(self) -> usize {
        match self {
            Self::Barter => 3,        // CHA
            Self::EnergyWeapons => 1, // PER
            Self::Explosives => 1,    // PER
            Self::Guns => 5,          // AGI
            Self::Lockpick => 1,      // PER
            Self::Medicine => 4,      // INT
            Self::MeleeWeapons => 0,  // STR
            Self::Repair => 4,        // INT
            Self::Science => 4,       // INT
            Self::Sneak => 5,         // AGI
            Self::Speech => 3,        // CHA
            Self::Survival => 2,      // END
            Self::Unarmed => 2,       // END
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Barter => "Barter",
            Self::EnergyWeapons => "Energy Weapons",
            Self::Explosives => "Explosives",
            Self::Guns => "Guns",
            Self::Lockpick => "Lockpick",
            Self::Medicine => "Medicine",
            Self::MeleeWeapons => "Melee Weapons",
            Self::Repair => "Repair",
            Self::Science => "Science",
            Self::Sneak => "Sneak",
            Self::Speech => "Speech",
            Self::Survival => "Survival",
            Self::Unarmed => "Unarmed",
        }
    }

    pub const fn name_zh(self) -> &'static str {
        match self {
            Self::Barter => "交易",
            Self::EnergyWeapons => "能量武器",
            Self::Explosives => "爆破",
            Self::Guns => "枪械",
            Self::Lockpick => "开锁",
            Self::Medicine => "医疗",
            Self::MeleeWeapons => "近战武器",
            Self::Repair => "修理",
            Self::Science => "科学",
            Self::Sneak => "潜行",
            Self::Speech => "口才",
            Self::Survival => "生存",
            Self::Unarmed => "徒手",
        }
    }
}

/// Classic Fallout: New Vegas Traits selectable during Doc Mitchell's opening evaluation
/// (up to 2 traits, each pairing an iconic wasteland bonus with a genuine mechanical tradeoff).
/// Covers all 10 base-game playable `PERK` traits while preserving save IDs `0..=5`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Trait {
    WildWasteland = 0,
    TriggerDiscipline = 1,
    FourEyes = 2,
    GoodNatured = 3,
    HeavyHanded = 4,
    SmallFrame = 5,
    FastShot = 6,
    BuiltToDestroy = 7,
    Kamikaze = 8,
    LooseCannon = 9,
}

impl Trait {
    pub const COUNT: usize = 10;

    pub const ALL: [Self; 10] = [
        Self::WildWasteland,
        Self::TriggerDiscipline,
        Self::FourEyes,
        Self::GoodNatured,
        Self::HeavyHanded,
        Self::SmallFrame,
        Self::FastShot,
        Self::BuiltToDestroy,
        Self::Kamikaze,
        Self::LooseCannon,
    ];

    pub const fn id(self) -> u8 {
        self as u8
    }

    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::WildWasteland),
            1 => Some(Self::TriggerDiscipline),
            2 => Some(Self::FourEyes),
            3 => Some(Self::GoodNatured),
            4 => Some(Self::HeavyHanded),
            5 => Some(Self::SmallFrame),
            6 => Some(Self::FastShot),
            7 => Some(Self::BuiltToDestroy),
            8 => Some(Self::Kamikaze),
            9 => Some(Self::LooseCannon),
            _ => None,
        }
    }

    pub fn from_edid(edid: &str) -> Option<Self> {
        match edid.trim().to_ascii_lowercase().as_str() {
            "wildwasteland" => Some(Self::WildWasteland),
            "triggerdiscipline" => Some(Self::TriggerDiscipline),
            "foureyes" => Some(Self::FourEyes),
            "goodnatured" => Some(Self::GoodNatured),
            "heavyhanded" => Some(Self::HeavyHanded),
            "smallframe" => Some(Self::SmallFrame),
            "fastshot" => Some(Self::FastShot),
            "builttodestroy" => Some(Self::BuiltToDestroy),
            "kamikaze" => Some(Self::Kamikaze),
            "loosecannon" => Some(Self::LooseCannon),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::WildWasteland => "Wild Wasteland",
            Self::TriggerDiscipline => "Trigger Discipline",
            Self::FourEyes => "Four Eyes",
            Self::GoodNatured => "Good Natured",
            Self::HeavyHanded => "Heavy Handed",
            Self::SmallFrame => "Small Frame",
            Self::FastShot => "Fast Shot",
            Self::BuiltToDestroy => "Built to Destroy",
            Self::Kamikaze => "Kamikaze",
            Self::LooseCannon => "Loose Cannon",
        }
    }

    pub const fn effect_summary(self) -> &'static str {
        match self {
            Self::WildWasteland => "Unlocks bizarre Mojave encounters & easter-egg flavor lines",
            Self::TriggerDiscipline => "+20% V.A.T.S. & firearm accuracy, -20% fire rate",
            Self::FourEyes => "+1 PER while wearing eyewear/armor, -1 base PER",
            Self::GoodNatured => "+5 Speech/Med/Rep/Sci/Barter, -5 Combat skills",
            Self::HeavyHanded => "+20% melee & explosive damage, -20% crit bonus",
            Self::SmallFrame => "+1 AGI, -15 lbs max carry weight",
            Self::FastShot => "+20% firearm fire rate, -20% accuracy",
            Self::BuiltToDestroy => "+3% critical chance, +15% weapon wear",
            Self::Kamikaze => "+10 Max AP, -2 Damage Threshold (DT)",
            Self::LooseCannon => "+30% thrown weapon speed, -25% range",
        }
    }
}

/// Classic Courier Six name presets shown in Doc Mitchell's medical chart (Step 3).
pub const COURIER_NAME_PRESETS_EN: [&str; 3] = ["Courier Six", "Mojave Ranger", "Vegas Ghost"];
pub const COURIER_NAME_PRESETS_ZH: [&str; 3] = ["六号信使", "莫哈韦游侠", "维加斯幽灵"];

/// Starter Perks selectable on Level-Up, each wired to real mechanical effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Perk {
    Toughness = 0,
    IntenseTraining = 1,
    SwiftLearner = 2,
    Gunslinger = 3,
    Educated = 4,
    LifeGiver = 5,
    StrongBack = 6,
}

impl Perk {
    pub const ALL: [Self; 7] = [
        Self::Toughness,
        Self::IntenseTraining,
        Self::SwiftLearner,
        Self::Gunslinger,
        Self::Educated,
        Self::LifeGiver,
        Self::StrongBack,
    ];

    pub const fn id(self) -> u8 {
        self as u8
    }

    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Toughness),
            1 => Some(Self::IntenseTraining),
            2 => Some(Self::SwiftLearner),
            3 => Some(Self::Gunslinger),
            4 => Some(Self::Educated),
            5 => Some(Self::LifeGiver),
            6 => Some(Self::StrongBack),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Toughness => "Toughness",
            Self::IntenseTraining => "Intense Training",
            Self::SwiftLearner => "Swift Learner",
            Self::Gunslinger => "Gunslinger",
            Self::Educated => "Educated",
            Self::LifeGiver => "Life Giver",
            Self::StrongBack => "Strong Back",
        }
    }

    pub const fn effect_summary(self) -> &'static str {
        match self {
            Self::Toughness => "+3 Damage Threshold (DT)",
            Self::IntenseTraining => "+1 to lowest S.P.E.C.I.A.L. attribute",
            Self::SwiftLearner => "+15% XP from all sources",
            Self::Gunslinger => "+15% V.A.T.S. hit chance",
            Self::Educated => "+2 Skill points per level-up",
            Self::LifeGiver => "+30 Max Health immediately",
            Self::StrongBack => "+50 lbs Carry Weight",
        }
    }
}

/// Authentic Fallout: New Vegas base skill formula:
/// `2 + 2 * governing_SPECIAL + (LUCK + 1) / 2`.
#[inline]
pub fn compute_base_skill(special: [u8; 7], skill: Skill) -> u8 {
    let gov = special[skill.governing_special()].clamp(1, 10) as u16;
    let luck = special[6].clamp(1, 10) as u16;
    (2 + 2 * gov + (luck + 1) / 2).min(100) as u8
}

/// Resolve an English display name for any FNV skill or S.P.E.C.I.A.L. Actor Value index.
pub fn actor_value_name_en(av_index: u32) -> &'static str {
    if let Some(sk) = Skill::from_av_index(av_index) {
        return sk.name();
    }
    match av_index {
        5 => "Strength",
        6 => "Perception",
        7 => "Endurance",
        8 => "Charisma",
        9 => "Intelligence",
        10 => "Agility",
        11 => "Luck",
        _ => "Skill",
    }
}

/// Authentic Fallout close-up dialogue camera framing and NPC face-turn yaw target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DialogueCameraTarget {
    pub cam_yaw_deg: f32,
    pub cam_pitch_deg: f32,
    pub cam_fov_deg: f32,
    pub npc_yaw_rad: f32,
}

/// Compute close-up dialogue camera `(yaw, pitch, fov=42°)` and NPC face-turn yaw (`rad`).
/// Aims squarely at the NPC's upper-chest / face band (`~0.81 * height` for humanoids) so the
/// face sits cleanly in the open center viewport window between the top subtitle panel and bottom
/// topic list, while smoothly turning the NPC toward the player.
pub fn compute_dialogue_camera_target(
    player_eye: Vec3,
    actor_pos: Vec3,
    actor_aabb: Aabb,
    is_creature: bool,
) -> DialogueCameraTarget {
    let h = (actor_aabb.max.z - actor_aabb.min.z).max(24.0);
    let face_frac = if is_creature { 0.68 } else { 0.81 };
    let target_pt = Vec3::new(
        (actor_aabb.min.x + actor_aabb.max.x) * 0.5,
        (actor_aabb.min.y + actor_aabb.max.y) * 0.5,
        actor_aabb.min.z + h * face_frac,
    );
    let dir = target_pt.sub(player_eye).normalize_or_z();
    let cam_yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
    let cam_pitch_deg = dir.z.clamp(-0.75, 0.75).asin().to_degrees().clamp(-32.0, 26.0);

    let dx = player_eye.x - actor_pos.x;
    let dy = player_eye.y - actor_pos.y;
    let npc_yaw_rad = if dx * dx + dy * dy < 1e-4 {
        0.0
    } else {
        actor_facing_yaw_rad(dx, dy, is_creature)
    };

    DialogueCameraTarget {
        cam_yaw_deg,
        cam_pitch_deg,
        cam_fov_deg: 42.0,
        npc_yaw_rad,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCategory {
    All,
    Weapons,
    Apparel,
    Aid,
    Ammo,
    Misc,
}

impl ItemCategory {
    pub const ALL_TABS: [Self; 6] = [
        Self::All,
        Self::Weapons,
        Self::Apparel,
        Self::Aid,
        Self::Ammo,
        Self::Misc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Weapons => "WEAP",
            Self::Apparel => "ARMO",
            Self::Aid => "AID",
            Self::Ammo => "AMMO",
            Self::Misc => "MISC",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InventoryItem {
    pub form_id: u32,
    pub count: u32,
    /// Item condition percentage (`0.0..=100.0`, default `100.0`).
    pub condition: f32,
}

impl InventoryItem {
    pub fn new(form_id: u32, count: u32) -> Self {
        Self {
            form_id,
            count,
            condition: 100.0,
        }
    }
}

/// Active timed scripted magic/ingestible effect driving `Begin ScriptEffectStart` (`0x0011`),
/// `Begin ScriptEffectUpdate` (`0x0013`), and `Begin ScriptEffectFinish` (`0x0012`).
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveScriptEffect {
    pub target_ref_id: u32,
    pub target_base_id: u32,
    pub source_form_id: u32,
    pub mgef_id: u32,
    pub script_id: u32,
    pub duration_secs: f32,
    pub elapsed_secs: f32,
    pub started: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestProgress {
    pub quest_id: u32,
    pub edid: String,
    pub title: String,
    pub stage: i16,
    pub completed: bool,
    pub objective: String,
}

/// The engine's Stimpak item. Prefer the loaded `DOBJ` slot 0, while retaining
/// the canonical FalloutNV base and localized ALCH identity fallbacks when an
/// overlaid data set points DOBJ at a different item.
pub fn is_engine_stimpak(esm: &EsmIndex, form_id: u32) -> bool {
    let named_alch = || {
        esm.alchs.get(&form_id).is_some_and(|a| {
            a.edid.to_ascii_lowercase().contains("stimpak")
                || a.full_name.to_ascii_lowercase().contains("stimpak")
        })
    };
    let canonical = form_id == crate::identity::BASE_STIMPAK;
    match esm.default_objects.as_ref().and_then(|d| d.slot(0)) {
        Some(id) => id == form_id || canonical || named_alch(),
        None => canonical || named_alch(),
    }
}

/// Debug `--cheats` Trainer teleport table (lives in `cheats.rs`; never used by gameplay).
pub use crate::cheats::{FastTravelTarget, FAST_TRAVEL_LOCATIONS};

/// Authentic Fallout: New Vegas Damage Threshold (DT) combat formula:
/// `dmg = max(base_dmg * 0.2, base_dmg - target_dt) * (2.0 if headshot else 1.0)`.
pub fn compute_damage(base_dmg: f32, target_dt: f32, headshot: bool) -> f32 {
    let mitigated = crate::combat::mitigate_dt(None, base_dmg, target_dt);
    if headshot {
        mitigated * 2.0
    } else {
        mitigated
    }
}

/// Calendar globals are already persisted by the save system. Months are zero-based.
#[derive(Clone, Copy)]
pub(crate) struct GameDate {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub days_passed: i32,
}

impl GameDate {
    fn month_days(self) -> i32 {
        match self.month {
            1 if self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0) => 29,
            1 => 28,
            3 | 5 | 8 | 10 => 30,
            _ => 31,
        }
    }

    pub(crate) fn previous(mut self) -> Self {
        self.days_passed -= 1;
        self.day -= 1;
        if self.day < 1 {
            if self.month == 0 {
                self.year -= 1;
            }
            self.month = (self.month + 11) % 12;
            self.day = self.month_days();
        }
        self
    }

    fn next(mut self) -> Self {
        self.days_passed += 1;
        self.day += 1;
        if self.day > self.month_days() {
            self.day = 1;
            self.month = (self.month + 1) % 12;
            if self.month == 0 {
                self.year += 1;
            }
        }
        self
    }
}

#[derive(Clone, Debug)]
pub struct RpgState {
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub xp: u32,
    pub xp_next: u32,
    pub caps: u32,
    pub special: [u8; 7],
    /// Courier's chosen name on Doc Mitchell's medical chart (Step 3).
    pub courier_name: String,
    /// Player gender flag driven by `SexChange` (`0x11E7`) and read by `GetIsSex` (`CTDA` 70 / `0x1046`).
    pub player_is_female: bool,
    /// Furniture reference FormID the player is currently sitting/lying on (for `IsCurrentFurnitureRef`).
    pub player_furniture_ref_id: Option<u32>,
    /// Up to 2 classic Fallout: New Vegas Traits selected during Doc Mitchell's evaluation.
    pub traits: Vec<Trait>,
    /// 3 Tag Skills (`+15` bonus each) selected via `SetPlayerTagSkill` / `SetTagSkills`.
    pub tag_skills: [bool; 13],
    /// Slot mapping `0..=2` backing `SetPlayerTagSkill <Skill> <Slot>` (`VCG01TestSCRIPT`).
    pub tag_skill_slots: [Option<Skill>; 3],
    /// Skill points spent on each of the 13 FNV skills during Level-Up.
    pub skill_points_spent: [u8; 13],
    /// Unlocked starter Perks.
    pub perks: Vec<Perk>,
    /// Unspent skill points granted on Level-Up.
    pub pending_skill_points: u32,
    /// Unspent perk selections granted on Level-Up.
    pub pending_perks: u32,
    /// True once the player confirms S.P.E.C.I.A.L. & Tag Skills during character creation.
    pub char_created: bool,
    /// Passed dialogue checks. XP is controlled by the selected INFO's scripts.
    pub passed_skill_checks: HashSet<u32>,
    pub inventory: Vec<InventoryItem>,
    pub equipped_weapon: Option<u32>,
    /// True when the player's equipped weapon is holstered (starts true in Doc Mitchell's clinic).
    pub weapon_holstered: bool,
    pub equipped_armor: Option<u32>,
    pub ammo_in_clip: HashMap<u32, u32>,
    pub picked_up_refs: HashSet<u32>,
    pub container_contents: HashMap<u32, Vec<InventoryItem>>,
    pub dead_actors: HashSet<u32>,
    pub actor_loot: HashMap<u32, Vec<InventoryItem>>,
    pub quests: Vec<QuestProgress>,
    /// Whether the Courier has received the Pip-Boy 3000 (`false` on fresh New Game until real ESM script grants it).
    pub has_pipboy: bool,
    /// Discovered exterior Mojave locations eligible for authentic Pip-Boy DATA Fast Travel.
    pub discovered_locations: HashSet<String>,
    /// Optional `--cheats` God Mode (`tgm`): infinite HP, infinite AP, infinite ammo, 0 damage taken.
    pub god_mode: bool,
    /// User-selected or `ForceActiveQuest`-selected tracked quest FormID.
    pub tracked_quest_id: Option<u32>,
    /// Whether Hardcore mode is enabled (`SetHardcore` / `IsHardcore`).
    pub is_hardcore: bool,
    /// Global simulation time multiplier (`SetGlobalTimeMultiplier`).
    pub time_scale: f32,
    pub talked_to_npcs: HashSet<u32>,
    /// Runtime `GLOB` values modified by `SCDA` scripts (falls back to `EsmIndex::globals`).
    pub globals: HashMap<u32, f32>,
    /// Door/container `REFR` FormIDs unlocked via lockpicking or `Unlock` script opcode.
    pub unlocked_refs: HashSet<u32>,
    /// `REFR` FormIDs disabled via `Disable`/`MarkForDelete` script opcodes.
    pub disabled_refs: HashSet<u32>,
    /// `REFR` FormIDs explicitly enabled via `Enable` script opcode (overrides `InitiallyDisabled`).
    pub enabled_refs: HashSet<u32>,
    /// `REFR` FormIDs flagged destroyed/inoperable via `SetDestroyed` (e.g. clinic door during intro).
    pub destroyed_refs: HashSet<u32>,
    /// `SayOnce` dialogue `INFO` FormIDs already spoken in this playthrough.
    pub said_infos: HashSet<u32>,
    /// Topics unlocked via `AddTopic` (`0x1058`) or `INFO::NAME` (`add_topics`).
    pub known_topics: HashSet<u32>,
    /// Persistent script local variables keyed by `(owner_form_id, var_index)`.
    pub script_locals: HashMap<(u32, u16), f32>,
    /// Milestone M7a: exact lossless `u32` FormID storage for `SCRV` local `ref` variables
    /// keyed by `(owner_form_id, var_index)` (avoids `f32` precision loss for IDs `>= 0x0100_0000`).
    pub script_ref_locals: HashMap<(u32, u16), u32>,
    /// Completed quest stages `(quest_id, stage)`.
    pub completed_stages: HashSet<(u32, i16)>,
    /// Quests explicitly stopped via `StopQuest` (or failed via `FailQuest`).
    /// Tracked independently from `QuestProgress::completed` per GECK semantics so
    /// `CompleteQuest` keeps a quest script running until `StopQuest`, and `StopQuest`
    /// does not mark an unfinished quest completed.
    pub stopped_quests: HashSet<u32>,
    /// Quests marked failed via `FailQuest` or `QSDT & 0x02` (distinct from `completed`).
    pub failed_quests: HashSet<u32>,
    /// Idempotent map of dead actor reference FormID -> base FormID for `GetDeadCount`.
    pub dead_ref_bases: HashMap<u32, u32>,
    /// Displayed & completed quest objectives `(quest_id, obj_index)`.
    pub displayed_objectives: HashSet<(u32, i32)>,
    pub completed_objectives: HashSet<(u32, i32)>,
    /// Explicit Pip-Boy grants (`AddNote`, terminal entries). Physical NOTE
    /// stacks remain in inventory so taking, transferring and saving stay reversible.
    pub notes: HashSet<u32>,
    /// Faction reputations `(fame, infamy)` keyed by `REPU` FormID.
    pub reputations: HashMap<u32, (f32, f32)>,
    /// Persistent merchant caps & trading stock keyed by merchant `NPC_` base FormID.
    pub merchant_caps: HashMap<u32, u32>,
    pub merchant_stock: HashMap<u32, Vec<InventoryItem>>,
    /// Phase B: Computer terminal `REFR` FormIDs unlocked via ROBCO Termlink hacking.
    pub hacked_terminals: HashSet<u32>,
    /// Phase B: Whether the player has crafted at a campfire (`By a Campfire on the Trail`).
    pub campfire_crafted: bool,
    /// Phase B: Whether Sunny Smiles & Cheyenne are actively following the player.
    /// Phase B: *Ghost Town Gunfight* (`VMS16`) townsfolk recruitment flags & battle progress.
    /// PR #13: Live Script Director & Evil Route (*Run Goodsprings Run*, `VMS16b`) progress.
    /// Transient queue of Fallout top-left Reputation Gained/Lost banners emitted by quest/script actions.
    pub pending_reputation_banners: Vec<crate::director::ReputationBannerEvent>,
    /// Number of witnessed thefts committed locally (repeated `>= 2` turns witnesses hostile).
    pub local_theft_count: u32,
    /// Runtime on/off toggle states for interactive world tabletop radios (`REFR` FormID -> is_on).
    pub radio_states: HashMap<u32, bool>,
    /// Route A Phase 2: whether fast travel is enabled (`EnableFastTravel` `0x1111`, default `true`).
    pub fast_travel_enabled: bool,
    /// Third argument of `EnableFastTravel` (`keepOnCellChange`): when `false` (default),
    /// exiting an interior cell to an exterior worldspace restores fast travel.
    pub fast_travel_persist_cell_change: bool,
    /// Route A Phase 2: map marker FormIDs revealed via `ShowMap` (`0x1055`) / `ShowAllMapMarkers` (`0x11f8`).
    pub shown_map_markers: HashSet<u32>,
    /// Route A Phase 4: ESM `MapMarker` FormIDs visible on the Pip-Boy World Map.
    pub visible_map_markers: HashSet<u32>,
    /// Route A Phase 4: ESM `MapMarker` FormIDs discovered & fast-travelable on the Pip-Boy World Map.
    pub discovered_map_markers: HashSet<u32>,
    /// Route A Phase 4: Generic Bethesda Companion Manager (active party, stances, shared inventory, unconsciousness).
    pub companions: crate::companion::CompanionManager,
    /// Route A Phase 2: factions explicitly hostile to player (`SetPCEnemyOfFaction` `0x10c6`).
    pub pc_enemy_factions: HashSet<u32>,
    /// Route A Phase 2: radio broadcast station states (`SetBroadcastState` `0x11d5`).
    pub broadcast_states: HashMap<u32, bool>,
    /// Route A Phase 2: destructible ref accumulated damage & stage (`0..=3`) for `DamageObject` / `OnDestructionStageChange`.
    pub destruction_stages: HashMap<u32, (f32, u8)>,
    /// Route A Phase 2: active timed scripted `MGEF` effects (`ScriptEffectStart`/`Update`/`Finish`).
    pub active_script_effects: Vec<ActiveScriptEffect>,
    /// Route A Phase 2: unlocked challenge FormIDs (`UnlockChallenge` `0x125e`).
    pub unlocked_challenges: HashSet<u32>,
    /// Milestone M7a: cumulative progress counters per `CHAL` FormID.
    pub challenge_progress: HashMap<u32, u32>,
    /// Milestone M7a: completion counts per `CHAL` FormID.
    pub challenge_completions: HashMap<u32, u32>,
    /// Milestone M7a: `CHAL` FormIDs stripped of their recurring flag via `RemoveRecurringFromChallenge` (`0x126C`).
    pub removed_recurring_challenges: HashSet<u32>,
    /// Route A Phase 2: runtime `AddFormToFormList` (`0x1233`) additions (`flst_id -> form_ids`).
    pub dynamic_form_lists: HashMap<u32, Vec<u32>>,
    /// Route A Phase 2: per-quest script tick delay overrides (`SetQuestDelay` `0x11dc`).
    pub quest_delays: HashMap<u32, f32>,
    /// Route A Phase 2: Power Armor training flag (`SetPCCanUsePowerArmor` `0x1229`).
    pub pc_can_use_power_armor: bool,
    /// Route A Phase 2: tracked PC misc stat counters (`GetPCMiscStat` / `ModPCMiscStat` / `IncrementPCMiscStat`).
    pub pc_misc_stats: HashMap<u16, i32>,
    /// Route A Phase 2: active player teammate ref FormIDs (`SetPlayerTeammate` `0x11c5`).
    pub player_teammates: HashSet<u32>,
    /// Route A Phase 2: persistent cross-cell actor placements (`WorldActorRegistry`).
    pub world_actors: WorldActorRegistry,
    /// Route A Phase 3: live `FalloutNV.esm` `GMST` formula constants.
    pub gmst: GmstRules,
    /// Route A Phase 3: accumulated radiation (`0.0..=1000.0` RADs) driving FNV Radiation Sickness tiers.
    pub rads: f32,
    /// Remaining underwater breath in seconds (drains while submerged, max `25 + 3 * END`).
    pub breath_secs: f32,
    /// Route A Phase 3: active timed `ALCH`/`MGEF` effects persisted across frames & `SaveData` v6.
    pub active_effects: Vec<ActiveEffect>,
    /// Route A Phase 3: owned real ESM `PERK`s (`perk_form_id -> rank`).
    pub esm_perks: HashMap<u32, u8>,
    /// Route A Phase 3: 6-limb condition percentages `[Head, Torso, LeftArm, RightArm, LeftLeg, RightLeg]` (`0..=100`).
    pub limb_conditions: [f32; 6],
    /// Route A Phase 3: active weather override FormID (`ForceWeather` / `SetWeather` / `ReleaseWeatherOverride`).
    pub forced_weather_id: Option<u32>,
    /// Cached stat modifiers from `ENCH` equipment + timed `ActiveEffect`s + `PERK` Abilities + Radiation Sickness.
    pub cached_stat_mods: ActorStatModifiers,
    /// Cached mechanical entry-point modifiers from owned real ESM `PERK`s (`PRKE`).
    pub cached_perk_mods: PerkModifiers,
    /// Brief subtle visual blur pulse timer triggered when the player's Head limb is crippled.
    pub head_cripple_blur_timer: f32,
    // ---- Engine Stage 1: Generic runtime state for promoted SCDA opcodes, Stealth & Pickpocket ----
    /// Explicit per-item condition map (`form_id -> 0.0..=100.0`) kept in sync with `inventory`.
    pub item_conditions: HashMap<u32, f32>,
    /// Per-ref scale overrides (`SetScale` / `GetScale`).
    pub ref_scales: HashMap<u32, f32>,
    /// Per-ref Euler angle overrides in degrees `[pitch_x, roll_y, yaw_z]` (`SetAngle` / `Rotate` / `GetAngle`).
    pub ref_angles: HashMap<u32, [f32; 3]>,
    /// Dynamic per-ref ownership overrides (`SetOwnership` -> `Some(owner_id)`, `ClearOwnership` -> `None`).
    pub ref_ownership_overrides: HashMap<u32, Option<u32>>,
    /// Dynamic per-cell ownership overrides (`SetCellOwnership`).
    pub cell_ownership_overrides: HashMap<u32, Option<u32>>,
    /// Dynamic per-cell public flags (`SetCellPublicFlag` / `SetCellPublicFlagEx`).
    pub cell_public_overrides: HashMap<u32, bool>,
    /// Slain actor refs converted to energy ash/goo piles (`AttachAshPile`: `1=Ash, 2=Goo`).
    pub ash_piles: HashMap<u32, u8>,
    /// Dynamic per-actor `CSTY` Combat Style overrides (`SetCombatStyle`).
    pub actor_combat_styles: HashMap<u32, u32>,
    /// Dynamic per-actor visibility alpha (`SetActorAlpha`, `0.0..=1.0`).
    pub actor_alphas: HashMap<u32, f32>,
    /// Dynamic per-actor display name overrides (`SetActorFullName`).
    pub actor_full_names: HashMap<u32, String>,
    /// Dynamic per-actor disposition values (`SetDisposition`, `0..=100`).
    pub actor_dispositions: HashMap<u32, i32>,
    /// Dynamic per-actor force-sneak flags (`SetForceSneak`).
    pub actor_force_sneak: HashMap<u32, bool>,
    /// Slain actor killer registry (`victim_ref_or_base -> killer_ref_id`) backing `IsKiller`.
    pub actor_killers: HashMap<u32, u32>,
    /// Live actor knockdown states (`0=standing, 1=knocked_down, 2=getting_up`) backing `GetKnockedState`.
    pub actor_knocked_states: HashMap<u32, u8>,
    /// Active scripted animation group IDs (`PlayGroup`) backing `IsAnimPlaying` & `GetAnimAction`.
    pub actor_anim_groups: HashMap<u32, u16>,
    /// Active scripted idle EDIDs (`PlayIdle` / `PickIdle`) backing `IsIdlePlaying`.
    pub actor_playing_idles: HashMap<u32, String>,
    /// Global World Map visibility / reachability flags (`SetAllVisible` / `SetAllReachable`).
    pub map_all_visible: bool,
    pub map_all_reachable: bool,
    /// Dynamic quest-object flags (`SetQuestObject`).
    pub quest_object_overrides: HashMap<u32, bool>,
    /// Dynamic item value overrides (`SetItemValue`).
    pub item_value_overrides: HashMap<u32, u32>,
    /// Dynamic Radiant AI package duration overrides in hours (`SetPackDuration`).
    pub pack_duration_overrides: HashMap<u32, i32>,
    /// Live navmesh / portal availability overrides (`EnableNavmesh`, `EnableLinkedPathPoints`, `DisableLinkedPathPoints`).
    pub disabled_navmeshes: HashSet<u32>,
    pub enabled_navmesh_keys: HashMap<String, bool>,
    pub disabled_path_links: HashSet<u32>,
    /// Active timed 3D acoustic noise pulses (`CreateDetectionEvent`, gunfire, explosions) consumed by Stealth.
    pub active_noise_events: Vec<DetectionNoiseEvent>,
    /// Living NPC reference FormIDs who caught the player pickpocketing (blocks retry until reset).
    pub pickpocket_caught_refs: HashSet<u32>,
    /// Lifetime count of items stolen or pickpocketed.
    pub stolen_items_count: u32,
    // ---- Engine Stage 2: Weapon Mods, Special Ammo, Faction Disguise & Hardcore Survival ----
    /// Installed `IMOD` FormIDs per weapon FormID (max 3 slots matching `WMI1..3`, persisted in SaveData v9).
    pub installed_weapon_mods: HashMap<u32, Vec<u32>>,
    /// Active selected `AMMO` FormID per weapon FormID (persisted in SaveData v9).
    pub selected_ammo_by_weapon: HashMap<u32, u32>,
    /// Shot counter for `WEAP_MOD_REGENERATE_AMMO` (refunds 1 round every 4 shots).
    pub ammo_recycle_counter: u32,
    /// Active faction disguise canonical `FACT` FormID derived from equipped armor (`ARMO::SCRI` / `FLST`).
    pub active_disguise_faction_id: Option<u32>,
    pub active_disguise_name_en: String,
    pub active_disguise_name_zh: String,
    /// True once a close-range guard / officer / sniffer saw through the current disguise.
    pub disguise_blown: bool,
    /// Transient pending disguise enter/exit notification emitted on equip/unequip.
    pub pending_disguise_event: Option<DisguiseChangeEvent>,
    /// Transient sets of scene actor refs whose hostility was flipped solely by active disguise.
    pub disguise_pacified_refs: HashSet<u32>,
    pub disguise_provoked_refs: HashSet<u32>,
    /// Hardcore Mode survival meters (`0.0..=1000.0`, thresholds at `200/400/600/800/1000=Fatal`).
    pub dehydration_h2o: f32,
    pub starvation_fod: f32,
    pub sleep_deprivation_slp: f32,
    /// Engine Stage 4: Caravan career stats & custom deck `CCRD` FormIDs.
    pub caravan_wins: u32,
    pub caravan_losses: u32,
    pub caravan_deck_ids: Vec<u32>,
    /// Engine Stage 4: Per-casino (`CSNO` FormID) chip balance, net winnings, comp tier & ban status.
    pub casino_standings: HashMap<u32, crate::minigames::CasinoStanding>,
    /// Engine Stage 4: Active `IMGS` ImageSpace FormID set via `SetImageSpace` (`0x1141`).
    pub active_image_space: Option<u32>,
    /// Engine Stage 4: Pending V.A.T.S. target ref requested via `SetVATSTarget` (`0x11EB`).
    pub pending_vats_target: Option<u32>,
    // ---- Engine Phase B3: Persistent cell deltas & generic `GMST` cell respawn ----
    /// Cumulative elapsed in-game hours (monotonic across midnight/days, unlike `game_hour % 24.0`).
    pub total_game_hours: f64,
    /// Last visit timestamp (`total_game_hours`) per interior/exterior cell FormID.
    pub cell_last_visited_hours: HashMap<u32, f64>,
    /// Timestamp (`total_game_hours`) when a cell was marked cleared (uses `iHoursToRespawnCellCleared`).
    pub cell_cleared_hours: HashMap<u32, f64>,
    /// Looted containers tracked for cell respawn: `cont_ref_id -> (cell_form_id, cont_base_id, looted_at_hours)`.
    pub looted_containers: HashMap<u32, (u32, u32, f64)>,
    /// Slain actors tracked for cell respawn: `actor_ref_id -> (cell_form_id, base_id, is_creature, died_at_hours)`.
    pub dead_respawnable_actors: HashMap<u32, (u32, u32, bool, f64)>,
    // ---- Milestone M11: BPTD Body-Part Dismemberment & Gore ----
    /// Dismembered limb bitmask (`LIMB_MASK_*`: `0x01=Head..0x20=RLeg`) keyed by actor ref FormID.
    pub dismembered_actors: HashMap<u32, u8>,
    /// Global gore-disabled toggle (`IsGoreDisabled` `0x1226`).
    pub gore_disabled: bool,
    // ---- Milestone M12: data-driven factions, death pipeline & condition snapshot ----
    /// Runtime faction memberships & `SetEnemy`/`SetAlly` reaction overrides (persisted).
    pub faction_runtime: openbryo_formats::factions::FactionRuntime,
    /// Live per-actor / lock / door snapshot consumed by `CTDA` and script opcodes (transient).
    pub world_snapshot: std::sync::Arc<openbryo_formats::esm::WorldSnapshot>,
    /// Deaths awaiting `Begin OnDeath` dispatch by the `ScriptDirector` (transient).
    pub pending_deaths: Vec<crate::combat::ActorDeathEvent>,
    /// Seed of the deterministic gameplay RNG (`GetRandomPercent`, to-hit rolls).
    pub rng_seed: u64,
    /// Monotonic RNG epoch advanced every director tick.
    pub rng_epoch: u64,
    /// Player crouch/sneak state mirrored from the controller each frame.
    pub player_sneaking: bool,
    /// Current in-game hour (`0.0..24.0`) mirrored from the clock each frame.
    pub game_hour: f32,
    /// Next FormID handed out to refs created by `PlaceAtMe` (`0xFF` created-ref range).
    pub next_spawn_ref_id: u32,
    /// Spawned refs `ref -> base` created by `PlaceAtMe` / `PlaceLeveledActorAtMe` (persisted).
    pub spawned_refs: HashMap<u32, u32>,
    /// Live equipped items of non-player actors (`EquipItem` / `UnequipItem`), keyed by ref.
    pub actor_equipped: HashMap<u32, Vec<u32>>,
}

impl Default for RpgState {
    fn default() -> Self {
        Self {
            hp: 120.0,
            max_hp: 120.0,
            ap: 85.0,
            max_ap: 85.0,
            level: 1,
            xp: 0,
            xp_next: 200,
            caps: 50,
            special: [5, 5, 5, 5, 5, 5, 5],
            courier_name: "Courier Six".to_string(),
            player_is_female: false,
            player_furniture_ref_id: None,
            traits: Vec::new(),
            tag_skills: [false; 13],
            tag_skill_slots: [None; 3],
            skill_points_spent: [0; 13],
            perks: Vec::new(),
            pending_skill_points: 0,
            pending_perks: 0,
            char_created: false,
            passed_skill_checks: HashSet::new(),
            inventory: Vec::new(),
            equipped_weapon: None,
            weapon_holstered: false,
            equipped_armor: None,
            ammo_in_clip: HashMap::new(),
            picked_up_refs: HashSet::new(),
            container_contents: HashMap::new(),
            dead_actors: HashSet::new(),
            actor_loot: HashMap::new(),
            quests: Vec::new(),
            has_pipboy: true,
            discovered_locations: HashSet::new(),
            god_mode: false,
            tracked_quest_id: None,
            is_hardcore: false,
            time_scale: 1.0,
            talked_to_npcs: HashSet::new(),
            globals: HashMap::new(),
            unlocked_refs: HashSet::new(),
            disabled_refs: HashSet::new(),
            enabled_refs: HashSet::new(),
            destroyed_refs: HashSet::new(),
            said_infos: HashSet::new(),
            known_topics: HashSet::new(),
            script_locals: HashMap::new(),
            script_ref_locals: HashMap::new(),
            completed_stages: HashSet::new(),
            stopped_quests: HashSet::new(),
            failed_quests: HashSet::new(),
            dead_ref_bases: HashMap::new(),
            displayed_objectives: HashSet::new(),
            completed_objectives: HashSet::new(),
            notes: HashSet::new(),
            reputations: HashMap::new(),
            merchant_caps: HashMap::new(),
            merchant_stock: HashMap::new(),
            hacked_terminals: HashSet::new(),
            campfire_crafted: false,
            pending_reputation_banners: Vec::new(),
            local_theft_count: 0,
            radio_states: HashMap::new(),
            fast_travel_enabled: true,
            fast_travel_persist_cell_change: false,
            shown_map_markers: HashSet::new(),
            visible_map_markers: HashSet::new(),
            discovered_map_markers: HashSet::new(),
            companions: crate::companion::CompanionManager::new(),
            pc_enemy_factions: HashSet::new(),
            broadcast_states: HashMap::new(),
            destruction_stages: HashMap::new(),
            active_script_effects: Vec::new(),
            unlocked_challenges: HashSet::new(),
            challenge_progress: HashMap::new(),
            challenge_completions: HashMap::new(),
            removed_recurring_challenges: HashSet::new(),
            dynamic_form_lists: HashMap::new(),
            quest_delays: HashMap::new(),
            pc_can_use_power_armor: false,
            pc_misc_stats: HashMap::new(),
            player_teammates: HashSet::new(),
            world_actors: WorldActorRegistry::new(),
            gmst: GmstRules::legacy_default(),
            rads: 0.0,
            breath_secs: 30.0,
            active_effects: Vec::new(),
            esm_perks: HashMap::new(),
            limb_conditions: [100.0; 6],
            forced_weather_id: None,
            cached_stat_mods: ActorStatModifiers::default(),
            cached_perk_mods: PerkModifiers::default(),
            head_cripple_blur_timer: 0.0,
            item_conditions: HashMap::new(),
            ref_scales: HashMap::new(),
            ref_angles: HashMap::new(),
            ref_ownership_overrides: HashMap::new(),
            cell_ownership_overrides: HashMap::new(),
            cell_public_overrides: HashMap::new(),
            ash_piles: HashMap::new(),
            actor_combat_styles: HashMap::new(),
            actor_alphas: HashMap::new(),
            actor_full_names: HashMap::new(),
            actor_dispositions: HashMap::new(),
            actor_force_sneak: HashMap::new(),
            actor_killers: HashMap::new(),
            actor_knocked_states: HashMap::new(),
            actor_anim_groups: HashMap::new(),
            actor_playing_idles: HashMap::new(),
            map_all_visible: false,
            map_all_reachable: false,
            quest_object_overrides: HashMap::new(),
            item_value_overrides: HashMap::new(),
            pack_duration_overrides: HashMap::new(),
            disabled_navmeshes: HashSet::new(),
            enabled_navmesh_keys: HashMap::new(),
            disabled_path_links: HashSet::new(),
            active_noise_events: Vec::new(),
            pickpocket_caught_refs: HashSet::new(),
            stolen_items_count: 0,
            installed_weapon_mods: HashMap::new(),
            selected_ammo_by_weapon: HashMap::new(),
            ammo_recycle_counter: 0,
            active_disguise_faction_id: None,
            active_disguise_name_en: String::new(),
            active_disguise_name_zh: String::new(),
            disguise_blown: false,
            pending_disguise_event: None,
            disguise_pacified_refs: HashSet::new(),
            disguise_provoked_refs: HashSet::new(),
            dehydration_h2o: 0.0,
            starvation_fod: 0.0,
            sleep_deprivation_slp: 0.0,
            caravan_wins: 0,
            caravan_losses: 0,
            caravan_deck_ids: Vec::new(),
            casino_standings: HashMap::new(),
            active_image_space: None,
            pending_vats_target: None,
            total_game_hours: 0.0,
            cell_last_visited_hours: HashMap::new(),
            cell_cleared_hours: HashMap::new(),
            looted_containers: HashMap::new(),
            dead_respawnable_actors: HashMap::new(),
            dismembered_actors: HashMap::new(),
            gore_disabled: false,
            faction_runtime: Default::default(),
            world_snapshot: Default::default(),
            pending_deaths: Vec::new(),
            rng_seed: 0x5EED_0042_D1CE_0001,
            rng_epoch: 0,
            player_sneaking: false,
            game_hour: 8.0,
            next_spawn_ref_id: 0xFF00_0800,
            spawned_refs: HashMap::new(),
            actor_equipped: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum UseItemOutcome {
    EquippedWeapon(String),
    UnequippedWeapon(String),
    EquippedArmor(String),
    UnequippedArmor(String),
    Healed {
        name: String,
        amount: f32,
        hot_heal_total: f32,
        rads_delta: f32,
        h2o_delta: f32,
        fod_delta: f32,
        slp_delta: f32,
        buffs: Vec<String>,
        limbs_healed: bool,
    },
    SwappedAmmo(AmmoSwapOutcome),
    NoOp(String),
}

impl RpgState {
    /// Initialize a fresh authentic Fallout: New Vegas Courier save (zero-glue Route A):
    /// wakes up **empty-handed** (`0` weapons, `has_pipboy = false`, `0` caps, `quests = []`),
    /// seeding only `GLOB` defaults from `esm`. Quests start strictly via
    /// `ScriptDirector::start_new_game` (`Start Game Enabled` quests + `StartQuest VCG00`)!
    /// Return the authentic Fallout: New Vegas 0..=4 comp/ban tier for `casino_id` (`4` = banned).
    pub fn casino_winnings_level(&self, esm: &EsmIndex, casino_id: u32) -> u8 {
        let Some(st) = self.casino_standings.get(&casino_id) else {
            return 0;
        };
        if st.banned {
            return 4;
        }
        let tier = if let Some(rec) = esm.casinos.get(&casino_id) {
            rec.winnings_level(st.net_winnings)
        } else {
            crate::minigames::fallback_winnings_level(st.net_winnings, 5_000)
        };
        tier.max(st.highest_comp_tier).min(4)
    }

    pub fn new_game(esm: &EsmIndex) -> Self {
        let mut s = Self::default();
        s.caps = 0;
        s.has_pipboy = false;
        s.tracked_quest_id = None;
        s.equipped_weapon = None;
        s.equipped_armor = None;
        s.weapon_holstered = true;
        s.discovered_locations.clear();
        s.god_mode = false;
        s.breath_secs = s.max_breath_secs();

        // Seed runtime globals from FalloutNV.esm GLOB defaults
        for (&gid, glob) in &esm.globals {
            s.globals.insert(gid, glob.value);
        }
        // Load live GMST game-rule formulas from FalloutNV.esm when present
        if !esm.gmsts.is_empty() {
            s.sync_gmst(esm);
            s.hp = s.max_hp;
            s.ap = s.max_ap;
        }
        s
    }

    /// Synchronize `GmstRules` and cached `ENCH`/`PERK`/`ActiveEffect` modifiers from `EsmIndex`.
    pub fn sync_gmst(&mut self, esm: &EsmIndex) {
        if !esm.gmsts.is_empty() {
            self.gmst = GmstRules::from_esm(esm);
            self.xp_next = self.gmst.xp_for_next_level(self.level);
        }
        self.refresh_modifiers(esm);
    }

    /// Recompute cached `ENCH`, timed `ActiveEffect`, Radiation Sickness, and real ESM `PERK` modifiers.
    pub fn refresh_modifiers(&mut self, esm: &EsmIndex) {
        let (sm, pm) = compute_combined_modifiers(esm, self);
        self.cached_stat_mods = sm;
        self.cached_perk_mods = pm;
        self.recompute_derived_vitals();
    }

    /// Advance timed `ActiveEffect` durations, apply HoTs, expire finished buffs, and update head-blur pulse.
    pub fn step_active_effects(&mut self, dt: f32, esm: &EsmIndex) {
        let dt = dt.clamp(0.0, 0.25);
        if self.head_cripple_blur_timer > 0.0 {
            self.head_cripple_blur_timer = (self.head_cripple_blur_timer - dt).max(0.0);
        }
        if (self.rads >= 1000.0
            || (self.is_hardcore
                && (self.dehydration_h2o >= 1000.0
                    || self.starvation_fod >= 1000.0
                    || self.sleep_deprivation_slp >= 1000.0)))
            && !self.god_mode
        {
            self.hp = 0.0;
        }
        if self.active_effects.is_empty() {
            return;
        }
        let mut expired = false;
        for eff in &mut self.active_effects {
            if eff.is_restore_over_time && eff.remaining_secs > 0.0 {
                let tick = dt.min(eff.remaining_secs);
                if eff.actor_value == 16 {
                    self.hp = (self.hp + eff.magnitude * tick).clamp(0.0, self.max_hp);
                } else if eff.actor_value == 12 {
                    self.ap = (self.ap + eff.magnitude * tick).clamp(0.0, self.max_ap);
                }
            }
            eff.remaining_secs -= dt;
            if eff.remaining_secs <= 0.0 {
                expired = true;
            }
        }
        if expired {
            self.active_effects.retain(|e| e.remaining_secs > 0.0);
            self.refresh_modifiers(esm);
        }
    }

    /// Grant or rank up a real `FalloutNV.esm` `PERK` (`perk_form_id`) and refresh modifiers.
    pub fn add_esm_perk(&mut self, esm: &EsmIndex, perk_id: u32) -> u8 {
        let max_ranks = esm
            .perks
            .get(&perk_id)
            .map(|p| p.num_ranks.max(1))
            .unwrap_or(1);
        let cur = self.esm_perks.get(&perk_id).copied().unwrap_or(0);
        let next = (cur + 1).min(max_ranks);
        self.esm_perks.insert(perk_id, next);
        if let Some(p) = esm.perks.get(&perk_id) {
            if p.edid.to_ascii_lowercase().contains("intensetraining") {
                if let Some((idx, _)) = self
                    .special
                    .iter()
                    .enumerate()
                    .filter(|&(_, &v)| v < 10)
                    .min_by_key(|&(_, &v)| v)
                {
                    self.special[idx] = (self.special[idx] + 1).min(10);
                }
            }
        }
        self.refresh_modifiers(esm);
        next
    }

    pub fn remove_esm_perk(&mut self, esm: &EsmIndex, perk_id: u32) {
        if self.esm_perks.remove(&perk_id).is_some() {
            self.refresh_modifiers(esm);
        }
    }

    pub fn has_esm_perk(&self, perk_id: u32) -> bool {
        self.esm_perks.get(&perk_id).copied().unwrap_or(0) > 0
    }

    pub fn esm_perk_rank(&self, perk_id: u32) -> u8 {
        self.esm_perks.get(&perk_id).copied().unwrap_or(0)
    }

    pub fn radiation_stage(&self) -> RadiationStage {
        RadiationStage::from_rads(self.rads)
    }

    pub fn rad_resistance(&self) -> f32 {
        let end = self.effective_special()[2];
        (((end.saturating_sub(1)) as f32) * 2.0 + self.cached_stat_mods.rad_resist_bonus)
            .clamp(0.0, 85.0)
    }

    /// Maximum underwater breath duration in seconds (`25 + 3 * END`).
    #[inline]
    pub fn max_breath_secs(&self) -> f32 {
        25.0 + (self.special[2].clamp(1, 10) as f32) * 3.0
    }

    pub fn add_rads(&mut self, delta: f32, esm: &EsmIndex) {
        self.rads = (self.rads + delta).clamp(0.0, 1000.0);
        self.refresh_modifiers(esm);
    }

    /// Leg condition and run-speed perks such as Travel Light.
    pub fn leg_speed_multiplier(&self) -> f32 {
        self.gmst.leg_speed(&self.limb_conditions) * self.cached_perk_mods.run_speed_mult.max(0.0)
    }

    pub fn has_crippled_arm(&self) -> bool {
        self.limb_conditions[Limb::LeftArm.index()] <= 0.0
            || self.limb_conditions[Limb::RightArm.index()] <= 0.0
    }

    pub fn has_crippled_head(&self) -> bool {
        self.limb_conditions[Limb::Head.index()] <= 0.0
    }

    pub fn item_condition(&self, form_id: u32) -> f32 {
        if let Some(&cond) = self.item_conditions.get(&form_id) {
            return cond.clamp(0.0, 100.0);
        }
        self.inventory
            .iter()
            .find(|i| i.form_id == form_id)
            .map(|i| i.condition)
            .unwrap_or(100.0)
    }

    pub fn set_item_condition(&mut self, form_id: u32, cond: f32) {
        let clamped = cond.clamp(0.0, 100.0);
        self.item_conditions.insert(form_id, clamped);
        if let Some(it) = self.inventory.iter_mut().find(|i| i.form_id == form_id) {
            it.condition = clamped;
        }
    }

    pub fn equipped_weapon_condition(&self) -> f32 {
        self.equipped_weapon
            .map(|wid| self.item_condition(wid))
            .unwrap_or(100.0)
    }

    pub fn record_actor_killer(&mut self, victim_ref: u32, victim_base: u32, killer_ref: u32) {
        if victim_ref != 0 {
            self.actor_killers.insert(victim_ref, killer_ref);
            if victim_base != 0 {
                self.dead_ref_bases.insert(victim_ref, victim_base);
            }
        }
        if victim_base != 0 {
            self.actor_killers.insert(victim_base, killer_ref);
        }
    }

    /// Count dead actors sharing `base_id` (`GetDeadCount`), combining `dead_ref_bases`
    /// with any persistent actor or direct base entry present in `dead_actors`.
    pub fn dead_count_for_base(&self, esm: &EsmIndex, base_id: u32) -> u32 {
        if base_id == 0 {
            return 0;
        }
        let mut count = 0u32;
        let mut seen_refs = HashSet::new();
        for (&r, &b) in &self.dead_ref_bases {
            if b == base_id && self.dead_actors.contains(&r) {
                seen_refs.insert(r);
                count += 1;
            }
        }
        for &r in &self.dead_actors {
            if seen_refs.contains(&r) {
                continue;
            }
            if let Some(meta) = esm.persistent_actors.get(&r) {
                if meta.base_id == base_id {
                    count += 1;
                }
            } else if r == base_id && (esm.npcs.contains_key(&r) || esm.creatures.contains_key(&r))
            {
                count += 1;
            }
        }
        count
    }

    /// Aggregate `base_id -> dead_count` across all dead actors for `ConditionContext`.
    pub fn compute_dead_base_counts(&self, esm: &EsmIndex) -> HashMap<u32, u32> {
        let mut out: HashMap<u32, u32> = HashMap::new();
        let mut seen_refs = HashSet::new();
        for (&r, &b) in &self.dead_ref_bases {
            if b != 0 && self.dead_actors.contains(&r) {
                seen_refs.insert(r);
                *out.entry(b).or_insert(0) += 1;
            }
        }
        for &r in &self.dead_actors {
            if seen_refs.contains(&r) {
                continue;
            }
            if let Some(meta) = esm.persistent_actors.get(&r) {
                *out.entry(meta.base_id).or_insert(0) += 1;
            } else if esm.npcs.contains_key(&r) || esm.creatures.contains_key(&r) {
                *out.entry(r).or_insert(0) += 1;
            }
        }
        out
    }

    pub fn push_noise_event(
        &mut self,
        pos: Vec3,
        owner_ref_id: u32,
        sound_level: f32,
        ttl_secs: f32,
    ) {
        if sound_level <= 0.0 || ttl_secs <= 0.0 {
            return;
        }
        if self.active_noise_events.len() >= 32 {
            self.active_noise_events.remove(0);
        }
        self.active_noise_events.push(DetectionNoiseEvent {
            pos,
            owner_ref_id,
            sound_level: sound_level.clamp(0.0, 100.0),
            ttl_secs: ttl_secs.clamp(0.05, 15.0),
        });
    }

    pub fn step_noise_events(&mut self, dt: f32) {
        let dt = dt.max(0.0);
        for ev in &mut self.active_noise_events {
            ev.ttl_secs -= dt;
        }
        self.active_noise_events.retain(|ev| ev.ttl_secs > 0.0);
    }

    pub fn item_value_for(&self, esm: &EsmIndex, form_id: u32) -> u32 {
        if let Some(&ov) = self.item_value_overrides.get(&form_id) {
            return ov;
        }
        esm.item_value(form_id).max(0) as u32
    }

    pub fn is_quest_item(&self, form_id: u32) -> bool {
        if form_id == crate::script::PIPBOY_FORM_ID
            || form_id == crate::script::PIPBOY_GLOVE_FORM_ID
        {
            return true;
        }
        self.quest_object_overrides
            .get(&form_id)
            .copied()
            .unwrap_or(false)
    }

    /// The binding lives on the placed device and survives the conversation. Old
    /// saves used a numeric slot. New saves keep the full, remappable FormID.
    pub fn talking_activator_actor(&self, device: u32) -> Option<u32> {
        let key = (device, 0xFF2A);
        self.script_ref_locals.get(&key).copied()
            .or_else(|| self.script_locals.get(&key).map(|&value| value as u32))
            .filter(|&id| id != 0)
    }

    pub(crate) fn set_talking_activator_actor(&mut self, device: u32, actor: u32) {
        let key = (device, 0xFF2A);
        self.script_locals.remove(&key);
        if actor == 0 {
            self.script_ref_locals.remove(&key);
        } else {
            self.script_ref_locals.insert(key, actor);
        }
    }

    pub fn actor_display_name<'a>(&'a self, actor: &'a ActorInstance) -> &'a str {
        self.actor_full_names
            .get(&actor.form_id)
            .map(|s| s.as_str())
            .unwrap_or(actor.name.as_str())
    }

    pub fn equipped_armor_weight(&self, esm: &EsmIndex) -> f32 {
        self.equipped_armor
            .and_then(|aid| esm.armors.get(&aid))
            .map(|a| a.weight.max(0.0))
            .unwrap_or(0.0)
    }

    /// Apply incoming damage with `PERK` incoming damage reduction, armor wear, and limb damage/crippling.
    /// Returns `(actual_hp_damage, newly_crippled_limb)`.
    pub fn apply_player_damage_with_limbs(
        &mut self,
        esm: &EsmIndex,
        amount: f32,
        limb: Limb,
    ) -> (f32, bool) {
        self.apply_weapon_hit(esm, amount, limb, 1.0)
    }

    pub fn apply_weapon_hit(&mut self, esm: &EsmIndex, amount: f32, limb: Limb, limb_mult: f32) -> (f32, bool) {
        if self.god_mode {
            self.hp = self.max_hp;
            return (0.0, false);
        }
        let dr_mult = 1.0 - self.player_dr(esm) / 100.0;
        let scaled = amount.max(0.0) * dr_mult * self.cached_perk_mods.incoming_damage_mult;
        let hp_dmg = self.apply_player_damage(scaled);
        if hp_dmg > 0.0 {
            let _ = degrade_armor_condition(esm, self);
            let (_, hpct) = bptd_part_stats(esm, 0x0000_0007, false, limb);
            let newly_crippled = apply_limb_damage(
                &mut self.limb_conditions,
                limb,
                hp_dmg,
                self.max_hp,
                hpct,
                self.cached_perk_mods.incoming_limb_damage_mult * limb_mult
                    * esm.gmst_float("fCombatPlayerLimbDamageMult", 0.5),
            );
            if newly_crippled && limb == Limb::Head {
                self.head_cripple_blur_timer = 1.6;
            }
            return (hp_dmg, newly_crippled);
        }
        (0.0, false)
    }

    /// Assign one of the 3 Tag Skill slots (`0..=2`), rebuilding `self.tag_skills`.
    /// Used by `SetPlayerTagSkill <Skill> <Slot>` (`0x11CD`) in `VCG01TestSCRIPT`.
    pub fn set_tag_skill_slot(&mut self, slot: usize, skill: Skill) {
        if slot >= 3 {
            return;
        }
        self.tag_skill_slots[slot] = Some(skill);
        self.tag_skills = [false; 13];
        for sk in self.tag_skill_slots.into_iter().flatten() {
            self.tag_skills[sk.index()] = true;
        }
    }

    /// Count total weapons currently owned in `self.inventory`.
    pub fn owned_weapon_count(&self, esm: &EsmIndex) -> usize {
        self.inventory
            .iter()
            .filter(|it| it.count > 0 && esm.weapons.contains_key(&it.form_id))
            .count()
    }

    /// Set the active tracked quest from the Pip-Boy DATA tab, updating HUD objective & compass.
    pub fn set_tracked_quest(&mut self, quest_id: u32) -> Option<String> {
        let q = self.quests.iter().find(|q| q.quest_id == quest_id)?;
        self.tracked_quest_id = Some(quest_id);
        Some(q.title.clone())
    }

    /// Returns the FormID of the currently tracked quest generically:
    /// 1. Explicit `tracked_quest_id` (user Pip-Boy selection or `ForceActiveQuest` opcode) if not completed.
    /// 2. Highest-priority running quest with at least one displayed uncompleted `QOBJ`.
    /// 3. Highest-priority running quest with a non-empty localized title (`full_name`).
    pub fn effective_tracked_quest_id(&self, esm: &EsmIndex) -> Option<u32> {
        if let Some(tid) = self.tracked_quest_id {
            if self.quests.iter().any(|q| q.quest_id == tid && !q.completed) {
                return Some(tid);
            }
        }
        // Prefer a running quest that currently has a displayed, uncompleted QOBJ!
        let best_with_obj = self
            .quests
            .iter()
            .filter(|q| {
                !q.completed
                    && self
                        .displayed_objectives
                        .iter()
                        .any(|&(qid, oidx)| qid == q.quest_id && !self.completed_objectives.contains(&(qid, oidx)))
            })
            .max_by_key(|q| {
                let prio = esm.quests.get(&q.quest_id).map(|r| r.priority).unwrap_or(0);
                let has_name = esm
                    .quests
                    .get(&q.quest_id)
                    .map(|r| !r.full_name.trim().is_empty())
                    .unwrap_or(!q.title.trim().is_empty());
                (has_name, prio)
            });
        if let Some(q) = best_with_obj {
            return Some(q.quest_id);
        }
        // Fallback: highest-priority active quest that has actually progressed (`stage > 0`)
        // with a localized display title — never auto-tracks dormant stage-0 background/debug quests!
        self.quests
            .iter()
            .filter(|q| {
                !q.completed
                    && q.stage > 0
                    && esm
                        .quests
                        .get(&q.quest_id)
                        .map(|r| !r.full_name.trim().is_empty())
                        .unwrap_or(false)
            })
            .max_by_key(|q| esm.quests.get(&q.quest_id).map(|r| r.priority).unwrap_or(0))
            .map(|q| q.quest_id)
    }

    pub fn item_category(&self, esm: &EsmIndex, form_id: u32) -> ItemCategory {
        if esm.weapons.contains_key(&form_id) {
            ItemCategory::Weapons
        } else if esm.armors.contains_key(&form_id) {
            ItemCategory::Apparel
        } else if esm.alchs.contains_key(&form_id) {
            ItemCategory::Aid
        } else if esm.ammos.contains_key(&form_id) {
            ItemCategory::Ammo
        } else {
            ItemCategory::Misc
        }
    }

    pub fn add_item(&mut self, esm: &EsmIndex, form_id: u32, count: u32) {
        if count == 0 {
            return;
        }
        // Bottle Caps (Caps001, 0x0000000F) go directly into `self.caps`.
        let is_caps = form_id == 0x0000_000f
            || esm
                .miscs
                .get(&form_id)
                .map(|m| m.edid.eq_ignore_ascii_case("Caps001"))
                .unwrap_or(false);
        if is_caps {
            self.caps = self.caps.saturating_add(count);
            return;
        }
        if let Some(existing) = self.inventory.iter_mut().find(|it| it.form_id == form_id) {
            existing.count = existing.count.saturating_add(count);
        } else {
            self.inventory.push(InventoryItem::new(form_id, count));
        }
    }

    /// Remove up to `count` copies of `form_id`, returning the actual number removed
    /// (matches GECK `RemoveItem`, which clamps to owned count instead of removing 0).
    pub fn remove_item_up_to(&mut self, form_id: u32, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        let Some(pos) = self.inventory.iter().position(|it| it.form_id == form_id) else {
            return 0;
        };
        let take = self.inventory[pos].count.min(count);
        self.inventory[pos].count -= take;
        if self.inventory[pos].count == 0 {
            self.inventory.remove(pos);
            if self.equipped_weapon == Some(form_id) {
                self.equipped_weapon = None;
            }
            if self.equipped_armor == Some(form_id) {
                self.equipped_armor = None;
            }
        }
        take
    }

    pub fn remove_item(&mut self, form_id: u32, count: u32) -> bool {
        if count == 0 {
            return true;
        }
        let Some(pos) = self.inventory.iter().position(|it| it.form_id == form_id) else {
            return false;
        };
        if self.inventory[pos].count < count {
            return false;
        }
        self.inventory[pos].count -= count;
        if self.inventory[pos].count == 0 {
            self.inventory.remove(pos);
            if self.equipped_weapon == Some(form_id) {
                self.equipped_weapon = None;
            }
            if self.equipped_armor == Some(form_id) {
                self.equipped_armor = None;
            }
        }
        true
    }

    /// Drop up to `count` copies of `form_id` from the player's inventory (refusing quest items;
    /// automatically unequipping if the final copy of an equipped item is dropped). Returns dropped count.
    pub fn drop_item(&mut self, form_id: u32, count: u32) -> u32 {
        if count == 0 || self.is_quest_item(form_id) {
            return 0;
        }
        self.remove_item_up_to(form_id, count)
    }

    /// Store/deposit up to `count` copies of `form_id` into a persistent container (`is_actor == false`)
    /// or dead actor loot list (`is_actor == true`). Refuses quest items and unequips if last copy.
    /// Returns the actual number of items deposited.
    pub fn deposit_into_container(
        &mut self,
        target_ref_id: u32,
        is_actor: bool,
        form_id: u32,
        count: u32,
    ) -> u32 {
        if count == 0 || self.is_quest_item(form_id) {
            return 0;
        }
        let cond = self.item_condition(form_id);
        let moved = self.remove_item_up_to(form_id, count);
        if moved == 0 {
            return 0;
        }
        let map = if is_actor {
            &mut self.actor_loot
        } else {
            &mut self.container_contents
        };
        let list = map.entry(target_ref_id).or_default();
        if let Some(ex) = list.iter_mut().find(|it| it.form_id == form_id) {
            ex.count = ex.count.saturating_add(moved);
        } else {
            let mut it = InventoryItem::new(form_id, moved);
            it.condition = cond;
            list.push(it);
        }
        moved
    }

    /// GetHasNote combines explicit journal entries with positive NOTE stacks.
    /// Never promote a physical item to a persistent grant on pickup or reload.
    pub fn has_note(&self, esm: &EsmIndex, id: u32) -> bool {
        id != 0 && (self.notes.contains(&id) || (esm.is_note(id) && self.item_count(id) > 0))
    }

    /// RemoveNote revokes the note itself, including a copy obtained by looting.
    /// A distinct MISC item whose OnAdd granted this note remains untouched.
    pub(crate) fn remove_note(&mut self, esm: &EsmIndex, id: u32) {
        self.notes.remove(&id);
        if esm.is_note(id) {
            self.remove_item_up_to(id, u32::MAX);
        }
    }

    pub fn item_count(&self, form_id: u32) -> u32 {
        if form_id == 0x0000_000f {
            return self.caps;
        }
        self.inventory
            .iter()
            .find(|it| it.form_id == form_id)
            .map(|it| it.count)
            .unwrap_or(0)
    }

    pub fn get_global(&self, esm: &EsmIndex, form_id: u32) -> f32 {
        if let Some(&v) = self.globals.get(&form_id) {
            return v;
        }
        esm.globals.get(&form_id).map(|g| g.value).unwrap_or(0.0)
    }

    pub fn bobby_pin_form_id(&self, esm: &EsmIndex) -> u32 {
        esm.find_misc_by_edid("BobbyPin")
            .map(|m| m.form_id)
            .unwrap_or(BOBBY_PIN_FORM_ID)
    }

    pub fn bobby_pin_count(&self, esm: &EsmIndex) -> u32 {
        let fid = self.bobby_pin_form_id(esm);
        self.item_count(fid)
    }

    pub fn consume_bobby_pin(&mut self, esm: &EsmIndex) -> bool {
        let fid = self.bobby_pin_form_id(esm);
        self.remove_item(fid, 1)
    }

    /// Effective S.P.E.C.I.A.L. including trait modifiers (`Four Eyes` PER & `Small Frame` AGI),
    /// equipped `ENCH` bonuses, timed `ActiveEffect` buffs, `PERK` Abilities, and Radiation Sickness!
    pub fn effective_special(&self) -> [u8; 7] {
        let mut eff = [0i32; 7];
        for i in 0..7 {
            eff[i] = self.special[i] as i32 + self.cached_stat_mods.special_delta[i];
        }
        if self.has_trait(Trait::FourEyes) {
            // +1 PER while wearing eyewear/armor; -1 base PER when unarmored.
            if self.equipped_armor.is_some() {
                eff[1] += 1;
            } else {
                eff[1] -= 1;
            }
        }
        if self.has_trait(Trait::SmallFrame) {
            eff[5] += 1;
        }
        let mut out = [1u8; 7];
        for i in 0..7 {
            out[i] = eff[i].clamp(1, 10) as u8;
        }
        out
    }

    pub fn has_trait(&self, tr: Trait) -> bool {
        self.traits.contains(&tr)
    }

    /// Wild Wasteland easter-egg toast line for iconic Chapter 1 Mojave beats (`None` if trait not picked).
    pub fn wild_wasteland_toast(&self, event_key: &str, is_zh: bool) -> Option<&'static str> {
        if !self.has_trait(Trait::WildWasteland) {
            return None;
        }
        match (event_key, is_zh) {
            ("chargen", true) => Some("[狂野废土] 脑中响起诡异的泰勒明琴声……莫哈韦不太正常！"),
            ("chargen", false) => Some("[Wild Wasteland] Eerie theremin chimes echo... the Mojave awaits!"),
            ("goodsprings", true) => Some("[狂野废土] 远处的风滚草似乎正带着警惕打量你……"),
            ("goodsprings", false) => Some("[Wild Wasteland] A suspicious tumbleweed rolls past Goodsprings..."),
            ("campfire", true) => Some("[狂野废土] 篝火旁似乎藏着一口老旧的冰箱……"),
            ("campfire", false) => Some("[Wild Wasteland] Somewhere nearby, an old refrigerator hums..."),
            ("gunfight", true) => Some("[狂野废土] 荒野西部决斗口哨响彻古德斯普林斯！"),
            ("gunfight", false) => Some("[Wild Wasteland] A phantom spaghetti-western whistle echoes down Main St!"),
            ("victory", true) => Some("[狂野废土] 恭喜，信使！莫哈韦传奇才刚刚开始！"),
            ("victory", false) => Some("[Wild Wasteland] Legend of the Mojave: Doc's brain surgery worked!"),
            _ => None,
        }
    }

    pub fn max_weight(&self) -> f32 {
        let eff = self.effective_special();
        let small_frame_penalty = if self.has_trait(Trait::SmallFrame) {
            15.0
        } else {
            0.0
        };
        let bonus = (self.perk_count(Perk::StrongBack) as f32) * 50.0
            + self.cached_stat_mods.carry_weight_bonus
            - small_frame_penalty;
        self.gmst.max_carry_weight(eff[0], bonus)
    }

    pub fn carry_weight(&self, esm: &EsmIndex) -> f32 {
        self.inventory
            .iter()
            .map(|it| {
                let unit_w = if esm.weapons.contains_key(&it.form_id) {
                    compute_effective_weapon_stats(esm, self, it.form_id)
                        .map(|s| s.weight)
                        .unwrap_or_else(|| esm.item_weight_for_mode(it.form_id, self.is_hardcore))
                } else {
                    esm.item_weight_for_mode(it.form_id, self.is_hardcore)
                };
                unit_w * it.count as f32
            })
            .sum()
    }

    pub fn player_dt(&self, esm: &EsmIndex) -> f32 {
        let armor_dt = self
            .equipped_armor
            .and_then(|id| {
                let a = esm.armors.get(&id)?;
                let cond = self.item_condition(id);
                Some(a.dt * self.gmst.armor_condition_dt_mult(cond))
            })
            .unwrap_or(0.0);
        (armor_dt
            + (self.perk_count(Perk::Toughness) as f32) * 3.0
            + self.cached_stat_mods.dt_bonus
            - if self.has_trait(Trait::Kamikaze) { 2.0 } else { 0.0 })
            .max(0.0)
    }

    /// Effective Damage Resistance (`0..=fMaxArmorRating`, default `85.0`) from
    /// active `AV 18` (`DamageResist`) effects such as `Med-X` (`+25% DR`).
    pub fn player_dr(&self, esm: &EsmIndex) -> f32 {
        let cap = esm.gmst_float("fMaxArmorRating", 85.0).clamp(0.0, 100.0);
        self.cached_stat_mods.dr_bonus.clamp(0.0, cap)
    }

    /// Unmodified permanent base skill (`0..=100`) used by Level-Up capping and
    /// `GetBaseActorValue`: base SPECIAL + GMST Tag bonus + Trait modifiers + spent points,
    /// excluding temporary equipment (`ENCH`), chem/addiction (`ActiveEffect`), and radiation deltas.
    pub fn base_skill(&self, skill: Skill) -> u8 {
        let base = compute_base_skill(self.special, skill) as i32;
        let idx = skill.index();
        let tag = if self.tag_skills[idx] {
            self.gmst.tag_skill_bonus as i32
        } else {
            0
        };
        let spent = self.skill_points_spent[idx] as i32;
        let trait_delta = if self.has_trait(Trait::GoodNatured) {
            match skill {
                Skill::Speech
                | Skill::Medicine
                | Skill::Repair
                | Skill::Science
                | Skill::Barter => 5,
                Skill::Guns
                | Skill::Explosives
                | Skill::MeleeWeapons
                | Skill::Unarmed
                | Skill::EnergyWeapons => -5,
                _ => 0,
            }
        } else {
            0
        };
        (base + tag + spent + trait_delta).clamp(0, 100) as u8
    }

    /// Snapshot of all 13 unmodified permanent base skills (`0..=100`).
    pub fn all_base_skills(&self) -> [u8; 13] {
        let mut out = [0u8; 13];
        for s in Skill::ALL {
            out[s.index()] = self.base_skill(s);
        }
        out
    }

    /// Effective skill value (`0..=100`) combining effective SPECIAL + GMST Tag bonus + Trait modifiers +
    /// `ENCH`/`ActiveEffect`/`PERK` bonuses + spent points.
    pub fn skill(&self, skill: Skill) -> u8 {
        let eff = self.effective_special();
        let base = compute_base_skill(eff, skill) as i32;
        let idx = skill.index();
        let tag = if self.tag_skills[idx] {
            self.gmst.tag_skill_bonus as i32
        } else {
            0
        };
        let spent = self.skill_points_spent[idx] as i32;
        let trait_delta = if self.has_trait(Trait::GoodNatured) {
            match skill {
                Skill::Speech
                | Skill::Medicine
                | Skill::Repair
                | Skill::Science
                | Skill::Barter => 5,
                Skill::Guns
                | Skill::Explosives
                | Skill::MeleeWeapons
                | Skill::Unarmed
                | Skill::EnergyWeapons => -5,
                _ => 0,
            }
        } else {
            0
        };
        let mod_delta = self.cached_stat_mods.skill_delta[idx];
        (base + tag + spent + trait_delta + mod_delta).clamp(0, 100) as u8
    }

    /// Snapshot of all 13 effective FNV skill values (`0..=100`).
    pub fn all_skills(&self) -> [u8; 13] {
        let mut out = [0u8; 13];
        for s in Skill::ALL {
            out[s.index()] = self.skill(s);
        }
        out
    }

    /// Read any FNV S.P.E.C.I.A.L. (`5..=11`) or Skill (`32, 34..=45`) Actor Value.
    pub fn actor_value(&self, av_index: u32) -> Option<u8> {
        if let Some(sk) = Skill::from_av_index(av_index) {
            return Some(self.skill(sk));
        }
        if (5..=11).contains(&av_index) {
            return Some(self.effective_special()[(av_index - 5) as usize]);
        }
        None
    }

    pub fn has_perk(&self, perk: Perk) -> bool {
        self.perks.contains(&perk)
    }

    pub fn perk_count(&self, perk: Perk) -> u32 {
        self.perks.iter().filter(|&&p| p == perk).count() as u32
    }

    pub fn has_pending_level_up(&self) -> bool {
        self.pending_skill_points > 0 || self.pending_perks > 0
    }

    /// Recompute Max HP and Max AP from live `GmstRules`, effective Endurance/Agility, Level,
    /// and active `PERK`/`ENCH`/`ActiveEffect` bonuses.
    pub fn recompute_derived_vitals(&mut self) {
        let eff = self.effective_special();
        let old_max_hp = self.max_hp;
        let old_max_ap = self.max_ap;
        let bonus_hp = (self.perk_count(Perk::LifeGiver) as f32) * 30.0
            + self.cached_stat_mods.max_hp_bonus;
        let bonus_ap = self.cached_stat_mods.max_ap_bonus
            + if self.has_trait(Trait::Kamikaze) { 10.0 } else { 0.0 };
        let new_max_hp = self.gmst.max_hp(eff[2], self.level, bonus_hp);
        let new_max_ap = self.gmst.max_ap(eff[5], self.level, bonus_ap);
        self.max_hp = new_max_hp;
        self.max_ap = new_max_ap;
        if new_max_hp > old_max_hp {
            self.hp = (self.hp + (new_max_hp - old_max_hp)).min(self.max_hp);
        } else {
            self.hp = self.hp.min(self.max_hp);
        }
        if new_max_ap > old_max_ap {
            self.ap = (self.ap + (new_max_ap - old_max_ap)).min(self.max_ap);
        } else {
            self.ap = self.ap.min(self.max_ap);
        }
    }

    /// Apply Vit-o-matic Vigor Tester character creation (40 S.P.E.C.I.A.L. points + 3 Tag Skills).
    pub fn apply_chargen(&mut self, special: [u8; 7], tag_skills: [bool; 13]) {
        let name = self.courier_name.clone();
        let traits = self.traits.clone();
        self.apply_chargen_full(special, tag_skills, name, traits);
    }

    /// Apply complete 3-step Doc Mitchell opening ritual:
    /// 40 S.P.E.C.I.A.L. + 3 Tag Skills + Courier Name + up to 2 classic FNV Traits.
    pub fn apply_chargen_full(
        &mut self,
        special: [u8; 7],
        tag_skills: [bool; 13],
        courier_name: impl Into<String>,
        traits: Vec<Trait>,
    ) {
        for (dst, &v) in self.special.iter_mut().zip(special.iter()) {
            *dst = v.clamp(1, 10);
        }
        self.tag_skills = tag_skills;
        let cleaned = courier_name.into();
        let trimmed = cleaned.trim();
        self.courier_name = if trimmed.is_empty() {
            "Courier Six".to_string()
        } else {
            trimmed.chars().take(24).collect()
        };
        let mut deduped = Vec::with_capacity(2);
        for t in traits {
            if !deduped.contains(&t) && deduped.len() < 2 {
                deduped.push(t);
            }
        }
        self.traits = deduped;
        self.char_created = true;
        self.recompute_derived_vitals();
        self.hp = self.max_hp;
        self.ap = self.max_ap;
    }

    /// Apply Level-Up skill point allocations and optional chosen Perk.
    pub fn apply_level_up(
        &mut self,
        added_skills: [u8; 13],
        chosen_perk: Option<Perk>,
    ) -> Result<(), String> {
        let total_spent: u32 = added_skills.iter().map(|&v| v as u32).sum();
        if total_spent > self.pending_skill_points {
            return Err(format!(
                "spent {total_spent} skill points, only {} available",
                self.pending_skill_points
            ));
        }
        for (i, &add) in added_skills.iter().enumerate() {
            if add > 0 {
                let sk = Skill::ALL[i];
                let cur = self.base_skill(sk);
                let room = 100u8.saturating_sub(cur);
                let actual = add.min(room);
                self.skill_points_spent[i] = self.skill_points_spent[i].saturating_add(actual);
            }
        }
        self.pending_skill_points = self.pending_skill_points.saturating_sub(total_spent);

        if let Some(perk) = chosen_perk {
            if self.pending_perks == 0 {
                return Err("no pending perk point available".into());
            }
            self.perks.push(perk);
            self.pending_perks -= 1;
            if perk == Perk::IntenseTraining {
                // Boost the lowest S.P.E.C.I.A.L. attribute below 10 by +1.
                if let Some((idx, _)) = self
                    .special
                    .iter()
                    .enumerate()
                    .filter(|&(_, &v)| v < 10)
                    .min_by_key(|&(_, &v)| v)
                {
                    self.special[idx] = (self.special[idx] + 1).min(10);
                }
            }
            self.recompute_derived_vitals();
        }
        Ok(())
    }

    /// Apply Level-Up skill points plus a chosen real `FalloutNV.esm` `PERK` (or legacy fallback `Perk`).
    pub fn apply_level_up_with_esm(
        &mut self,
        esm: &EsmIndex,
        added_skills: [u8; 13],
        chosen_esm_perk: Option<u32>,
        chosen_legacy_perk: Option<Perk>,
    ) -> Result<(), String> {
        if let Some(pid) = chosen_esm_perk {
            self.apply_level_up(added_skills, None)?;
            if self.pending_perks == 0 {
                return Err("no pending perk point available".into());
            }
            self.pending_perks -= 1;
            self.add_esm_perk(esm, pid);
            Ok(())
        } else {
            self.apply_level_up(added_skills, chosen_legacy_perk)?;
            self.refresh_modifiers(esm);
            Ok(())
        }
    }

    /// Medicine-scaled Stimpak healing: `30 + Medicine * 0.6` HP.
    pub fn stimpak_heal_amount(&self) -> f32 {
        30.0 + (self.skill(Skill::Medicine) as f32) * 0.6
    }

    /// Skill-scaled weapon damage multiplier (`Guns` for firearms, `Melee Weapons`/`Unarmed` for melee),
    /// plus `Heavy Handed` `+20%` melee bonus & real ESM `PERK` `PRKE` `weapon_damage_mult`!
    pub fn weapon_damage_multiplier(&self, is_melee: bool) -> f32 {
        let sk = if is_melee {
            self.skill(Skill::MeleeWeapons).max(self.skill(Skill::Unarmed))
        } else {
            self.skill(Skill::Guns)
        };
        crate::combat::skill_damage_mult(None, sk as f32) * self.weapon_bonuses(is_melee)
    }

    pub(crate) fn weapon_bonuses(&self, is_melee: bool) -> f32 {
        let trait_mult = if is_melee && self.has_trait(Trait::HeavyHanded) {
            1.20
        } else {
            1.0
        };
        trait_mult * self.cached_perk_mods.weapon_damage_mult
    }

    /// Weapon damage multiplier including `GMST` weapon condition scaling (`0..=100%`).
    pub fn weapon_damage_multiplier_with_cond(&self, is_melee: bool, cond: f32) -> f32 {
        self.weapon_damage_multiplier(is_melee)
            * self.gmst.weapon_condition_damage_mult(cond, is_melee)
    }

    /// Explosive damage multiplier (`Heavy Handed`: `+20%`).
    pub fn explosive_damage_multiplier(&self) -> f32 {
        if self.has_trait(Trait::HeavyHanded) {
            1.20
        } else {
            1.0
        }
    }

    /// Fire cooldown multiplier (`Trigger Discipline`: `-15%` fire rate; `Fast Shot`: `+20%` fire rate).
    pub fn fire_cooldown_multiplier(&self, is_melee: bool) -> f32 {
        if is_melee {
            return 1.0;
        }
        let mut mult = 1.0;
        if self.has_trait(Trait::TriggerDiscipline) {
            mult /= 0.85;
        }
        if self.has_trait(Trait::FastShot) {
            mult /= 1.20;
        }
        mult
    }

    /// Bonus percentage points to V.A.T.S. & firearm accuracy (`Trigger Discipline`: `+20%`, `Fast Shot`: `-20%`).
    pub fn vats_accuracy_bonus(&self, is_melee: bool) -> f32 {
        if is_melee {
            return 0.0;
        }
        let mut bonus = 0.0;
        if self.has_trait(Trait::TriggerDiscipline) {
            bonus += 20.0;
        }
        if self.has_trait(Trait::FastShot) {
            bonus -= 20.0;
        }
        bonus
    }

    /// Equipment wear multiplier (`Built to Destroy`: `+15%` wear).
    pub fn trait_wear_multiplier(&self) -> f32 {
        if self.has_trait(Trait::BuiltToDestroy) {
            1.15
        } else {
            1.0
        }
    }

    /// Flat critical chance bonus (`Built to Destroy`: `+3%`).
    pub fn trait_crit_chance_bonus(&self) -> f32 {
        if self.has_trait(Trait::BuiltToDestroy) {
            3.0
        } else {
            0.0
        }
    }

    /// Thrown weapon velocity multiplier (`Loose Cannon`: `+30%`).
    pub fn trait_throw_speed_mult(&self) -> f32 {
        if self.has_trait(Trait::LooseCannon) {
            1.30
        } else {
            1.0
        }
    }

    /// Adjust a critical / headshot multiplier (`Heavy Handed`: `-20%` crit bonus, e.g. `1.5 -> 1.3`, `2.0 -> 1.8`).
    pub fn adjust_crit_multiplier(&self, base_mult: f32) -> f32 {
        if self.has_trait(Trait::HeavyHanded) {
            (base_mult - 0.20).max(1.0)
        } else {
            base_mult
        }
    }

    /// Effective magazine capacity for `weapon_id` including installed `WEAP_MOD_INCREASE_CLIP` mods.
    pub fn effective_weapon_clip_size(&self, esm: &EsmIndex, weapon_id: u32) -> u32 {
        compute_effective_weapon_stats(esm, self, weapon_id)
            .map(|s| s.clip_size.max(1))
            .unwrap_or_else(|| {
                esm.weapons
                    .get(&weapon_id)
                    .map(|w| (w.clip_size as u32).max(1))
                    .unwrap_or(1)
            })
    }

    /// Resolve the active `AMMO` FormID currently loaded/selected for `weapon_id`.
    pub fn active_weapon_ammo_id(&self, esm: &EsmIndex, weapon_id: u32) -> Option<u32> {
        let weap = esm.weapons.get(&weapon_id)?;
        let variants = esm.resolve_weapon_ammo_variants(weap);
        if variants.is_empty() {
            return esm.resolve_weapon_ammo(weap);
        }
        if let Some(&sel) = self.selected_ammo_by_weapon.get(&weapon_id) {
            if variants.contains(&sel) {
                let in_clip = self.ammo_in_clip.get(&weapon_id).copied().unwrap_or(0);
                if in_clip > 0 || self.item_count(sel) > 0 || !variants.iter().any(|&v| self.item_count(v) > 0) {
                    return Some(sel);
                }
            }
        }
        variants
            .iter()
            .copied()
            .find(|&v| self.item_count(v) > 0)
            .or_else(|| variants.first().copied())
    }

    /// Return all compatible `AMMO` variants for `weapon_id` that the player owns (or has chambered).
    pub fn compatible_owned_ammo_variants(&self, esm: &EsmIndex, weapon_id: u32) -> Vec<u32> {
        let Some(weap) = esm.weapons.get(&weapon_id) else {
            return Vec::new();
        };
        let cur_active = self.active_weapon_ammo_id(esm, weapon_id);
        let cur_clip = self.ammo_in_clip.get(&weapon_id).copied().unwrap_or(0);
        esm.resolve_weapon_ammo_variants(weap)
            .into_iter()
            .filter(|&aid| self.item_count(aid) > 0 || (cur_clip > 0 && cur_active == Some(aid)))
            .collect()
    }

    /// Active `AMEF` combat modifiers for `weapon_id`'s currently selected ammo variant.
    pub fn active_weapon_ammo_modifiers(&self, esm: &EsmIndex, weapon_id: u32) -> AmmoCombatModifiers {
        self.active_weapon_ammo_id(esm, weapon_id)
            .map(|aid| compute_ammo_combat_modifiers(esm, aid))
            .unwrap_or_default()
    }

    /// Short HUD label for the currently equipped weapon's active ammo (e.g. `"5.56mm AP"`, `"9mm +P"`).
    pub fn active_weapon_ammo_badge(&self, esm: &EsmIndex) -> Option<String> {
        let wid = self.equipped_weapon?;
        let weap = esm.weapons.get(&wid)?;
        if weap.is_melee() || crate::combat::is_thrown(weap) {
            return None;
        }
        let aid = self.active_weapon_ammo_id(esm, wid)?;
        esm.ammos.get(&aid).map(ammo_short_badge)
    }

    /// Select a specific compatible ammo variant `target_ammo_id` for the currently equipped weapon,
    /// returning previously chambered rounds to inventory and chambering the new variant.
    pub fn select_weapon_ammo(&mut self, esm: &EsmIndex, target_ammo_id: u32) -> Option<AmmoSwapOutcome> {
        let wid = self.equipped_weapon?;
        let weap = esm.weapons.get(&wid)?;
        if weap.is_melee() || crate::combat::is_thrown(weap) {
            return None;
        }
        let variants = esm.resolve_weapon_ammo_variants(weap);
        if !variants.contains(&target_ammo_id) {
            return None;
        }
        let prev_ammo = self.active_weapon_ammo_id(esm, wid);
        if prev_ammo == Some(target_ammo_id) {
            let loaded_in_clip = self.ammo_in_clip.get(&wid).copied().unwrap_or(0);
            let ammo = esm.ammos.get(&target_ammo_id)?;
            return Some(AmmoSwapOutcome {
                weapon_id: wid,
                ammo_id: target_ammo_id,
                full_name: esm.item_display_name(target_ammo_id),
                short_name: ammo_short_badge(ammo),
                abbr: ammo.abbr.clone(),
                loaded_in_clip,
                reserve: self.item_count(target_ammo_id),
                modifiers: compute_ammo_combat_modifiers(esm, target_ammo_id),
            });
        }
        if self.item_count(target_ammo_id) == 0 {
            return None;
        }
        // Return old chambered rounds back to reserve inventory under the old ammo FormID
        let prev_clip = self.ammo_in_clip.get(&wid).copied().unwrap_or(0);
        if prev_clip > 0 {
            if let Some(old_aid) = prev_ammo {
                self.add_item(esm, old_aid, prev_clip);
            }
        }
        let clip_cap = self.effective_weapon_clip_size(esm, wid);
        let load = self.item_count(target_ammo_id).min(clip_cap);
        if load > 0 {
            self.remove_item(target_ammo_id, load);
        }
        self.selected_ammo_by_weapon.insert(wid, target_ammo_id);
        self.ammo_in_clip.insert(wid, load);
        let ammo = esm.ammos.get(&target_ammo_id)?;
        Some(AmmoSwapOutcome {
            weapon_id: wid,
            ammo_id: target_ammo_id,
            full_name: esm.item_display_name(target_ammo_id),
            short_name: ammo_short_badge(ammo),
            abbr: ammo.abbr.clone(),
            loaded_in_clip: load,
            reserve: self.item_count(target_ammo_id),
            modifiers: compute_ammo_combat_modifiers(esm, target_ammo_id),
        })
    }

    /// Cycle live between owned compatible ammo variants for the equipped ranged weapon (D-Pad Down / `2`).
    pub fn cycle_weapon_ammo(&mut self, esm: &EsmIndex) -> Option<AmmoSwapOutcome> {
        let wid = self.equipped_weapon?;
        let owned = self.compatible_owned_ammo_variants(esm, wid);
        if owned.len() < 2 {
            return None;
        }
        let cur = self.active_weapon_ammo_id(esm, wid);
        let idx = cur
            .and_then(|c| owned.iter().position(|&v| v == c))
            .unwrap_or(0);
        let next_aid = owned[(idx + 1) % owned.len()];
        self.select_weapon_ammo(esm, next_aid)
    }

    /// Synchronize active faction disguise metadata with `self.equipped_armor`, returning any
    /// Entered/Exited notification event (and queuing it in `self.pending_disguise_event`).
    pub fn sync_armor_disguise(&mut self, esm: &EsmIndex) -> Option<DisguiseChangeEvent> {
        let prev_fid = self.active_disguise_faction_id;
        let prev_en = self.active_disguise_name_en.clone();
        let prev_zh = self.active_disguise_name_zh.clone();

        let next_info = self
            .equipped_armor
            .and_then(|aid| resolve_armor_disguise(esm, aid));
        let next_fid = next_info.as_ref().map(|d| d.faction_id);

        if prev_fid == next_fid {
            return None;
        }

        self.disguise_blown = false;
        let ev = match next_info {
            Some(info) => {
                self.active_disguise_faction_id = Some(info.faction_id);
                self.active_disguise_name_en = info.faction_name_en.clone();
                self.active_disguise_name_zh = info.faction_name_zh.clone();
                DisguiseChangeEvent::Entered {
                    faction_id: info.faction_id,
                    name_en: info.faction_name_en,
                    name_zh: info.faction_name_zh,
                }
            }
            None => {
                self.active_disguise_faction_id = None;
                self.active_disguise_name_en.clear();
                self.active_disguise_name_zh.clear();
                DisguiseChangeEvent::Exited {
                    faction_id: prev_fid.unwrap_or(0),
                    name_en: prev_en,
                    name_zh: prev_zh,
                }
            }
        };
        self.pending_disguise_event = Some(ev.clone());
        Some(ev)
    }

    pub fn take_disguise_event(&mut self) -> Option<DisguiseChangeEvent> {
        self.pending_disguise_event.take()
    }

    /// Equip weapon/armor, swap ammo variant, or consume an Aid item.
    pub fn equip_or_use(&mut self, esm: &EsmIndex, form_id: u32) -> UseItemOutcome {
        let name = esm.item_display_name(form_id);
        if let Some(weap) = esm.weapons.get(&form_id) {
            if self.equipped_weapon == Some(form_id) {
                self.equipped_weapon = None;
                self.weapon_holstered = false;
                self.refresh_modifiers(esm);
                return UseItemOutcome::UnequippedWeapon(name);
            }
            self.equipped_weapon = Some(form_id);
            self.weapon_holstered = false;
            self.record_item_use(crate::script::PLAYER_REF_ID, form_id, false);
            self.chamber_on_equip(esm, weap);
            self.refresh_modifiers(esm);
            return UseItemOutcome::EquippedWeapon(name);
        }
        if esm.armors.contains_key(&form_id) {
            if self.equipped_armor == Some(form_id) {
                self.equipped_armor = None;
                let _ = self.sync_armor_disguise(esm);
                self.refresh_modifiers(esm);
                return UseItemOutcome::UnequippedArmor(name);
            }
            self.equipped_armor = Some(form_id);
            self.record_item_use(crate::script::PLAYER_REF_ID, form_id, false);
            let _ = self.sync_armor_disguise(esm);
            self.refresh_modifiers(esm);
            return UseItemOutcome::EquippedArmor(name);
        }
        if esm.ammos.contains_key(&form_id) {
            if let Some(swap) = self.select_weapon_ammo(esm, form_id) {
                return UseItemOutcome::SwappedAmmo(swap);
            }
            return UseItemOutcome::NoOp(name);
        }
        if esm.alchs.contains_key(&form_id) && self.remove_item(form_id, 1) {
            let outcome = apply_alch_effects(esm, form_id, self);
            return UseItemOutcome::Healed {
                name,
                amount: outcome.hp_restored,
                hot_heal_total: outcome.hot_heal_total,
                rads_delta: outcome.rads_delta,
                h2o_delta: outcome.h2o_delta,
                fod_delta: outcome.fod_delta,
                slp_delta: outcome.slp_delta,
                buffs: outcome.added_buffs,
                limbs_healed: outcome.limbs_healed,
            };
        }
        UseItemOutcome::NoOp(name)
    }

    pub fn equipped_weapon_ammo_status(&self, esm: &EsmIndex) -> Option<(String, u32, u32, bool)> {
        let wid = self.equipped_weapon?;
        let weap = esm.weapons.get(&wid)?;
        let name = if !weap.full_name.is_empty() {
            weap.full_name.clone()
        } else {
            weap.edid.clone()
        };
        if crate::combat::is_thrown(weap) {
            let count = self.item_count(wid);
            return Some((name, count, 0, false));
        }
        if weap.is_melee() {
            return Some((name, 0, 0, true));
        }
        let in_clip = *self.ammo_in_clip.get(&wid).unwrap_or(&0);
        let reserve = self
            .active_weapon_ammo_id(esm, wid)
            .map(|aid| self.item_count(aid))
            .unwrap_or(0);
        Some((name, in_clip, reserve, false))
    }

    /// Consume the entire WEAP ammo cost atomically, once per trigger pull.
    /// When `god_mode` (`--cheats` TGM) is active, ammo is infinite and always succeeds.
    /// Honors `WEAP_MOD_REGENERATE_AMMO` (refunds 1 round every 4th shot).
    pub fn consume_equipped_shot(&mut self, esm: &EsmIndex) -> bool {
        if self.god_mode {
            return true;
        }
        let Some(wid) = self.equipped_weapon else {
            return true; // Unarmed punch
        };
        let Some(weap) = esm.weapons.get(&wid) else {
            return true;
        };
        if crate::combat::is_thrown(weap) {
            return self.remove_item(wid, 1);
        }
        if weap.is_melee() {
            return true;
        }
        let recycles = compute_effective_weapon_stats(esm, self, wid)
            .map(|s| s.regenerates_ammo)
            .unwrap_or(false);
        let cost = crate::combat::rounds_per_attack(weap);
        if cost == 0 { return true; }
        let recycled_id = recycles.then(|| self.active_weapon_ammo_id(esm, wid)).flatten();
        let entry = self.ammo_in_clip.entry(wid).or_insert(0);
        if *entry >= cost {
            *entry -= cost;
            if recycles {
                self.ammo_recycle_counter = self.ammo_recycle_counter.wrapping_add(1);
                if self.ammo_recycle_counter % 4 == 0 {
                    if let Some(aid) = recycled_id {
                        self.add_item(esm, aid, 1);
                    }
                }
            }
            true
        } else {
            false
        }
    }

    fn chamber_on_equip(&mut self, esm: &EsmIndex, w: &openbryo_formats::esm::WeaponRecord) {
        if w.is_melee() || crate::combat::is_thrown(w) || self.ammo_in_clip.contains_key(&w.form_id) {
            return;
        }
        // A legacy weapon with no AMMO link still gets its initial internal magazine.
        if !w.combat.parsed && w.ammo_id.is_none() {
            self.ammo_in_clip.insert(w.form_id, self.effective_weapon_clip_size(esm, w.form_id));
        } else {
            self.reload_equipped(esm);
            self.ammo_in_clip.entry(w.form_id).or_default();
        }
    }

    /// Reload equipped weapon from active matching reserve ammo (honoring Clip Capacity `IMOD`s!).
    pub fn reload_equipped(&mut self, esm: &EsmIndex) -> u32 {
        let Some(wid) = self.equipped_weapon else {
            return 0;
        };
        let Some(weap) = esm.weapons.get(&wid) else {
            return 0;
        };
        if weap.is_melee() || crate::combat::is_thrown(weap) {
            return 0;
        }
        let clip_cap = self.effective_weapon_clip_size(esm, wid);
        let cur = *self.ammo_in_clip.get(&wid).unwrap_or(&0);
        if cur >= clip_cap {
            return 0;
        }
        let need = clip_cap - cur;
        let Some(ammo_id) = self.active_weapon_ammo_id(esm, wid) else {
            return 0;
        };
        let avail = self.item_count(ammo_id);
        let load = need.min(avail);
        if load > 0 {
            self.remove_item(ammo_id, load);
            self.selected_ammo_by_weapon.insert(wid, ammo_id);
            self.ammo_in_clip.insert(wid, cur + load);
        }
        load
    }

    /// Draw the currently equipped weapon if holstered. Returns `true` if state changed.
    pub fn draw_weapon(&mut self) -> bool {
        if self.equipped_weapon.is_some() && self.weapon_holstered {
            self.weapon_holstered = false;
            true
        } else {
            false
        }
    }

    /// Holster the currently equipped weapon if drawn. Returns `true` if state changed.
    pub fn holster_weapon(&mut self) -> bool {
        if self.equipped_weapon.is_some() && !self.weapon_holstered {
            self.weapon_holstered = true;
            true
        } else {
            false
        }
    }

    /// Toggle holster/draw for the equipped weapon (if unarmed, draws the first carried weapon).
    /// Returns `(is_now_holstered, weapon_name)`.
    pub fn toggle_holster(&mut self, esm: &EsmIndex) -> (bool, Option<String>) {
        if let Some(wid) = self.equipped_weapon {
            self.weapon_holstered = !self.weapon_holstered;
            let name = esm.item_display_name(wid);
            (self.weapon_holstered, Some(name))
        } else if let Some(first_w) = self
            .inventory
            .iter()
            .find(|it| esm.weapons.contains_key(&it.form_id))
            .map(|it| it.form_id)
        {
            self.equipped_weapon = Some(first_w);
            self.weapon_holstered = false;
            (false, Some(esm.item_display_name(first_w)))
        } else {
            (true, None)
        }
    }

    /// Quick-cycle equipped weapon (`Unarmed` <-> carried weapons) by `delta` (`+1` or `-1`).
    /// Auto-draws any selected weapon.
    pub fn cycle_weapon(&mut self, esm: &EsmIndex, delta: i32) -> (Option<u32>, String) {
        let mut slots: Vec<Option<u32>> = vec![None];
        for it in &self.inventory {
            if esm.weapons.contains_key(&it.form_id) && !slots.contains(&Some(it.form_id)) {
                slots.push(Some(it.form_id));
            }
        }
        let cur_idx = slots
            .iter()
            .position(|&s| s == self.equipped_weapon)
            .unwrap_or(0);
        let len = slots.len() as i32;
        let next_idx = ((cur_idx as i32 + delta).rem_euclid(len)) as usize;
        let next = slots[next_idx];
        self.equipped_weapon = next;
        self.weapon_holstered = false;
        if let Some(wid) = next {
            if let Some(weap) = esm.weapons.get(&wid) {
                self.chamber_on_equip(esm, weap);
            }
            (Some(wid), esm.item_display_name(wid))
        } else {
            (None, "Unarmed".to_string())
        }
    }

    /// Quick-use a Stimpak from inventory (D-Pad Up hotkey).
    pub fn quick_use_stimpak(&mut self, esm: &EsmIndex) -> StimpakOutcome {
        let stim_id = self
            .inventory
            .iter()
            .find(|it| is_engine_stimpak(esm, it.form_id))
            .map(|it| it.form_id);
        let Some(fid) = stim_id else {
            return StimpakOutcome::NoneLeft;
        };
        if self.hp >= self.max_hp - 0.5 {
            return StimpakOutcome::AlreadyFull;
        }
        match self.equip_or_use(esm, fid) {
            UseItemOutcome::Healed {
                amount,
                hot_heal_total,
                ..
            } => StimpakOutcome::Healed {
                amount: if amount > 0.01 { amount } else { hot_heal_total },
                remaining: self.item_count(fid),
            },
            _ => StimpakOutcome::NoneLeft,
        }
    }

    /// Apply incoming damage to the player. When `--cheats` God Mode (`tgm`) is active,
    /// takes zero damage and keeps HP topped off. Returns actual damage deducted.
    pub fn apply_player_damage(&mut self, amount: f32) -> f32 {
        if self.god_mode {
            self.hp = self.max_hp;
            return 0.0;
        }
        let dmg = amount.max(0.0);
        let prev = self.hp;
        self.hp = (self.hp - dmg).max(0.0);
        (prev - self.hp).max(0.0)
    }

    /// Spend Action Points (sprint / V.A.T.S.). Infinite when `--cheats` God Mode (`tgm`) is active.
    pub fn spend_ap(&mut self, amount: f32) {
        if self.god_mode {
            self.ap = self.max_ap;
        } else {
            self.ap = (self.ap - amount.max(0.0)).max(0.0);
        }
    }

    /// Legacy location history is display-only. Travel is keyed by reference FormID.
    pub fn discover_location(&mut self, key: &str) -> bool {
        self.discovered_locations.insert(key.to_string())
    }

    /// Keep DATA selection stable even if two markers have the same localized name.
    pub fn discovered_fast_travel_targets<'a>(
        &self,
        esm: &'a EsmIndex,
    ) -> Vec<&'a openbryo_formats::esm::MapMarkerRecord> {
        let mut markers: Vec<_> = esm
            .map_markers
            .iter()
            .filter(|m| {
                (self.discovered_map_markers.contains(&m.form_id)
                    || (m.is_initially_visible() && m.can_initially_travel())
                    || (self.map_all_reachable && !m.is_show_all_hidden()))
                    && self.is_ref_enabled(esm, m.form_id)
            })
            .collect();
        markers.sort_unstable_by_key(|m| (&m.full_name, &m.edid, m.form_id));
        markers
    }

    /// Generic active quest title & localized ESM `QOBJ::NNAM` objective text for HUD & Pause menu.
    /// Zero hardcoded Chapter-1 stage strings — reads real `QUST::FULL` & `QOBJ::NNAM` directly from `esm`!
    pub fn active_quest_objective_text(&self, esm: &EsmIndex) -> (String, String) {
        let Some(qid) = self.effective_tracked_quest_id(esm) else {
            return (String::new(), String::new());
        };
        let qrec = esm.quests.get(&qid);
        let qprog = self.quests.iter().find(|q| q.quest_id == qid);
        let title = qrec
            .map(|r| {
                if !r.full_name.trim().is_empty() {
                    r.full_name.clone()
                } else {
                    r.edid.clone()
                }
            })
            .or_else(|| qprog.map(|q| q.title.clone()))
            .unwrap_or_default();

        // Pick the active displayed uncompleted `QOBJ` (prefer highest index if multiple displayed)
        if let Some(rec) = qrec {
            if let Some(obj) = rec
                .objectives
                .iter()
                .filter(|o| {
                    self.displayed_objectives.contains(&(qid, o.index))
                        && !self.completed_objectives.contains(&(qid, o.index))
                        && !o.text.trim().is_empty()
                })
                .max_by_key(|o| o.index)
            {
                return (title, obj.text.clone());
            }
        }

        let fallback = qprog
            .map(|q| q.objective.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| title.clone());
        (title, fallback)
    }

    /// Return each eligible placement once, preserving the objective's authored order.
    /// The same reference can have several separate QSTA condition groups. A sparse
    /// legacy list may describe only the guarded subset of an objective's markers.
    pub fn eligible_quest_targets(
        &self,
        esm: &EsmIndex,
        objective: &openbryo_formats::esm::QuestObjective,
        cell: Option<u32>,
    ) -> Vec<u32> {
        let groups = &objective.target_conditions;
        let mut context = None;
        objective.target_refs.iter().copied().filter(|&id| {
            if id == 0 { return false; }
            let mut guarded = false;
            for (reference, terms) in groups {
                if *reference != id { continue; }
                guarded = true;
                if terms.is_empty() { return true; }
                let ctx = context.get_or_insert_with(|| {
                    use openbryo_formats::esm::{CTDA_GET_DEAD_COUNT, CTDA_GET_DESTRUCTION_STAGE};
                    let mut ctx = self.build_condition_context(0, None, false, cell);
                    let uses = |func| groups.iter().any(|(_, terms)| terms.iter().any(|c| c.func_id == func));
                    if !self.dead_actors.is_empty() && uses(CTDA_GET_DEAD_COUNT) {
                        ctx.dead_base_counts = self.compute_dead_base_counts(esm);
                    }
                    // A newly restored save can be queried before the first scene snapshot.
                    if ctx.world.condition_frame().is_none() && uses(CTDA_GET_DESTRUCTION_STAGE) {
                        let frame = std::sync::Arc::make_mut(&mut ctx.world).condition_frame_mut();
                        frame.destruction_stages.extend(self.destruction_stages.iter().map(|(&r, &(_, s))| (r, s)));
                    }
                    ctx
                });
                // QSTA's subject is this placed target. Leave the base unset for the
                // evaluator to resolve from the live actor or persistent reference.
                // Explicit reference and player selectors remain independent.
                ctx.speaker_ref_id = id;
                if eval_conditions_with_esm(terms, ctx, esm) { return true; }
            }
            !guarded
        }).collect()
    }

    /// Resolve the displayed objective's eligible markers through nearby actors and portals.
    pub fn resolve_quest_waypoint(
        &self,
        esm: &EsmIndex,
        player_pos: Vec3,
        player_yaw_deg: f32,
        scene: &Scene,
        runtimes: &[ActorRuntime],
    ) -> QuestWaypoint {
        self.resolve_quest_waypoint_with_graph(esm, player_pos, player_yaw_deg, scene, runtimes, "", None)
    }

    /// Live HUD and snapshot callers share the scene's cached portal graph.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_quest_waypoint_with_graph(
        &self,
        esm: &EsmIndex,
        player_pos: Vec3,
        player_yaw_deg: f32,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        world_edid: &str,
        graph: Option<&crate::portal::CellPortalGraph>,
    ) -> QuestWaypoint {
        let make = |quest_title: &str,
                    label: &str,
                    pos: Option<Vec3>,
                    kind: WaypointTargetKind|
         -> QuestWaypoint {
            let (dist_m, bearing, rel) = match pos {
                Some(t) => {
                    let dx = t.x - player_pos.x;
                    let dy = t.y - player_pos.y;
                    let d = (dx * dx + dy * dy).sqrt();
                    (
                        Some(units_to_meters(d)),
                        Some(bearing_deg_to(player_pos, t)),
                        Some(relative_bearing_deg(player_yaw_deg, player_pos, t)),
                    )
                }
                None => (None, None, None),
            };
            QuestWaypoint {
                quest_title: quest_title.to_string(),
                label: label.to_string(),
                world_pos: pos,
                distance_meters: dist_m,
                bearing_deg: bearing,
                rel_bearing_deg: rel,
                target_kind: kind,
            }
        };

        let (quest_title, label) = self.active_quest_objective_text(esm);
        let candidates = self.tracked_waypoint_refs(esm, scene.cell_form_id);
        match self.compass_point(esm, scene, runtimes, player_pos, world_edid, graph, &candidates) {
            Some((point, kind)) => make(&quest_title, &label, Some(point), kind),
            None => make(&quest_title, &label, None, WaypointTargetKind::None),
        }
    }

    /// Award XP (scaled by Swift Learner & real ESM `PERK` `xp_mult`) and handle level-up progression.
    /// Uses live `GmstRules` (`iXPBase`, `iXPBumpBase`, `iLevelUpSkillPointsBase`)!
    pub fn award_xp(&mut self, amount: u32) -> Option<String> {
        let swift = self.perk_count(Perk::SwiftLearner);
        let mult = (1.0 + 0.15 * swift as f32) * self.cached_perk_mods.xp_mult;
        let scaled = if (mult - 1.0).abs() > 1e-4 {
            ((amount as f32) * mult).round() as u32
        } else {
            amount
        };
        self.xp = self.xp.saturating_add(scaled);
        let mut leveled = false;
        while self.xp >= self.xp_next {
            self.xp -= self.xp_next;
            self.level += 1;
            self.xp_next = self.gmst.xp_for_next_level(self.level);
            let base_pts = self.gmst.level_up_skill_base
                + (self.special[4] as u32) / 2
                + self.perk_count(Perk::Educated) * 2;
            let skill_pts = (base_pts as i32 + self.cached_perk_mods.level_up_skill_pts_add)
                .max(5) as u32;
            self.pending_skill_points = self.pending_skill_points.saturating_add(skill_pts);
            self.pending_perks = self.pending_perks.saturating_add(1);
            self.recompute_derived_vitals();
            self.hp = self.max_hp;
            self.ap = self.max_ap;
            leveled = true;
        }
        if leveled {
            Some(format!(
                "LEVEL UP! Lv.{} - Open Pip-Boy [B] to allocate",
                self.level
            ))
        } else {
            None
        }
    }

    pub fn ensure_container_initialized(&mut self, cont: &ContainerInstance) -> &mut Vec<InventoryItem> {
        self.container_contents
            .entry(cont.form_id)
            .or_insert_with(|| {
                cont.initial_items
                    .iter()
                    .map(|&(form_id, count)| InventoryItem::new(form_id, count))
                    .collect()
            })
    }

    /// Cycle-safe recursive `XESP` enable-parent resolver (max depth 16).
    /// A reference with an `XESP` parent is strictly governed by its parent (`parent_enabled ^ opposite`).
    /// Otherwise checks `enabled_refs` / `disabled_refs` overrides and falls back to `!InitiallyDisabled`.
    pub fn is_ref_enabled(&self, esm: &EsmIndex, ref_id: u32) -> bool {
        esm.is_ref_enabled_with_overrides(ref_id, &self.enabled_refs, &self.disabled_refs)
    }

    /// A wait order or explicit dismissal takes precedence over the last door placement.
    pub(crate) fn follows_player(&self, id: u32) -> bool {
        if let Some(c) = self.companions.get(id) {
            return !c.stance_wait && !c.is_unconscious() && c.hp > 0.0;
        }
        self.player_teammates.contains(&id)
            || (!self.script_locals.contains_key(&(id, 0xFF17))
                && self.world_actors.get(id).is_some_and(|p| p.is_following_player && !p.is_dead))
    }

    /// Apply `Enable` (`enabled = true`) or `Disable` (`enabled = false`) to `ref_id`.
    /// Returns `false` (no-op) if `ref_id` has an `XESP` enable parent, matching vanilla Gamebryo.
    pub fn set_ref_enabled(&mut self, esm: &EsmIndex, ref_id: u32, enabled: bool) -> bool {
        if ref_id == 0 {
            return false;
        }
        if let Some(&(parent_id, _)) = esm.enable_parents.get(&ref_id) {
            if parent_id != 0 && parent_id != ref_id {
                return false;
            }
        }
        if enabled {
            self.disabled_refs.remove(&ref_id);
            if esm.initially_disabled_refs.contains(&ref_id) || esm.initially_disabled_refs.is_empty() {
                self.enabled_refs.insert(ref_id);
            } else {
                self.enabled_refs.remove(&ref_id);
            }
        } else {
            self.enabled_refs.remove(&ref_id);
            self.disabled_refs.insert(ref_id);
        }
        true
    }

    pub(crate) fn game_date(&self, esm: &EsmIndex) -> GameDate {
        let value = |name, fallback| {
            esm.find_global_by_edid(name).map(|g| self.get_global(esm, g.form_id) as i32).unwrap_or(fallback)
        };
        GameDate {
            year: value("GameYear", 1).clamp(1, 9999),
            month: value("GameMonth", 0).clamp(0, 11),
            day: value("GameDay", 1).clamp(1, 31),
            days_passed: value("GameDaysPassed", (self.total_game_hours / 24.0) as i32).clamp(0, i32::MAX - 1),
        }
    }

    pub fn set_game_hour(&mut self, esm: &EsmIndex, hour: f32) {
        self.game_hour = hour.rem_euclid(24.0);
        if let Some(g) = esm.find_global_by_edid("GameHour") {
            self.globals.insert(g.form_id, self.game_hour);
        }
    }

    /// A frame, trip or wait spans at most one day. Count midnight from the displayed
    /// hour, independently of the monotonic respawn timer and the game's starting hour.
    pub fn advance_world_clock(&mut self, esm: &EsmIndex, hour: &mut f32, elapsed: f32) {
        if !elapsed.is_finite() || !(0.0..=24.0).contains(&elapsed) {
            return;
        }
        let end = hour.rem_euclid(24.0) + elapsed;
        if end >= 24.0 {
            let date = self.game_date(esm).next();
            for (name, value) in [
                ("GameDaysPassed", date.days_passed),
                ("GameDay", date.day),
                ("GameMonth", date.month),
                ("GameYear", date.year),
            ] {
                if let Some(g) = esm.find_global_by_edid(name) {
                    self.globals.insert(g.form_id, value as f32);
                }
            }
        }
        self.set_game_hour(esm, end);
        *hour = self.game_hour;
        self.advance_game_hours(elapsed as f64);
    }

    /// Advance cumulative in-game hours monotonically (ignoring non-positive/non-finite deltas).
    pub fn advance_game_hours(&mut self, delta_hours: f64) {
        if delta_hours.is_finite() && delta_hours > 0.0 {
            self.total_game_hours += delta_hours;
        }
    }

    /// Record that a container in `cell_form_id` was looted/modified at the current `total_game_hours`.
    pub fn record_container_looted(&mut self, cont_ref_id: u32, cell_form_id: u32, cont_base_id: u32) {
        if cont_ref_id != 0 && cell_form_id != 0 {
            self.looted_containers
                .insert(cont_ref_id, (cell_form_id, cont_base_id, self.total_game_hours));
        }
    }

    /// Record that an actor in `cell_form_id` died (only tracked for respawn if its `NPC_`/`CREA` has `ACBS` bit `0x08`).
    pub fn record_actor_death_for_respawn(
        &mut self,
        esm: &EsmIndex,
        actor_ref_id: u32,
        actor_base_id: u32,
        is_creature: bool,
        cell_form_id: u32,
    ) {
        if actor_ref_id == 0 || cell_form_id == 0 {
            return;
        }
        if is_actor_base_respawnable(esm, actor_base_id, is_creature) {
            self.dead_respawnable_actors.insert(
                actor_ref_id,
                (cell_form_id, actor_base_id, is_creature, self.total_game_hours),
            );
        }
    }

    /// Roll INAM once at the live-to-dead edge, before OnDeath or a save can
    /// observe the corpse. A previous pickpocket/script edit owns the carried
    /// inventory even if that inventory is now empty. Opening the body never
    /// rolls a new list, including after a chance-none result or save reload.
    pub(crate) fn record_actor_death(
        &mut self,
        esm: Option<&EsmIndex>,
        reference: u32,
        base: u32,
        actor: Option<&ActorInstance>,
    ) {
        if base != 0 {
            self.dead_ref_bases.insert(reference, base);
        }
        if !self.dead_actors.insert(reference) {
            return;
        }
        let Some(esm) = esm else { return };
        let level = self.level.max(1);
        let Some(list) = esm.actor_death_item(base, level, reference) else { return };
        // An independent stream keeps item selection from changing combat rolls.
        let seed = self.combat_rng_seed();
        let mut rng = seed as u32 ^ (seed >> 32) as u32 ^ reference.wrapping_mul(0x9E37_79B1) ^ list;
        let mut drops = Vec::new();
        esm.roll_leveled_items(list, 1, level, &mut rng, &mut drops);
        let inventory = if let Some(actor) = actor {
            self.ensure_actor_loot_initialized(actor)
        } else if let Some(items) = self.ref_inventory_mut(esm, reference) {
            items
        } else {
            return;
        };
        for (form_id, count) in drops {
            if let Some(stack) = inventory.iter_mut().find(|item| item.form_id == form_id) {
                stack.count = stack.count.saturating_add(count);
            } else {
                inventory.push(InventoryItem::new(form_id, count));
            }
        }
    }

    pub fn ensure_actor_loot_initialized(&mut self, actor: &ActorInstance) -> &mut Vec<InventoryItem> {
        self.actor_loot.entry(actor.form_id).or_insert_with(|| {
            actor
                .loot_items
                .iter()
                .map(|&(form_id, count)| InventoryItem::new(form_id, count))
                .collect()
        })
    }

    /// Record the speaker reference. Legacy callers and saves may supply a base ID.
    pub fn on_talked_to_npc(&mut self, speaker_id: u32, _npc_name: &str) -> Option<String> {
        if speaker_id != 0 {
            self.talked_to_npcs.insert(speaker_id);
        }
        None
    }

    /// Record exterior Mojave location discovery when entering a new cell.
    pub fn on_entered_cell(&mut self, cell_name: &str) -> Option<String> {
        self.on_entered_scene(cell_name, cell_name)
    }

    /// Entering a scene discovers nothing by itself: FNV discovery is map-marker proximity
    /// (`worldmap::check_map_marker_proximity_discovery`) and `ShowMap` scripts.
    pub fn on_entered_scene(&mut self, _cell_edid: &str, _display_name: &str) -> Option<String> {
        None
    }

    pub fn upsert_quest_raw(
        &mut self,
        quest_id: u32,
        edid: &str,
        title: &str,
        stage: i16,
        completed: bool,
        objective: &str,
    ) {
        if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case(edid)) {
            q.stage = q.stage.max(stage);
            q.completed = q.completed || completed;
            q.objective = objective.to_string();
        } else {
            self.quests.push(QuestProgress {
                quest_id,
                edid: edid.to_string(),
                title: title.to_string(),
                stage,
                completed,
                objective: objective.to_string(),
            });
        }
    }

    /// Return the current stage of `quest_id` (or `0` if not yet started).
    pub fn quest_stage(&self, quest_id: u32) -> u16 {
        self.quests
            .iter()
            .find(|q| q.quest_id == quest_id)
            .map(|q| q.stage.max(0) as u16)
            .unwrap_or(0)
    }

    /// Generic ESM quest stage updater (inserts the quest from `esm.quests` if not started yet,
    /// updates its stage & marks `(quest_id, stage)` in `completed_stages`).
    pub fn set_quest_stage(&mut self, esm: &EsmIndex, quest_id: u32, stage: u16) {
        self.completed_stages.insert((quest_id, stage as i16));
        if let Some(q) = self.quests.iter_mut().find(|q| q.quest_id == quest_id) {
            q.stage = q.stage.max(stage as i16);
        } else if let Some(qrec) = esm.quests.get(&quest_id) {
            let title = if !qrec.full_name.is_empty() {
                qrec.full_name.clone()
            } else {
                qrec.edid.clone()
            };
            self.quests.push(QuestProgress {
                quest_id,
                edid: qrec.edid.clone(),
                title,
                stage: stage as i16,
                completed: false,
                objective: String::new(),
            });
        }
    }

    /// Mark a quest as completed generically.
    pub fn complete_quest(&mut self, quest_id: u32) {
        if let Some(q) = self.quests.iter_mut().find(|q| q.quest_id == quest_id) {
            q.completed = true;
        }
    }

    /// Record a shattered target object: marks the reference destroyed (`GetDestroyed`); quest
    /// progress is left to the object's / quest's own scripts (`OnDestructionStageChange`, `GetStage`).
    pub fn on_bottle_shattered(&mut self, bottle_ref_id: u32) -> Option<String> {
        self.on_bottle_shattered_localized(bottle_ref_id, false)
    }

    pub fn on_bottle_shattered_localized(&mut self, bottle_ref_id: u32, is_zh: bool) -> Option<String> {
        if !self.destroyed_refs.insert(bottle_ref_id) {
            return None;
        }
        Some(if is_zh { "目标已击碎".to_string() } else { "Target Shattered".to_string() })
    }

    /// Record a campfire craft toast (`campfire_crafted` telemetry).
    pub fn on_campfire_crafted(&mut self, esm: &EsmIndex, crafted_name: &str) -> String {
        self.on_campfire_crafted_localized(esm, crafted_name, false)
    }

    pub fn on_campfire_crafted_localized(
        &mut self,
        _esm: &EsmIndex,
        crafted_name: &str,
        is_zh: bool,
    ) -> String {
        self.campfire_crafted = true;
        if is_zh {
            format!("已在篝火旁制作 {crafted_name}")
        } else {
            format!("Crafted {crafted_name} at campfire")
        }
    }

    /// Call after destination loading succeeds, before departure/arrival packages.
    /// A same-world fast travel is an entry too. Walking over an exterior grid
    /// seam, waiting, and local position changes never call this method.
    pub(crate) fn begin_player_space_entry(&mut self) {
        std::sync::Arc::make_mut(&mut self.world_snapshot).player_entering_space = true;
    }

    /// Publish an actual action before its scripts and effect conditions are evaluated.
    pub(crate) fn record_item_use(&mut self, actor: u32, base: u32, activated: bool) {
        self.record_use(actor, base, activated, None);
    }

    pub(crate) fn record_use(&mut self, actor: u32, base: u32, activated: bool, activation_ref: Option<u32>) {
        if actor == 0 || base == 0 {
            return;
        }
        let added_lists = self.dynamic_form_lists.iter()
            .filter_map(|(&id, items)| items.contains(&base).then_some(id))
            .collect();
        let event = openbryo_formats::factions::ItemUse { base, activated, activation_ref, added_lists };
        std::sync::Arc::make_mut(&mut self.world_snapshot).condition_frame_mut().item_uses.insert(actor, event);
    }

    pub fn build_condition_context(
        &self,
        speaker_base_id: u32,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        current_cell_id: Option<u32>,
    ) -> ConditionContext {
        let mut quest_stages = HashMap::new();
        let mut running_quests = HashSet::new();
        let mut completed_quests = HashSet::new();
        let mut completed_stages = self.completed_stages.clone();
        for q in &self.quests {
            quest_stages.insert(q.quest_id, q.stage);
            if q.completed {
                completed_quests.insert(q.quest_id);
            }
            if !self.stopped_quests.contains(&q.quest_id) && !self.failed_quests.contains(&q.quest_id)
            {
                running_quests.insert(q.quest_id);
            }
            if q.stage > 0 {
                completed_stages.insert((q.quest_id, q.stage));
            }
        }
        let mut item_counts = HashMap::new();
        item_counts.insert(0x0000_000f, self.caps);
        for it in &self.inventory {
            item_counts.insert(it.form_id, it.count);
        }
        let mut actor_values = HashMap::new();
        actor_values.insert(12, self.ap); // ActionPoints
        actor_values.insert(16, self.hp); // Health
        actor_values.insert(
            23,
            *self.script_locals.get(&(0x0000_0014, 0xFF20)).unwrap_or(&0.0),
        ); // Karma
        actor_values.insert(54, self.rads); // Radiation
        for av in 62..=71u32 {
            if let Some(&v) = self.script_locals.get(&(0x0000_0014, 0x8000 | av as u16)) {
                actor_values.insert(av, v);
            }
        }
        for limb in Limb::ALL {
            actor_values.insert(limb.actor_value() as u32, self.limb_conditions[limb.index()]);
        }
        for (i, &val) in self.effective_special().iter().enumerate() {
            actor_values.insert(5 + i as u32, val as f32);
        }
        for sk in Skill::ALL {
            actor_values.insert(sk.av_index(), self.skill(sk) as f32);
        }
        let player_perks: HashSet<u32> = self
            .esm_perks
            .iter()
            .filter(|&(_, &r)| r > 0)
            .map(|(&id, _)| id)
            .collect();
        let mut equipped_items = HashSet::new();
        if let Some(w) = self.equipped_weapon {
            equipped_items.insert(w);
        }
        if let Some(a) = self.equipped_armor {
            equipped_items.insert(a);
        }
        let speaker_ref_id = if speaker_base_id == 0x0000_0007 {
            0x0000_0014
        } else {
            speaker_base_id
        };
        let snap = &self.world_snapshot;
        let combat_refs: HashSet<u32> = snap
            .actors
            .iter()
            .filter(|(_, s)| s.in_combat)
            .map(|(&r, _)| r)
            .collect();
        let in_scene_refs: HashSet<u32> = snap.actors.keys().copied().collect();
        let is_interior = if snap.loaded { snap.is_interior } else { current_cell_id.is_some() };
        ConditionContext {
            speaker_ref_id,
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            speaker_is_female: false,
            speaker_voice_type_id: None,
            speaker_factions: Vec::new(),
            actor_dispositions: self.actor_dispositions.clone(),
            ref_ownership_overrides: self.ref_ownership_overrides.clone(),
            vats_camera: None,
            target_ref_id: 0x0000_0014,
            target_base_id: 0x0000_0007,
            linked_ref_id: None,
            player_is_female: self.player_is_female,
            current_cell_id,
            current_worldspace_id: snap.worldspace_id,
            is_interior,
            is_hardcore: self.is_hardcore,
            quest_stages,
            completed_stages,
            running_quests,
            completed_quests,
            displayed_objectives: self.displayed_objectives.clone(),
            completed_objectives: self.completed_objectives.clone(),
            script_locals: self.script_locals.clone(),
            dead_actors: self.dead_actors.clone(),
            dead_base_counts: HashMap::new(),
            disabled_refs: self.disabled_refs.clone(),
            enabled_refs: self.enabled_refs.clone(),
            globals: self.globals.clone(),
            actor_values,
            player_tag_skills: self.tag_skills,
            player_perks,
            item_counts,
            player_notes: self.notes.clone(),
            reputations: self.reputations.clone(),
            talking_refs: snap.talking.clone(),
            distance_to_player: None,
            player_level: self.level,
            pc_enemy_factions: self.pc_enemy_factions.clone(),
            unlocked_refs: self.unlocked_refs.clone(),
            destroyed_refs: self.destroyed_refs.clone(),
            talked_to_npcs: self.talked_to_npcs.clone(),
            equipped_items,
            combat_refs,
            in_scene_refs,
            current_hour: Some(self.game_hour.rem_euclid(24.0)),
            weapon_out: self.equipped_weapon.is_some() && !self.weapon_holstered,
            player_sitting: if self.player_furniture_ref_id.is_some() { 3 } else { 0 },
            player_hp_pct: (self.hp / self.max_hp.max(1.0)).clamp(0.0, 1.0),
            random_percent: Some(self.random_percent_for(speaker_ref_id)),
            dismembered_actors: self.dismembered_actors.clone(),
            gore_disabled: self.gore_disabled,
            world: self.world_snapshot.clone(),
            faction_runtime: self.faction_runtime.clone(),
        }
    }

    /// Milestone M12: live inventory of a non-player reference (NPC/creature `actor_loot` or
    /// container `container_contents`), lazily initialized from the loaded scene snapshot or the
    /// ESM base record (`CNTO` rolled through `LVLI`).
    pub fn ref_inventory_mut(&mut self, esm: &EsmIndex, ref_id: u32) -> Option<&mut Vec<InventoryItem>> {
        if self.container_contents.contains_key(&ref_id) {
            return self.container_contents.get_mut(&ref_id);
        }
        if self.actor_loot.contains_key(&ref_id) {
            return self.actor_loot.get_mut(&ref_id);
        }
        let to_inv = |v: &[(u32, u32)]| v.iter().map(|&(f, c)| InventoryItem::new(f, c)).collect::<Vec<_>>();
        if let Some(st) = self.world_snapshot.actors.get(&ref_id) {
            let items = to_inv(&st.items);
            return Some(self.actor_loot.entry(ref_id).or_insert(items));
        }
        if let Some(items) = self.world_snapshot.containers.get(&ref_id) {
            let items = to_inv(items);
            return Some(self.container_contents.entry(ref_id).or_insert(items));
        }
        let mut rng = ref_id.wrapping_mul(0x9E37_79B1) | 1;
        let lvl = self.level.max(1);
        if let Some(base) = self.dead_ref_bases.get(&ref_id).copied()
            .or_else(|| esm.persistent_actors.get(&ref_id).map(|m| m.base_id))
            .or_else(|| self.spawned_refs.get(&ref_id).copied())
        {
            let raw: Vec<(u32, i32)> = esm
                .npcs
                .get(&base)
                .map(|n| n.item_counts.clone())
                .or_else(|| esm.creatures.get(&base).map(|c| c.inventory.clone()))
                .unwrap_or_default();
            let mut out = Vec::new();
            for (id, c) in raw {
                esm.roll_leveled_items(id, c.max(1) as u32, lvl, &mut rng, &mut out);
            }
            return Some(self.actor_loot.entry(ref_id).or_insert(to_inv(&out)));
        }
        let cont_base = esm
            .merchant_containers
            .values()
            .find(|(chest, _)| *chest == ref_id)
            .map(|&(_, b)| b);
        if let Some(cont) = cont_base.and_then(|b| esm.containers.get(&b)) {
            let mut out = Vec::new();
            for &(id, c) in &cont.items {
                esm.roll_leveled_items(id, c.max(1) as u32, lvl, &mut rng, &mut out);
            }
            return Some(self.container_contents.entry(ref_id).or_insert(to_inv(&out)));
        }
        None
    }

    /// Count of `item_id` (or any member of an `FLST` `item_id`) held by a non-player reference.
    pub fn ref_item_count(&mut self, esm: &EsmIndex, ref_id: u32, item_id: u32) -> u32 {
        let list: Vec<u32> = esm
            .form_lists
            .get(&item_id)
            .map(|fl| fl.entries.clone())
            .unwrap_or_else(|| vec![item_id]);
        self.ref_inventory_mut(esm, ref_id)
            .map(|inv| inv.iter().filter(|it| list.contains(&it.form_id)).map(|it| it.count).sum())
            .unwrap_or(0)
    }

    /// Read-only check whether a non-player actor holds `item_id` (e.g., door key granted
    /// via `AddItem` into `actor_loot` or authored on the base `NPC_` inventory).
    pub fn actor_has_item(
        &self,
        esm: &EsmIndex,
        actor_ref_id: u32,
        actor_base_id: u32,
        item_id: u32,
    ) -> bool {
        if item_id == 0 {
            return false;
        }
        if let Some(inv) = self.actor_loot.get(&actor_ref_id) {
            return inv.iter().any(|it| it.form_id == item_id && it.count > 0);
        }
        if let Some(st) = self.world_snapshot.actors.get(&actor_ref_id) {
            if st.items.iter().any(|&(id, cnt)| id == item_id && cnt > 0) {
                return true;
            }
        }
        esm.npcs
            .get(&actor_base_id)
            .is_some_and(|npc| npc.item_counts.iter().any(|&(id, cnt)| id == item_id && cnt > 0))
    }

    /// Equipped items of a non-player actor (`EquipItem` overrides, else its `CNTO` weapon).
    pub fn ref_equipped(&self, ref_id: u32) -> Vec<u32> {
        self.actor_equipped
            .get(&ref_id)
            .cloned()
            .or_else(|| self.world_snapshot.actors.get(&ref_id).map(|s| s.equipped.clone()))
            .unwrap_or_default()
    }

    /// Effective lock of a door/container: `Some` (with the `XLOC` key) when currently locked by
    /// `REFR::XLOC` or a `Lock` script and not unlocked by `Unlock`/lockpicking/key.
    pub fn effective_lock(
        &self,
        ref_id: u32,
        xloc: Option<openbryo_formats::esm::LockData>,
    ) -> Option<openbryo_formats::esm::LockData> {
        let (level, locked) = self.lock_state(ref_id, xloc);
        locked.then(|| openbryo_formats::esm::LockData {
            level,
            key_form_id: xloc.and_then(|l| l.key_form_id),
            flags: xloc.map(|l| l.flags).unwrap_or(0),
        })
    }

    /// Effective lock state `(level, locked)` of a door/container: `Unlock`/lockpicking clears it,
    /// `Lock` (slot `0xFF04` = level + 1) sets it, otherwise the `REFR::XLOC` data applies.
    pub fn lock_state(&self, ref_id: u32, xloc: Option<openbryo_formats::esm::LockData>) -> (u8, bool) {
        let xl = xloc.map(|l| l.level).unwrap_or(0);
        if self.unlocked_refs.contains(&ref_id) {
            return (xl, false);
        }
        if let Some(&v) = self.script_locals.get(&(ref_id, 0xFF04)) {
            if v >= 1.0 {
                return (((v - 1.0).round().clamp(0.0, 255.0)) as u8, true);
            }
        }
        // XLOC presence denotes a lock. Level 0 is a Very Easy lock, just like `Lock 0`.
        (xl, xloc.is_some())
    }

    /// Authentic Gamebryo two-sided `XTEL` load-door behavior: traversing an unlocked
    /// load door opens the physical door from both sides, clearing an unscripted `XLOC`
    /// lock on its partner `dest_door_ref_id` while respecting explicit runtime `Lock`
    /// overrides in `script_locals` slot `0xFF04`.
    pub fn on_traverse_unlocked_portal(&mut self, dest_door_ref_id: u32) {
        if dest_door_ref_id == 0 {
            return;
        }
        let runtime_locked = self
            .script_locals
            .get(&(dest_door_ref_id, 0xFF04))
            .is_some_and(|&v| v >= 1.0);
        if !runtime_locked {
            self.unlocked_refs.insert(dest_door_ref_id);
        }
    }

    /// Deterministic per-epoch `GetRandomPercent` roll (`0..=99`) for `salt`.
    pub fn random_percent_for(&self, salt: u32) -> f32 {
        let mut x = self.rng_seed ^ self.rng_epoch.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((salt as u64) << 21);
        x ^= x >> 33;
        x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        x ^= x >> 33;
        x = x.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        x ^= x >> 33;
        (x % 100) as f32
    }

    /// Seed for per-tick combat RNG (to-hit rolls), advancing with `rng_epoch`.
    pub fn combat_rng_seed(&self) -> u64 {
        (self.rng_seed ^ self.rng_epoch.wrapping_mul(0xD1B5_4A32_D192_ED03)).max(1)
    }

    /// Advance the deterministic gameplay RNG epoch (called once per director tick).
    pub fn advance_rng_epoch(&mut self) {
        self.rng_epoch = self.rng_epoch.wrapping_add(1);
    }

    /// Strip the recurring flag from `chal_id` (`RemoveRecurringFromChallenge` `0x126C`).
    pub fn remove_recurring_from_challenge(&mut self, chal_id: u32) {
        if chal_id != 0 {
            self.removed_recurring_challenges.insert(chal_id);
        }
    }

    /// Current completion count for `CHAL` FormID `chal_id`.
    #[inline]
    pub fn challenge_completed_count(&self, chal_id: u32) -> u32 {
        self.challenge_completions.get(&chal_id).copied().unwrap_or(0)
    }

    /// Advance progress on `CHAL` FormID `chal_id` by `delta`.
    /// Returns `(completed_this_call, completion_script_id)`.
    /// Respects `CHAL_FLAG_START_DISABLED` (`0x01`, gated on `unlocked_challenges`) and
    /// `CHAL_FLAG_RECURRING` (`0x02`, suppressed by `removed_recurring_challenges`).
    pub fn increment_challenge(
        &mut self,
        esm: &EsmIndex,
        chal_id: u32,
        delta: u32,
    ) -> (bool, Option<u32>) {
        if chal_id == 0 || delta == 0 {
            return (false, None);
        }
        let chal = esm.challenges.get(&chal_id);
        if let Some(c) = chal {
            if c.is_start_disabled() && !self.unlocked_challenges.contains(&chal_id) {
                return (false, None);
            }
        }
        let recurring = chal.map(|c| c.is_recurring()).unwrap_or(false)
            && !self.removed_recurring_challenges.contains(&chal_id);
        if !recurring && self.challenge_completed_count(chal_id) > 0 {
            return (false, None);
        }
        let threshold = chal.map(|c| c.threshold.max(1)).unwrap_or(1);
        let prog = self.challenge_progress.entry(chal_id).or_insert(0);
        *prog = prog.saturating_add(delta);
        if *prog >= threshold {
            let comps = self.challenge_completions.entry(chal_id).or_insert(0);
            if recurring {
                let gained = *prog / threshold;
                *comps = comps.saturating_add(gained);
                *prog %= threshold;
            } else {
                *comps = 1;
                *prog = threshold;
            }
            (true, chal.and_then(|c| c.script_id))
        } else {
            (false, None)
        }
    }

    /// Build a `ConditionContext` populated with the actor's real `NPC_`/`CREA` gender,
    /// `VTCK` voice type, and `SNAM` factions from `EsmIndex` (used by Radiant AI `PACK` & `HELLO` barks).
    pub fn build_condition_context_for_actor(
        &self,
        esm: &EsmIndex,
        speaker_base_id: u32,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        current_cell_id: Option<u32>,
    ) -> ConditionContext {
        let mut ctx = self.build_condition_context(
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            current_cell_id,
        );
        if speaker_is_creature {
            if let Some(c) = esm.creatures.get(&speaker_base_id) {
                ctx.speaker_factions = c.factions.iter().map(|&(fid, _)| fid).collect();
            }
        } else if let Some(n) = esm.npcs.get(&speaker_base_id) {
            ctx.speaker_is_female = n.is_female;
            ctx.speaker_factions = n.factions.iter().map(|&(fid, _)| fid).collect();
        }
        ctx.speaker_voice_type_id = esm.actor_voice_type_id(speaker_base_id, speaker_is_creature);
        ctx.dead_base_counts = self.compute_dead_base_counts(esm);
        if let Some(cid) = current_cell_id {
            if let Some(w) = esm.world_for_cell_id(cid) {
                ctx.current_worldspace_id = Some(w.form_id);
                ctx.is_interior = false;
            } else {
                ctx.is_interior = true;
            }
        }
        ctx
    }
}

/// Real `FalloutNV.esm` `CTDA` skill/S.P.E.C.I.A.L. check badge attached to a dialogue choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogueSkillCheck {
    pub av_index: u32,
    pub required: u8,
    pub current: u8,
    pub passed: bool,
}

impl DialogueSkillCheck {
    pub fn format_tag_en(&self) -> String {
        let name = actor_value_name_en(self.av_index);
        if self.passed {
            format!("[{name} {}]", self.required)
        } else {
            format!("[{name} {}/{}]", self.current, self.required)
        }
    }
}

/// Selectable player dialogue option in `DialogueSession` (100% generic — ZERO hardcoded quest choices!).
#[derive(Clone, Debug)]
pub struct DialogueChoice {
    pub dial_id: u32,
    pub info_idx: Option<usize>,
    pub info_form_id: Option<u32>,
    pub prompt: String,
    pub skill_check: Option<DialogueSkillCheck>,
    pub is_goodbye: bool,
    pub is_barter_shortcut: bool,
    /// True when advancing a `TCFU` (`follow_up_infos`) multi-INFO monologue step.
    pub is_continue_followup: bool,
}

/// Result of selecting a dialogue option (includes any `SCDA` Begin/End result-script side effects).
#[derive(Clone, Debug, Default)]
pub struct DialogueSelectOutcome {
    pub closed: bool,
    pub open_barter_discount: Option<i32>,
    pub open_repair_menu: bool,
    pub skill_check_passed: bool,
    pub level_up_toast: Option<String>,
    pub script_report: ScriptExecReport,
}

/// Active branching dialogue conversation driven strictly by `FalloutNV.esm` `DIAL`/`INFO` records,
/// `CTDA` conditions, `SayOnce`, `TCLT` linked topics, `TCFU` follow-up chains, and `Begin`/`End`
/// `SCDA` result scripts!
#[derive(Clone, Debug)]
pub struct DialogueSession {
    pub speaker_name: String,
    /// Language-agnostic base record `EDID` resolved from `EsmIndex` (`npcs` / `creatures`).
    pub speaker_edid: String,
    /// Physical device for a remote conversation. The speaker stays the real
    /// actor reference for conditions, voice files and INFO result scripts.
    pub talking_activator_ref: Option<u32>,
    pub speaker_ref_id: u32,
    pub speaker_base_id: u32,
    pub speaker_race_id: Option<u32>,
    pub speaker_is_creature: bool,
    pub speaker_is_merchant: bool,
    pub cell_form_id: Option<u32>,
    pub current_pages: Vec<String>,
    pub current_response_numbers: Vec<u8>,
    pub current_info_id: Option<u32>,
    pub current_quest_id: u32,
    /// Player-selected topic, including DIALs sharing a reply through INFC.
    pub current_dial_id: u32,
    /// Physical INFO parent used in the original recording's filename.
    voice_dial_id: u32,
    pub current_page: usize,
    pub current_linked: Vec<u32>,
    pub current_follow_ups: Vec<u32>,
    pub current_end_scripts: Vec<CompiledScript>,
    pub current_is_goodbye: bool,
    pub choices: Vec<DialogueChoice>,
    pub selected: usize,
    pub visited_dials: HashSet<u32>,
}

impl DialogueSession {
    /// Start an interactive dialogue session, executing the chosen `GREETING` `INFO`'s `Begin`
    /// `SCDA` scripts and marking `SayOnce` in `rpg`!
    #[allow(clippy::too_many_arguments)]
    pub fn start_interactive(
        esm: &EsmIndex,
        rpg: &mut RpgState,
        speaker_ref_id: u32,
        speaker_base_id: u32,
        speaker_name: &str,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        cell_form_id: Option<u32>,
        current_hour: f32,
    ) -> (Self, ScriptExecReport) {
        let session = Self::start_inner(
            esm,
            rpg,
            speaker_ref_id,
            speaker_base_id,
            speaker_name,
            speaker_race_id,
            speaker_is_creature,
            cell_form_id,
            None,
            None,
        );
        session.begin_greeting(esm, rpg, current_hour)
    }

    /// Resolve the current device binding without requiring the remote actor to
    /// be rendered in the player's cell. No greeting means there is no call.
    pub(crate) fn through_activator(
        device: u32, scene: &Scene, esm: &EsmIndex, rpg: &RpgState,
    ) -> Option<Self> {
        let actor = rpg.talking_activator_actor(device);
        let speaker = actor.unwrap_or(device);
        let (base, race, creature, name) = if let Some(actor) = actor {
            if let Some(a) = scene.actors.iter().find(|a| a.form_id == actor) {
                (a.base_id, a.race_id, a.is_creature, a.name.as_str())
            } else {
                let (base, creature) = rpg.world_actors.get(actor).map(|a| (a.base_id, a.is_creature))
                    .or_else(|| esm.persistent_actors.get(&actor).map(|a| (a.base_id, a.is_creature)))?;
                if creature {
                    let c = esm.creatures.get(&base)?;
                    (base, None, true, c.full_name.as_str())
                } else {
                    let n = esm.npcs.get(&base)?;
                    (base, n.race_id, false, n.full_name.as_str())
                }
            }
        } else {
            let device = scene.activators.iter().find(|a| a.form_id == device)?;
            (device.base_id, None, false, device.name.as_str())
        };
        let name = rpg.actor_full_names.get(&speaker).map(String::as_str).unwrap_or(name);
        let session = Self::start_inner(esm, rpg, speaker, base, name, race, creature,
            scene.cell_form_id, Some(device), None);
        session.current_info_id.map(|_| session)
    }

    /// Preview a queued opener without running its INFO. Only an ordinary
    /// GREETING request uses the speaker index. Explicit topics never fall back.
    pub(crate) fn package_topic(
        esm: &EsmIndex, rpg: &RpgState, actor: &ActorInstance, cell: Option<u32>, topic: Option<u32>,
    ) -> Option<Self> {
        let session = Self::start_inner(esm, rpg, actor.form_id, actor.base_id, &actor.name,
            actor.race_id, actor.is_creature, cell, None, topic);
        session.current_info_id.map(|_| session)
    }

    pub(crate) fn begin_greeting(
        mut self, esm: &EsmIndex, rpg: &mut RpgState, current_hour: f32,
    ) -> (Self, ScriptExecReport) {
        let mut report = ScriptExecReport::default();
        if let Some(info_id) = self.current_info_id {
            let db = esm.dialogue();
            if let Some(info) = db.infos.iter().find(|i| i.form_id == info_id) {
                // Choose the first greeting against the previous history. Only an
                // accepted INFO counts, including a package or a remote speaker.
                if self.talking_activator_ref != Some(self.speaker_ref_id) {
                    let _ = rpg.on_talked_to_npc(self.speaker_ref_id, &self.speaker_name);
                }
                if info.is_say_once() {
                    rpg.said_infos.insert(info.form_id);
                }
                for &tid in &info.add_topics {
                    rpg.known_topics.insert(tid);
                }
                let ctx = ScriptContext {
                    owner_id: info.form_id,
                    self_ref_id: self.speaker_ref_id,
                    self_base_id: self.speaker_base_id,
                    current_cell_id: self.cell_form_id,
                    current_hour,
                    block_filter: None,
                    rng_seed: info.form_id ^ 0x51A7_1234,
                    ..Default::default()
                };
                for compiled in &info.result_scripts {
                    let rep = ScriptVm::execute_compiled(compiled, esm, rpg, &ctx);
                    report.merge(rep);
                }
                for delta in &report.reputation_changes {
                    rpg.pending_reputation_banners
                        .push(crate::director::build_reputation_banner(esm, delta));
                }
            }
        }
        self.rebuild_choices(esm, rpg);
        (self, report)
    }

    /// Read-only preview constructor (evaluates `GREETING` without mutating `rpg`).
    pub fn start(
        esm: &EsmIndex,
        rpg: &RpgState,
        speaker_base_id: u32,
        speaker_name: &str,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        cell_form_id: Option<u32>,
    ) -> Self {
        let mut s = Self::start_inner(
            esm,
            rpg,
            speaker_base_id,
            speaker_base_id,
            speaker_name,
            speaker_race_id,
            speaker_is_creature,
            cell_form_id,
            None,
            None,
        );
        s.rebuild_choices(esm, rpg);
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn start_inner(
        esm: &EsmIndex,
        rpg: &RpgState,
        speaker_ref_id: u32,
        speaker_base_id: u32,
        speaker_name: &str,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        cell_form_id: Option<u32>,
        talking_activator_ref: Option<u32>,
        requested_topic: Option<u32>,
    ) -> Self {
        let db = esm.dialogue();
        let mut ctx = rpg.build_condition_context_for_actor(
            esm,
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            cell_form_id,
        );
        ctx.speaker_ref_id = speaker_ref_id;
        ctx.talking_refs.proxy_speech = talking_activator_ref.map(|id| (id, speaker_ref_id));

        let speaker_edid = esm
            .npcs
            .get(&speaker_base_id)
            .map(|n| n.edid.clone())
            .or_else(|| esm.creatures.get(&speaker_base_id).map(|c| c.edid.clone()))
            .or_else(|| esm.talking_activators.get(&speaker_base_id).map(|t| t.edid.clone()))
            .unwrap_or_default();

        let mut greeting_pages = Vec::new();
        let mut greeting_resp_nums = Vec::new();
        let mut greeting_info_id = None;
        let mut greeting_quest_id = 0u32;
        let mut greeting_dial_id = 0u32;
        let mut voice_dial_id = 0u32;
        let mut greeting_linked = Vec::new();
        let mut greeting_follow_ups = Vec::new();
        let mut greeting_end_scripts = Vec::new();
        let mut greeting_is_goodbye = false;

        // A PKDD opener uses its own topic index, including any shared INFOs.
        // Ordinary interactions retain the speaker's GREETING candidates.
        // 2. Sort by `(quest_running DESC, quest_priority DESC, esm_order ASC)`.
        // 3. Pick the first `INFO` whose `CTDA` conditions ALL pass!
        let indices = match requested_topic {
            Some(id) => db.topic_infos.get(&id),
            None => db.speaker_infos.get(&speaker_base_id),
        };
        if let Some(indices) = indices {
            let mut candidates: Vec<(bool, u8, usize, u32, &DialogueInfo)> = Vec::new();
            for (rank, &idx) in indices.iter().enumerate() {
                let info = &db.infos[idx];
                let (topic, order) = if let Some(id) = requested_topic {
                    if !db.topics.contains_key(&id) || !info.allows_speaker(speaker_base_id) {
                        continue;
                    }
                    (id, rank)
                } else {
                    let Some(id) = db.topics_for_info(idx).find(|id| {
                        db.topics.get(id).is_some_and(|t| t.edid.eq_ignore_ascii_case("GREETING"))
                    }) else { continue };
                    // Shared INFOs live elsewhere in db.infos. Their position in
                    // the greeting list determines precedence within a quest.
                    let position = db.topic_infos.get(&id)
                        .and_then(|list| list.iter().position(|&i| i == idx)).unwrap_or(idx);
                    (id, position)
                };
                if info.is_say_once() && rpg.said_infos.contains(&info.form_id) {
                    continue;
                }
                if info.responses.is_empty()
                    || strip_dialogue_stage_tags(&info.responses[0]).is_empty()
                {
                    continue;
                }
                let q_running = info.quest_id == 0
                    || ctx.running_quests.contains(&info.quest_id)
                    || esm
                        .quests
                        .get(&info.quest_id)
                        .map(|q| q.is_start_game_enabled() && !ctx.completed_quests.contains(&info.quest_id))
                        .unwrap_or(false);
                let q_prio = esm
                    .quests
                    .get(&info.quest_id)
                    .map(|q| q.priority)
                    .unwrap_or(0);
                candidates.push((q_running, q_prio, order, topic, info));
            }
            candidates.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.cmp(&b.2))
            });

            // Running quests are already sorted first. A named speaker does not
            // make an unavailable or false condition eligible for a greeting.
            let chosen = candidates.into_iter()
                .find(|(_, _, _, _, info)| info.conditions_pass(&ctx, esm));

            if let Some((_, _, _, topic, info)) = chosen {
                for (i, r) in info.responses.iter().enumerate() {
                    let cleaned = strip_dialogue_stage_tags(r);
                    if !cleaned.is_empty() {
                        greeting_pages.push(cleaned);
                        let rn = info
                            .response_numbers
                            .get(i)
                            .copied()
                            .unwrap_or((i + 1).min(255) as u8);
                        greeting_resp_nums.push(rn);
                    }
                }
                greeting_info_id = Some(info.form_id);
                greeting_quest_id = info.quest_id;
                greeting_dial_id = topic;
                voice_dial_id = info.dial_id;
                greeting_linked = info.linked_topics.clone();
                greeting_follow_ups = info.follow_up_infos.clone();
                greeting_end_scripts = info.end_scripts.clone();
                greeting_is_goodbye = info.is_goodbye();
            }
        }

        if greeting_pages.is_empty() {
            greeting_pages.push("Howdy, traveler.".to_string());
            greeting_resp_nums.push(1);
        }

        let speaker_is_merchant = esm
            .npcs
            .get(&speaker_base_id)
            .map(|n| n.is_merchant())
            .unwrap_or(false);

        Self {
            speaker_name: speaker_name.to_string(),
            speaker_edid,
            talking_activator_ref,
            speaker_ref_id,
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            speaker_is_merchant,
            cell_form_id,
            current_pages: greeting_pages,
            current_response_numbers: greeting_resp_nums,
            current_info_id: greeting_info_id,
            current_quest_id: greeting_quest_id,
            current_dial_id: greeting_dial_id,
            voice_dial_id,
            current_page: 0,
            current_linked: greeting_linked,
            current_follow_ups: greeting_follow_ups,
            current_end_scripts: greeting_end_scripts,
            current_is_goodbye: greeting_is_goodbye,
            choices: Vec::new(),
            selected: 0,
            visited_dials: HashSet::new(),
        }
    }

    /// Read-only eligibility context for the current speaker, including an active TACT proxy.
    pub fn condition_context(&self, esm: &EsmIndex, rpg: &RpgState) -> ConditionContext {
        let mut ctx = rpg.build_condition_context_for_actor(esm, self.speaker_base_id,
            self.speaker_race_id, self.speaker_is_creature, self.cell_form_id);
        ctx.speaker_ref_id = self.speaker_ref_id;
        ctx.talking_refs.proxy_speech = self.talking_activator_ref.map(|id| (id, self.speaker_ref_id));
        ctx
    }

    pub fn with_speaker_ref(mut self, ref_id: u32) -> Self {
        self.speaker_ref_id = ref_id;
        self
    }

    /// Execute the active `INFO`'s `End` result scripts (called when leaving an `INFO` or closing).
    pub fn flush_end_scripts(
        &mut self,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        current_hour: f32,
    ) -> ScriptExecReport {
        let mut combined = ScriptExecReport::default();
        if self.current_end_scripts.is_empty() {
            return combined;
        }
        let scripts = std::mem::take(&mut self.current_end_scripts);
        let owner_id = self.current_info_id.unwrap_or(self.speaker_ref_id);
        let ctx = ScriptContext {
            owner_id,
            self_ref_id: self.speaker_ref_id,
            self_base_id: self.speaker_base_id,
            current_cell_id: self.cell_form_id,
            current_hour,
            block_filter: None,
            rng_seed: owner_id ^ 0xE1D5_4321,
            ..Default::default()
        };
        for compiled in &scripts {
            let rep = ScriptVm::execute_compiled(compiled, esm, rpg, &ctx);
            combined.merge(rep);
        }
        for delta in &combined.reputation_changes {
            rpg.pending_reputation_banners
                .push(crate::director::build_reputation_banner(esm, delta));
        }
        combined
    }

    /// Voice line coordinates `(quest_id, dial_id, info_form_id, response_num_1based)` for the
    /// currently displayed dialogue page (used for `voices.obvox` / `Fallout - Voices1.bsa` playback).
    pub fn current_voice_line(&self) -> Option<(u32, u32, u32, u8)> {
        let info_id = self.current_info_id?;
        let rnum = self
            .current_response_numbers
            .get(self.current_page)
            .copied()
            .unwrap_or((self.current_page + 1).min(255) as u8);
        Some((self.current_quest_id, self.voice_dial_id, info_id, rnum))
    }

    pub fn current_text(&self) -> &str {
        self.current_pages
            .get(self.current_page)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn has_more_pages(&self) -> bool {
        self.current_page + 1 < self.current_pages.len()
    }

    pub fn advance_page(&mut self) -> bool {
        if self.has_more_pages() {
            self.current_page += 1;
            true
        } else {
            false
        }
    }

    fn enter_info_record(
        &mut self,
        info: &DialogueInfo,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        current_hour: f32,
        combined: &mut ScriptExecReport,
    ) {
        if info.is_say_once() {
            rpg.said_infos.insert(info.form_id);
        }
        for &tid in &info.add_topics {
            rpg.known_topics.insert(tid);
        }
        let ctx = ScriptContext {
            owner_id: info.form_id,
            self_ref_id: self.speaker_ref_id,
            self_base_id: self.speaker_base_id,
            current_cell_id: self.cell_form_id,
            current_hour,
            block_filter: None,
            rng_seed: info.form_id ^ 0xA5A5_1234,
            ..Default::default()
        };
        for compiled in &info.result_scripts {
            let rep = ScriptVm::execute_compiled(compiled, esm, rpg, &ctx);
            combined.merge(rep);
        }
        for delta in &combined.reputation_changes {
            rpg.pending_reputation_banners
                .push(crate::director::build_reputation_banner(esm, delta));
        }
        let mut pages = Vec::new();
        let mut rnums = Vec::new();
        for (i, r) in info.responses.iter().enumerate() {
            let cleaned = strip_dialogue_stage_tags(r);
            if !cleaned.is_empty() {
                pages.push(cleaned);
                rnums.push(
                    info.response_numbers
                        .get(i)
                        .copied()
                        .unwrap_or((i + 1).min(255) as u8),
                );
            }
        }
        if !pages.is_empty() {
            self.current_pages = pages;
            self.current_response_numbers = rnums;
            self.current_page = 0;
        }
        self.current_info_id = Some(info.form_id);
        self.current_quest_id = info.quest_id;
        self.current_dial_id = info.dial_id;
        self.voice_dial_id = info.dial_id;
        self.current_linked = info.linked_topics.clone();
        self.current_follow_ups = info.follow_up_infos.clone();
        self.current_end_scripts = info.end_scripts.clone();
        self.current_is_goodbye = info.is_goodbye();
    }

    /// Choose the currently highlighted topic (legacy non-mutating wrapper).
    pub fn choose_selected(&mut self, esm: &EsmIndex, rpg: &RpgState) -> bool {
        if self.has_more_pages() {
            self.current_page += 1;
            return false;
        }
        let Some(choice) = self.choices.get(self.selected).cloned() else {
            return true;
        };
        if choice.is_goodbye || choice.is_barter_shortcut {
            return true;
        }
        let db = esm.dialogue();
        if let Some(idx) = choice.info_idx {
            if let Some(info) = db.infos.get(idx) {
                self.visited_dials.insert(choice.dial_id);
                let mut pages = Vec::new();
                let mut rnums = Vec::new();
                for (i, r) in info.responses.iter().enumerate() {
                    let cleaned = strip_dialogue_stage_tags(r);
                    if !cleaned.is_empty() {
                        pages.push(cleaned);
                        rnums.push(
                            info.response_numbers
                                .get(i)
                                .copied()
                                .unwrap_or((i + 1).min(255) as u8),
                        );
                    }
                }
                if !pages.is_empty() {
                    self.current_pages = pages;
                    self.current_response_numbers = rnums;
                    self.current_info_id = Some(info.form_id);
                    self.current_quest_id = info.quest_id;
                    self.current_dial_id = choice.dial_id;
                    self.voice_dial_id = info.dial_id;
                    self.current_page = 0;
                }
                self.current_linked = info.linked_topics.clone();
                self.current_follow_ups = info.follow_up_infos.clone();
                self.current_is_goodbye = info.is_goodbye();
                self.rebuild_choices(esm, rpg);
                return false;
            }
        }
        true
    }

    /// Choose the currently highlighted topic and execute compiled `INFO` `Begin` + `End` `SCDA`
    /// result scripts, follow `TCFU` chains, record passed skill checks,
    /// and handle `Goodbye` (`DATA[2] & 0x01`) cleanly!
    pub fn choose_selected_with_scripts(
        &mut self,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        current_hour: f32,
    ) -> DialogueSelectOutcome {
        if self.has_more_pages() {
            self.current_page += 1;
            return DialogueSelectOutcome::default();
        }
        let Some(choice) = self.choices.get(self.selected).cloned() else {
            let end_rep = self.flush_end_scripts(esm, rpg, current_hour);
            return DialogueSelectOutcome {
                closed: true,
                script_report: end_rep,
                ..Default::default()
            };
        };

        // 1. Follow `TCFU` (`follow_up_infos`) chain (e.g. `0x1057e8` -> `0x1057e4` -> `0x1057e5/6` -> `0x1057e7`)
        if choice.is_continue_followup {
            let mut combined = self.flush_end_scripts(esm, rpg, current_hour);
            let follow_ups = std::mem::take(&mut self.current_follow_ups);
            let db = esm.dialogue();
            let cond_ctx = self.condition_context(esm, rpg);

            let next_info = follow_ups.iter().find_map(|&fid| {
                let info = db.infos.iter().find(|i| i.form_id == fid)?;
                (!(info.is_say_once() && rpg.said_infos.contains(&fid))
                    && info.conditions_pass(&cond_ctx, esm)).then_some(info)
            });

            if let Some(info) = next_info {
                let info_clone = info.clone();
                self.enter_info_record(&info_clone, esm, rpg, current_hour, &mut combined);
                self.rebuild_choices(esm, rpg);
                let open_barter_discount = combined.open_barter_discount;
                let open_repair_menu = combined.open_repair_menu;
                return DialogueSelectOutcome {
                    closed: open_barter_discount.is_some() || open_repair_menu,
                    open_barter_discount,
                    open_repair_menu,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: combined,
                };
            }
            return DialogueSelectOutcome {
                closed: true,
                script_report: combined,
                ..Default::default()
            };
        }

        if choice.is_goodbye {
            let end_rep = self.flush_end_scripts(esm, rpg, current_hour);
            return DialogueSelectOutcome {
                closed: true,
                script_report: end_rep,
                ..Default::default()
            };
        }
        if choice.is_barter_shortcut {
            let end_rep = self.flush_end_scripts(esm, rpg, current_hour);
            return DialogueSelectOutcome {
                closed: true,
                open_barter_discount: Some(0),
                script_report: end_rep,
                ..Default::default()
            };
        }

        let db = esm.dialogue();
        if let Some(idx) = choice.info_idx {
            if let Some(info_ref) = db.infos.get(idx) {
                // A script can update a quest or inventory while a choice is on
                // screen. Do not execute a stale option or award its skill XP.
                let ctx = self.condition_context(esm, rpg);
                if choice.info_form_id != Some(info_ref.form_id)
                    || !info_ref.allows_speaker(self.speaker_base_id)
                    || (info_ref.is_say_once() && rpg.said_infos.contains(&info_ref.form_id))
                    || !info_ref.conditions_pass(&ctx, esm)
                {
                    self.rebuild_choices(esm, rpg);
                    return DialogueSelectOutcome::default();
                }
                let info = info_ref.clone();
                let mut combined = self.flush_end_scripts(esm, rpg, current_hour);
                self.visited_dials.insert(choice.dial_id);

                // Most skill checks pay through RewardXP in their End script.
                // Preserve authored amounts and timing, including non-paying replies.
                let skill_check_passed = choice.skill_check.is_some_and(|sc| sc.passed);
                if skill_check_passed {
                    rpg.passed_skill_checks.insert(info.form_id);
                }

                self.enter_info_record(&info, esm, rpg, current_hour, &mut combined);
                self.current_dial_id = choice.dial_id;
                self.rebuild_choices(esm, rpg);

                let open_barter_discount = combined.open_barter_discount;
                let open_repair_menu = combined.open_repair_menu;
                return DialogueSelectOutcome {
                    closed: open_barter_discount.is_some() || open_repair_menu,
                    open_barter_discount,
                    open_repair_menu,
                    skill_check_passed,
                    level_up_toast: None,
                    script_report: combined,
                };
            }
        }
        let end_rep = self.flush_end_scripts(esm, rpg, current_hour);
        DialogueSelectOutcome {
            closed: true,
            script_report: end_rep,
            ..Default::default()
        }
    }

    fn rebuild_choices(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        // 1. Multi-INFO `TCFU` monologue step: present single `[Continue]` to step through chain!
        if !self.current_follow_ups.is_empty() && self.current_linked.is_empty() {
            self.choices = vec![DialogueChoice {
                dial_id: 0,
                info_idx: None,
                info_form_id: None,
                prompt: "[Continue]".to_string(),
                skill_check: None,
                is_goodbye: false,
                is_barter_shortcut: false,
                is_continue_followup: true,
            }];
            self.selected = 0;
            return;
        }

        // 2. `Goodbye` flagged INFO (`DATA[2] & 0x01`): present clean `[Goodbye]` exit!
        if self.current_is_goodbye && self.current_linked.is_empty() {
            self.choices = vec![DialogueChoice {
                dial_id: 0,
                info_idx: None,
                info_form_id: None,
                prompt: "[Goodbye]".to_string(),
                skill_check: None,
                is_goodbye: true,
                is_barter_shortcut: false,
                is_continue_followup: false,
            }];
            self.selected = 0;
            return;
        }

        let db = esm.dialogue();
        let ctx = self.condition_context(esm, rpg);

        let mut choices = Vec::new();
        let mut seen_prompts: HashSet<String> = HashSet::new();

        let make_skill_check = |info: &DialogueInfo| -> Option<DialogueSkillCheck> {
            let cond = extract_skill_check(&info.conditions)?;
            let current = rpg.actor_value(cond.av_index).unwrap_or(15);
            let passed = current >= cond.threshold;
            Some(DialogueSkillCheck {
                av_index: cond.av_index,
                required: cond.threshold,
                current,
                passed,
            })
        };

        // Helper to resolve the best matching INFO for a topic & current speaker
        let pick_info_for_topic =
            |dial_id: u32| -> Option<(usize, u32, String, Option<DialogueSkillCheck>)> {
                let topic = db.topics.get(&dial_id)?;
                if topic.dialogue_type != 0 || topic.form_id < 0x100 {
                    return None;
                }
                if topic.edid.eq_ignore_ascii_case("GREETING")
                    || topic.edid.to_ascii_uppercase().starts_with("PLAYER")
                {
                    return None;
                }
                let info_list = db.topic_infos.get(&dial_id)?;
                // INFO order is significant. A later generic reply is often also
                // the TCFU continuation of an earlier conditional reward.
                for &idx in info_list {
                    let info = &db.infos[idx];
                    if info.is_say_once() && rpg.said_infos.contains(&info.form_id) {
                        continue;
                    }
                    if !info.allows_speaker(self.speaker_base_id) || !info.conditions_pass(&ctx, esm) {
                        continue;
                    }
                    let prompt = info
                        .prompt_override
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&topic.full_name)
                        .trim()
                        .to_string();
                    if prompt.is_empty()
                        || prompt.starts_with("VCG")
                        || prompt.starts_with("VFreeform")
                        || prompt.starts_with("VMS")
                        || (prompt.starts_with('<')
                            && prompt
                                .find('>')
                                .map(|end| prompt[end + 1..].trim().is_empty())
                                .unwrap_or(true))
                    {
                        continue;
                    }
                    let sc = make_skill_check(info);
                    let prompt = if let Some(s) = sc {
                        if !prompt.starts_with('[') {
                            let sk_name = actor_value_name_en(s.av_index);
                            if s.passed {
                                format!("[{sk_name} {}] {prompt}", s.required)
                            } else {
                                format!("[{sk_name} {}/{}] {prompt}", s.current, s.required)
                            }
                        } else {
                            prompt
                        }
                    } else {
                        prompt
                    };
                    return Some((idx, info.form_id, prompt, sc));
                }
                None
            };

        // 3. Linked follow-up topics (`TCLT`) from the current response first!
        //    When a `TCLT` list is present (e.g. Rorschach test `0x10558f`, farewell choices `0x1057e5/6`),
        //    present ONLY those authentic linked choices (exact Bethesda behavior!).
        if !self.current_linked.is_empty() {
            for &dial_id in &self.current_linked {
                if let Some((info_idx, info_fid, prompt, sc)) = pick_info_for_topic(dial_id)
                {
                    let key = prompt.to_ascii_lowercase();
                    if seen_prompts.insert(key) {
                        choices.push(DialogueChoice {
                            dial_id,
                            info_idx: Some(info_idx),
                            info_form_id: Some(info_fid),
                            prompt,
                            skill_check: sc,
                            is_goodbye: false,
                            is_barter_shortcut: false,
                            is_continue_followup: false,
                        });
                    }
                }
            }
            if !choices.is_empty() {
                self.choices = choices;
                self.selected = 0;
                return;
            }
        }

        // 4. Open topic menu: top-level (`DATA[1] & 0x02`) + `AddTopic`-unlocked topics spoken by this NPC
        if let Some(indices) = db.speaker_infos.get(&self.speaker_base_id) {
            let mut candidate_dials: Vec<u32> = Vec::new();
            let mut seen_dials = HashSet::new();
            for dial_id in indices.iter().flat_map(|&idx| db.topics_for_info(idx)) {
                if !seen_dials.insert(dial_id) {
                    continue;
                }
                if let Some(topic) = db.topics.get(&dial_id) {
                    if topic.dialogue_type == 0
                        && (topic.is_top_level() || rpg.known_topics.contains(&dial_id))
                        && topic.form_id >= 0x100
                        && !topic.edid.eq_ignore_ascii_case("GREETING")
                    {
                        candidate_dials.push(dial_id);
                    }
                }
            }
            // A passing skill condition selects a reply within a topic. Only the
            // active links, top-level flags and learned topics can expose that topic.

            // Sort unvisited before visited, then by FormID for deterministic order
            candidate_dials.sort_by_key(|&id| (self.visited_dials.contains(&id), id));

            // The HUD scrolls independently. A visited or newly unlocked topic can
            // fall below the visible rows and must remain selectable there.
            for dial_id in candidate_dials {
                if let Some((info_idx, info_fid, prompt, sc)) = pick_info_for_topic(dial_id) {
                    let key = prompt.to_ascii_lowercase();
                    if seen_prompts.insert(key) {
                        choices.push(DialogueChoice {
                            dial_id,
                            info_idx: Some(info_idx),
                            info_form_id: Some(info_fid),
                            prompt,
                            skill_check: sc,
                            is_goodbye: false,
                            is_barter_shortcut: false,
                            is_continue_followup: false,
                        });
                    }
                }
            }
        }

        // Generic `[Barter]` shortcut for `AIDT` merchant NPCs when no explicit barter topic surfaced
        if self.speaker_is_merchant && self.talking_activator_ref.is_none() {
            let show_barter_bytes = crate::script::FN_SHOW_BARTER_MENU.to_le_bytes();
            let has_barter = choices.iter().any(|c| {
                if let Some(info_i) = c.info_idx {
                    if let Some(info) = db.infos.get(info_i) {
                        if info
                            .result_scripts
                            .iter()
                            .chain(info.end_scripts.iter())
                            .any(|sc| sc.bytecode.windows(2).any(|w| w == show_barter_bytes))
                        {
                            return true;
                        }
                    }
                }
                if let Some(topic) = db.topics.get(&c.dial_id) {
                    if crate::identity::contains_ascii_ci(&topic.edid, "barter")
                        || crate::identity::contains_ascii_ci(&topic.edid, "buy")
                        || crate::identity::contains_ascii_ci(&topic.edid, "sell")
                        || crate::identity::contains_ascii_ci(&topic.edid, "supplies")
                        || crate::identity::contains_ascii_ci(&topic.edid, "store")
                    {
                        return true;
                    }
                }
                let p = c.prompt.to_ascii_lowercase();
                p.contains("for sale") || p.contains("barter") || p.contains("supplies")
            });
            if !has_barter {
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: "[Barter] Let's see what you have for sale.".to_string(),
                        skill_check: None,
                        is_goodbye: false,
                        is_barter_shortcut: true,
                        is_continue_followup: false,
                    },
                );
            }
        }

        choices.push(DialogueChoice {
            dial_id: 0,
            info_idx: None,
            info_form_id: None,
            prompt: "[Goodbye]".to_string(),
            skill_check: None,
            is_goodbye: true,
            is_barter_shortcut: false,
            is_continue_followup: false,
        });

        self.choices = choices;
        self.selected = 0;
    }
}

/// Live Fallout Stealth / Sneak detection status displayed above the crosshair while crouching.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StealthState {
    #[default]
    Standing,
    Hidden,
    Detected,
    Caution,
    Danger,
}

/// Timed 3D acoustic pulse emitted by `CreateDetectionEvent`, gunfire, explosions, or footsteps
/// and consumed by the Light + Noise + Witness Stealth Detection engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetectionNoiseEvent {
    pub pos: Vec3,
    pub owner_ref_id: u32,
    /// Sound loudness (`0.0..=100.0`: ~20 quiet/melee, ~75 gunshot, 100 explosion/script).
    pub sound_level: f32,
    pub ttl_secs: f32,
}

/// Player locomotion noise tier while evaluating Fallout stealth detection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StealthMovementKind {
    #[default]
    Still,
    SneakWalk,
    Walk,
    Run,
    Sprint,
}

/// Complete environmental + acoustic + observer query for the Light + Noise + Witness Stealth engine.
#[derive(Clone, Copy)]
pub struct StealthQuery<'a> {
    pub crouching: bool,
    pub player_pos: Vec3,
    pub player_eye: Vec3,
    pub sneak_skill: u8,
    pub game_hour: f32,
    pub is_interior: bool,
    pub pipboy_light_on: bool,
    pub movement: StealthMovementKind,
    pub equipped_armor_weight: f32,
    pub noise_events: &'a [DetectionNoiseEvent],
    pub gmst: &'a GmstRules,
    pub esm: Option<&'a EsmIndex>,
    pub actors: &'a [ActorInstance],
    pub runtimes: &'a [ActorRuntime],
    pub collider: &'a SpatialCollider,
}

/// Detailed diagnostic result from `evaluate_stealth` (state + light/noise/observer breakdown).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StealthEvaluation {
    pub state: StealthState,
    pub light_factor: f32,
    pub noise_factor: f32,
    pub max_detection_score: f32,
    pub detected_by_hostile: bool,
    pub detected_by_witness: bool,
}

/// Compute illumination visibility factor (`~0.34` midnight exterior .. `1.05` noon .. `1.55` Pip-Boy light on).
pub fn compute_stealth_light_factor(
    game_hour: f32,
    is_interior: bool,
    pipboy_light_on: bool,
) -> f32 {
    let base = if is_interior {
        0.68
    } else {
        let h = game_hour.rem_euclid(24.0);
        if !(5.0..21.0).contains(&h) {
            0.34
        } else if h < 8.0 {
            let u = ((h - 5.0) / 3.0).clamp(0.0, 1.0);
            0.34 + 0.66 * u
        } else if h <= 17.0 {
            let noon_u = (1.0 - ((h - 12.5).abs() / 4.5)).clamp(0.0, 1.0);
            0.96 + 0.12 * noon_u
        } else {
            let u = ((21.0 - h) / 4.0).clamp(0.0, 1.0);
            0.34 + 0.66 * u
        }
    };
    let light_pen = if pipboy_light_on { 0.55 } else { 0.0 };
    (base + light_pen).clamp(0.25, 1.60)
}

/// Ambient and direct light at the player, sampled once per perception update.
pub(crate) fn scene_light(scene: &Scene, pos: Vec3, hour: f32, lamp: bool) -> f32 {
    let luma = |rgb: [f32; 3]| rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722;
    let mut light = luma(scene.ambient_color);
    if !scene.is_interior {
        let daylight = compute_stealth_light_factor(hour, false, false);
        light = (light + luma(scene.sun_color) * scene.sun_dir.z.max(0.0)) * daylight;
    }
    for src in &scene.point_lights {
        let d2 = src.pos.sub(pos).length_sq();
        if d2 >= src.radius * src.radius || src.radius <= 0.0 {
            continue;
        }
        // Match the renderer's light-radius attenuation. Visibility uses normalized luma.
        let falloff = (1.0 - d2.sqrt() / src.radius).powf(1.0 + src.falloff.clamp(0.25, 4.0));
        if crate::combat::has_los(&scene.collider, src.pos, pos) {
            light += luma(src.color) * src.intensity * falloff;
        }
    }
    light.clamp(0.0, 1.0) + if lamp { 0.55 } else { 0.0 }
}

fn movement_noise(movement: StealthMovementKind, weight: f32, g: &GmstRules) -> f32 {
    let pace = match movement {
        StealthMovementKind::Still => 0.0,
        StealthMovementKind::SneakWalk => crate::physics::PLAYER_CROUCH_MULT,
        StealthMovementKind::Walk => 1.0,
        StealthMovementKind::Run => g.sneak_running_mult,
        StealthMovementKind::Sprint => g.sneak_running_mult * crate::physics::PLAYER_SPRINT_MULT,
    };
    (pace * (g.sneak_boot_weight_base + weight.max(0.0) * g.sneak_boot_weight_mult)).max(0.0)
}

fn player_pulses(events: &[DetectionNoiseEvent]) -> impl Iterator<Item = &DetectionNoiseEvent> {
    events.iter().filter(|e| {
        e.ttl_secs > 0.0
            && e.sound_level > 0.0
            && (e.owner_ref_id == crate::script::PLAYER_REF_ID || e.owner_ref_id == 0)
    })
}

/// Relative noise at the specified position. Observer scoring below also applies occlusion.
pub fn compute_stealth_noise_factor(
    movement: StealthMovementKind,
    armor_weight: f32,
    player_pos: Vec3,
    noise_events: &[DetectionNoiseEvent],
    gmst: &GmstRules,
) -> f32 {
    let action = player_pulses(noise_events)
        .map(|ev| ev.sound_level * attenuation(ev.pos.sub(player_pos).length(), gmst.sneak_max_distance))
        .fold(0.0, f32::max);
    (movement_noise(movement, armor_weight, gmst) + action) * gmst.sneak_action_mult / 100.0
}

/// Template-resolved NPC/creature SPECIAL. Old indexes have no stats and use neutral PER.
pub fn actor_perception(esm: Option<&EsmIndex>, actor: &ActorInstance) -> u8 {
    crate::combat::actor_profile(esm, actor)
        .filter(|p| p.stats.parsed)
        .map_or(5, |p| p.stats.special[1])
}

pub(crate) fn effective_perception(esm: &EsmIndex, rpg: &RpgState, actor: &ActorInstance) -> f32 {
    rpg.script_locals.get(&(actor.form_id, 0x8006)).copied()
        .unwrap_or_else(|| actor_perception(Some(esm), actor) as f32)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Observation {
    pub los: bool,
    pub seen: bool,
    pub heard: Option<Vec3>,
    teammate: bool,
    score: f32,
    light: f32,
}

fn attenuation(distance: f32, range: f32) -> f32 {
    if range <= 0.0 || distance >= range {
        return 0.0;
    }
    (1.0 - distance / range).powi(2)
}

impl StealthQuery<'_> {
    fn range(&self) -> f32 {
        self.gmst.detection_range(self.is_interior)
    }

    // Visibility and hearing are separate. A loud event can reveal a search position, never
    // a shootable target on the far side of cover. Scores are in detection points.
    pub(crate) fn observe(&self, actor: &ActorInstance, rt: &ActorRuntime, light: f32, los: bool, per: f32) -> Observation {
        let g = self.gmst;
        let range = self.range();
        let offset = self.player_pos.sub(rt.pos);
        let dist = offset.length();
        let mut result = Observation {
            los,
            light,
            ..Default::default()
        };
        if !rt.is_alive_active() || rt.unconscious_timer > 0.0 || rt.knocked_timer > 0.0 || dist > range {
            return result;
        }
        let (fx, fy) = actor_forward_xy(rt.yaw_rad, actor.is_creature);
        let dot = Vec3::new(fx, fy, 0.0).dot(Vec3::new(offset.x, offset.y, 0.0).normalize_or_z());
        let facing = ((1.0 + dot.clamp(-1.0, 1.0)) * 0.5).sqrt();
        let falloff = attenuation(dist, range);
        let sensitivity = 0.5 + per / 10.0;
        let skill = if self.crouching {
            self.sneak_skill as f32 * g.sneak_skill_mult
        } else {
            0.0
        };
        let base = g.sneak_base_value - skill;
        let visual = 100.0 * g.sneak_light_mult * light * facing * falloff;
        let transmission = |clear| if clear { 1.0 } else { g.sneak_sound_los_mult };
        let steps = movement_noise(self.movement, self.equipped_armor_weight, g) * falloff * transmission(los);
        let mut noise = steps;
        let mut source = self.player_pos;
        for ev in player_pulses(self.noise_events) {
            let volume = ev.sound_level * attenuation(ev.pos.sub(rt.pos).length(), range);
            if volume <= noise {
                continue;
            }
            let clear = if ev.pos.sub(self.player_pos).length_sq() < 1.0 {
                los
            } else {
                crate::combat::has_los(self.collider, crate::combat::actor_eye(actor, rt), ev.pos)
            };
            let heard = volume * transmission(clear);
            if heard > noise {
                noise = heard;
                source = ev.pos;
            }
        }
        // Apply the action multiplier once to the loudest source, including footsteps.
        // A source in complete darkness can be heard without providing visual confirmation.
        let sight_score = base + sensitivity * visual;
        let sound_score = base + sensitivity * g.sneak_action_mult * noise;
        result.seen = los && (!self.crouching || sight_score >= 0.0);
        result.heard = (noise > 0.0 && sound_score >= 0.0).then_some(source);
        result.score = sound_score.max(if los { sight_score } else { 0.0 }).clamp(0.0, 100.0);
        result
    }
}

/// Cache the same per-actor observation for combat, the HUD and script conditions.
#[allow(clippy::too_many_arguments)]
pub fn sample_player_perception(
    esm: &EsmIndex,
    rpg: &RpgState,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    pos: Vec3,
    eye: Vec3,
    hour: f32,
    movement: StealthMovementKind,
    lamp: bool,
) {
    let light = scene_light(scene, eye, hour, lamp);
    let q = StealthQuery {
        player_eye: eye,
        player_pos: pos,
        game_hour: hour,
        movement,
        pipboy_light_on: lamp,
        is_interior: scene.is_interior,
        crouching: rpg.player_sneaking,
        sneak_skill: rpg.skill(Skill::Sneak),
        equipped_armor_weight: rpg.equipped_armor_weight(esm),
        noise_events: &rpg.active_noise_events,
        gmst: &rpg.gmst,
        esm: Some(esm),
        actors: &scene.actors,
        runtimes: &[],
        collider: &scene.collider,
    };
    for (a, rt) in scene.actors.iter().zip(runtimes) {
        let los = rt.is_alive_active()
            && rt.pos.sub(pos).length() <= q.range()
            && crate::combat::has_los(&scene.collider, crate::combat::actor_eye(a, rt), eye);
        let per = effective_perception(esm, rpg, a);
        let mut obs = q.observe(a, rt, light, los, per);
        obs.teammate = crate::combat::is_player_side(rpg, a.form_id);
        rt.observation = Some(obs);
    }
}

pub fn evaluate_stealth(q: &StealthQuery<'_>) -> StealthEvaluation {
    let light = compute_stealth_light_factor(q.game_hour, q.is_interior, q.pipboy_light_on);
    let mut out = StealthEvaluation {
        state: if q.crouching {
            StealthState::Hidden
        } else {
            StealthState::Standing
        },
        light_factor: light,
        noise_factor: compute_stealth_noise_factor(
            q.movement,
            q.equipped_armor_weight,
            q.player_pos,
            q.noise_events,
            q.gmst,
        ),
        max_detection_score: 0.0,
        detected_by_hostile: false,
        detected_by_witness: false,
    };
    if !q.crouching {
        return out;
    }
    for (actor, rt) in q.actors.iter().zip(q.runtimes) {
        if !rt.is_alive_active() || rt.unconscious_timer > 0.0 || rt.knocked_timer > 0.0 {
            continue;
        }
        let obs = rt.observation.unwrap_or_else(|| {
            let los = rt.pos.sub(q.player_pos).length() <= q.range()
                && crate::combat::has_los(q.collider, crate::combat::actor_eye(actor, rt), q.player_eye);
            q.observe(actor, rt, light, los, actor_perception(q.esm, actor) as f32)
        });
        out.light_factor = obs.light;
        if obs.teammate || rt.following_player {
            continue;
        }
        out.max_detection_score = out.max_detection_score.max(obs.score);
        if rt.hostile {
            if obs.seen {
                out.state = StealthState::Danger;
                out.detected_by_hostile = true;
            } else if obs.heard.is_some()
                || (rt.combat_target == Some(crate::script::PLAYER_REF_ID) && rt.search_secs > 0.0)
            {
                out.detected_by_hostile |= obs.heard.is_some();
                if out.state != StealthState::Danger {
                    out.state = StealthState::Caution;
                }
            }
        } else if !actor.is_creature && (obs.seen || obs.heard.is_some()) {
            out.detected_by_witness = true;
            if out.state == StealthState::Hidden {
                out.state = StealthState::Detected;
            }
        }
    }
    out
}

/// Full Light + Noise + Witness Stealth helper returning the live `StealthState`.
#[allow(clippy::too_many_arguments)]
pub fn compute_stealth_state_full(
    crouching: bool,
    player_pos: Vec3,
    player_eye: Vec3,
    sneak_skill: u8,
    game_hour: f32,
    is_interior: bool,
    pipboy_light_on: bool,
    movement: StealthMovementKind,
    equipped_armor_weight: f32,
    noise_events: &[DetectionNoiseEvent],
    gmst: &GmstRules,
    esm: Option<&EsmIndex>,
    actors: &[ActorInstance],
    runtimes: &[ActorRuntime],
    collider: &SpatialCollider,
) -> StealthState {
    evaluate_stealth(&StealthQuery {
        crouching,
        player_pos,
        player_eye,
        sneak_skill,
        game_hour,
        is_interior,
        pipboy_light_on,
        movement,
        equipped_armor_weight,
        noise_events,
        gmst,
        esm,
        actors,
        runtimes,
        collider,
    })
    .state
}

/// Compute live Fallout Stealth state (`[HIDDEN]` / `[DETECTED]` / `[CAUTION]` / `[DANGER]`)
/// with sensible daytime/still defaults (backwards-compatible wrapper over `evaluate_stealth`).
pub fn compute_stealth_state(
    crouching: bool,
    player_pos: Vec3,
    player_eye: Vec3,
    sneak_skill: u8,
    actors: &[ActorInstance],
    runtimes: &[ActorRuntime],
    collider: &SpatialCollider,
) -> StealthState {
    let gmst = GmstRules::authentic_fnv_defaults();
    evaluate_stealth(&StealthQuery {
        crouching,
        player_pos,
        player_eye,
        sneak_skill,
        game_hour: 12.0,
        is_interior: false,
        pipboy_light_on: false,
        movement: StealthMovementKind::Still,
        equipped_armor_weight: 0.0,
        noise_events: &[],
        gmst: &gmst,
        esm: None,
        actors,
        runtimes,
        collider,
    })
    .state
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorAiState {
    Inactive,
    Idle,
    Walk,
    Sit,
    Sleep,
    Work,
    Follow,
    Chase,
    Attack,
    Dead,
}

/// Live per-frame actor combat/AI state synced 1:1 with `scene.actors`.
#[derive(Clone, Debug)]
pub struct ActorRuntime {
    pub form_id: u32,
    pub hp: f32,
    pub max_hp: f32,
    pub hostile: bool,
    pub following_player: bool,
    pub state: ActorAiState,
    pub pos: Vec3,
    pub home_pos: Vec3,
    pub yaw_rad: f32,
    /// Current skeletal head-tracking yaw (radians, positive = turn RIGHT / CW from above).
    pub head_yaw_rad: f32,
    /// Current skeletal head-tracking pitch (radians, positive = look UP).
    pub head_pitch_rad: f32,
    /// Target skeletal head-tracking yaw written by `Look` / `SayTo` / dialogue gaze.
    pub target_head_yaw_rad: f32,
    /// Target skeletal head-tracking pitch written by `Look` / `SayTo` / dialogue gaze.
    pub target_head_pitch_rad: f32,
    pub death_pitch: f32,
    /// Directional death collapse roll angle (radians) driven by impact impulse relative to facing.
    pub death_roll: f32,
    pub death_target_pitch: f32,
    pub death_target_roll: f32,
    /// Seconds elapsed since this actor died (drives one-shot `.kf` / articulated death collapse).
    pub death_anim_time: f32,
    /// Brief hit-flinch reaction timer (`> 0.0` triggers `.kf` hit-flinch animation).
    pub flinch_timer: f32,
    pub attack_cooldown: f32,
    pub strafe_dir: f32,
    pub hurt_flash: f32,
    pub world_aabb: Aabb,
    pub kf_animated: bool,
    /// Smoothly ramped speaking envelope `[0.0..=1.0]` during dialogue / SayTo / ambient bark voice playback.
    pub speaking_level: f32,
    /// Continuous conversational cadence phase (seconds) for head-nod & torso gesture rhythm.
    pub speaking_phase: f32,
    /// Live sampled `.lip` (or PCM-envelope) facial/head pose during dialogue or `SayTo` speech.
    pub lip_pose: LipPose,
    /// Furniture reference FormID this actor is currently sitting/lying on (`IsCurrentFurnitureRef`).
    pub current_furniture_ref_id: Option<u32>,
    /// Most recent `PlayIdle` EDID applied to this actor.
    pub active_idle_edid: Option<String>,
    /// Route A Phase 3: 6-limb condition percentages `[Head, Torso, LeftArm, RightArm, LeftLeg, RightLeg]` (`0..=100`).
    pub limb_conditions: [f32; 6],
    // ---- Engine Stage 1: Transforms, Physics Knockdown, Animation & Visual Overrides ----
    pub pitch_rad: f32,
    pub roll_rad: f32,
    pub scale_override: f32,
    pub alpha: f32,
    /// `0` = normal, `1` = Energy Ash Pile, `2` = Plasma Goo Pile (`AttachAshPile`).
    pub ash_pile_kind: u8,
    /// Dynamic `CSTY` Combat Style FormID override (`SetCombatStyle`).
    pub combat_style_override: Option<u32>,
    /// Live horizontal/vertical knockback impulse velocity (`PushActorAway` / `ApplyHavokImpulse`).
    pub knockback_vel: Vec3,
    /// Remaining knockdown duration in seconds (`>0.6` => knocked down `1`, `0..=0.6` => getting up `2`, `0` => standing `0`).
    pub knocked_timer: f32,
    /// Visual tumble pitch angle (radians) interpolated while knocked down & getting back up.
    pub knocked_pitch: f32,
    /// Visual tumble roll angle (radians) interpolated while knocked down & getting back up.
    pub knocked_roll: f32,
    /// Target knockdown pitch/roll derived from impact impulse relative to actor facing.
    pub knock_dir_pitch: f32,
    pub knock_dir_roll: f32,
    /// True once the current knockdown launch has performed its single light ground bounce.
    pub knockback_bounced: bool,
    /// Active scripted animation group (`PlayGroup`) and remaining timer.
    pub active_anim_group: Option<u16>,
    pub anim_group_timer: f32,
    /// Dynamic actor sneaking state (`SetForceSneak`).
    pub sneaking: bool,
    /// Milestone M11: dismembered body-part bitmask (`LIMB_MASK_*`, `0x01=Head..0x20=RLeg`).
    pub dismembered_mask: u8,
    /// Two-layer skeletal animation mixer & ragdoll settling state (transient; not in `SaveData`).
    pub anim: crate::actors::ActorAnimState,
    /// Milestone M12: remaining unconscious seconds (essential actors at `0` health, `SetUnconscious`).
    pub unconscious_timer: f32,
    /// Milestone M12: explicit combat target (`StartCombat`, being attacked, assault alarms).
    pub combat_target: Option<u32>,
    /// Milestone M12: remaining `ForceFlee` seconds.
    pub flee_timer: f32,
    /// Milestone M12: rounds fired since the last reload (`WEAP::DATA` clip size).
    pub shots_fired: u16,
    /// Scene-local UseWeapon order. Never replace the actor's StartCombat target.
    pub(crate) weapon_order: Option<crate::script::ScriptWeaponFire>,
    /// Scene-local perception and search memory, cleared on actor reconstruction.
    pub(crate) observation: Option<Observation>,
    pub(crate) search_secs: f32,
    last_target: Option<u32>,
    automatic_target: bool,
    last_known_pos: Vec3,
    cover_goal: Option<Vec3>,
}

/// Lightweight render pose passed into `openbryo-gfx::Renderer` per actor.
#[derive(Clone, Copy, Debug)]
pub struct ActorRenderPose {
    pub translation: Vec3,
    pub yaw_rad: f32,
    pub pitch_rad: f32,
    pub roll_rad: f32,
    pub death_pitch: f32,
    pub scale: f32,
    pub alpha: f32,
    pub ash_pile_kind: u8,
    pub alive: bool,
    pub visible: bool,
    pub world_aabb: Aabb,
    pub kf_animated: bool,
    /// Subtle speaking nod offset (radians) applied on fallback/rigid actors during voice playback.
    pub speaking_nod: f32,
    /// Subtle speaking yaw cadence offset (radians) during voice playback.
    pub speaking_turn: f32,
    /// Subtle speaking roll tilt offset (radians) driven by live `.lip` expression.
    pub speaking_roll: f32,
}

impl ActorRuntime {
    pub fn has_observation(&self) -> bool {
        self.observation.is_some()
    }

    /// A cached perception sample is valid only for the previous observer and target poses.
    pub fn invalidate_observation(&mut self) {
        self.observation = None;
    }

    pub fn is_alive_active(&self) -> bool {
        !matches!(self.state, ActorAiState::Dead | ActorAiState::Inactive) && self.hp > 0.0
    }

    /// Smoothly slew `head_yaw_rad` / `head_pitch_rad` toward their targets (`~6.0 rad/s`),
    /// resetting cleanly to `0.0` when dead or inactive.
    pub fn slew_head_gaze(&mut self, dt: f32) {
        if !self.is_alive_active() {
            self.head_yaw_rad = 0.0;
            self.head_pitch_rad = 0.0;
            self.target_head_yaw_rad = 0.0;
            self.target_head_pitch_rad = 0.0;
            return;
        }
        let max_step = if dt > 0.0 { dt.clamp(0.0001, 0.1) * 6.0 } else { 1.0 };
        let dy = (self.target_head_yaw_rad - self.head_yaw_rad).clamp(-max_step, max_step);
        let dp = (self.target_head_pitch_rad - self.head_pitch_rad).clamp(-max_step, max_step);
        self.head_yaw_rad += dy;
        self.head_pitch_rad += dp;
    }

    /// Authentic Fallout `GetKnockedState` value: `0=standing, 1=knocked_down, 2=getting_up`.
    pub fn knocked_state(&self) -> u8 {
        if self.knocked_timer > 0.60 {
            1
        } else if self.knocked_timer > 0.0 {
            2
        } else {
            0
        }
    }

    /// Apply a physical knockback impulse (`PushActorAway` / `ApplyHavokImpulse`), launching
    /// 3D slide/arc velocity and computing directional pitch+roll tumble relative to actor facing.
    pub fn apply_knockback(&mut self, dir: Vec3, force: f32) {
        let horiz = Vec3::new(dir.x, dir.y, 0.0);
        let hlen = horiz.length();
        let unit = if hlen > 1e-4 {
            horiz.scale(1.0 / hlen)
        } else {
            Vec3::new(self.yaw_rad.sin(), self.yaw_rad.cos(), 0.0)
        };
        let mag = force.abs();
        let speed = (mag * 26.0).clamp(40.0, 520.0);
        let sign = if force < 0.0 { -1.0 } else { 1.0 };
        let imp_dir = Vec3::new(unit.x * sign, unit.y * sign, 0.0);
        let vz = if mag >= 3.0 {
            (mag * 13.5 + dir.z.max(0.0) * 0.15).clamp(65.0, 235.0)
        } else {
            0.0
        };
        self.knockback_vel = Vec3::new(imp_dir.x * speed, imp_dir.y * speed, vz);
        self.knockback_bounced = false;

        // Project impulse onto actor-local forward (+Y rotated by yaw) and right (+X rotated by yaw).
        let fwd = Vec3::new(self.yaw_rad.sin(), self.yaw_rad.cos(), 0.0);
        let right = Vec3::new(self.yaw_rad.cos(), -self.yaw_rad.sin(), 0.0);
        let fwd_dot = imp_dir.dot(fwd); // >0 pushed forward (face-down), <0 pushed backward (face-up)
        let right_dot = imp_dir.dot(right);
        let max_angle = std::f32::consts::FRAC_PI_2 * 0.92;
        let len_2d = fwd_dot.hypot(right_dot).max(1e-4);
        self.knock_dir_pitch = (-fwd_dot / len_2d) * max_angle;
        self.knock_dir_roll = (right_dot / len_2d) * (std::f32::consts::FRAC_PI_2 * 0.85);
        self.death_target_pitch = (-fwd_dot / len_2d) * std::f32::consts::FRAC_PI_2;
        self.death_target_roll = (right_dot / len_2d) * std::f32::consts::FRAC_PI_2;

        if mag >= 3.0 {
            let dur = (1.1 + mag * 0.08).clamp(1.2, 3.2);
            self.knocked_timer = self.knocked_timer.max(dur);
        }
        self.flinch_timer = self.flinch_timer.max(0.35);
    }

    /// Integrate sub-stepped wall-sliding knockback, gravity, single light ground bounce,
    /// directional knockdown tumble (`0 -> 1 -> 2 -> 0`), and dead-body settling.
    /// Returns `true` if transform or tilt changed (caller should refresh `world_aabb`).
    pub fn step_knockback(&mut self, dt: f32, collider: &SpatialCollider) -> bool {
        let dt = dt.clamp(0.0, 0.1);
        let is_dead = self.state == ActorAiState::Dead;
        let has_vel = self.knockback_vel.length_sq() > 4.0;
        let has_tilt = self.knocked_timer > 0.0
            || self.knocked_pitch.abs() > 0.004
            || self.knocked_roll.abs() > 0.004;
        if !has_vel && !has_tilt {
            self.knockback_vel = Vec3::ZERO;
            return false;
        }
        let gz_here = collider
            .ground_height_below(self.pos.x, self.pos.y, self.pos.z + 56.0, 320.0)
            .map(|(z, _)| z)
            .or_else(|| collider.terrain().sample(self.pos.x, self.pos.y));
        let airborne_here = gz_here.map(|gz| self.pos.z > gz + 1.0).unwrap_or(false);

        let mut changed = false;
        let horiz_speed = self.knockback_vel.x.hypot(self.knockback_vel.y);
        let substeps = ((horiz_speed * dt / 14.0).ceil() as usize).clamp(1, 12);
        let sub_dt = dt / (substeps as f32);
        const ACTOR_RADIUS: f32 = 24.0;

        for _ in 0..substeps {
            // Horizontal swept ray + capsule slide to prevent tunneling through thin saloon walls.
            let dx = self.knockback_vel.x * sub_dt;
            let dy = self.knockback_vel.y * sub_dt;
            let step_h = dx.hypot(dy);
            let mut next_x = self.pos.x + dx;
            let mut next_y = self.pos.y + dy;
            if step_h > 1e-4 {
                let hdir = Vec3::new(dx / step_h, dy / step_h, 0.0);
                let chest = Vec3::new(self.pos.x, self.pos.y, self.pos.z + 52.0);
                if let Some((_pt, n, t)) = collider.raycast_hit(chest, hdir, step_h + ACTOR_RADIUS) {
                    if n.z.abs() < 0.65 {
                        let safe_t = (t - ACTOR_RADIUS).max(0.0);
                        next_x = self.pos.x + hdir.x * safe_t;
                        next_y = self.pos.y + hdir.y * safe_t;
                        let hn = Vec3::new(n.x, n.y, 0.0).normalize_or_zero();
                        let vn = self.knockback_vel.x * hn.x + self.knockback_vel.y * hn.y;
                        if vn < 0.0 {
                            // Slide along wall tangent with light impact damping.
                            self.knockback_vel.x = (self.knockback_vel.x - hn.x * vn) * 0.78;
                            self.knockback_vel.y = (self.knockback_vel.y - hn.y * vn) * 0.78;
                        }
                    }
                }
            }
            let resolved = collider.resolve_capsule_horizontal(
                Vec3::new(next_x, next_y, self.pos.z),
                ACTOR_RADIUS,
                90.0,
                28.0,
            );

            // Vertical gravity + ground contact / single light bounce.
            self.knockback_vel.z += PLAYER_GRAVITY * sub_dt;
            let mut next_z = self.pos.z + self.knockback_vel.z * sub_dt;
            let gz = collider
                .ground_height_below(resolved.x, resolved.y, self.pos.z + 56.0, 320.0)
                .map(|(z, _)| z)
                .or_else(|| collider.terrain().sample(resolved.x, resolved.y))
                .unwrap_or(self.pos.z.min(next_z));
            let on_ground = next_z <= gz + 0.5;
            if on_ground {
                next_z = gz;
                if self.knockback_vel.z < -115.0 && !self.knockback_bounced {
                    self.knockback_vel.z = -self.knockback_vel.z * 0.25;
                    self.knockback_bounced = true;
                } else {
                    self.knockback_vel.z = 0.0;
                }
                let damp = (1.0 - sub_dt * 5.2).max(0.0);
                self.knockback_vel.x *= damp;
                self.knockback_vel.y *= damp;
            } else {
                let air_damp = (1.0 - sub_dt * 0.6).max(0.0);
                self.knockback_vel.x *= air_damp;
                self.knockback_vel.y *= air_damp;
            }

            if (resolved.x - self.pos.x).abs() > 1e-4
                || (resolved.y - self.pos.y).abs() > 1e-4
                || (next_z - self.pos.z).abs() > 1e-4
            {
                self.pos = Vec3::new(resolved.x, resolved.y, next_z);
                changed = true;
            }
        }
        if self.knockback_vel.length_sq() <= 4.0 && !airborne_here {
            self.knockback_vel = Vec3::ZERO;
        }

        if !is_dead {
            if self.knocked_timer > 0.0 {
                self.knocked_timer = (self.knocked_timer - dt).max(0.0);
                let frac = if self.knocked_timer > 0.60 {
                    1.0
                } else {
                    (self.knocked_timer / 0.60).clamp(0.0, 1.0)
                };
                let tp = self.knock_dir_pitch * frac;
                let tr = self.knock_dir_roll * frac;
                let alpha = (dt * 10.5).min(1.0);
                self.knocked_pitch += (tp - self.knocked_pitch) * alpha;
                self.knocked_roll += (tr - self.knocked_roll) * alpha;
                changed = true;
            } else if self.knocked_pitch.abs() > 0.004 || self.knocked_roll.abs() > 0.004 {
                let decay = (1.0 - dt * 10.0).max(0.0);
                self.knocked_pitch *= decay;
                self.knocked_roll *= decay;
                changed = true;
            } else if self.knocked_pitch != 0.0 || self.knocked_roll != 0.0 {
                self.knocked_pitch = 0.0;
                self.knocked_roll = 0.0;
                changed = true;
            }
        }
        changed
    }

    /// Build actor runtimes and also enforce `XESP` / `InitiallyDisabled` states from `esm`.
    pub fn from_scene_actors_with_esm(
        actors: &[ActorInstance],
        esm: &EsmIndex,
        rpg: &RpgState,
    ) -> Vec<Self> {
        let mut runtimes = Self::from_scene_actors(actors, rpg);
        sync_actor_list_enable_states(actors, esm, rpg, &mut runtimes);
        runtimes
    }

    pub fn from_scene_actors(actors: &[ActorInstance], rpg: &RpgState) -> Vec<Self> {
        actors
            .iter()
            .enumerate()
            .map(|(idx, a)| {
                let is_dead = rpg.dead_actors.contains(&a.form_id) || a.initially_dead;
                let fwd = a.transform.rotation.mul_vec3(Vec3::Y);
                let yaw_rad = fwd.x.atan2(fwd.y);
                let comp_state = rpg.companions.get(a.form_id);
                let follow = rpg.follows_player(a.form_id) && !is_dead;
                let state = if is_dead {
                    ActorAiState::Dead
                } else if rpg.disabled_refs.contains(&a.form_id) {
                    ActorAiState::Inactive
                } else if follow {
                    ActorAiState::Follow
                } else {
                    ActorAiState::Idle
                };
                // Hostility is evaluated by the data-driven combat AI on its first tick.
                let hostile = false;
                let max_hp = comp_state.map(|c| c.max_hp).unwrap_or(a.max_hp);
                let hp = if is_dead {
                    0.0
                } else if let Some(cs) = comp_state {
                    cs.hp.clamp(1.0, max_hp)
                } else {
                    max_hp
                };
                    let saved_angles = rpg.ref_angles.get(&a.form_id).copied();
                    let yaw_rad_eff = saved_angles
                        .map(|ang| ang[2].to_radians())
                        .unwrap_or(yaw_rad);
                    let pitch_rad_eff = saved_angles.map(|ang| ang[0].to_radians()).unwrap_or(0.0);
                    let roll_rad_eff = saved_angles.map(|ang| ang[1].to_radians()).unwrap_or(0.0);
                    let scale_ov = rpg
                        .ref_scales
                        .get(&a.form_id)
                        .copied()
                        .unwrap_or(1.0)
                        .clamp(0.1, 10.0);
                    let alpha_ov = rpg
                        .actor_alphas
                        .get(&a.form_id)
                        .copied()
                        .unwrap_or(1.0)
                        .clamp(0.0, 1.0);
                    let ash_kind = rpg.ash_piles.get(&a.form_id).copied().unwrap_or(0);
                    let csty_ov = rpg.actor_combat_styles.get(&a.form_id).copied();
                    let force_snk = rpg.actor_force_sneak.get(&a.form_id).copied().unwrap_or(false);
                    let mut rt = Self {
                    form_id: a.form_id,
                    hp,
                    max_hp,
                    hostile,
                    following_player: follow,
                    state,
                    pos: a.transform.translation,
                    home_pos: a.transform.translation,
                    yaw_rad: yaw_rad_eff,
                    head_yaw_rad: 0.0,
                    head_pitch_rad: 0.0,
                    target_head_yaw_rad: 0.0,
                    target_head_pitch_rad: 0.0,
                    death_pitch: if is_dead && a.skin_rig.is_none() {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.0
                    },
                    death_roll: 0.0,
                    death_target_pitch: if a.skin_rig.is_none() {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.0
                    },
                    death_target_roll: 0.0,
                    death_anim_time: if is_dead { 2.0 } else { 0.0 },
                    flinch_timer: 0.0,
                    attack_cooldown: 0.35 + ((idx % 5) as f32) * 0.22,
                    strafe_dir: 0.0,
                    hurt_flash: 0.0,
                    world_aabb: a.aabb,
                    kf_animated: false,
                    speaking_level: 0.0,
                    speaking_phase: (idx as f32) * 0.71,
                    lip_pose: LipPose::default(),
                    current_furniture_ref_id: None,
                    active_idle_edid: None,
                    limb_conditions: comp_state.map_or([100.0; 6], |c| c.limb_conditions),
                    pitch_rad: pitch_rad_eff,
                    roll_rad: roll_rad_eff,
                    scale_override: scale_ov,
                    alpha: alpha_ov,
                    ash_pile_kind: ash_kind,
                    combat_style_override: csty_ov,
                    knockback_vel: Vec3::ZERO,
                    knocked_timer: 0.0,
                    knocked_pitch: 0.0,
                    knocked_roll: 0.0,
                    knock_dir_pitch: std::f32::consts::FRAC_PI_2 * 0.92,
                    knock_dir_roll: 0.0,
                    knockback_bounced: false,
                    active_anim_group: rpg.actor_anim_groups.get(&a.form_id).copied(),
                    anim_group_timer: 0.0,
                    sneaking: force_snk,
                    dismembered_mask: rpg.dismembered_actors.get(&a.form_id).copied().unwrap_or(0),
                    anim: crate::actors::ActorAnimState::with_initial_phase(a.phase),
                    unconscious_timer: 0.0,
                    combat_target: None,
                    flee_timer: 0.0,
                    shots_fired: 0,
                    weapon_order: None,
                    observation: None,
                    search_secs: 0.0,
                    last_target: None,
                    automatic_target: false,
                    last_known_pos: Vec3::ZERO,
                    cover_goal: None,
                };
                if (scale_ov - 1.0).abs() > 1e-3 || saved_angles.is_some() {
                    rt.update_aabb(a);
                }
                rt
            })
            .collect()
    }

    pub fn to_render_pose(&self) -> ActorRenderPose {
        let suppress_root_turn = matches!(
            self.state,
            ActorAiState::Walk
                | ActorAiState::Follow
                | ActorAiState::Chase
                | ActorAiState::Attack
                | ActorAiState::Sit
                | ActorAiState::Sleep
                | ActorAiState::Work
        );
        let (speak_nod, speak_turn, speak_roll) =
            if (self.speaking_level > 0.005 || self.lip_pose.active)
                && self.state != ActorAiState::Dead
            {
                let off = speaking_offsets_from_lip(
                    self.lip_pose,
                    self.speaking_level,
                    self.speaking_phase,
                );
                let (nod, turn, roll) = if self.lip_pose.active {
                    (off.head_pitch_rad * 0.65, off.head_yaw_rad * 0.75, off.head_roll_rad * 0.65)
                } else {
                    let p = self.speaking_phase;
                    let nod = ((p * 11.5).sin() * 0.65 + (p * 16.2).sin() * 0.35)
                        * 0.045
                        * self.speaking_level;
                    let turn = (p * 5.6).sin() * 0.055 * self.speaking_level;
                    (nod, turn, 0.0)
                };
                if suppress_root_turn {
                    (nod * 0.2, 0.0, roll * 0.2)
                } else {
                    (nod, turn, roll)
                }
            } else {
                (0.0, 0.0, 0.0)
            };
        ActorRenderPose {
            translation: self.pos,
            yaw_rad: self.yaw_rad,
            pitch_rad: self.pitch_rad + self.knocked_pitch,
            roll_rad: self.roll_rad + self.knocked_roll + self.death_roll,
            death_pitch: self.death_pitch,
            scale: self.scale_override.clamp(0.1, 10.0),
            alpha: self.alpha.clamp(0.0, 1.0),
            ash_pile_kind: self.ash_pile_kind,
            alive: self.state != ActorAiState::Dead,
            visible: self.state != ActorAiState::Inactive && self.alpha > 0.02,
            world_aabb: self.world_aabb,
            kf_animated: self.kf_animated,
            speaking_nod: speak_nod,
            speaking_turn: speak_turn,
            speaking_roll: speak_roll,
        }
    }

    pub fn update_aabb_public(&mut self, actor: &ActorInstance) {
        self.update_aabb(actor);
    }

    pub(crate) fn body_rotation(&self) -> Mat3 {
        Mat3::from_refr_euler(
            self.death_pitch + self.pitch_rad + self.knocked_pitch,
            self.roll_rad + self.knocked_roll + self.death_roll,
            self.yaw_rad,
        )
    }

    fn update_aabb(&mut self, actor: &ActorInstance) {
        let rot = self.body_rotation();
        let xf = Transform {
            translation: self.pos,
            rotation: rot,
            scale: actor.transform.scale * self.scale_override.clamp(0.1, 10.0),
        };
        let local = actor.local_aabb;
        let corners = [
            Vec3::new(local.min.x, local.min.y, local.min.z),
            Vec3::new(local.max.x, local.min.y, local.min.z),
            Vec3::new(local.min.x, local.max.y, local.min.z),
            Vec3::new(local.max.x, local.max.y, local.min.z),
            Vec3::new(local.min.x, local.min.y, local.max.z),
            Vec3::new(local.max.x, local.min.y, local.max.z),
            Vec3::new(local.min.x, local.max.y, local.max.z),
            Vec3::new(local.max.x, local.max.y, local.max.z),
        ];
        let mut out = Aabb::EMPTY;
        for c in corners {
            out.expand(xf.transform_point(c));
        }
        self.world_aabb = out;
    }
}

/// Live 3D gunfire tracer event emitted by ranged NPCs.
#[derive(Clone, Copy, Debug)]
pub struct TracerEvent {
    pub start: Vec3,
    pub end: Vec3,
    pub color: [f32; 3],
    pub shooter_idx: usize,
    pub hit_player: bool,
    /// Explicit weapon for a scripted shot whose sound is tied to its actual discharge.
    pub ordered_weapon: Option<u32>,
}

/// One NPC hit landed on the player (damage already DT-mitigated).
#[derive(Clone, Copy, Debug)]
pub struct PlayerHitEvent {
    pub damage: f32,
    pub limb: Limb,
    pub attacker_idx: usize,
    /// Weapon actually used at impact, including live equipment overrides.
    pub weapon_id: Option<u32>,
    pub limb_mult: f32,
    pub hit_point: Vec3,
}

/// Applied NPC-to-NPC impact, captured before death scripts or equipment changes.
#[derive(Clone, Copy, Debug)]
pub struct NpcHitEvent {
    pub victim_ref_id: u32,
    pub victim_base_id: u32,
    pub attacker_ref_id: u32,
    pub weapon_id: Option<u32>,
    pub limb: Limb,
}

#[derive(Clone, Debug, Default)]
pub struct CombatTickEvents {
    pub player_damage_taken: f32,
    pub attacker_name: Option<String>,
    pub tracers: Vec<TracerEvent>,
    /// (shooter reference, weapon base) for committed scripted shots, including misses.
    pub scripted_shots: Vec<(u32, u32)>,
    /// `(actor_idx, ref, name)` of actors killed by NPC fire this tick.
    pub npc_kills: Vec<(usize, u32, String)>,
    /// Milestone M12: per-hit player damage with the geometrically resolved limb.
    pub player_hits: Vec<PlayerHitEvent>,
    pub npc_hits: Vec<NpcHitEvent>,
    /// Milestone M12: `(actor_idx, ref)` of essential actors knocked unconscious this tick.
    pub knocked_out: Vec<(usize, u32)>,
}

/// Advance all scene actors' combat/follow AI for one frame without persistent game state
/// (scratch `RpgState`; faction runtime / essential flags / kill XP are not persisted).
pub fn step_actors_ai(
    dt: f32,
    player_foot_pos: Vec3,
    player_dt: f32,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    collider: &SpatialCollider,
) -> CombatTickEvents {
    step_actors_ai_ex(dt, player_foot_pos, player_dt, actors, runtimes, collider, true)
}

/// Extended combat AI step allowing `RadiantAiState` to take over follower NavMesh pathfinding
/// (`steer_followers = false`). Uses a scratch `RpgState`.
pub fn step_actors_ai_ex(
    dt: f32,
    player_foot_pos: Vec3,
    player_dt: f32,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    collider: &SpatialCollider,
    steer_followers: bool,
) -> CombatTickEvents {
    step_actors_ai_with_esm(
        dt,
        player_foot_pos,
        player_dt,
        actors,
        runtimes,
        collider,
        steer_followers,
        None,
    )
}

/// Combat AI step consulting `esm` without persistent game state (scratch `RpgState`).
#[allow(clippy::too_many_arguments)]
pub fn step_actors_ai_with_esm(
    dt: f32,
    player_foot_pos: Vec3,
    player_dt: f32,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    collider: &SpatialCollider,
    steer_followers: bool,
    esm: Option<&EsmIndex>,
) -> CombatTickEvents {
    let mut scratch = RpgState::default();
    step_actors_ai_rpg(
        dt,
        player_foot_pos,
        player_dt,
        actors,
        runtimes,
        collider,
        steer_followers,
        esm,
        &mut scratch,
    )
}

/// Legacy-pack fallback ranges (Pack v13..=v31 `.obidx` lacks `WEAP::DNAM[44..52]`).
const LEGACY_PACK_RANGED_MIN: f32 = 340.0;
const LEGACY_PACK_RANGED_MAX: f32 = 920.0;
struct Combatant {
    id: u32,
    pos: Vec3,
    eye: Vec3,
    bounds: Aabb,
    yaw: f32,
    active: bool,
    target: Option<u32>,
    /// An explicit order or direct retaliation can recruit allies. A temporary
    /// target copied from another helper must not create a self-sustaining alarm.
    direct_target: bool,
}

#[derive(Clone, Copy)]
enum AiTarget {
    Player,
    Actor(usize),
}

/// Full data-driven combat AI step (Milestone M12).
///
/// - Hostility: [`crate::combat::CombatEnv`] (FACT `XNAM`, runtime `SetEnemy`/`SetAlly`, `SNAM` +
///   runtime memberships, `pc_enemy_factions`, `AIDT` aggression/assistance) plus explicit
///   `combat_target`s from `StartCombat`, assault alarms and retaliation.
/// - Detection: the per-observer perception snapshot (`rpg.world_snapshot`) when present, else
///   collider line of sight within `fSneakMaxDistance`.
/// - Weapons: `WEAP::DATA` damage split over `DNAM` projectile count, skill `GMST` multiplier,
///   spread cone from `fGunSpreadSkill*`, ranges `DNAM[44..52]`, refire from `DNAM` fire rates,
///   reload after `DATA` clip size using `DNAM[92]`; to-hit is a real spread-perturbed ray against
///   the collider and the target capsule / AABB.
/// - Deaths go through [`crate::combat::apply_lethal`] (essential → unconscious, XP, `OnDeath`).
#[allow(clippy::too_many_arguments)]
pub fn step_actors_ai_rpg(
    dt: f32,
    player_foot_pos: Vec3,
    player_dt: f32,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    collider: &SpatialCollider,
    steer_followers: bool,
    esm: Option<&EsmIndex>,
    rpg: &mut RpgState,
) -> CombatTickEvents {
    use crate::combat::{gmst_f, has_los, CombatEnv};
    use crate::script::PLAYER_REF_ID;
    use openbryo_formats::factions::{aggression_attacks, REACTION_ALLY, REACTION_FRIEND};
    let dt = dt.clamp(0.0001, 0.05);
    let mut events = CombatTickEvents::default();
    let mut env = CombatEnv::new(esm, rpg, actors);

    const CHASE_SPEED: f32 = 175.0;
    let interior = !rpg.world_snapshot.loaded || rpg.world_snapshot.is_interior;
    let detect_max = rpg.gmst.detection_range(interior);
    let abs_range_mult = gmst_f(esm, "fCombatCurrentWeaponAbsoluteMaxRangeMult", 1.25);
    // Bound pursuit by the time to search the configured radius for the allowed attempts.
    let radius = if interior {
        gmst_f(esm, "fCombatSearchInteriorMinRadius", 256.0)
    } else {
        gmst_f(esm, "fCombatSearchExteriorMinRadius", 512.0)
    };
    let search_duration = radius * crate::combat::gmst_i(esm, "iCombatTargetLostRemoveSearchCount", 2) as f32 / CHASE_SPEED;
    let (player_height, eye_height) = if rpg.player_sneaking {
        (crate::physics::PLAYER_CROUCH_HEIGHT, crate::physics::PLAYER_CROUCH_EYE)
    } else {
        (crate::physics::PLAYER_STAND_HEIGHT, crate::physics::PLAYER_STAND_EYE)
    };
    let player_eye = player_foot_pos.add(Vec3::Z.scale(eye_height));
    let snap: Vec<_> = actors.iter().zip(runtimes.iter()).map(|(actor, rt)| Combatant {
        id: actor.form_id, pos: rt.pos, eye: crate::combat::actor_eye(actor, rt),
        bounds: rt.world_aabb, yaw: rt.yaw_rad,
        active: rt.is_alive_active() && rt.unconscious_timer <= 0.0
            && !rpg.companions.get(actor.form_id).is_some_and(|c| c.is_unconscious()),
        target: rt.combat_target,
        direct_target: !rt.automatic_target || rt.last_target != rt.combat_target,
    }).collect();
    let n = snap.len();
    let by_ref: HashMap<_, _> = snap.iter().enumerate().map(|(i, s)| (s.id, i)).collect();
    let idx_of = |r: u32| by_ref.get(&r).copied();
    let mut actor_damage_queue: Vec<(usize, f32, usize, Limb)> = Vec::new();

    for i in 0..n {
        let actor = &actors[i];
        let rt = &mut runtimes[i];

        if rt.hurt_flash > 0.0 {
            rt.hurt_flash = (rt.hurt_flash - dt * 3.0).max(0.0);
        }
        if rt.flinch_timer > 0.0 {
            rt.flinch_timer = (rt.flinch_timer - dt).max(0.0);
        }
        if rt.attack_cooldown > 0.0 {
            rt.attack_cooldown = (rt.attack_cooldown - dt).max(0.0);
        }
        if rt.flee_timer > 0.0 {
            rt.flee_timer = (rt.flee_timer - dt).max(0.0);
        }
        if rt.anim_group_timer > 0.0 {
            rt.anim_group_timer = (rt.anim_group_timer - dt).max(0.0);
            if rt.anim_group_timer <= 0.0 {
                rt.active_anim_group = None;
            }
        }

        if !snap[i].active || rt.knocked_timer > 0.0 { rt.weapon_order = None; }
        if rt.state == ActorAiState::Inactive {
            continue;
        }
        if rt.state == ActorAiState::Dead {
            rt.head_yaw_rad = 0.0;
            rt.head_pitch_rad = 0.0;
            rt.target_head_yaw_rad = 0.0;
            rt.target_head_pitch_rad = 0.0;
            rt.death_anim_time += dt;
            let mut moved = rt.step_knockback(dt, collider);
            let scale = if actor.skin_rig.is_none() { 1.0 } else { 0.32 };
            let tp = rt.death_target_pitch * scale;
            let tr = rt.death_target_roll * scale;
            let alpha = (dt * 6.5).min(1.0);
            if actor.skin_rig.is_none() || rt.knockback_vel.length_sq() > 9.0 || rt.death_anim_time < 0.75 {
                if (tp - rt.death_pitch).abs() > 0.004 || (tr - rt.death_roll).abs() > 0.004 {
                    rt.death_pitch += (tp - rt.death_pitch) * alpha;
                    rt.death_roll += (tr - rt.death_roll) * alpha;
                    moved = true;
                }
            }
            if rt.knocked_pitch != 0.0 || rt.knocked_roll != 0.0 {
                let d = (1.0 - dt * 8.0).max(0.0);
                rt.knocked_pitch *= d;
                rt.knocked_roll *= d;
                moved = true;
            }
            if moved {
                rt.update_aabb(actor);
            }
            continue;
        }

        if rt.step_knockback(dt, collider) {
            rt.update_aabb(actor);
        }
        // Essential actors at 0 health stay down until the unconscious timer expires.
        if rt.unconscious_timer > 0.0 {
            rt.unconscious_timer = (rt.unconscious_timer - dt).max(0.0);
            rt.state = ActorAiState::Idle;
            if rt.unconscious_timer <= 0.0 {
                rt.hp = rt.hp.max(rt.max_hp * crate::combat::ESSENTIAL_RECOVER_HEALTH_FRAC).max(1.0);
                rt.knocked_timer = rt.knocked_timer.min(0.6);
                rpg.script_locals.remove(&(actor.form_id, crate::combat::UNCONSCIOUS_SLOT));
            }
            continue;
        }
        if rt.knocked_timer > 0.0 {
            continue;
        }

        let profile = env.profile(i);
        let companion = rpg.companions.get(actor.form_id);
        let waiting = companion.is_some_and(|c| c.stance_wait);
        if companion.is_some_and(|c| c.is_unconscious()) {
            rt.state = ActorAiState::Idle;
            continue;
        }
        let eye = crate::combat::actor_eye(actor, rt);
        let actor_visible = |j: usize| {
            snap[j].pos.sub(rt.pos).length_sq() <= detect_max * detect_max && has_los(collider, eye, snap[j].eye)
        };
        let friendly = |reaction| matches!(reaction, REACTION_ALLY | REACTION_FRIEND);
        let player_reaction = env.player_reaction(i);
        let attacks_player = !profile.is_teammate && aggression_attacks(profile.aggression, player_reaction);
        // Resolve allies once per helper, outside the candidate loop.
        let mut assisted = HashSet::new();
        if !profile.is_teammate && profile.assistance > 0 {
            for (k, ally) in snap.iter().enumerate() {
                if let Some(enemy) = ally.target {
                    if k != i && ally.active && ally.pos.sub(rt.pos).length_sq() <= detect_max * detect_max
                        && env.assists(i, k)
                        // Only an independent reason to fight may propagate. Two
                        // helpers otherwise keep renewing each other's temporary
                        // player target after the original opponent is gone.
                        && (enemy != PLAYER_REF_ID || ally.direct_target || env.attacks_player(k))
                    {
                        assisted.insert(enemy);
                    }
                }
            }
        }
        let ally_in_combat = assisted.contains(&PLAYER_REF_ID) && !friendly(player_reaction);
        let engage = |j: usize| {
            let other_target = snap[j].target;
            if profile.is_teammate {
                if env.profiles[j].is_teammate {
                    return false;
                }
                let defending = other_target.is_some_and(|id| {
                    id == PLAYER_REF_ID || idx_of(id).is_some_and(|k| env.profiles[k].is_teammate)
                });
                return defending
                    || (companion.is_none_or(|c| c.aggressive)
                        && !rpg.player_sneaking
                        && (env.attacks_player(j) || env.attacks_actor(i, j)));
            }
            // Check both sides from this helper's perspective. Copying an
            // ally's target and defending an ally under attack must never
            // turn a third friend into an enemy. Frenzy, direct orders and
            // retaliation are independent of voluntary assistance.
            let reaction = env.actor_reaction(i, j);
            aggression_attacks(profile.aggression, reaction)
                || (!friendly(reaction) && (assisted.contains(&snap[j].id)
                    || (profile.assistance > 0 && other_target.and_then(idx_of)
                        .is_some_and(|k| snap[k].active && env.assists(i, k)))))
        };
        // Script orders and retaliation take precedence. Recheck faction-acquired targets so
        // an alliance, disguise or companion stance change takes effect during combat.
        let changed = rt.last_target != rt.combat_target;
        if changed {
            rt.automatic_target = false;
            rt.cover_goal = None;
        }
        let mut target = rt.combat_target.and_then(|id| {
            if id == PLAYER_REF_ID {
                return (!profile.is_teammate && (!rt.automatic_target || attacks_player || ally_in_combat))
                    .then_some(AiTarget::Player);
            }
            let j = idx_of(id)?;
            (j != i
                && snap[j].active
                && !(profile.is_teammate && env.profiles[j].is_teammate)
                && (!rt.automatic_target || engage(j)))
            .then_some(AiTarget::Actor(j))
        });
        let mut seen_player = false;
        let mut heard_player = None;
        if matches!(target, Some(AiTarget::Player)) || (target.is_none() && (attacks_player || ally_in_combat)) {
            if let Some(obs) = rt.observation {
                seen_player = obs.seen;
                heard_player = obs.heard;
            } else {
                seen_player = env.detects_player[i].unwrap_or(true)
                    && player_foot_pos.sub(rt.pos).length() <= detect_max
                    && has_los(collider, eye, player_eye);
            }
        }
        if target.is_none() {
            rt.automatic_target = true;
            if seen_player || heard_player.is_some() {
                target = Some(AiTarget::Player);
            } else {
                let mut best = detect_max * detect_max;
                for (j, other) in snap.iter().enumerate() {
                    if j == i || !other.active {
                        continue;
                    }
                    let d2 = other.pos.sub(rt.pos).length_sq();
                    if d2 <= best && engage(j) && actor_visible(j) {
                        best = d2;
                        target = Some(AiTarget::Actor(j));
                    }
                }
            }
        }
        rt.combat_target = target.map(|t| match t {
            AiTarget::Player => PLAYER_REF_ID,
            AiTarget::Actor(j) => snap[j].id,
        });
        rt.hostile = rt.combat_target == Some(PLAYER_REF_ID) || attacks_player;
        if target.is_none() {
            rt.last_target = None;
            rt.cover_goal = None;
            rt.search_secs = 0.0;
        }

        let (cap_r, cap_h) = actor_capsule_dims(&actor.local_aabb, rt.scale_override, actor.is_creature);
        // UseWeapon is a brief aimed attack, independent of a longer-running
        // combat order. Revalidate on each shot so an unequip, death or an
        // unloaded target cannot redirect a burst to another actor or weapon.
        let directed = rt.weapon_order.and_then(|order| {
            let esm = esm?;
            let j = idx_of(order.target_ref_id?)?;
            let weapon = esm.weapons.get(&order.weapon_id)?;
            let enabled = |id| rpg.is_ref_enabled(esm, id) && !rpg.dead_actors.contains(&id)
                && !rpg.destroyed_refs.contains(&id);
            (j != i && snap[j].active && order.shooter_ref_id == actor.form_id
                && enabled(actor.form_id) && enabled(snap[j].id)
                && order.num_shots > 0 && profile.weapon_id == Some(order.weapon_id)
                && !weapon.is_melee() && !weapon.is_explosive() && !crate::combat::is_thrown(weapon)
                && !crate::combat::is_scripted_device(esm, weapon)
                && actor_visible(j)).then_some(AiTarget::Actor(j))
        });
        if directed.is_none() { rt.weapon_order = None; }
        let Some(target) = directed.or(target) else {
            if rt.following_player && !waiting {
                if steer_followers {
                    let follow_spacing = companion.map_or(185.0, |c| c.follow_distance_units());
                    let to_p = player_foot_pos.sub(rt.pos);
                    let hdist = (to_p.x * to_p.x + to_p.y * to_p.y).sqrt();
                    if hdist > follow_spacing * 1.15 && hdist < 2600.0 {
                        rt.state = ActorAiState::Follow;
                        let desired_yaw = actor_facing_yaw_rad(to_p.x, to_p.y, actor.is_creature);
                        rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, dt * 6.5);
                        let step = (CHASE_SPEED * 1.12 * dt).min((hdist - follow_spacing).max(0.0));
                        if step > 1e-3 && hdist > 1e-3 {
                            let nx = to_p.x / hdist;
                            let ny = to_p.y / hdist;
                            let nxt = Vec3::new(rt.pos.x + nx * step, rt.pos.y + ny * step, rt.pos.z);
                            let res = collider.resolve_capsule_horizontal(nxt, cap_r, cap_h, 28.0);
                            let gz = collider
                                .ground_height_below(res.x, res.y, rt.pos.z + 56.0, 260.0)
                                .map(|(z, _)| z)
                                .or_else(|| collider.terrain().sample(res.x, res.y))
                                .unwrap_or(rt.pos.z);
                            rt.pos = Vec3::new(res.x, res.y, gz);
                            rt.update_aabb(actor);
                        }
                    } else {
                        rt.state = ActorAiState::Idle;
                    }
                }
            } else if matches!(rt.state, ActorAiState::Chase | ActorAiState::Attack | ActorAiState::Follow) {
                rt.state = ActorAiState::Idle;
            }
            continue;
        };

        let (actual_pos, target_height, visible, heard) = match target {
            AiTarget::Player => (player_foot_pos, player_height, seen_player, heard_player),
            AiTarget::Actor(j) => (
                snap[j].pos,
                snap[j].bounds.max.z - snap[j].pos.z,
                actor_visible(j),
                None,
            ),
        };
        let directed = directed.is_some();
        if directed {
            // Preserve the regular opponent's search memory during this order.
            rt.cover_goal = None;
        } else if visible || heard.is_some() || rt.last_target != rt.combat_target {
            rt.last_known_pos = if visible {
                actual_pos
            } else {
                heard.unwrap_or(actual_pos)
            };
            rt.search_secs = search_duration;
        } else {
            rt.search_secs = (rt.search_secs - dt).max(0.0);
            if rt.search_secs == 0.0 {
                rt.combat_target = None;
                rt.last_target = None;
                rt.hostile = attacks_player;
                rt.state = ActorAiState::Idle;
                continue;
            }
        }
        if !directed { rt.last_target = rt.combat_target; }
        let target_pos = if directed { actual_pos } else { rt.last_known_pos };
        let to_target = target_pos.sub(rt.pos);
        let horiz_dist = (to_target.x * to_target.x + to_target.y * to_target.y).sqrt();
        let target_dist = to_target.length();
        let fleeing = rt.flee_timer > 0.0;

        if horiz_dist > 1e-3 {
            let (dx, dy) = if fleeing { (-to_target.x, -to_target.y) } else { (to_target.x, to_target.y) };
            let desired_yaw = actor_facing_yaw_rad(dx, dy, actor.is_creature);
            let turn_rate = if actor.is_creature { 8.5 } else { 9.5 };
            rt.yaw_rad = slerp_yaw_rad(rt.yaw_rad, desired_yaw, dt * turn_rate);
        }
        let leg_mult = rpg.gmst.leg_speed(&rt.limb_conditions);
        let speed_mult = env
            .esm
            .and_then(|e| e.actor_base_profile(actor.base_id))
            .map(|p| p.stats.speed_mult as f32 / 100.0)
            .unwrap_or(1.0);

        let move_step = |rt: &mut ActorRuntime, dir: Vec3, spd: f32| {
            let mlen = dir.length();
            if waiting || mlen <= 1e-3 || spd <= 0.0 {
                return;
            }
            let step = spd * dt;
            let nxt = Vec3::new(rt.pos.x + dir.x / mlen * step, rt.pos.y + dir.y / mlen * step, rt.pos.z);
            let res = collider.resolve_capsule_horizontal(nxt, cap_r, cap_h, 28.0);
            let gz = collider
                .ground_height_below(res.x, res.y, rt.pos.z + 48.0, 240.0)
                .map(|(z, _)| z)
                .or_else(|| collider.terrain().sample(res.x, res.y))
                .unwrap_or(rt.pos.z);
            rt.pos = Vec3::new(res.x, res.y, gz);
            rt.update_aabb(actor);
        };

        if fleeing {
            rt.state = ActorAiState::Chase;
            if horiz_dist > 1e-3 {
                let away = Vec3::new(-to_target.x / horiz_dist, -to_target.y / horiz_dist, 0.0);
                move_step(rt, away, CHASE_SPEED * leg_mult * speed_mult);
            }
            continue;
        }

        if rt.attack_cooldown <= 0.0 {
            rt.cover_goal = None;
        }
        if let Some(goal) = rt.cover_goal {
            let offset = goal.sub(rt.pos);
            let spd = (CHASE_SPEED * leg_mult * speed_mult).min(offset.length() / dt);
            move_step(rt, offset, spd);
            rt.state = ActorAiState::Chase;
            continue;
        }
        if !visible {
            // Move only to the last known location. Do not track the target through cover.
            rt.state = ActorAiState::Chase;
            let spd = (CHASE_SPEED * leg_mult * speed_mult).min(horiz_dist / dt);
            move_step(rt, Vec3::new(to_target.x, to_target.y, 0.0), spd);
            continue;
        }
        let weapon = profile.weapon_id.and_then(|id| esm.and_then(|e| e.weapons.get(&id)));
        let ranged = weapon.map(|w| !w.is_melee()).unwrap_or(false);

        if ranged {
            let weap = weapon.expect("ranged implies weapon");
            let csty = rt
                .combat_style_override
                .and_then(|cid| esm.and_then(|e| e.combat_styles.get(&cid)))
                .or_else(|| esm.and_then(|e| e.resolve_actor_combat_style(actor.base_id, actor.is_creature)));
            let strafe_mult = csty.map(|c| c.strafe_mult.max(0.0)).unwrap_or(0.0);
            let (min_range, max_range) = if weap.combat.parsed && weap.combat.max_range > 0.0 {
                (weap.combat.min_range, weap.combat.max_range)
            } else {
                (LEGACY_PACK_RANGED_MIN, LEGACY_PACK_RANGED_MAX)
            };
            let fire_range = max_range * abs_range_mult;
            let preferred = csty.map_or(1.0, |c| c.ranged_mult.max(0.0));
            let max_range = (max_range * preferred).min(fire_range);
            let min_range = (min_range * preferred).min(max_range);

            let (mfx, mfy) = actor_forward_xy(rt.yaw_rad, actor.is_creature);
            let muzzle = Vec3::new(
                rt.pos.x + mfx * 24.0,
                rt.pos.y + mfy * 24.0,
                rt.pos.z + (actor.local_height * 0.76).max(40.0),
            );
            let aim_pt = Vec3::new(target_pos.x, target_pos.y, target_pos.z + target_height * 0.6);
            let shot_vec = aim_pt.sub(muzzle);
            let shot_dist = shot_vec.length().max(1.0);
            let shot_dir = shot_vec.scale(1.0 / shot_dist);
            let has_los = has_los(collider, eye, muzzle) && has_los(collider, muzzle, aim_pt);

            let mut move_dir = Vec3::ZERO;
            if directed {
                if !has_los || target_dist > fire_range {
                    rt.weapon_order = None;
                    continue;
                }
                rt.state = ActorAiState::Attack;
            } else if horiz_dist > max_range || !has_los {
                if horiz_dist > 1e-3 {
                    move_dir = Vec3::new(to_target.x / horiz_dist, to_target.y / horiz_dist, 0.0);
                }
                rt.state = ActorAiState::Chase;
            } else if horiz_dist < min_range {
                if horiz_dist > 1e-3 {
                    move_dir = Vec3::new(-to_target.x / horiz_dist, -to_target.y / horiz_dist, 0.0);
                }
                rt.state = ActorAiState::Attack;
            } else {
                if horiz_dist > 1e-3 && strafe_mult > 0.0 {
                    let rx = to_target.y / horiz_dist;
                    let ry = -to_target.x / horiz_dist;
                    move_dir = Vec3::new(rx * rt.strafe_dir * strafe_mult, ry * rt.strafe_dir * strafe_mult, 0.0);
                }
                rt.state = ActorAiState::Attack;
            }
            let spd = if rt.state == ActorAiState::Chase { CHASE_SPEED * 0.92 }
                else { CHASE_SPEED * 0.5 * move_dir.length() };
            move_step(rt, move_dir, spd * leg_mult * speed_mult);

            if has_los && target_dist <= fire_range && rt.attack_cooldown <= 0.0 {
                rt.state = ActorAiState::Attack;
                if let Some(order) = rt.weapon_order.as_mut() {
                    order.num_shots -= 1;
                    if order.num_shots == 0 { rt.weapon_order = None; }
                    rpg.push_noise_event(muzzle, actor.form_id, 80., 3.);
                }
                if let Some(index) = esm.filter(|index| crate::script::has_fire_event(index, weap.form_id)) {
                    events.scripted_shots.push((actor.form_id, weap.form_id));
                    if crate::combat::is_scripted_device(index, weap) {
                        rt.attack_cooldown = crate::combat::refire_interval(weap);
                        continue;
                    }
                }
                let arm_cond = rt.limb_conditions[Limb::LeftArm.index()].min(rt.limb_conditions[Limb::RightArm.index()]);
                let penalty = esm.map_or(0.0, |e| crate::combat::requirement_penalty(e, weap, profile.special[0], profile.weapon_skill));
                let spread = crate::combat::weapon_spread_deg(esm, weap, profile.weapon_skill, arm_cond) * (1.0 + penalty);
                let per_proj = crate::combat::npc_weapon_projectile_damage(env.esm, weap, &profile);
                let pellets = esm.map_or(1, |e| crate::combat::projectile_count(e, weap, e.resolve_weapon_ammo(weap)));
                let mut tracer_end = aim_pt;
                let mut any_hit = false;
                for _ in 0..pellets {
                    let (u1, u2) = (env.next_unit(), env.next_unit());
                    let dir = crate::combat::perturb_dir(shot_dir, spread, u1, u2);
                    let max_t = fire_range;
                    let wall = collider.raycast_distance(muzzle, dir, max_t).unwrap_or(max_t);
                    let hit_t = match target {
                        AiTarget::Player => crate::combat::ray_capsule(
                            muzzle,
                            dir,
                            wall,
                            player_foot_pos,
                            crate::physics::PLAYER_RADIUS,
                            player_height,
                        ),
                        AiTarget::Actor(j) => snap[j].bounds.intersects_ray(muzzle, dir, wall),
                    };
                    match hit_t {
                        Some(t) => {
                            any_hit = true;
                            let hp = muzzle.add(dir.scale(t));
                            tracer_end = hp;
                            match target {
                                AiTarget::Player => {
                                    let pa = runtimes_snapshot_aabb(player_foot_pos, player_height);
                                    // Player assumed to face the shooter for left/right resolution.
                                    let face_yaw = actor_facing_yaw_rad(-dir.x, -dir.y, false);
                                    let limb = resolve_hit_limb(hp, pa, face_yaw, false);
                                    let mult = esm.map_or(1.0, |e| bptd_part_stats(e, 7, false, limb).0);
                                    let dmg = crate::combat::mitigate_dt(env.esm, per_proj, player_dt) * mult;
                                    events.player_damage_taken += dmg;
                                    events.attacker_name = Some(actor.name.clone());
                                    events.player_hits.push(PlayerHitEvent {
                                        damage: dmg, limb, attacker_idx: i, weapon_id: Some(weap.form_id),
                                        hit_point: hp, limb_mult: weap.combat.limb_damage_mult,
                                    });
                                }
                                AiTarget::Actor(j) => {
                                    let limb = resolve_hit_limb(hp, snap[j].bounds, snap[j].yaw, actors[j].is_creature);
                                    actor_damage_queue.push((j, per_proj, i, limb));
                                }
                            }
                        }
                        None => {
                            tracer_end = muzzle.add(dir.scale(wall.min(fire_range)));
                        }
                    }
                }
                events.tracers.push(TracerEvent {
                    start: muzzle,
                    end: tracer_end,
                    color: if profile.is_teammate { [1.0, 0.88, 0.38] } else { [1.0, 0.36, 0.16] },
                    shooter_idx: i,
                    hit_player: any_hit && matches!(target, AiTarget::Player),
                    ordered_weapon: directed.then_some(weap.form_id),
                });
                let cost = crate::combat::rounds_per_attack(weap) as u16;
                rt.shots_fired = rt.shots_fired.saturating_add(cost);
                let mut cd = crate::combat::refire_interval(weap);
                if let Some(style) = csty {
                    rt.strafe_dir = if env.next_unit() * 100.0 < style.dodge_chance as f32 {
                        if env.next_unit() * 100.0 < style.lr_chance as f32 {
                            -1.0
                        } else {
                            1.0
                        }
                    } else {
                        0.0
                    };
                }
                if weap.clip_size > 0 && rt.shots_fired.saturating_add(cost) > weap.clip_size as u16 {
                    rt.shots_fired = 0;
                    let reload = weap.combat.anim_reload_time;
                    cd += reload;
                    if let Some(style) =
                        csty.filter(|s| !waiting && reload > 0.0 && env.next_unit() * 100.0 < s.take_cover_chance)
                    {
                        let radius = style
                            .cover_search_radius
                            .min(CHASE_SPEED * speed_mult * leg_mult * reload);
                        let side = if rt.strafe_dir < 0.0 { -1.0 } else { 1.0 };
                        rt.cover_goal = crate::combat::reload_cover(collider, eye, aim_pt, radius, side)
                            .map(|offset| rt.pos.add(offset));
                    }
                }
                rt.attack_cooldown = cd;
            }
        } else {
            let reach = crate::combat::melee_reach(weapon)
                + cap_r.max(0.0) * if actor.is_creature { 1.0 } else { 0.0 };
            if target_dist <= reach && has_los(collider, eye, target_pos.add(Vec3::Z.scale(target_height * 0.6))) {
                rt.state = ActorAiState::Attack;
                if rt.attack_cooldown <= 0.0 {
                    let raw = if let Some(w) = weapon {
                        crate::combat::npc_weapon_projectile_damage(env.esm, w, &profile)
                    } else if actor.is_creature {
                        actor.attack_damage
                    } else {
                        crate::combat::unarmed_damage(env.esm, profile.unarmed_skill)
                    };
                    match target {
                        AiTarget::Player => {
                            let dmg = crate::combat::mitigate_dt(env.esm, raw, player_dt);
                            events.player_damage_taken += dmg;
                            events.attacker_name = Some(actor.name.clone());
                            events.player_hits.push(PlayerHitEvent {
                                damage: dmg,
                                limb: Limb::Torso,
                                attacker_idx: i,
                                weapon_id: weapon.map(|w| w.form_id),
                                hit_point: player_foot_pos.add(Vec3::Z.scale(player_height * 0.6)),
                                limb_mult: weapon.map_or(1.0, |w| w.combat.limb_damage_mult),
                            });
                        }
                        AiTarget::Actor(j) => actor_damage_queue.push((j, raw, i, Limb::Torso)),
                    }
                    rt.attack_cooldown = weapon
                        .map(crate::combat::refire_interval)
                        .unwrap_or(crate::combat::UNARMED_ATTACK_INTERVAL);
                }
            } else {
                rt.state = ActorAiState::Chase;
                if horiz_dist > 1e-3 {
                    let step_cap = (horiz_dist - reach * 0.75).max(0.0);
                    let spd = (CHASE_SPEED * leg_mult * speed_mult).min(step_cap / dt);
                    move_step(rt, Vec3::new(to_target.x / horiz_dist, to_target.y / horiz_dist, 0.0), spd);
                }
            }
        }
    }

    for (tgt_idx, raw_dmg, attacker_idx, limb) in actor_damage_queue {
        if tgt_idx >= n {
            continue;
        }
        let tgt_actor = &actors[tgt_idx];
        let attacker_ref = actors[attacker_idx].form_id;
        let tgt_rt = &mut runtimes[tgt_idx];
        if !tgt_rt.is_alive_active() || tgt_rt.unconscious_timer > 0.0 {
            continue;
        }
        let (part_mult, part_hpct) = env.esm.map(|e| bptd_part_stats(e, tgt_actor.base_id, tgt_actor.is_creature, limb))
            .unwrap_or_else(|| crate::layer3::default_part_stats(limb));
        let dmg = crate::combat::mitigate_dt(env.esm, raw_dmg, tgt_actor.dt) * part_mult;
        let weapon = env.profiles[attacker_idx].weapon_id.and_then(|id| esm?.weapons.get(&id));
        let limb_mult = weapon.map_or(1.0, |w| w.combat.limb_damage_mult);
        // The queue is in firing order. Pellets from one attack are adjacent
        // and damage each limb separately, but produce one OnHit per victim.
        if !events.npc_hits.last().is_some_and(|hit| {
            hit.attacker_ref_id == attacker_ref && hit.victim_ref_id == tgt_actor.form_id
        }) {
            events.npc_hits.push(NpcHitEvent {
                victim_ref_id: tgt_actor.form_id, victim_base_id: tgt_actor.base_id,
                attacker_ref_id: attacker_ref, weapon_id: weapon.map(|w| w.form_id), limb,
            });
        }
        let _ = apply_limb_damage(&mut tgt_rt.limb_conditions, limb, dmg, tgt_rt.max_hp, part_hpct, limb_mult);
        tgt_rt.hp = (tgt_rt.hp - dmg).max(0.0);
        tgt_rt.hurt_flash = 1.0;
        tgt_rt.flinch_timer = 0.30;
        // Retaliate against the attacker.
        tgt_rt.combat_target = Some(attacker_ref);
        tgt_rt.automatic_target = false;
        if tgt_rt.hp <= 0.0 {
            match crate::combat::apply_lethal(env.esm, rpg, tgt_actor, tgt_rt, attacker_ref) {
                crate::combat::LethalOutcome::Killed(_) => {
                    events.npc_kills.push((tgt_idx, tgt_actor.form_id, tgt_actor.name.clone()));
                }
                crate::combat::LethalOutcome::Unconscious => {
                    events.knocked_out.push((tgt_idx, tgt_actor.form_id));
                }
                crate::combat::LethalOutcome::Ignored => {}
            }
        }
    }

    events
}

fn runtimes_snapshot_aabb(foot: Vec3, height: f32) -> Aabb {
    Aabb {
        min: Vec3::new(foot.x - 22.0, foot.y - 22.0, foot.z),
        max: Vec3::new(foot.x + 22.0, foot.y + 22.0, foot.z + height.max(40.0)),
    }
}

#[derive(Clone, Debug)]
pub struct ShotHit {
    pub actor_idx: usize,
    pub actor_name: String,
    pub damage: f32,
    pub headshot: bool,
    pub limb: Limb,
    pub crippled_limb: bool,
    pub sneak_crit: bool,
    pub critical: bool,
    pub hit_point: Vec3,
    pub killed: bool,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
    /// Milestone M11: `BPTD::BPND` dismemberment/gore outcome triggered on lethal hit.
    pub dismemberment: DismemberOutcome,
}

#[derive(Clone, Debug)]
pub enum ShotOutcome {
    Actor(ShotHit),
    Bottle {
        bottle_ref_id: u32,
        hit_point: Vec3,
        toast: String,
    },
    /// No actor or bottle was hit. A solid surface may still own a script.
    Miss {
        end_point: Vec3,
        surface: Option<crate::physics::SurfaceHit>,
        damage: f32,
    },
}

/// Perform a hitscan weapon shot (or melee strike) from `origin` along unit `dir`.
/// Bullets stop on walls/rocks/terrain via `scene.collider.raycast_distance`.
#[allow(clippy::too_many_arguments)]
pub fn fire_hitscan_shot(
    origin: Vec3,
    dir: Vec3,
    base_dmg: f32,
    max_range: f32,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> Option<ShotHit> {
    match fire_hitscan_shot_ex(origin, dir, base_dmg, max_range, false, scene, runtimes, rpg) {
        ShotOutcome::Actor(hit) => Some(hit),
        _ => None,
    }
}

/// Extended hitscan shot supporting 2× Sneak Attack Criticals and shootable target bottles!
#[allow(clippy::too_many_arguments)]
pub fn fire_hitscan_shot_ex(
    origin: Vec3,
    dir: Vec3,
    base_dmg: f32,
    max_range: f32,
    sneak_crit: bool,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> ShotOutcome {
    fire_hitscan_shot_with_esm(origin, dir, base_dmg, max_range, sneak_crit, None, scene, runtimes, rpg)
}

/// Full Layer-3 hitscan shot resolving real `BPTD` body-part multipliers, 6-limb crippling,
/// weapon condition wear & `GMST` damage scaling, and `GmstRules` sneak-critical multiplier!
#[allow(clippy::too_many_arguments)]
pub fn fire_hitscan_shot_with_esm(
    origin: Vec3,
    dir: Vec3,
    base_dmg: f32,
    max_range: f32,
    sneak_crit: bool,
    esm: Option<&EsmIndex>,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> ShotOutcome {
    // Compatibility entry point for callers supplying a single pre-scaled shot.
    let mut base = base_dmg;
    if let Some((e, wid)) = esm.zip(rpg.equipped_weapon) {
        let melee = e.weapons.get(&wid).is_some_and(|w| w.is_melee());
        base *= rpg.gmst.weapon_condition_damage_mult(rpg.item_condition(wid), melee);
        degrade_weapon_condition(e, rpg, wid);
    }
    let shot = crate::combat::ShotDamage::single(esm, rpg, rpg.equipped_weapon, base, sneak_crit);
    fire_hitscan_projectile(origin, dir, shot, max_range, esm, scene, runtimes, rpg)
}

/// Emit one paid attack. Direct fire reports one script/UI event per victim, even for buckshot.
#[allow(clippy::too_many_arguments)]
pub fn fire_player_volley(
    attack: crate::combat::PlayerAttack,
    origin: Vec3,
    forward: Vec3,
    sneak: bool,
    esm: &EsmIndex,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
    projectiles: &mut Vec<crate::layer3::ActiveProjectile>,
) -> Vec<(Vec3, ShotOutcome)> {
    let live = attack.weapon.and_then(|id| crate::layer3::live_projectile_for_weapon(esm, id));
    let mut events = Vec::new();
    for _ in 0..attack.pellets {
        let dir = attack.direction(forward, rpg);
        let damage = attack.roll_damage(esm, rpg, sneak, false);
        if let Some(proj) = live {
            let mut p = crate::layer3::spawn_projectile_from_esm(
                esm, proj, attack.weapon, origin, dir, damage.base, sneak, true, None,
            );
            p.vel = p.vel.scale(attack.speed_mult);
            p.shot = Some(damage);
            projectiles.push(p);
            continue;
        }
        let range = if attack.melee {
            crate::combat::melee_ray_range(attack.range, dir.z)
        } else {
            attack.range
        };
        let outcome = fire_hitscan_projectile(origin, dir, damage, range, Some(esm), scene, runtimes, rpg);
        if let ShotOutcome::Actor(ref hit) = outcome {
            if let Some((_, ShotOutcome::Actor(prev))) = events.iter_mut().find(|(_, ev)| {
                matches!(ev, ShotOutcome::Actor(h) if h.actor_idx == hit.actor_idx)
            }) {
                prev.damage += hit.damage;
                prev.critical |= hit.critical;
                prev.headshot |= hit.headshot;
                if hit.crippled_limb {
                    prev.crippled_limb = true;
                    prev.limb = hit.limb;
                }
                if hit.killed {
                    prev.killed = true;
                    prev.dismemberment = hit.dismemberment.clone();
                    prev.xp_awarded = hit.xp_awarded;
                    prev.level_up_toast = hit.level_up_toast.clone();
                }
                continue;
            }
        }
        events.push((dir, outcome));
    }
    events
}

/// Fire one already-rolled pellet. Inventory and weapon condition belong to the trigger pull.
#[allow(clippy::too_many_arguments)]
pub fn fire_hitscan_projectile(
    origin: Vec3,
    dir: Vec3,
    shot: crate::combat::ShotDamage,
    max_range: f32,
    esm: Option<&EsmIndex>,
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    rpg: &mut RpgState,
) -> ShotOutcome {
    let surface = scene.collider.raycast_surface(origin, dir, max_range);
    let wall_dist = surface.map_or(max_range, |hit| hit.distance);

    let mut best_actor: Option<(usize, f32)> = None;
    for (idx, rt) in runtimes.iter().enumerate() {
        if !rt.is_alive_active() || rt.unconscious_timer > 0.0 {
            continue;
        }
        if let Some(t) = rt.world_aabb.expanded(4.0).intersects_ray(origin, dir, wall_dist) {
            if best_actor.map(|(_, bt)| t < bt).unwrap_or(true) {
                best_actor = Some((idx, t));
            }
        }
    }

    let mut best_bottle: Option<(usize, f32)> = None;
    for (idx, b) in scene.target_bottles.iter().enumerate() {
        if rpg.destroyed_refs.contains(&b.form_id)
            || esm.is_some_and(|e| !rpg.is_ref_enabled(e, b.form_id))
        {
            continue;
        }
        if let Some(t) = b.aabb.expanded(6.0).intersects_ray(origin, dir, wall_dist) {
            if best_bottle.map(|(_, bt)| t < bt).unwrap_or(true) {
                best_bottle = Some((idx, t));
            }
        }
    }

    if let Some((bidx, bt)) = best_bottle {
        if best_actor.map(|(_, at)| bt < at).unwrap_or(true) {
            let bottle = &scene.target_bottles[bidx];
            let hit_point = origin.add(dir.scale(bt));
            let toast = rpg
                .on_bottle_shattered(bottle.form_id)
                .unwrap_or_else(|| "Bottle Shattered!".to_string());
            return ShotOutcome::Bottle {
                bottle_ref_id: bottle.form_id,
                hit_point,
                toast,
            };
        }
    }

    let Some((actor_idx, hit_t)) = best_actor else {
        return ShotOutcome::Miss {
            end_point: surface.map_or_else(|| origin.add(dir.scale(max_range)), |hit| hit.point),
            surface,
            damage: shot.base,
        };
    };
    let actor = &scene.actors[actor_idx];
    let rt = &mut runtimes[actor_idx];

    let hit_point = origin.add(dir.scale(hit_t));
    let limb = resolve_hit_limb(hit_point, rt.world_aabb, rt.yaw_rad, actor.is_creature);
    ShotOutcome::Actor(apply_player_hit(esm, rpg, actor_idx, actor, rt, hit_point, limb, shot))
}

/// Single actor impact path shared by VATS, hitscan and simulated projectiles.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_player_hit(
    esm: Option<&EsmIndex>,
    rpg: &mut RpgState,
    actor_idx: usize,
    actor: &ActorInstance,
    rt: &mut ActorRuntime,
    hit_point: Vec3,
    limb: Limb,
    shot: crate::combat::ShotDamage,
) -> ShotHit {
    let headshot = limb == Limb::Head;

    let (bptd_mult, bptd_hpct) = esm.map(|e| bptd_part_stats(e, actor.base_id, actor.is_creature, limb))
        .unwrap_or_else(|| crate::layer3::default_part_stats(limb));

    let dmg = shot.resolve(esm, actor.dt, bptd_mult);
    let crippled_limb = apply_limb_damage(&mut rt.limb_conditions, limb, dmg, rt.max_hp, bptd_hpct, shot.limb_mult);
    rt.hp = (rt.hp - dmg).max(0.0);
    if !crate::combat::is_player_side(rpg, actor.form_id) && !rt.following_player {
        rt.combat_target = Some(crate::script::PLAYER_REF_ID);
        rt.automatic_target = false;
        rt.hostile = true;
    }
    rt.hurt_flash = 1.0;
    rt.flinch_timer = 0.34;
    if crippled_limb && matches!(limb, Limb::LeftLeg | Limb::RightLeg) && rt.hp > 0.0 {
        rt.attack_cooldown = rt.attack_cooldown.max(2.0);
    }

    let mut killed = false;
    let mut xp_awarded = 0;
    let mut level_up_toast = None;
    let quest_toast = None;
    let mut dismemberment = DismemberOutcome::None;

    if rt.hp <= 0.0 && rt.unconscious_timer <= 0.0 {
        match crate::combat::apply_lethal(esm, rpg, actor, rt, crate::script::PLAYER_REF_ID) {
            crate::combat::LethalOutcome::Killed(ev) => {
                killed = true;
                xp_awarded = ev.xp_awarded;
                level_up_toast = ev.level_up_toast;
            }
            crate::combat::LethalOutcome::Unconscious | crate::combat::LethalOutcome::Ignored => {}
        }
        if killed {
            if let Some(esm_ref) = esm {
                let mut rng_seed = (actor.form_id as u64)
                    .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    ^ (dmg.to_bits() as u64)
                    ^ ((rpg.xp as u64) << 17);
                dismemberment = resolve_dismemberment(
                    esm_ref,
                    rpg,
                    actor.base_id,
                    actor.is_creature,
                    actor.max_hp,
                    limb,
                    dmg,
                    shot.critical || headshot,
                    false,
                    &mut rng_seed,
                );
                apply_dismemberment_to_actor(rpg, rt, actor.form_id, &dismemberment);
            }
        }
    }

    ShotHit {
        actor_idx,
        actor_name: actor.name.clone(),
        damage: dmg,
        headshot,
        limb,
        crippled_limb,
        sneak_crit: shot.sneak,
        critical: shot.critical,
        hit_point,
        killed,
        xp_awarded,
        level_up_toast,
        quest_toast,
        dismemberment,
    }
}

/// Apply a resolved [`DismemberOutcome`] to both live `ActorRuntime::dismembered_mask` and
/// persistent `RpgState::dismembered_actors`.
pub fn apply_dismemberment_to_actor(
    rpg: &mut RpgState,
    rt: &mut ActorRuntime,
    actor_ref_id: u32,
    outcome: &DismemberOutcome,
) {
    let bits = outcome.limb_mask_bits();
    if bits == 0 || rpg.gore_disabled {
        return;
    }
    rt.dismembered_mask |= bits;
    rpg.dismembered_actors
        .entry(actor_ref_id)
        .and_modify(|m| *m |= bits)
        .or_insert(bits);
}

/// Compute effective leveled-list (`LVLN`/`LVLC`/`LVLI`) encounter level clamped against an
/// optional `ECZN` Encounter Zone's `min_level` (honoring `ECZN_FLAG_MATCH_PC_BELOW_MIN`).
pub fn effective_encounter_level(
    esm: &EsmIndex,
    encounter_zone_id: Option<u32>,
    player_level: u32,
) -> u32 {
    let base = player_level.max(1);
    let Some(eczn_id) = encounter_zone_id else {
        return base;
    };
    let Some(eczn) = esm.encounter_zones.get(&eczn_id) else {
        return base;
    };
    if eczn.min_level <= 0 || eczn.match_pc_below_min() {
        return base;
    }
    base.max(eczn.min_level as u32)
}

/// Summary returned by [`evaluate_cell_respawn`] / [`evaluate_scene_cell_respawn`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellRespawnReport {
    pub cell_form_id: u32,
    pub respawned: bool,
    pub was_cleared: bool,
    pub elapsed_hours: f64,
    pub threshold_hours: f64,
    pub containers_reset: Vec<u32>,
    pub actors_respawned: Vec<u32>,
    pub locks_reset: Vec<u32>,
}

/// Returns `true` when the given `NPC_` / `CREA` base record carries `ACBS` bit `0x08` (`Respawn`)
/// and is not flagged `Essential` (`0x02`).
pub fn is_actor_base_respawnable(esm: &EsmIndex, base_id: u32, is_creature: bool) -> bool {
    if is_creature {
        esm.creatures
            .get(&base_id)
            .map(|c| c.respawns() && !c.is_essential())
            .unwrap_or(false)
    } else {
        esm.npcs
            .get(&base_id)
            .map(|n| n.respawns() && !n.is_essential())
            .unwrap_or(false)
    }
}

/// Synchronize `ActorRuntime` active/inactive visibility against `rpg.is_ref_enabled(esm, a.form_id)`.
/// Dead actors remain `Dead`; disabled living actors become `Inactive` (non-combat, non-interactive);
/// newly enabled actors transition from `Inactive` back to `Idle` (or `Follow` if a teammate).
pub fn sync_actor_list_enable_states(
    actors: &[ActorInstance],
    esm: &EsmIndex,
    rpg: &RpgState,
    runtimes: &mut [ActorRuntime],
) {
    for (a, rt) in actors.iter().zip(runtimes.iter_mut()) {
        if rt.state == ActorAiState::Dead || rpg.dead_actors.contains(&a.form_id) {
            continue;
        }
        rt.following_player = rpg.follows_player(a.form_id) && rt.unconscious_timer <= 0.0;
        let enabled = rpg.is_ref_enabled(esm, a.form_id);
        if !enabled {
            rt.state = ActorAiState::Inactive;
            rt.hostile = false;
        } else if rt.state == ActorAiState::Inactive {
            rt.state = if rt.following_player {
                ActorAiState::Follow
            } else {
                ActorAiState::Idle
            };
            rt.update_aabb_public(a);
        }
    }
}

/// Convenience wrapper over [`sync_actor_list_enable_states`] for a `Scene`.
pub fn sync_actor_enable_states(
    scene: &Scene,
    esm: &EsmIndex,
    rpg: &RpgState,
    runtimes: &mut [ActorRuntime],
) {
    sync_actor_list_enable_states(&scene.actors, esm, rpg, runtimes);
    // Enabling another object in the same cell must not bring a departed actor back.
    for (actor, rt) in scene.actors.iter().zip(runtimes.iter_mut()) {
        if rpg.world_actors.actor_presence_in_scene(actor.form_id, scene, esm) == Some(false) {
            rt.state = ActorAiState::Inactive;
            rt.hostile = false;
        }
    }
}

/// Evaluate generic Bethesda `GMST` cell respawn (`iHoursToRespawnCell` / `iHoursToRespawnCellCleared`)
/// when entering `cell_form_id` at cumulative in-game time `total_hours`.
///
/// - Non-respawning safe player containers (`CONT` `DATA` bit `0x02` clear) are never reset.
/// - Unique / non-respawning / essential actors (`ACBS` bit `0x08` clear or `0x02` set) never respawn.
/// - Quest-disabled refs (`!rpg.is_ref_enabled`) are never reset or resurrected.
pub fn evaluate_cell_respawn(
    esm: &EsmIndex,
    rules: &GmstRules,
    rpg: &mut RpgState,
    cell_form_id: u32,
    total_hours: f64,
) -> CellRespawnReport {
    let mut report = CellRespawnReport {
        cell_form_id,
        ..CellRespawnReport::default()
    };
    if cell_form_id == 0 || !total_hours.is_finite() {
        return report;
    }
    // Milestone M11: Enforce `ECZN` Encounter Zone `NeverResets` (`0x01`) flag.
    let cell_eczn_id = esm
        .interior_cells
        .iter()
        .chain(esm.worlds.iter().flat_map(|w| w.cells.iter()))
        .find(|c| c.form_id == cell_form_id)
        .and_then(|c| c.encounter_zone_id);
    if let Some(eczn) = cell_eczn_id.and_then(|id| esm.encounter_zones.get(&id)) {
        if eczn.never_resets() {
            rpg.cell_last_visited_hours.insert(cell_form_id, total_hours);
            return report;
        }
    }
    let prev = rpg.cell_last_visited_hours.insert(cell_form_id, total_hours);
    let Some(prev_hours) = prev else {
        return report;
    };
    let elapsed = (total_hours - prev_hours).max(0.0);
    let was_cleared = rpg.cell_cleared_hours.contains_key(&cell_form_id);
    let threshold = if was_cleared {
        rules.hours_to_respawn_cell_cleared.max(1) as f64
    } else {
        rules.hours_to_respawn_cell.max(1) as f64
    };
    report.elapsed_hours = elapsed;
    report.was_cleared = was_cleared;
    report.threshold_hours = threshold;
    if elapsed < threshold {
        return report;
    }

    report.respawned = true;
    rpg.cell_cleared_hours.remove(&cell_form_id);

    let mut reset_conts: Vec<u32> = Vec::new();
    for (&cont_ref_id, &(cid, base_id, _)) in &rpg.looted_containers {
        if cid != cell_form_id {
            continue;
        }
        let respawns = esm
            .containers
            .get(&base_id)
            .map(|c| c.respawns())
            .unwrap_or(false);
        if respawns && rpg.is_ref_enabled(esm, cont_ref_id) {
            reset_conts.push(cont_ref_id);
        }
    }
    reset_conts.sort_unstable();
    for cont_ref_id in reset_conts {
        rpg.looted_containers.remove(&cont_ref_id);
        rpg.container_contents.remove(&cont_ref_id);
        report.containers_reset.push(cont_ref_id);
        let is_quest_obj = rpg
            .quest_object_overrides
            .get(&cont_ref_id)
            .copied()
            .unwrap_or(false);
        if !is_quest_obj && rpg.unlocked_refs.remove(&cont_ref_id) {
            report.locks_reset.push(cont_ref_id);
        }
    }

    let mut reset_actors: Vec<u32> = Vec::new();
    for (&actor_ref_id, &(cid, base_id, is_crea, _)) in &rpg.dead_respawnable_actors {
        if cid != cell_form_id {
            continue;
        }
        if is_actor_base_respawnable(esm, base_id, is_crea) && rpg.is_ref_enabled(esm, actor_ref_id) {
            reset_actors.push(actor_ref_id);
        }
    }
    reset_actors.sort_unstable();
    for actor_ref_id in reset_actors {
        rpg.dead_respawnable_actors.remove(&actor_ref_id);
        rpg.dead_actors.remove(&actor_ref_id);
        rpg.actor_loot.remove(&actor_ref_id);
        rpg.ash_piles.remove(&actor_ref_id);
        rpg.actor_killers.remove(&actor_ref_id);
        rpg.actor_knocked_states.remove(&actor_ref_id);
        if let Some(pl) = rpg.world_actors.placements.get_mut(&actor_ref_id) {
            pl.is_dead = false;
            pl.hp = 0.0;
        }
        report.actors_respawned.push(actor_ref_id);
    }

    report
}

/// Evaluate cell respawn for an opened `Scene`, also sweeping any respawning containers/actors
/// currently present in `scene` whose state sits directly in `container_contents` / `dead_actors`.
pub fn evaluate_scene_cell_respawn(
    scene: &Scene,
    esm: &EsmIndex,
    rules: &GmstRules,
    rpg: &mut RpgState,
    total_hours: f64,
) -> CellRespawnReport {
    let Some(cell_form_id) = scene.cell_form_id else {
        return CellRespawnReport::default();
    };
    let mut report = evaluate_cell_respawn(esm, rules, rpg, cell_form_id, total_hours);
    if !report.respawned {
        return report;
    }
    for cont in &scene.containers {
        if report.containers_reset.contains(&cont.form_id) {
            continue;
        }
        let respawns = esm
            .containers
            .get(&cont.base_id)
            .map(|c| c.respawns())
            .unwrap_or(false);
        if respawns
            && rpg.container_contents.contains_key(&cont.form_id)
            && rpg.is_ref_enabled(esm, cont.form_id)
        {
            rpg.container_contents.remove(&cont.form_id);
            report.containers_reset.push(cont.form_id);
            let is_quest_obj = rpg
                .quest_object_overrides
                .get(&cont.form_id)
                .copied()
                .unwrap_or(false);
            if !is_quest_obj && rpg.unlocked_refs.remove(&cont.form_id) {
                report.locks_reset.push(cont.form_id);
            }
        }
    }
    for actor in &scene.actors {
        if report.actors_respawned.contains(&actor.form_id) {
            continue;
        }
        if rpg.dead_actors.contains(&actor.form_id)
            && is_actor_base_respawnable(esm, actor.base_id, actor.is_creature)
            && rpg.is_ref_enabled(esm, actor.form_id)
        {
            rpg.dead_actors.remove(&actor.form_id);
            rpg.actor_loot.remove(&actor.form_id);
            rpg.ash_piles.remove(&actor.form_id);
            rpg.actor_killers.remove(&actor.form_id);
            rpg.actor_knocked_states.remove(&actor.form_id);
            if let Some(pl) = rpg.world_actors.placements.get_mut(&actor.form_id) {
                pl.is_dead = false;
                pl.hp = 0.0;
            }
            report.actors_respawned.push(actor.form_id);
        }
    }
    report
}

#[cfg(test)]
pub(crate) use tests::test_dialogue_esm;

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn test_dialogue_esm(db: openbryo_formats::esm::DialogueDatabase) -> EsmIndex {
        EsmIndex::from_parts(
            Default::default(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
            HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
            HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
            HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
            HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(),
            vec![], vec![], HashMap::new(), None, Some(db),
        )
    }

    #[test]
    fn only_an_accepted_opener_marks_its_speaker_as_met() {
        use openbryo_formats::esm::{Condition, DialogueDatabase, DialogueTopic, CTDA_GET_TALKED_TO_PC};
        let mut db = DialogueDatabase::default();
        db.topics.insert(700, DialogueTopic {
            form_id: 700, edid: "GREETING".into(), full_name: String::new(), dialogue_type: 0, flags: 0,
        });
        for met in [false, true] {
            db.infos.push(DialogueInfo {
                form_id: 801 + u32::from(met), dial_id: 700, quest_id: 0, flags: 0, prev_info_id: None,
                prompt_override: None, responses: vec!["Hello".into()], response_numbers: vec![1],
                response_sound_id: None, conditions: vec![Condition {
                    operator: 0, comp_val: if met { 1. } else { 0. }, func_id: CTDA_GET_TALKED_TO_PC,
                    param1: 0, param2: 0, run_on: 0, reference: 0,
                }],
                linked_topics: vec![], follow_up_infos: vec![], add_topics: vec![], speaker_id: Some(41),
                result_scripts: vec![], end_scripts: vec![],
            });
        }
        db.topic_infos.insert(700, vec![0, 1]);
        db.speaker_infos.insert(41, vec![0, 1]);
        let esm = test_dialogue_esm(db);
        let mut rpg = RpgState::default();
        let open = |r: &mut RpgState, id, base| {
            DialogueSession::start_interactive(&esm, r, id, base, "Test", None, false, None, 12.).0.current_info_id
        };
        let preview = DialogueSession::start(&esm, &rpg, 41, "Test", None, false, None);
        assert_eq!(preview.current_info_id, Some(801));
        assert_eq!(open(&mut rpg, 103, 42), None);
        assert!(rpg.talked_to_npcs.is_empty());
        assert_eq!(open(&mut rpg, 101, 41), Some(801));
        assert_eq!(open(&mut rpg, 101, 41), Some(802));
        assert_eq!(open(&mut rpg, 102, 41), Some(801));
        assert_eq!(rpg.talked_to_npcs, HashSet::from([101, 102]));
    }

    #[test]
    fn shared_choices_keep_topic_prompts_and_run_the_same_reply_once() {
        use openbryo_formats::esm::{Condition, DialogueDatabase, DialogueTopic, SharedInfo,
            CTDA_GET_ITEM_COUNT, INFO_FLAG_SAY_ONCE};
        let mut db = DialogueDatabase::default();
        for (id, name) in [(700, "GREETING"), (701, "Source"), (702, "Ask"), (703, "Again"), (704, "Fallback")] {
            db.topics.insert(id, DialogueTopic {
                form_id: id, edid: name.into(), full_name: name.into(), dialogue_type: 0,
                flags: if id == 702 { 2 } else { 0 },
            });
        }
        let reward = |n| CompiledScript {
            bytecode: vec![0x77, 0x11, 7, 0, 1, 0, b'n', n, 0, 0, 0], refs: vec![],
        };
        let mut reply = DialogueInfo {
            form_id: 801, dial_id: 701, quest_id: 1, flags: INFO_FLAG_SAY_ONCE, prev_info_id: None,
            prompt_override: None, responses: vec!["Reply".into()], response_numbers: vec![3],
            response_sound_id: None, conditions: vec![Condition { operator: 0, comp_val: 1.0,
                func_id: CTDA_GET_ITEM_COUNT, param1: 90, param2: 0, run_on: 1, reference: 0 }],
            linked_topics: vec![], follow_up_infos: vec![], add_topics: vec![], speaker_id: Some(41),
            result_scripts: vec![reward(5)], end_scripts: vec![reward(7)],
        };
        db.infos.push(reply.clone());
        db.topic_infos.insert(701, vec![0]);
        reply.flags = 0;
        reply.conditions.clear();
        reply.result_scripts.clear();
        reply.end_scripts.clear();
        for (id, topic) in [(802, 700), (803, 704)] {
            reply.form_id = id;
            reply.dial_id = topic;
            if topic == 704 { reply.linked_topics = vec![702, 702, 703]; }
            db.topic_infos.insert(topic, vec![db.infos.len()]);
            db.infos.push(reply.clone());
        }
        db.speaker_infos.insert(41, vec![0, 1, 2]);
        let mut esm = test_dialogue_esm(db);
        let link = |id| vec![SharedInfo { quest_id: 1, info_id: id, index: 0 }];
        esm.install_shared_infos([(700, link(803)), (702, link(801)), (703, link(801))].into()).unwrap();
        let mut rpg = RpgState::default();
        rpg.add_item(&esm, 90, 1);
        let mut d = DialogueSession::start(&esm, &rpg, 41, "Test", None, false, None);
        assert_eq!((d.current_info_id, d.current_dial_id), (Some(803), 700));
        assert_eq!(d.current_voice_line(), Some((1, 704, 803, 3)));
        assert_eq!(d.choices.iter().map(|c| (c.dial_id, c.prompt.as_str())).collect::<Vec<_>>(),
            [(702, "Ask"), (703, "Again")]);
        d.current_linked.clear();
        d.rebuild_choices(&esm, &rpg);
        assert_eq!(d.choices[0].dial_id, 702);
        assert!(!d.choices.iter().any(|c| c.dial_id == 703));
        rpg.known_topics.insert(703);
        d.rebuild_choices(&esm, &rpg);
        assert_eq!(d.choices[1].dial_id, 703);
        d.selected = 1;
        let mut stale = d.clone();
        let mut preview = d.clone();
        preview.choose_selected(&esm, &rpg);
        assert_eq!((preview.current_dial_id, preview.current_info_id), (703, Some(801)));
        let begin = d.choose_selected_with_scripts(&esm, &mut rpg, 12.0);
        assert_eq!(begin.script_report.xp_awarded, 5);
        assert_eq!(d.current_dial_id, 703);
        assert!(d.visited_dials.contains(&703));
        assert_eq!(d.current_voice_line(), Some((1, 701, 801, 3)));
        assert!(d.choices.iter().all(|c| c.info_form_id != Some(801)));
        assert_eq!(stale.choose_selected_with_scripts(&esm, &mut rpg, 12.0).script_report.xp_awarded, 0);
        assert_eq!(d.flush_end_scripts(&esm, &mut rpg, 12.0).xp_awarded, 7);
        assert_eq!(d.flush_end_scripts(&esm, &mut rpg, 12.0).xp_awarded, 0);
        rpg.said_infos.clear();
        rpg.remove_item(90, 1);
        d.rebuild_choices(&esm, &rpg);
        assert!(d.choices.iter().all(|c| c.info_form_id != Some(801)));
        assert_eq!(rpg.xp, 12);
    }

    #[test]
    fn unlocked_topic_stays_selectable_after_five_other_choices() {
        use openbryo_formats::esm::{DialogueDatabase, DialogueTopic};
        let mut db = DialogueDatabase::default();
        let speaker = 41;
        for id in 700..=707 {
            db.topics.insert(id, DialogueTopic {
                form_id: id, edid: format!("Topic{id}"), full_name: format!("Question {id}"),
                dialogue_type: 0, flags: if id < 705 { 2 } else { 0 },
            });
            let idx = db.infos.len();
            db.speaker_infos.entry(speaker).or_default().push(idx);
            db.topic_infos.insert(id, vec![idx]);
            db.infos.push(DialogueInfo {
                form_id: id + 100, dial_id: id, quest_id: 0, flags: 0, prev_info_id: None,
                prompt_override: (idx == 1).then(|| "<Lie> Use these bullets".into()), responses: vec!["Answer".into()], response_numbers: vec![1],
                response_sound_id: None, conditions: vec![], linked_topics: vec![],
                follow_up_infos: vec![], add_topics: vec![], speaker_id: Some(speaker),
                result_scripts: vec![], end_scripts: vec![],
            });
        }
        // A successful skill gate does not expose the linked reply until its opener is selected.
        db.infos[0].linked_topics.push(707);
        db.infos[7].conditions.push(openbryo_formats::esm::Condition {
            operator: 3 << 5, comp_val: 1.0, func_id: openbryo_formats::esm::CTDA_GET_ACTOR_VALUE,
            param1: Skill::Speech.av_index(), param2: 0, run_on: 1, reference: 0,
        });
        let esm = test_dialogue_esm(db);
        let mut rpg = RpgState::default();
        rpg.known_topics.extend([705, 706]);
        let mut dlg = DialogueSession::start(&esm, &rpg, speaker, "Test", None, false, None);
        assert_eq!(dlg.choices.iter().map(|c| c.dial_id).collect::<Vec<_>>(),
            vec![700, 701, 702, 703, 704, 705, 706, 0]);
        dlg.selected = 5;
        dlg.choose_selected_with_scripts(&esm, &mut rpg, 8.0);
        assert_eq!(dlg.current_info_id, Some(805));
        assert_eq!(dlg.choices[6].dial_id, 705);
        assert!(dlg.choices[7].is_goodbye);
        assert!(!dlg.choices.iter().any(|c| c.dial_id == 707));
        dlg.selected = dlg.choices.iter().position(|c| c.dial_id == 700).unwrap();
        dlg.choose_selected_with_scripts(&esm, &mut rpg, 8.0);
        assert_eq!(dlg.choices.len(), 1);
        assert_eq!(dlg.choices[0].dial_id, 707);
        assert!(dlg.choices[0].skill_check.is_some_and(|check| check.passed));
        let before = rpg.xp;
        let outcome = dlg.choose_selected_with_scripts(&esm, &mut rpg, 8.0);
        assert!(outcome.skill_check_passed && rpg.passed_skill_checks.contains(&807));
        assert_eq!(outcome.script_report.xp_awarded, 0);
        assert_eq!(rpg.xp, before, "an unscripted reply cannot add a second XP source");
    }

    #[test]
    fn repeated_and_sparse_objective_targets_do_not_resurrect_ineligible_placements() {
        use openbryo_formats::esm::{Condition, QuestObjective, CTDA_GET_GLOBAL_VALUE};
        let esm = test_dialogue_esm(Default::default());
        let gate = |value| Condition {
            operator: 0, func_id: CTDA_GET_GLOBAL_VALUE, comp_val: value,
            param1: 1001, param2: 0, run_on: 0, reference: 0,
        };
        let mut obj = QuestObjective {
            index: 5, text: String::new(), target_refs: vec![10, 20, 30, 40],
            target_conditions: vec![(10, vec![gate(0.0)]), (20, vec![gate(1.0)]),
                (30, vec![]), (10, vec![gate(2.0)])],
        };
        let mut state = RpgState::default();
        assert_eq!(state.eligible_quest_targets(&esm, &obj, None), [30, 40]);
        for (value, expected) in [(0.0, 10), (1.0, 20), (2.0, 10)] {
            state.globals.insert(1001, value);
            assert_eq!(state.eligible_quest_targets(&esm, &obj, None), [expected, 30, 40]);
        }
        obj.target_refs.truncate(2);
        state.globals.insert(1001, 3.0);
        assert!(state.eligible_quest_targets(&esm, &obj, None).is_empty());
    }

    #[test]
    fn objective_subject_tracks_each_placement_and_preserves_explicit_selectors() {
        use openbryo_formats::esm::{Condition, QuestObjective, CTDA_GET_DEAD, CTDA_GET_DEAD_COUNT,
            CTDA_GET_DISABLED, CTDA_GET_IS_REFERENCE, CTDA_GET_DESTRUCTION_STAGE};
        let esm = test_dialogue_esm(Default::default());
        let term = |func_id, param1, comp_val, run_on, reference| Condition {
            operator: 0, func_id, comp_val, param1, param2: 0, run_on, reference,
        };
        let mut state = RpgState::default();
        state.dead_actors.insert(101);
        state.dead_ref_bases.insert(101, 201);
        state.disabled_refs.insert(102);
        let alive = term(CTDA_GET_DEAD, 0, 0., 0, 0);
        let enabled = term(CTDA_GET_DISABLED, 0, 0., 0, 0);
        let obj = QuestObjective {
            index: 1, text: String::new(), target_refs: vec![101, 102, 103, 104, 105],
            target_conditions: vec![
                (101, vec![alive]), (102, vec![enabled]),
                (103, vec![alive, enabled, term(CTDA_GET_IS_REFERENCE, 103, 1., 0, 0),
                    term(CTDA_GET_IS_REFERENCE, 0x14, 1., 1, 0), term(CTDA_GET_DEAD, 0, 1., 2, 101),
                    term(CTDA_GET_DEAD_COUNT, 201, 1., 0, 0)]),
                (104, vec![term(CTDA_GET_DESTRUCTION_STAGE, 0, 0., 0, 0)]),
                (105, vec![term(CTDA_GET_IS_REFERENCE, 103, 1., 0, 0)]),
            ],
        };
        assert_eq!(state.eligible_quest_targets(&esm, &obj, None), [103]);
        assert!(state.world_snapshot.condition_frame().is_none());
        state.dead_actors.clear();
        state.disabled_refs.clear();
        assert_eq!(state.eligible_quest_targets(&esm, &obj, None), [101, 102]);
    }

    #[test]
    fn quest_speaker_conditions_guard_greeting_menu_and_pending_reply() {
        use openbryo_formats::esm::{Condition, DialogueDatabase, DialogueTopic, QuestRecord,
            CTDA_GET_IS_ID, CTDA_GET_IS_VOICE_TYPE, CTDA_GET_OBJECTIVE_DISPLAYED};
        let mut db = DialogueDatabase::default();
        let speaker = 41;
        let speaker_gate = Condition {
            operator: 1, comp_val: 1.0, func_id: CTDA_GET_IS_ID, param1: speaker,
            param2: 0, run_on: 0, reference: 0,
        };
        for (idx, name) in ["GREETING", "Request"].into_iter().enumerate() {
            let id = 700 + idx as u32;
            db.topics.insert(id, DialogueTopic {
                form_id: id, edid: name.into(), full_name: name.into(), dialogue_type: 0, flags: 2,
            });
            db.infos.push(DialogueInfo {
                form_id: id + 10, dial_id: id, quest_id: 777, flags: 0, prev_info_id: None,
                prompt_override: (idx == 1).then(|| "<Lie> Use these bullets".into()), responses: vec!["Answer".into()], response_numbers: vec![1],
                response_sound_id: None, conditions: vec![Condition { operator: 0, ..speaker_gate }],
                linked_topics: vec![], follow_up_infos: vec![], add_topics: vec![],
                speaker_id: Some(speaker), result_scripts: vec![], end_scripts: vec![],
            });
            db.topic_infos.insert(id, vec![idx]);
        }
        db.speaker_infos.insert(speaker, vec![0, 1]);
        let mut esm = test_dialogue_esm(db);
        esm.quests.insert(777, QuestRecord {
            form_id: 777, edid: "test".into(), full_name: String::new(), flags: 1, priority: 1,
            script_id: None, stages: Vec::new(), objectives: Vec::new(),
            conditions: vec![Condition {
                func_id: CTDA_GET_OBJECTIVE_DISPLAYED, param1: 777, param2: 10, ..speaker_gate
            }],
        });
        let mut rpg = RpgState::default();
        let start = |rpg: &RpgState| DialogueSession::start(&esm, rpg, speaker, "Test", None, false, None);
        // A trailing OR on QUST may not use a true INFO term to satisfy it.
        let hidden = start(&rpg);
        assert_eq!(hidden.current_info_id, None);
        assert!(!hidden.choices.iter().any(|c| c.dial_id == 701));
        rpg.displayed_objectives.insert((777, 10));
        let mut dlg = start(&rpg);
        assert_eq!(dlg.current_info_id, Some(710));
        dlg.selected = dlg.choices.iter().position(|c| c.dial_id == 701).unwrap();
        assert_eq!(dlg.choices.iter().find(|c| c.dial_id == 701).unwrap().prompt, "<Lie> Use these bullets");
        rpg.displayed_objectives.clear();
        dlg.choose_selected_with_scripts(&esm, &mut rpg, 12.0);
        assert_eq!(dlg.current_info_id, Some(710));
        assert!(!dlg.visited_dials.contains(&701));
        assert!(!dlg.choices.iter().any(|c| c.dial_id == 701));

        // Missing voice metadata cannot pass a negative match or borrow the
        // speaker's voice for an unrelated reference.
        let mut ctx = dlg.condition_context(&esm, &rpg);
        let voice = Condition { func_id: CTDA_GET_IS_VOICE_TYPE, param1: 99, comp_val: 0.0, operator: 0, ..speaker_gate };
        esm.quests.get_mut(&777).unwrap().conditions = vec![voice];
        let info = &esm.dialogue().infos[0];
        assert!(!info.conditions_pass(&ctx, &esm));
        ctx.speaker_voice_type_id = Some(98);
        assert!(info.conditions_pass(&ctx, &esm));
        let other = Condition { run_on: 2, reference: 200, ..voice };
        assert_eq!(openbryo_formats::esm::eval_condition_with_esm(&other, &ctx, &esm), None);
    }

    #[test]
    fn named_speaker_cannot_offer_or_accept_a_gated_linked_topic_early() {
        use openbryo_formats::esm::{Condition, DialogueDatabase, DialogueTopic, CTDA_GET_OBJECTIVE_DISPLAYED};
        let mut db = DialogueDatabase::default();
        let speaker = 41;
        for (id, name) in [(700, "GREETING"), (701, "Request")] {
            db.topics.insert(id, DialogueTopic {
                form_id: id, edid: name.into(), full_name: name.into(), dialogue_type: 0, flags: 0,
            });
        }
        let gate = Condition {
            operator: 0, comp_val: 1.0, func_id: CTDA_GET_OBJECTIVE_DISPLAYED,
            param1: 777, param2: 10, run_on: 0, reference: 0,
        };
        let mut greeting = DialogueInfo {
            form_id: 710, dial_id: 700, quest_id: 0, flags: 0, prev_info_id: None,
            prompt_override: None, responses: vec!["Welcome".into()], response_numbers: vec![1],
            response_sound_id: None, conditions: vec![], linked_topics: vec![701],
            follow_up_infos: vec![], add_topics: vec![], speaker_id: Some(speaker),
            result_scripts: vec![], end_scripts: vec![],
        };
        db.infos.push(greeting.clone());
        greeting.dial_id = 701;
        greeting.form_id = 711;
        greeting.conditions.push(gate);
        greeting.linked_topics.clear();
        greeting.follow_up_infos.push(712);
        db.infos.push(greeting.clone());
        greeting.form_id = 712;
        greeting.conditions.clear();
        greeting.follow_up_infos.clear();
        db.infos.push(greeting);
        db.speaker_infos.insert(speaker, vec![0, 1, 2]);
        db.topic_infos.insert(700, vec![0]);
        db.topic_infos.insert(701, vec![1, 2]);
        db.emotions.insert((710, 1), openbryo_formats::esm::DialogueEmotion {
            kind: 5, value: 75, use_animation: true,
        });
        let esm = test_dialogue_esm(db);
        let mut rpg = RpgState::default();
        let mut dlg = DialogueSession::start(&esm, &rpg, speaker, "Test", None, false, None);
        assert_eq!(dlg.current_info_id, Some(710));
        let director = crate::director::ScriptDirector::new();
        let speaker_ref = dlg.speaker_ref_id;
        let check = |rpg: &RpgState, func_id, comp_val| {
            let mut ctx = rpg.build_condition_context(speaker, None, false, None);
            ctx.speaker_ref_id = speaker_ref;
            let c = Condition { func_id, comp_val, param1: 0, param2: 0, ..gate };
            openbryo_formats::esm::eval_condition_with_esm(&c, &ctx, &esm)
        };
        director.sample_dialogue(&mut rpg, Some(&dlg));
        assert_eq!(check(&rpg, 123, 1.0), Some(true));
        assert_eq!(check(&rpg, 435, 5.0), Some(true));
        assert_eq!(check(&rpg, 436, 75.0), Some(true));
        director.sample_dialogue(&mut rpg, None);
        assert_eq!(check(&rpg, 435, 0.0), None);
        let available = |s: &DialogueSession| s.choices.iter().position(|c| c.info_form_id == Some(711));
        assert_eq!(available(&dlg), None);
        assert_eq!(dlg.choices[0].info_form_id, Some(712));
        rpg.displayed_objectives.insert((777, 10));
        dlg.rebuild_choices(&esm, &rpg);
        dlg.selected = available(&dlg).expect("visible after the objective starts");
        rpg.displayed_objectives.clear();
        dlg.choose_selected_with_scripts(&esm, &mut rpg, 8.0);
        assert_eq!(dlg.current_info_id, Some(710));
        assert_eq!(available(&dlg), None);
        assert!(!dlg.visited_dials.contains(&701));
        let mut enabled = dlg.clone();
        let mut eligible = rpg.clone();
        eligible.displayed_objectives.insert((777, 10));
        enabled.rebuild_choices(&esm, &eligible);
        enabled.choose_selected_with_scripts(&esm, &mut eligible, 8.0);
        assert_eq!(enabled.current_info_id, Some(711));
        enabled.choose_selected_with_scripts(&esm, &mut eligible, 8.0);
        assert_eq!(enabled.current_info_id, Some(712));
        dlg.current_linked.clear();
        dlg.current_follow_ups.push(711);
        dlg.rebuild_choices(&esm, &rpg);
        assert!(dlg.choose_selected_with_scripts(&esm, &mut rpg, 8.0).closed);
        assert_eq!(dlg.current_info_id, Some(710));
    }

    #[test]
    fn fnv_dt_damage_formula_respects_floor_and_headshot_multiplier() {
        // Normal hit: 16 dmg vs 6 DT = 10
        assert!((compute_damage(16.0, 6.0, false) - 10.0).abs() < 1e-4);
        // Headshot: 10 * 2 = 20
        assert!((compute_damage(16.0, 6.0, true) - 20.0).abs() < 1e-4);
        // High DT hits 20% minimum damage floor: 16 * 0.2 = 3.2
        assert!((compute_damage(16.0, 30.0, false) - 3.2).abs() < 1e-4);
        assert!((compute_damage(16.0, 30.0, true) - 6.4).abs() < 1e-4);
    }

    #[test]
    fn rpg_state_xp_levelup_and_caps_work() {
        let mut rpg = RpgState::default();
        assert_eq!(rpg.level, 1);
        assert_eq!(rpg.max_hp, 120.0);
        rpg.hp = 60.0;
        let toast = rpg.award_xp(225);
        assert!(toast.is_some());
        assert_eq!(rpg.level, 2);
        assert_eq!(rpg.xp, 25);
        assert_eq!(rpg.max_hp, 135.0);
        assert_eq!(rpg.hp, 135.0);
    }

    #[test]
    fn compass_bearing_math_handles_cardinals_and_wraparound() {
        let origin = Vec3::new(0.0, 0.0, 0.0);
        // +Y = North (0°), +X = East (90°), -Y = South (180°), -X = West (270°)
        assert!((bearing_deg_to(origin, Vec3::new(0.0, 100.0, 0.0)) - 0.0).abs() < 1e-3);
        assert!((bearing_deg_to(origin, Vec3::new(100.0, 0.0, 0.0)) - 90.0).abs() < 1e-3);
        assert!((bearing_deg_to(origin, Vec3::new(0.0, -100.0, 0.0)) - 180.0).abs() < 1e-3);
        assert!((bearing_deg_to(origin, Vec3::new(-100.0, 0.0, 0.0)) - 270.0).abs() < 1e-3);

        // Facing North (0°): East is +90° (right), West is -90° (left), South is +180° (behind)
        assert!((relative_bearing_deg(0.0, origin, Vec3::new(100.0, 0.0, 0.0)) - 90.0).abs() < 1e-3);
        assert!(
            (relative_bearing_deg(0.0, origin, Vec3::new(-100.0, 0.0, 0.0)) + 90.0).abs() < 1e-3
        );
        assert!(
            (relative_bearing_deg(0.0, origin, Vec3::new(0.0, -100.0, 0.0)).abs() - 180.0).abs()
                < 1e-3
        );

        // Facing 350° (NNW): target at 10° (NNE) is +20° right across the 360/0 seam
        let nne = Vec3::new(10.0_f32.to_radians().sin(), 10.0_f32.to_radians().cos(), 0.0);
        assert!((relative_bearing_deg(350.0, origin, nne) - 20.0).abs() < 1e-2);
        // Facing 10° (NNE): target at 350° (NNW) is -20° left across the 0/360 seam
        let nnw = Vec3::new(
            350.0_f32.to_radians().sin(),
            350.0_f32.to_radians().cos(),
            0.0,
        );
        assert!((relative_bearing_deg(10.0, origin, nnw) + 20.0).abs() < 1e-2);

        assert!((units_to_meters(700.0) - 10.0).abs() < 1e-4);
    }

    #[test]
    fn compass_follows_enabled_hops_and_never_reuses_another_worlds_coordinates() {
        use crate::portal::{ActorWorldPlacement, CellPortalGraph, PortalHop, PortalNode};
        use crate::scene::DoorInstance;
        use openbryo_formats::esm::{Condition, DoorOwner, QuestObjective, QuestRecord,
            WorldMeta, CTDA_GET_GLOBAL_VALUE};
        let mut esm = test_dialogue_esm(Default::default());
        for (id, name) in [(1, "Here"), (2, "Away"), (3, "Disconnected")] {
            esm.worlds.push(WorldMeta { form_id: id, edid: name.into(), ..Default::default() });
        }
        let mut state = RpgState::default();
        let target = 42;
        let quest = 12;
        esm.quests.insert(quest, QuestRecord {
            conditions: vec![], form_id: quest, edid: "Quest".into(), full_name: "A journey".into(),
            flags: 0, priority: 10, script_id: None, stages: vec![],
            objectives: vec![QuestObjective {
                index: 1, text: "Find the target".into(), target_refs: vec![target],
                target_conditions: vec![(target, vec![Condition { operator: 0,
                    func_id: CTDA_GET_GLOBAL_VALUE, comp_val: 1., param1: 77,
                    param2: 0, run_on: 0, reference: 0 }])],
            }],
        });
        state.upsert_quest_raw(quest, "Quest", "A journey", 1, false, "");
        state.displayed_objectives.insert((quest, 1));
        esm.door_owners.insert(target, DoorOwner::World { world_idx: 1 });
        esm.persistent_positions.insert(target, [7., 5., 1.]);
        let mut scene = combat_scene(vec![]);
        scene.cell_form_id = Some(1);
        // A visible, nearby exit has no route to the destination. Its position
        // must not appear when a valid route is blocked on a later hop.
        scene.doors.push(DoorInstance {
            form_id: 50, name: String::new(), pos: Vec3::X,
            aabb: Aabb { min: Vec3::X, max: Vec3::X }, dest_door_ref_id: 51,
            dest_pos: Vec3::ZERO, dest_rot: [0.; 3], dest_target: None, dest_cell_name: String::new(),
            open_sound_path: None, lock: None, owner_id: None,
        });
        let mut graph = CellPortalGraph::new();
        let w = PortalNode::Worldspace;
        let middle = PortalNode::InteriorCell(9);
        let mut link = |id, from, to, pos| graph.add_edge(PortalHop {
            door_ref_id: id, door_pos: pos, from_node: from, to_node: to, dest_door_ref_id: id + 1,
            dest_cell_id: 0, dest_cell_name: String::new(), dest_world_edid: String::new(),
            dest_pos: Vec3::ZERO, dest_yaw_rad: 0.,
        });
        link(50, w(1), w(3), Vec3::X);
        link(60, w(1), middle, Vec3::Y.scale(1400.));
        link(62, w(1), middle, Vec3::Y.scale(700.));
        link(70, middle, w(2), Vec3::X.scale(350.));
        link(72, middle, w(1), Vec3::Y);
        let resolve = |state: &RpgState, esm: &EsmIndex, scene: &Scene, world| {
            state.resolve_quest_waypoint_with_graph(esm, Vec3::ZERO, 90., scene, &[], world, Some(&graph))
        };
        let none = |wp: QuestWaypoint| {
            assert_eq!(wp.label, "Find the target");
            assert_eq!(wp.target_kind, WaypointTargetKind::None);
            assert!(wp.world_pos.is_none() && wp.distance_meters.is_none());
            assert!(wp.bearing_deg.is_none() && wp.rel_bearing_deg.is_none());
        };
        none(resolve(&state, &esm, &scene, "Here")); // CTDA gate
        state.globals.insert(77, 1.);
        let wp = resolve(&state, &esm, &scene, "Here");
        assert_eq!(wp.target_kind, WaypointTargetKind::Door);
        assert_eq!(wp.world_pos, Some(Vec3::Y.scale(700.)));
        assert_eq!(wp.distance_meters, Some(10.));
        assert_eq!(wp.rel_bearing_deg, Some(-90.));
        state.disabled_refs.insert(62);
        assert_eq!(resolve(&state, &esm, &scene, "Here").distance_meters, Some(20.));
        state.disabled_refs.clear();
        for id in [target, 70, 71] {
            state.disabled_refs.insert(id);
            none(resolve(&state, &esm, &scene, "Here"));
            state.disabled_refs.remove(&id);
        }
        state.disabled_path_links.insert(70);
        none(resolve(&state, &esm, &scene, "Here"));
        state.disabled_path_links.clear();
        state.script_locals.insert((70, 0xff04), 3.);
        none(resolve(&state, &esm, &scene, "Here"));
        state.script_locals.clear();
        state.destroyed_refs.insert(71);
        none(resolve(&state, &esm, &scene, "Here"));
        state.destroyed_refs.clear();
        none(resolve(&state, &esm, &scene, "Unknown"));
        let same = resolve(&state, &esm, &scene, "Away");
        assert_eq!(same.target_kind, WaypointTargetKind::Location);
        assert_eq!(same.world_pos, Some(Vec3::new(7.,5.,1.)));
        scene.is_interior = true;
        scene.cell_form_id = Some(9);
        assert_eq!(resolve(&state, &esm, &scene, "Here").world_pos, Some(Vec3::X.scale(350.)));
        scene.cell_form_id = Some(8);
        none(resolve(&state, &esm, &scene, "Here"));
        scene.is_interior = false;
        scene.cell_form_id = Some(1);
        state.world_actors.record(ActorWorldPlacement {
            actor_ref_id: target, base_id: 404, is_creature: false, edid: String::new(), cell_id: 1,
            cell_name: String::new(), world_edid: "Here".into(), pos: [0., 4900., 5.], yaw_rad: 0.,
            active_pack_id: None, is_following_player: false, is_dead: false, hp: 90.,
        });
        let moved = resolve(&state, &esm, &scene, "Here");
        assert_eq!(moved.target_kind, WaypointTargetKind::Location);
        assert_eq!(moved.world_pos, Some(Vec3::new(0.,4900.,5.)));
        state.world_actors.placements.get_mut(&target).unwrap().is_dead = true;
        none(resolve(&state, &esm, &scene, "Here"));
        let actor = state.world_actors.placements.get_mut(&target).unwrap();
        actor.is_dead = false;
        actor.cell_id = 0;
        actor.world_edid.clear();
        none(resolve(&state, &esm, &scene, "Here"));
        state.world_actors.remove(target);
        esm.door_owners.remove(&target);
        none(resolve(&state, &esm, &scene, "Here")); // position alone has no world
    }

    #[test]
    fn generic_qobj_qsta_compass_and_cross_cell_door_routing_work() {
        use openbryo_formats::esm::{DoorOwner, QuestObjective, QuestRecord};
        use crate::scene::{CameraSpawn, DoorCellTarget, DoorInstance, SceneStats};

        let mut quests = HashMap::new();
        quests.insert(
            0x0010_A214,
            QuestRecord {
                conditions: Vec::new(),
                form_id: 0x0010_A214,
                edid: "VCG02".into(),
                full_name: "Back in the Saddle".into(),
                flags: 0,
                priority: 75,
                script_id: None,
                stages: Vec::new(),
                objectives: vec![QuestObjective {
                    index: 3,
                    text: "Talk to Sunny Smiles in the Prospector Saloon.".into(),
                    target_refs: vec![0x0010_4E85],
                    target_conditions: vec![(0x0010_4E85, Vec::new())],
                }],
            },
        );
        let mut door_owners = HashMap::new();
        door_owners.insert(0x0010_4E85, DoorOwner::Interior { cell_idx: 42 });
        door_owners.insert(0x0099_8888, DoorOwner::Interior { cell_idx: 42 });

        let mut esm = EsmIndex::from_parts(
            std::path::PathBuf::new(),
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
            door_owners,
            None,
            None,
        );
        esm.quests = quests;

        let mut rpg = RpgState::new_game(&esm);
        assert!(!rpg.has_pipboy);
        assert!(rpg.quests.is_empty(), "new_game must start empty — quests boot via ScriptDirector");
        rpg.quests.push(QuestProgress {
            quest_id: 0x0010_A214,
            edid: "VCG02".into(),
            title: "Back in the Saddle".into(),
            stage: 5,
            completed: false,
            objective: String::new(),
        });
        rpg.displayed_objectives.insert((0x0010_A214, 3));

        let scene = Scene {
            name: "Goodsprings".into(),
            display_name: "Goodsprings".into(),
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
            fog_near: 100.0,
            fog_far: 2000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: vec![DoorInstance {
                form_id: 0x0077_0001,
                name: "Prospector Saloon".into(),
                pos: Vec3::new(0.0, 700.0, 0.0),
                aabb: Aabb {
                    min: Vec3::new(-40.0, 680.0, 0.0),
                    max: Vec3::new(40.0, 720.0, 140.0),
                },
                dest_door_ref_id: 0x0099_8888,
                dest_pos: Vec3::ZERO,
                dest_rot: [0.0; 3],
                dest_target: Some(DoorCellTarget::Interior {
                    edid: "GSProspectorSaloonInterior".into(),
                }),
                dest_cell_name: "Prospector Saloon".into(),
                open_sound_path: None,
                lock: None,
                owner_id: None,
            }],
            actors: Vec::new(),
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
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };

        let wp = rpg.resolve_quest_waypoint(&esm, Vec3::ZERO, 0.0, &scene, &[]);
        assert_eq!(wp.quest_title, "Back in the Saddle");
        assert_eq!(wp.label, "Talk to Sunny Smiles in the Prospector Saloon.");
        assert_eq!(wp.target_kind, WaypointTargetKind::Door);
        assert!((wp.distance_meters.unwrap() - 10.0).abs() < 0.2);

        // M12: entering a cell by name discovers nothing (discovery is map-marker proximity).
        assert!(rpg.discovered_fast_travel_targets(&esm).is_empty());
        let t2 = rpg.on_entered_cell("Goodsprings (-18,0)");
        assert!(t2.is_none());
        assert!(!rpg.discovered_locations.contains("Goodsprings"));
    }

    #[test]
    fn authored_zero_lock_script_relock_and_key_are_distinct() {
        let mut rpg = RpgState::default();
        let lock = Some(openbryo_formats::esm::LockData { level: 0, key_form_id: Some(12), flags: 0 });
        assert_eq!(rpg.lock_state(31, None), (0, false));
        assert_eq!(rpg.lock_state(31, lock), (0, true));
        rpg.unlocked_refs.insert(31);
        assert_eq!(rpg.lock_state(31, lock), (0, false));
        rpg.unlocked_refs.remove(&31);
        rpg.script_locals.insert((31, 0xFF04), 256.0);
        let effective = rpg.effective_lock(31, lock).unwrap();
        assert_eq!(effective.key_form_id, Some(12));
        assert!(effective.requires_key());
    }

    #[test]
    fn god_mode_and_discovered_only_fast_travel_behave_authentically() {
        let esm = EsmIndex::from_parts(
            std::path::PathBuf::new(),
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
        assert!(!rpg.god_mode);
        assert!(rpg.discovered_fast_travel_targets(&esm).is_empty());

        // Normal damage & AP spend
        let d = rpg.apply_player_damage(25.0);
        assert!((d - 25.0).abs() < 0.01);
        assert!(rpg.hp < rpg.max_hp);
        rpg.spend_ap(30.0);
        assert!(rpg.ap < rpg.max_ap);

        // Enable God Mode (TGM): 0 damage, full HP/AP, infinite ammo
        rpg.god_mode = true;
        let d_god = rpg.apply_player_damage(999.0);
        assert_eq!(d_god, 0.0);
        assert_eq!(rpg.hp, rpg.max_hp);
        rpg.spend_ap(99.0);
        assert_eq!(rpg.ap, rpg.max_ap);
        assert!(rpg.consume_equipped_shot(&esm));

        let marker = openbryo_formats::esm::MapMarkerRecord {
            form_id: 101, edid: "MarkerA".into(), full_name: "Goodsprings Source".into(),
            world_id: 33, world_edid: "OtherWorld".into(), pos: [12.0, -4.0, 8.0],
            rot_z: 0.0, travel_pos: None, travel_rot_z: None, flags: 0, marker_type: 4,
        };
        let mut duplicate = marker.clone();
        duplicate.form_id = 102;
        let esm = esm.with_map_markers(vec![marker, duplicate]);
        rpg.discover_location("Goodsprings Source");
        crate::worldmap::reveal_map_marker(&esm, &mut rpg, 102, false);
        assert!(rpg.discovered_fast_travel_targets(&esm).is_empty());
        crate::worldmap::reveal_map_marker(&esm, &mut rpg, 101, true);
        let targets = rpg.discovered_fast_travel_targets(&esm);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].full_name, "Goodsprings Source");
        assert!(targets.iter().all(|t| t.world_id == 33 && t.form_id == 101));
        let dest = crate::worldmap::validate_fast_travel_from_world(
            &esm, &rpg, "OtherWorld", targets[0].form_id, Vec3::ZERO, false, false,
        ).unwrap();
        assert_eq!(dest.grid, (0, -1));
        assert_eq!(dest.pos.to_array(), [12.0, -4.0, 8.0]);
    }

    #[test]
    fn weapon_holster_draw_cycle_and_stimpak_work_cleanly() {
        use openbryo_formats::esm::{AlchRecord, DefaultObjectsRecord, WeaponRecord};
        use std::path::PathBuf;

        let mut weapons = HashMap::new();
        weapons.insert(
            0x1001,
            WeaponRecord {
                form_id: 0x1001,
                edid: "WeapNV9mmPistol".into(),
                full_name: "9mm Pistol".into(),
                model: None,
                ammo_id: None,
                value: 100,
                health: 100,
                weight: 1.5,
                base_damage: 16,
                clip_size: 13,
                anim_type: 3,
                anim_mult: 1.0,
                reach: 1.0,
                min_spread: 0.5,
                spread: 1.0,
                fire_sound_id: None,
                dry_fire_sound_id: None,
                equip_sound_id: None,
                projectile_id: None,
                enchantment_id: None,
                repair_list_id: None,
                crit_damage: 0,
                crit_mult: 1.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        weapons.insert(
            0x1002,
            WeaponRecord {
                form_id: 0x1002,
                edid: "WeapNVVarmintRifle".into(),
                full_name: "Varmint Rifle".into(),
                model: None,
                ammo_id: None,
                value: 75,
                health: 100,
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
                crit_damage: 0,
                crit_mult: 1.0,
                mod_ids: [None; 3],
                mod_effects: [(0, 0.0); 3], impact_data_set_id: None, first_person_model_id: None, reload_anim: 0, attack_anim: 255, fire_rate: 0.0, embedded_ammo: None,
                combat: Default::default(),
            },
        );
        let mut alchs = HashMap::new();
        alchs.insert(
            0x2001,
            AlchRecord {
                form_id: 0x2001,
                edid: "Stimpak".into(),
                full_name: "Stimpak".into(),
                model: None,
                value: 75,
                weight: 0.0,
                heal_hp: 30.0,
                rad_delta: 0.0,
                enit_flags: 0,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
        let esm = EsmIndex::from_parts(
            PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            weapons,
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
        )
        .with_default_objects(Some(DefaultObjectsRecord {
            form_id: 0x3000,
            edid: "DefaultObjectManager".into(),
            slots: vec![0x3002],
        }));
        assert!(is_engine_stimpak(&esm, 0x2001));
        assert!(is_engine_stimpak(&esm, crate::identity::BASE_STIMPAK));

        let mut rpg = crate::cheats::new_game_with_test_kit(&esm);
        assert!(rpg.weapon_holstered);
        assert_eq!(rpg.equipped_weapon, Some(0x1001));

        assert!(rpg.draw_weapon());
        assert!(!rpg.weapon_holstered);
        assert!(!rpg.draw_weapon());

        assert!(rpg.holster_weapon());
        assert!(rpg.weapon_holstered);

        let (holstered, name) = rpg.toggle_holster(&esm);
        assert!(!holstered);
        assert_eq!(name.as_deref(), Some("9mm Pistol"));

        // Cycle forward: 9mm Pistol -> Varmint Rifle -> Unarmed -> 9mm Pistol
        let (w1, n1) = rpg.cycle_weapon(&esm, 1);
        assert_eq!(w1, Some(0x1002));
        assert_eq!(n1, "Varmint Rifle");
        assert!(!rpg.weapon_holstered);
        let (w2, n2) = rpg.cycle_weapon(&esm, 1);
        assert_eq!(w2, None);
        assert_eq!(n2, "Unarmed");
        let (w3, n3) = rpg.cycle_weapon(&esm, 1);
        assert_eq!(w3, Some(0x1001));
        assert_eq!(n3, "9mm Pistol");

        // Quick-use Stimpak (Medicine-scaled: 30 + Medicine * 0.6; at default Medicine 15 => 39.0 HP)
        assert_eq!(rpg.quick_use_stimpak(&esm), StimpakOutcome::AlreadyFull);
        rpg.hp = 60.0;
        let expected_heal = rpg.stimpak_heal_amount();
        assert!((expected_heal - 39.0).abs() < 1e-3);
        assert_eq!(rpg.quick_use_stimpak(&esm), StimpakOutcome::Healed {
                amount: expected_heal,
                remaining: 2
            });
        assert!((rpg.hp - (60.0 + expected_heal)).abs() < 1e-3);

        // Authentic zero-glue New Game starts completely empty-handed!
        let fresh = RpgState::new_game(&esm);
        assert!(!fresh.has_pipboy);
        assert_eq!(fresh.owned_weapon_count(&esm), 0);
        assert_eq!(fresh.equipped_weapon, None);
        assert_eq!(fresh.caps, 0);
    }

    #[test]
    fn fnv_13_skills_tag_skills_level_up_perks_and_dialogue_camera_work() {
        let mut rpg = RpgState::default();
        // Default SPECIAL all 5: base skill = 2 + 2*5 + (5+1)/2 = 15
        for sk in Skill::ALL {
            assert_eq!(rpg.skill(sk), 15);
        }

        // Apply Vigor Tester: 40 SPECIAL pts (e.g. STR=6, PER=7, END=6, CHA=4, INT=8, AGI=5, LCK=4) + 3 tags
        let mut tags = [false; 13];
        tags[Skill::Guns.index()] = true;
        tags[Skill::Explosives.index()] = true;
        tags[Skill::Speech.index()] = true;
        rpg.apply_chargen([6, 7, 6, 4, 8, 5, 4], tags);
        assert!(rpg.char_created);
        // LUCK=4 => (4+1)/2 = 2
        // Explosives (PER=7, tagged): 2 + 14 + 2 + 15 = 33
        assert_eq!(rpg.skill(Skill::Explosives), 33);
        // Guns (AGI=5, tagged): 2 + 10 + 2 + 15 = 29
        assert_eq!(rpg.skill(Skill::Guns), 29);
        // Medicine (INT=8, untagged): 2 + 16 + 2 = 20
        assert_eq!(rpg.skill(Skill::Medicine), 20);
        // Max HP with END=6: 95 + 30 = 125
        assert!((rpg.max_hp - 125.0).abs() < 1e-3);

        // Level up: INT=8 => 10 + 4 = 14 skill points + 1 perk
        let toast = rpg.award_xp(210);
        assert!(toast.is_some());
        assert_eq!(rpg.level, 2);
        assert_eq!(rpg.pending_skill_points, 14);
        assert_eq!(rpg.pending_perks, 1);

        // Spend 10 pts in Lockpick + 4 pts in Speech, choose LifeGiver (+30 Max HP)
        let mut add = [0u8; 13];
        add[Skill::Lockpick.index()] = 10;
        add[Skill::Speech.index()] = 4;
        let hp_before = rpg.max_hp;
        let lock_before = rpg.skill(Skill::Lockpick);
        rpg.apply_level_up(add, Some(Perk::LifeGiver)).unwrap();
        assert_eq!(rpg.pending_skill_points, 0);
        assert_eq!(rpg.pending_perks, 0);
        assert_eq!(rpg.skill(Skill::Lockpick), lock_before + 10);
        assert!((rpg.max_hp - (hp_before + 30.0)).abs() < 1e-3);

        // Verify Swift Learner (+15% XP) + Toughness (+3 DT) + Strong Back (+50 carry) + Educated (+2 pts)
        rpg.pending_perks = 4;
        rpg.apply_level_up([0; 13], Some(Perk::SwiftLearner)).unwrap();
        rpg.apply_level_up([0; 13], Some(Perk::Toughness)).unwrap();
        rpg.apply_level_up([0; 13], Some(Perk::StrongBack)).unwrap();
        rpg.apply_level_up([0; 13], Some(Perk::Educated)).unwrap();
        let xp0 = rpg.xp;
        let _ = rpg.award_xp(100);
        assert_eq!(rpg.xp - xp0, 115);
        assert!((rpg.max_weight() - (150.0 + 60.0 + 50.0)).abs() < 1e-3);

        // Verify dialogue close-up camera calculation & humanoid face-turn
        let player_eye = Vec3::new(100.0, 200.0, 110.0);
        let npc_pos = Vec3::new(220.0, 200.0, 0.0);
        let npc_aabb = Aabb {
            min: Vec3::new(200.0, 180.0, 0.0),
            max: Vec3::new(240.0, 220.0, 128.0),
        };
        let cam = compute_dialogue_camera_target(player_eye, npc_pos, npc_aabb, false);
        assert!((cam.cam_fov_deg - 42.0).abs() < 1e-3);
        // Player is west (-X) of NPC, so camera yaw should face east (~90 deg)
        assert!((cam.cam_yaw_deg - 90.0).abs() < 2.0);
        // Humanoid local -X points toward (-cos(yaw), sin(yaw)); for (-1, 0), yaw = 0.0
        assert!(cam.npc_yaw_rad.abs() < 1e-3);
    }

    pub(super) fn combat_scene(actors: Vec<ActorInstance>) -> Scene {
        use crate::scene::{CameraSpawn, SceneStats};
        Scene {
            name: "GS".into(),
            display_name: "GS".into(),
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
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        }
    }

    use crate::combat::{test_support as ts, PlayerAttack};
    use crate::gameplay::{weapon_vats_ap_cost, VatsSession};
    use crate::script::PLAYER_REF_ID;
    use openbryo_formats::esm::{BodyPartEntry, BptdRecord, GmstValue};

    #[test]
    fn ctda_samples_live_references_ownership_and_disposition() {
        use crate::director::ScriptDirector;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::{eval_condition_with_esm, Condition};
        use openbryo_formats::factions::PLAYER_FACTION_ID;

        let mut base = ts::npc(101, &[ts::FAC_PG], 1, false, None);
        base.stats.disposition_base = 41;
        let mut esm = ts::esm_with(vec![base]);
        let mut actor = ts::actor(201, Vec3::ZERO, None);
        actor.base_id = 101;
        actor.transform.scale = 0.75;
        let mut scene = combat_scene(vec![actor]);
        scene.cell_form_id = Some(400);
        scene.cell_owner_id = Some(ts::FAC_TOWN);
        scene.world_items.push(crate::scene::WorldItemInstance {
            form_id: 301,
            base_id: 302,
            name: String::new(),
            pos: Vec3::ZERO,
            aabb: scene.actors[0].aabb,
            batches: Vec::new(),
            owner_id: None,
        });
        let mut rpg = RpgState::default();
        rpg.ref_scales.insert(201, 2.0);
        rpg.faction_runtime.modifier_overrides.insert((ts::FAC_PG, PLAYER_FACTION_ID), -12);
        let radiant = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        actors[0].yaw_rad = std::f32::consts::FRAC_PI_2; // humanoid facing north
        let dir = ScriptDirector::new();
        let refresh = |rpg: &mut RpgState| {
            dir.refresh_world_snapshot(&scene, &esm, rpg, &radiant, &actors, Vec3::X, false);
        };
        let query = |rpg: &RpgState, esm: &EsmIndex, func_id, param1, reference, comp_val| {
            let mut ctx = rpg.build_condition_context(101, None, false, Some(400));
            ctx.speaker_ref_id = 201;
            let c = Condition {
                operator: 0,
                func_id,
                param1,
                param2: 0,
                comp_val,
                run_on: if reference == 0 { 0 } else { 2 },
                reference,
            };
            eval_condition_with_esm(&c, &ctx, esm)
        };
        for (id, arg, reference) in [(24, 0, 0), (99, PLAYER_REF_ID, 0), (278, 7, 301), (415, 0, 0)] {
            assert_eq!(query(&rpg, &esm, id, arg, reference, 0.0), None);
        }
        refresh(&mut rpg);
        assert_eq!(query(&rpg, &esm, 24, 0, 0, 1.5), Some(true));
        assert_eq!(query(&rpg, &esm, 99, PLAYER_REF_ID, 0, 90.0), Some(true));
        assert_eq!(query(&rpg, &esm, 99, 201, 0, 0.0), None);
        assert_eq!(query(&rpg, &esm, 415, 0, 0, 1.0), Some(true));
        assert_eq!(query(&rpg, &esm, 415, 301, 0, 1.0), Some(true));
        assert_eq!(query(&rpg, &esm, 415, 302, 0, 0.0), None);
        assert_eq!(query(&rpg, &esm, 278, ts::FAC_TOWN, 301, 1.0), Some(true));
        rpg.cell_ownership_overrides.insert(400, Some(PLAYER_REF_ID));
        refresh(&mut rpg);
        assert_eq!(query(&rpg, &esm, 278, 7, 301, 1.0), Some(true));
        rpg.ref_ownership_overrides.insert(301, None);
        assert_eq!(query(&rpg, &esm, 278, 7, 301, 0.0), Some(true));
        assert_eq!(query(&rpg, &esm, 278, 7, 302, 0.0), None);
        assert_eq!(query(&rpg, &esm, 76, 0, 0, 29.0), Some(true));
        esm.npcs.get_mut(&101).unwrap().stats.parsed = false;
        assert_eq!(query(&rpg, &esm, 76, 0, 0, 29.0), None);
        rpg.actor_dispositions.insert(201, 77);
        assert_eq!(query(&rpg, &esm, 76, PLAYER_REF_ID, 0, 77.0), Some(true));
        assert_eq!(query(&rpg, &esm, 76, 303, 0, 77.0), None);
    }

    #[test]
    fn explosion_death_loot_is_available_before_on_death_and_not_repeated_by_dispatch() {
        use crate::director::ScriptDirector;
        use crate::gameplay::detonate_dynamite_with_esm;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::LeveledItemRecord;
        let mut esm = ts::esm_with(vec![ts::npc(501, &[], 0, false, None)]);
        esm.actor_death_items.insert(501, 601);
        esm.leveled_items.insert(601, LeveledItemRecord {
            form_id: 601, entries: vec![ts::WEAP_PISTOL], entry_levels: vec![1],
            entry_counts: vec![2], flags: 0, chance_none: 0,
        });
        let mut actor = ts::actor(201, Vec3::ZERO, None);
        actor.base_id = 501;
        actor.loot_items = vec![(ts::WEAP_PISTOL, 1)];
        let scene = combat_scene(vec![actor]);
        let mut rpg = RpgState::default();
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut live = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut director = ScriptDirector::new();
        assert_eq!(rpg.ensure_actor_loot_initialized(&scene.actors[0])[0].count, 1);
        detonate_dynamite_with_esm(
            Some(&esm), live[0].world_aabb.center(), 100.0, 500.0, 4.0,
            PLAYER_REF_ID, &scene, &scene.actors, &mut live, &mut rpg,
        );
        assert_eq!(rpg.pending_deaths.len(), 1);
        assert_eq!(rpg.ref_item_count(&esm, 201, ts::WEAP_PISTOL), 3);
        for expected in [1, 0] {
            let out = director.dispatch_pending_deaths(&scene, &esm, &mut rpg, &mut ai, &mut live, Vec3::ZERO, 12.0);
            assert_eq!(out.deaths.len(), expected);
            assert_eq!(rpg.ref_item_count(&esm, 201, ts::WEAP_PISTOL), 3);
        }
    }

    #[test]
    fn ctda_item_use_and_attack_events_are_actor_local_and_expire() {
        use crate::director::ScriptDirector;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::{eval_condition_with_esm, BaseObject, Condition, FormListRecord};
        let mut esm = ts::esm_with(vec![ts::npc(201, &[], 0, false, None)]);
        esm.base_objects.insert(301, BaseObject {
            form_id: 301, sig: *b"TACT", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: Vec::new(), open_sound_id: None,
            close_sound_id: None, script_id: None, furn_marker_flags: 0,
        });
        esm.form_lists.insert(401, FormListRecord { form_id: 401, edid: String::new(), entries: vec![301] });
        let scene = combat_scene(vec![ts::actor(201, Vec3::ZERO, None)]);
        let mut rpg = RpgState::default();
        rpg.dynamic_form_lists.insert(402, vec![301]);
        let mut radiant = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();
        let query = |rpg: &RpgState, func_id, param1, run_on, comp_val| {
            let ctx = rpg.build_condition_context(201, None, false, None);
            let c = Condition { operator: 0, func_id, param1, param2: 0, comp_val, run_on, reference: 0 };
            eval_condition_with_esm(&c, &ctx, &esm)
        };
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &actors, Vec3::ZERO, false);
        assert_eq!(query(&rpg, 433, 0x2a, 0, 1.0), Some(true));
        assert_eq!(query(&rpg, 81, 0, 0, 0.0), None);
        assert_eq!(query(&rpg, 81, 0, 1, 0.0), Some(true));
        dir.on_activate(302, 301, PLAYER_REF_ID, &scene, &esm, &mut rpg, &mut radiant, &mut actors, Vec3::ZERO, 0.0);
        for id in [301, 401, 402] {
            assert_eq!(query(&rpg, 246, id, 1, 1.0), Some(true));
            assert_eq!(query(&rpg, 246, id, 0, 0.0), None);
        }
        assert_eq!(query(&rpg, 246, 999, 1, 0.0), None);
        assert_eq!(query(&rpg, 247, 0x16, 1, 1.0), Some(true));
        assert_eq!(query(&rpg, 247, 0x15, 1, 0.0), Some(true));
        assert_eq!(query(&rpg, 247, 0xff, 1, 0.0), None);
        assert_eq!(query(&rpg, 259, 0, 1, 1.0), Some(true));
        dir.on_item_equip(ts::WEAP_PISTOL, 201, &scene, &esm, &mut rpg, &mut radiant, &mut actors, Vec3::ZERO, 0.0);
        assert_eq!(query(&rpg, 247, 0x28, 0, 1.0), Some(true));
        assert_eq!(query(&rpg, 259, 0, 0, 0.0), Some(true));
        dir.on_hit(201, 201, PLAYER_REF_ID, None, &scene, &esm, &mut rpg, &mut radiant, &mut actors, Vec3::ZERO, 0.0);
        assert_eq!(query(&rpg, 63, 0, 0, 1.0), Some(true));
        assert_eq!(query(&rpg, 63, 0, 1, 0.0), None);
        dir.refresh_world_snapshot(&scene, &esm, &mut rpg, &radiant, &actors, Vec3::ZERO, false);
        for (id, arg, run_on) in [(63, 0, 0), (246, 301, 1), (247, 0x28, 0), (259, 0, 1)] {
            assert_eq!(query(&rpg, id, arg, run_on, 0.0), None);
        }
    }

    #[test]
    fn ctda_motion_and_weather_require_live_observations() {
        use crate::actors::ActorAnimKind;
        use crate::director::ScriptDirector;
        use crate::physics::PlayerController;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::{eval_condition, Condition};
        let esm = ts::esm_with(Vec::new());
        let mut scene = combat_scene(vec![ts::actor(201, Vec3::ZERO, None)]);
        let rpg = RpgState::default();
        let radiant = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();
        let mut player = PlayerController::spawn_grounded(Vec3::ZERO, 0.0, 0.0, true, true, &scene.collider);
        let sample = |dir: &ScriptDirector, scene: &Scene, actors: &[ActorRuntime], pos| {
            let mut state = RpgState::default();
            dir.refresh_world_snapshot(scene, &esm, &mut state, &radiant, actors, pos, false);
            state.build_condition_context(201, None, false, None)
        };
        let query = |ctx: &ConditionContext, func_id, run_on| {
            eval_condition(&Condition {
                operator: 0, func_id, param1: 0, param2: 0, comp_val: 1.0, run_on, reference: 0,
            }, ctx)
        };
        let ctx = sample(&dir, &scene, &actors, Vec3::ZERO);
        assert_eq!(query(&ctx, 287, 0), None);
        assert_eq!(query(&ctx, 185, 0), Some(false));
        for id in [62, 185, 287] {
            assert_eq!(query(&ctx, id, 1), None);
        }
        player.grounded = true;
        player.foot_pos = Vec3::new(2.5, 0.0, 0.0);
        dir.sample_player_motion(&player, Vec3::ZERO, 0.01);
        dir.raining = Some(false);
        actors[0].anim.set_base_clip(ActorAnimKind::Run, "run", true, 0.0);
        let ctx = sample(&dir, &scene, &actors, player.foot_pos);
        assert_eq!(query(&ctx, 287, 0), Some(true));
        assert_eq!(query(&ctx, 287, 1), Some(true));
        assert_eq!(query(&ctx, 185, 1), Some(false));
        assert_eq!(query(&ctx, 62, 0), Some(false));
        scene.water = Some(crate::scene::WaterPlane {
            min_x: -20.0, max_x: 20.0, min_y: -20.0, max_y: 20.0, height: 150.0, water_id: None,
        });
        dir.raining = Some(true);
        player.is_swimming = true;
        dir.sample_player_motion(&player, Vec3::ZERO, 0.01);
        let ctx = sample(&dir, &scene, &actors, player.foot_pos);
        assert_eq!(query(&ctx, 185, 0), None);
        assert_eq!(query(&ctx, 185, 1), Some(true));
        assert_eq!(query(&ctx, 287, 1), Some(false));
        assert_eq!(query(&ctx, 62, 0), Some(true));
        actors[0].anim.set_base_clip(ActorAnimKind::SwimIdle, "swim", true, 0.0);
        let ctx = sample(&dir, &scene, &actors, player.foot_pos);
        assert_eq!(query(&ctx, 185, 0), Some(true));
        assert_eq!(query(&ctx, 287, 0), Some(false));
    }

    #[test]
    fn ctda_planted_explosives_and_animation_actions_are_actor_scoped() {
        use crate::director::ScriptDirector;
        use crate::gameplay::PlacedExplosive;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::{eval_condition, Condition};
        let esm = ts::esm_with(Vec::new());
        let scene = combat_scene(vec![ts::actor(201, Vec3::ZERO, None), ts::actor(202, Vec3::Y, None)]);
        let mut rpg = RpgState::default();
        let ai = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut dir = ScriptDirector::new();
        let sample = |dir: &ScriptDirector, rpg: &mut RpgState, actors: &[ActorRuntime]| {
            dir.refresh_world_snapshot(&scene, &esm, rpg, &ai, actors, Vec3::ZERO, false);
            rpg.build_condition_context(201, None, false, None)
        };
        let query = |ctx: &ConditionContext, reference, func_id, comp_val| {
            eval_condition(&Condition {
                operator: 0, func_id, param1: 0, param2: 0, comp_val, run_on: 2, reference,
            }, ctx)
        };
        let ctx = sample(&dir, &mut rpg, &actors);
        assert_eq!(query(&ctx, 201, 428, 0.0), None);
        assert_eq!(query(&ctx, 201, 219, 0.0), None);
        let planted = PlacedExplosive::from_weapon_esm(
            &esm, Vec3::ZERO, PLAYER_REF_ID, 301, Some(2.0), Some(201),
        );
        let mut mine = planted.clone();
        mine.attached_actor_ref_id = None;
        mine.proximity_radius = 60.0;
        let mut disarmed = planted.clone();
        disarmed.armed = false;
        disarmed.attached_actor_ref_id = Some(202);
        dir.sample_planted_explosives(&[mine, disarmed, planted]);
        actors[0].active_anim_group = Some(170); // BlockIdle
        actors[1].active_anim_group = Some(7); // FastForward, not action 7
        rpg.actor_anim_groups.insert(PLAYER_REF_ID, 26);
        let ctx = sample(&dir, &mut rpg, &actors);
        assert_eq!(query(&ctx, 201, 428, 1.0), Some(true));
        assert_eq!(query(&ctx, 202, 428, 1.0), Some(false));
        assert_eq!(query(&ctx, 203, 428, 0.0), None);
        assert_eq!(query(&ctx, PLAYER_REF_ID, 428, 1.0), Some(false));
        assert_eq!(query(&ctx, 201, 219, 7.0), Some(true));
        assert_eq!(query(&ctx, 202, 219, 7.0), None);
        assert_eq!(query(&ctx, PLAYER_REF_ID, 219, 2.0), Some(true));
        dir.sample_planted_explosives(&[]);
        actors[0].active_anim_group = Some(171); // BlockHit
        actors[1].state = ActorAiState::Inactive;
        rpg.actor_anim_groups.insert(202, 170);
        rpg.actor_anim_groups.remove(&PLAYER_REF_ID);
        let ctx = sample(&dir, &mut rpg, &actors);
        assert_eq!(query(&ctx, 201, 428, 1.0), Some(false));
        assert_eq!(query(&ctx, 202, 428, 0.0), None);
        assert_eq!(query(&ctx, 201, 219, 7.0), Some(true));
        assert_eq!(query(&ctx, 202, 219, 7.0), None);
        assert_eq!(query(&ctx, PLAYER_REF_ID, 219, 2.0), None);
    }

    #[test]
    fn ctda_radiation_requires_resolved_contact_and_ignores_accumulated_rads() {
        use crate::director::ScriptDirector;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::{eval_condition, Condition, SpellEffectEntry, SpellRecord, WatrRecord};
        let mut esm = ts::esm_with(Vec::new());
        let mut scene = combat_scene(vec![ts::actor(201, Vec3::ZERO, None)]);
        scene.water = Some(crate::scene::WaterPlane {
            min_x: -20.0, max_x: 20.0, min_y: -20.0, max_y: 20.0, height: 20.0, water_id: Some(301),
        });
        esm.waters.insert(301, WatrRecord {
            form_id: 301, edid: String::new(), full_name: String::new(), noise_tex: String::new(),
            opacity: 100, flags: 0, material: 0, ambient_sound_id: None, actor_effect_id: Some(401),
            variant_ids: [None; 3], damage_per_sec: 0, shallow_color: [0; 4], deep_color: [0; 4],
            reflection_color: [0; 4], fog_near: 0.0, fog_far: 0.0,
        });
        let mut rpg = RpgState::default();
        rpg.rads = 90.0;
        let ai = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let dir = ScriptDirector::new();
        let mut sample = |esm: &EsmIndex, actors: &[ActorRuntime], pos| {
            dir.refresh_world_snapshot(&scene, esm, &mut rpg, &ai, actors, pos, false);
            rpg.build_condition_context(201, None, false, None)
        };
        let query = |ctx: &ConditionContext, run_on, comp_val| {
            eval_condition(&Condition {
                operator: 0, func_id: 503, param1: 0, param2: 0, comp_val, run_on, reference: 0,
            }, ctx)
        };
        let ctx = sample(&esm, &actors, Vec3::ZERO);
        assert_eq!(query(&ctx, 0, 0.0), None); // Missing XNAM spell.
        assert_eq!(query(&ctx, 1, 90.0), None);
        let effect = SpellEffectEntry { mgef_id: 501, magnitude: 6.0, area: 0, duration: 0, actor_value: 54 };
        esm.spells.insert(401, SpellRecord {
            form_id: 401, edid: String::new(), full_name: String::new(), effects: vec![
                SpellEffectEntry { mgef_id: 502, actor_value: 73, magnitude: 200.0, ..effect }, effect,
            ],
        });
        let ctx = sample(&esm, &actors, Vec3::ZERO);
        assert_eq!(query(&ctx, 0, 6.0), Some(true));
        assert_eq!(query(&ctx, 1, 90.0), Some(false));
        assert_eq!(query(&ctx, 1, 6.0), Some(true));
        actors[0].pos.z = 8.0; // Exactly at the contact threshold.
        let ctx = sample(&esm, &actors, Vec3::X.scale(21.0));
        assert_eq!(query(&ctx, 0, 0.0), None);
        assert_eq!(query(&ctx, 1, 0.0), None);
        esm.spells.get_mut(&401).unwrap().effects[1].magnitude = f32::NAN;
        assert_eq!(query(&sample(&esm, &actors, Vec3::ZERO), 1, 0.0), None);
        esm.spells.get_mut(&401).unwrap().effects.pop(); // Purified water.
        assert_eq!(query(&sample(&esm, &actors, Vec3::ZERO), 1, 0.0), Some(true));
        esm.spells.get_mut(&401).unwrap().effects.clear();
        assert_eq!(query(&sample(&esm, &actors, Vec3::ZERO), 1, 0.0), None);
        esm.spells.get_mut(&401).unwrap().effects.push(SpellEffectEntry { actor_value: -1, ..effect });
        assert_eq!(query(&sample(&esm, &actors, Vec3::ZERO), 1, 0.0), None);
        esm.spells.get_mut(&401).unwrap().effects.push(effect);
        assert_eq!(query(&sample(&esm, &actors, Vec3::ZERO), 1, 6.0), Some(true));
    }

    #[test]
    fn npc_hit_identifies_the_live_weapon_including_unequips() {
        let mut esm = ts::esm_with(vec![ts::npc(1, &[], 0, false, Some(ts::WEAP_PISTOL))]);
        let mut melee = ts::pistol();
        melee.form_id = 501;
        melee.anim_type = 1;
        esm.weapons.insert(melee.form_id, melee);
        let actors = [ts::actor(1, Vec3::ZERO, Some(ts::WEAP_PISTOL))];
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        for weapon in [Some(501), None] {
            rpg.actor_equipped.insert(1, weapon.into_iter().collect());
            rts[0].combat_target = Some(PLAYER_REF_ID);
            rts[0].attack_cooldown = 0.0;
            let events = step_actors_ai_rpg(0.05, Vec3::Y.scale(36.0), 0.0, &actors, &mut rts,
                &SpatialCollider::default(), true, Some(&esm), &mut rpg);
            assert_eq!(events.player_hits.len(), 1);
            assert_eq!(events.player_hits[0].weapon_id, weapon);
        }
    }

    #[test]
    fn ctda_knockdown_uses_the_transformed_body_axes() {
        use crate::director::ScriptDirector;
        use crate::radiant::RadiantAiState;
        use openbryo_formats::esm::{eval_condition, Condition};
        let esm = ts::esm_with(Vec::new());
        let mut creature = ts::actor(202, Vec3::Y, None);
        creature.is_creature = true;
        let scene = combat_scene(vec![ts::actor(201, Vec3::ZERO, None), creature]);
        let mut rpg = RpgState::default();
        let radiant = RadiantAiState::new(&scene, &esm);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let dir = ScriptDirector::new();
        let sample = |rpg: &mut RpgState, actors: &[ActorRuntime]| {
            dir.refresh_world_snapshot(&scene, &esm, rpg, &radiant, actors, Vec3::ZERO, false);
            rpg.build_condition_context(201, None, false, None)
        };
        let check = |ctx: &ConditionContext, id, func_id, expected| {
            let c = Condition {
                operator: 0, func_id, param1: 0, param2: 0, comp_val: 1.0, run_on: 2, reference: id,
            };
            assert_eq!(eval_condition(&c, ctx), expected);
        };
        let ctx = sample(&mut rpg, &actors);
        check(&ctx, 201, 106, None);
        check(&ctx, 202, 285, None);
        for rt in &mut actors {
            rt.knocked_timer = 1.0;
            rt.knocked_roll = -0.9;
            rt.knocked_pitch = 0.6;
            rt.yaw_rad = 0.0;
        }
        let ctx = sample(&mut rpg, &actors);
        // Humanoid local forward/left = -X/-Y, creature = +Y/-X.
        check(&ctx, 201, 106, Some(true));
        check(&ctx, 201, 285, Some(true));
        check(&ctx, 202, 106, Some(false));
        check(&ctx, 202, 285, Some(true));
        actors[0].yaw_rad = std::f32::consts::PI;
        actors[1].knocked_roll = f32::NAN;
        let ctx = sample(&mut rpg, &actors);
        check(&ctx, 201, 106, Some(false));
        check(&ctx, 201, 285, Some(false));
        check(&ctx, 202, 285, None);
    }

    fn test_weapon() -> (EsmIndex, RpgState) {
        let esm = ts::esm_with(vec![]);
        let mut rpg = RpgState::default();
        rpg.add_item(&esm, ts::WEAP_PISTOL, 1);
        rpg.equipped_weapon = Some(ts::WEAP_PISTOL);
        rpg.ammo_in_clip.insert(ts::WEAP_PISTOL, 2);
        (esm, rpg)
    }

    fn wall(y: f32, height: f32) -> SpatialCollider {
        let mut c = SpatialCollider::default();
        let a = Vec3::new(-200.0, y, 0.0);
        let b = Vec3::new(200.0, y, 0.0);
        let d = Vec3::new(-200.0, y, height);
        let e = Vec3::new(200.0, y, height);
        c.add_triangle(a, b, d);
        c.add_triangle(d, b, e);
        c
    }

    #[test]
    fn pellet_damage_pays_dt_per_hit_but_costs_one_trigger_pull() {
        let (mut esm, mut rpg) = test_weapon();
        let w = esm.weapons.get_mut(&ts::WEAP_PISTOL).unwrap();
        w.base_damage = 4;
        w.crit_mult = 0.0;
        w.combat.projectile_count = 7;
        w.combat.ammo_use = 2;
        w.combat.limb_damage_mult = 0.0;
        esm.gmst_by_name
            .insert("fmindammultiplier".into(), GmstValue::Float(0.125));
        let mut actor = ts::actor(2, Vec3::Y.scale(150.0), None);
        actor.dt = 1.0;
        let scene = combat_scene(vec![actor]);
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let attack = PlayerAttack::equipped(&esm, &rpg, false, StealthMovementKind::Still);
        assert_eq!(attack.pellets, 7);
        let raw = 4.0 * crate::combat::skill_damage_mult(Some(&esm), rpg.skill(Skill::Guns) as f32);
        assert!((attack.damage.base * 7.0 - raw).abs() < 1e-5);
        assert!(attack.consume(&esm, &mut rpg));
        let worn = rpg.equipped_weapon_condition();
        assert!(worn < 100.0);
        let events = fire_player_volley(
            attack,
            Vec3::Z.scale(60.0),
            Vec3::Y,
            false,
            &esm,
            &scene,
            &mut rts,
            &mut rpg,
            &mut vec![],
        );
        assert_eq!(events.len(), 1);
        let ShotOutcome::Actor(hit) = &events[0].1 else {
            panic!("expected hitscan")
        };
        assert!((hit.damage - raw * 0.125).abs() < 1e-5);
        assert_eq!(rts[0].limb_conditions, [100.0; 6]);
        assert_eq!(rpg.ammo_in_clip[&ts::WEAP_PISTOL], 0);
        rpg.ammo_in_clip.insert(ts::WEAP_PISTOL, 1);
        assert!(!attack.consume(&esm, &mut rpg));
        assert_eq!(rpg.ammo_in_clip[&ts::WEAP_PISTOL], 1);
        assert_eq!(rpg.equipped_weapon_condition(), worn);
    }

    #[test]
    fn spread_crit_and_cooldown_follow_weapon_and_player_stats() {
        let (mut esm, mut rpg) = test_weapon();
        let w = esm.weapons.get_mut(&ts::WEAP_PISTOL).unwrap();
        w.min_spread = 0.5;
        w.spread = 1.5;
        w.combat.skill_av = Skill::EnergyWeapons.av_index() as i32;
        w.combat.skill_req = 70;
        w.combat.strength_req = 8;
        w.crit_damage = 7;
        w.crit_mult = 2.0;
        let attack = |rpg: &RpgState, aim| PlayerAttack::equipped(&esm, rpg, aim, StealthMovementKind::Still);
        let novice = attack(&rpg, false);
        assert!((novice.cooldown - 0.47).abs() < 1e-5);
        assert!(attack(&rpg, true).spread < novice.spread);
        rpg.skill_points_spent[Skill::EnergyWeapons.index()] = 85;
        let expert = attack(&rpg, false);
        assert!(expert.damage.base > novice.damage.base && expert.spread < novice.spread);
        rpg.limb_conditions[Limb::LeftArm.index()] = 0.0;
        assert!(attack(&rpg, false).spread > expert.spread);
        let mut replay = rpg.clone();
        let dir = expert.direction(Vec3::Y, &mut rpg);
        assert_eq!(dir, expert.direction(Vec3::Y, &mut replay));
        assert_ne!(dir, expert.direction(Vec3::Y, &mut rpg));
        rpg.cached_stat_mods.crit_chance_bonus = 95.0;
        let crit = attack(&rpg, false).roll_damage(&esm, &mut rpg, false, false);
        assert!(crit.critical && !crit.sneak);
        assert_eq!(crit.resolve(Some(&esm), 0.0, 2.0), (expert.damage.base + 7.0) * 2.0);
        let w = esm.weapons.get_mut(&ts::WEAP_PISTOL).unwrap();
        w.combat = Default::default();
        let legacy = PlayerAttack::equipped(&esm, &rpg, false, StealthMovementKind::Still);
        assert!((legacy.cooldown - 0.32).abs() < 1e-5);
        assert_eq!(legacy.pellets, 1);
        assert_eq!(legacy.skill, rpg.skill(Skill::Guns));
        assert_eq!(weapon_vats_ap_cost(&esm, &rpg), 20.0);
    }

    #[test]
    fn vats_shot_keeps_action_across_onfire_swap_and_clears_on_dry_fire() {
        use crate::director::ScriptDirector;
        use crate::radiant::RadiantAiState;
        use crate::script::{BLOCK_ON_FIRE, FN_EQUIP_ITEM};
        use openbryo_formats::esm::{eval_condition_with_esm, BaseObject, Condition, ScriptRecord, CTDA_GET_VATS_VALUE};
        let (mut esm, mut rpg) = test_weapon();
        let fired = ts::WEAP_PISTOL;
        let replacement = fired + 1;
        let mut rifle = ts::pistol();
        rifle.form_id = replacement;
        rifle.anim_type = 6;
        esm.weapons.insert(replacement, rifle);
        esm.base_objects.insert(fired, BaseObject {
            form_id: fired, sig: *b"WEAP", edid: String::new(), full_name: String::new(),
            desc: String::new(), model: None, alt_textures: vec![], open_sound_id: None,
            close_sound_id: None, script_id: Some(501), furn_marker_flags: 0,
        });
        // Begin OnFire / Player.EquipItem replacement / End
        let mut bytecode = vec![0x10, 0, 6, 0];
        bytecode.extend(BLOCK_ON_FIRE.to_le_bytes());
        bytecode.extend(17u32.to_le_bytes());
        bytecode.extend([0x1c, 0, 1, 0]);
        bytecode.extend(FN_EQUIP_ITEM.to_le_bytes());
        bytecode.extend([5, 0, 1, 0, b'r', 2, 0, 0x11, 0, 0, 0]);
        esm.scripts.insert(501, ScriptRecord { form_id: 501, edid: String::new(), script_type: 0,
            ref_count: 2, compiled_size: bytecode.len() as u32, var_count: 0, bytecode,
            vars: vec![], refs: vec![PLAYER_REF_ID, replacement] });
        rpg.add_item(&esm, replacement, 1);
        rpg.ammo_in_clip.insert(fired, 1);
        rpg.ap = 100.;
        rpg.rng_seed = 1;
        let scene = combat_scene(vec![ts::actor(55, Vec3::Y.scale(180.), None)]);
        let mut actors = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut ai = RadiantAiState::new(&scene, &esm);
        let mut director = ScriptDirector::new();
        let eye = Vec3::Z.scale(80.);
        director.refresh_world_snapshot(&scene, &esm, &mut rpg, &ai, &actors, eye, false);
        let query = |rpg: &RpgState, selector, arg, expected| {
            let ctx = rpg.build_condition_context(crate::polish::PLAYER_BASE_ID, None, false, None);
            eval_condition_with_esm(&Condition { operator: 0, comp_val: expected,
                func_id: CTDA_GET_VATS_VALUE, param1: selector, param2: arg, run_on: 0, reference: 0 }, &ctx, &esm)
        };
        assert_eq!(query(&rpg, 6, 18, 0.), None);
        let mut session = VatsSession::try_open(eye, Vec3::Y, &esm, &scene, &actors, &rpg).unwrap();
        let queued = session.queue_selected_with_esm(Some(&esm), eye, &scene, &actors, &rpg).unwrap();
        assert!(session.start_execution());
        let hp = actors[0].hp;
        let (event, done) = session.step_execution(0.1, &esm, &scene, &mut actors, &mut rpg);
        let shot = event.unwrap();
        assert!(done && shot.hit && !shot.killed);
        assert_eq!(rpg.ammo_in_clip[&fired], 0);
        assert_eq!((shot.weapon, shot.action), (Some(fired), Some(3)));
        let out = director.on_weapon_fire(shot.weapon, PLAYER_REF_ID, &scene, &esm, &mut rpg,
            &mut ai, &mut actors, eye, 12.);
        assert_eq!(out.blocks_executed, 1);
        assert_eq!(rpg.equipped_weapon, Some(replacement));
        director.set_vats_shot(&mut rpg, Some(&shot), &actors, eye);
        assert_eq!(query(&rpg, 0, fired, 1.), Some(true));
        assert_eq!(query(&rpg, 0, replacement, 1.), Some(false));
        assert_eq!(query(&rpg, 15, 3, 1.), Some(true));
        assert_eq!(query(&rpg, 6, 3, 1.), Some(true));
        assert_eq!(query(&rpg, 6, 4, 1.), Some(false));
        assert_eq!(query(&rpg, 6, 18, 0.), Some(true));
        for selector in [9, 10, 16, 17, 99] { assert_eq!(query(&rpg, selector, 0, 0.), None); }
        director.refresh_world_snapshot(&scene, &esm, &mut rpg, &ai, &actors, eye, false);
        assert_eq!(query(&rpg, 6, 3, 1.), Some(true));
        director.set_vats_shot(&mut rpg, None, &actors, eye);
        director.refresh_world_snapshot(&scene, &esm, &mut rpg, &ai, &actors, eye, false);
        assert_eq!(query(&rpg, 6, 18, 0.), None);
        assert_eq!(actors[0].hp, hp-shot.damage);
        assert_eq!(rpg.ap, 100.-queued.ap_cost);
        assert_eq!(director.block_type_counts[&BLOCK_ON_FIRE], 1);

        // Losing the last round between queueing and execution must not emit a shot.
        rpg.ammo_in_clip.insert(replacement, 1);
        let mut dry = VatsSession::try_open(eye, Vec3::Y, &esm, &scene, &actors, &rpg).unwrap();
        dry.queue_selected_with_esm(Some(&esm), eye, &scene, &actors, &rpg).unwrap();
        rpg.ammo_in_clip.insert(replacement, 0);
        let before = (rpg.ap, rpg.rng_seed, rpg.equipped_weapon_condition(), actors[0].hp);
        assert!(dry.start_execution());
        let (event, done) = dry.step_execution(0.1, &esm, &scene, &mut actors, &mut rpg);
        assert!(done && event.is_none());
        assert_eq!(query(&rpg, 6, 4, 0.), None);
        assert_eq!(before, (rpg.ap, rpg.rng_seed, rpg.equipped_weapon_condition(), actors[0].hp));
    }

    #[test]
    fn vats_part_cover_ap_and_damage_match_execution() {
        let (mut esm, mut rpg) = test_weapon();
        let w = esm.weapons.get_mut(&ts::WEAP_PISTOL).unwrap();
        w.combat.ap_override = 56.0;
        w.combat.vats_to_hit = 5;
        w.crit_mult = 0.0;
        esm.body_part_datas.insert(
            0x1d,
            BptdRecord {
                form_id: 0x1d,
                edid: String::new(),
                model: None,
                ragdoll_id: None,
                parts: vec![BodyPartEntry {
                    actor_value: 25,
                    part_type: 1,
                    to_hit_chance: 12,
                    damage_mult: 0.25,
                    health_percent: 2,
                    ..Default::default()
                }],
            },
        );
        let mut scene = combat_scene(vec![ts::actor(2, Vec3::Y.scale(200.0), None)]);
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let origin = Vec3::Z.scale(100.0);
        rpg.ap = 100.0;
        rpg.rng_seed = 1;
        rpg.gmst.vats_crit_bonus = 0.0;
        let mut session = VatsSession::try_open(origin, Vec3::Y, &esm, &scene, &rts, &rpg).unwrap();
        let stats = session.part_stats_with_esm(Some(&esm), origin, &scene, &rts, &rpg);
        assert!(stats[0].hit_chance < stats[1].hit_chance);
        assert_eq!(stats[0].damage_mult, 0.25);
        assert_eq!(stats[0].projected_damage, stats[1].projected_damage * 0.25);
        scene.collider = wall(100.0, 95.0);
        assert!(session
            .queue_selected_with_esm(Some(&esm), origin, &scene, &rts, &rpg)
            .is_err());
        session.selected_part = 0;
        let shot = session
            .queue_selected_with_esm(Some(&esm), origin, &scene, &rts, &rpg)
            .unwrap();
        assert_eq!(shot.hit_chance, stats[0].hit_chance);
        assert_eq!(shot.ap_cost, 56.0);
        assert!(session.start_execution());
        let (event, done) = session.step_execution(0.1, &esm, &scene, &mut rts, &mut rpg);
        let hit = event.unwrap();
        assert!(done && hit.hit && !hit.crit && !hit.crippled_legs);
        assert_eq!(hit.damage, shot.expected_damage);
        assert_eq!(rpg.ap, 44.0);
        // An empty trigger must not burn AP or wear the weapon, even if the clip changed after queueing.
        let mut dry = VatsSession::try_open(origin, Vec3::Y, &esm, &scene, &rts, &rpg).unwrap();
        rpg.ap = 100.0;
        dry.selected_part = 0;
        dry.queue_selected_with_esm(Some(&esm), origin, &scene, &rts, &rpg).unwrap();
        rpg.ammo_in_clip.insert(ts::WEAP_PISTOL, 0);
        let cond = rpg.equipped_weapon_condition();
        assert!(dry.start_execution());
        let (event, done) = dry.step_execution(0.1, &esm, &scene, &mut rts, &mut rpg);
        assert!(done && event.is_none());
        assert_eq!(rpg.ap, 100.0);
        assert_eq!(rpg.equipped_weapon_condition(), cond);
        assert_eq!(rts[0].limb_conditions[Limb::Head.index()], 0.0);
        assert_eq!(rts[0].combat_target, Some(PLAYER_REF_ID));
    }

    #[test]
    fn observer_perception_light_sound_and_alert_decay_are_independent() {
        let mut npc = ts::npc(1, &[ts::FAC_PG], 1, false, Some(ts::WEAP_PISTOL));
        npc.stats.special[1] = 2;
        let esm = ts::esm_with(vec![npc]);
        let mut scene = combat_scene(vec![ts::actor(1, Vec3::new(0.0, 300.0, 0.0), Some(ts::WEAP_PISTOL))]);
        scene.is_interior = true;
        scene.ambient_color = [0.4; 3];
        let mut rpg = RpgState::default();
        rpg.player_sneaking = true;
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        rts[0].yaw_rad = actor_facing_yaw_rad(0.0, -1.0, false);
        assert_eq!(actor_perception(Some(&esm), &scene.actors[0]), 2);
        let sample = |scene: &Scene, rpg: &RpgState, rts: &mut [ActorRuntime], movement| {
            sample_player_perception(
                &esm,
                rpg,
                scene,
                rts,
                Vec3::ZERO,
                Vec3::Z.scale(64.0),
                12.0,
                movement,
                false,
            );
            rts[0].observation.unwrap()
        };
        let still = StealthMovementKind::Still;
        assert!(!sample(&scene, &rpg, &mut rts, still).seen);
        rpg.script_locals.insert((1, 0x8006), 10.0);
        assert!(sample(&scene, &rpg, &mut rts, still).seen);
        scene.ambient_color = [0.0; 3];
        assert!(!sample(&scene, &rpg, &mut rts, still).seen);
        let sprint = sample(&scene, &rpg, &mut rts, StealthMovementKind::Sprint);
        assert!(sprint.heard.is_some());
        assert!(!sprint.seen);
        scene.point_lights.push(crate::scene::PointLight {
            pos: Vec3::Z.scale(75.0),
            color: [1.0; 3],
            radius: 200.0,
            intensity: 1.0,
            falloff: 1.0,
            flicker: false,
            phase: 0.0,
            flags: 0,
        });
        assert!(sample(&scene, &rpg, &mut rts, still).seen);
        let tick = |scene: &Scene, rpg: &mut RpgState, rts: &mut [ActorRuntime], pos| {
            step_actors_ai_rpg(
                0.05,
                pos,
                0.0,
                &scene.actors,
                rts,
                &scene.collider,
                true,
                Some(&esm),
                rpg,
            )
        };
        tick(&scene, &mut rpg, &mut rts, Vec3::ZERO);
        assert_eq!(rts[0].combat_target, Some(PLAYER_REF_ID));
        scene.collider = wall(50.0, 180.0);
        let obs = sample(&scene, &rpg, &mut rts, still);
        assert!(!obs.los && !obs.seen && obs.heard.is_none());
        rpg.push_noise_event(Vec3::ZERO, 1, 100.0, 1.0);
        assert!(sample(&scene, &rpg, &mut rts, still).heard.is_none());
        rpg.push_noise_event(Vec3::ZERO, PLAYER_REF_ID, 100.0, 1.0);
        assert!(sample(&scene, &rpg, &mut rts, still).heard.is_none());
        rpg.gmst.sneak_sound_los_mult = 1.0;
        let obs = sample(&scene, &rpg, &mut rts, still);
        assert!(!obs.seen && obs.heard == Some(Vec3::ZERO));
        rpg.active_noise_events.clear();
        sample(&scene, &rpg, &mut rts, still);
        for _ in 0..70 {
            let events = tick(&scene, &mut rpg, &mut rts, Vec3::new(700.0, 0.0, 0.0));
            assert!(events.tracers.is_empty());
        }
        assert_eq!(rts[0].last_known_pos, Vec3::ZERO);
        assert_eq!(rts[0].combat_target, None);
    }

    #[test]
    fn helpers_do_not_choose_between_friends_but_can_defend_them_against_outsiders() {
        use openbryo_formats::factions::PLAYER_FACTION_ID;
        let esm = ts::esm_with(vec![
            ts::npc(1, &[101], 0, false, None),
            ts::npc(2, &[102], 0, false, None),
            ts::npc(3, &[103], 0, false, None),
        ]);
        let actors: Vec<_> = (1..=3).map(|id| ts::actor(id, Vec3::X.scale(id as f32 * 225.0), None)).collect();
        let tick = |rpg: &mut RpgState, rts: &mut [ActorRuntime]| {
            step_actors_ai_rpg(1.0/30.0, Vec3::Y.scale(500.0), 0.0, &actors, rts,
                &SpatialCollider::default(), false, Some(&esm), rpg);
        };
        for (source, target) in [(1, 3), (2, 2)] {
            // Test both copying an ally's target and noticing an attacker aiming at an ally.
            let mut rpg = RpgState::default();
            rpg.faction_runtime.set_ally(101, 102, false, true);
            let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
            rts[source].combat_target = Some(target);
            tick(&mut rpg, &mut rts);
            assert_eq!(rts[0].combat_target, Some(3), "defend a real ally from a neutral outsider");
            rpg.faction_runtime.set_ally(101, 103, true, false);
            tick(&mut rpg, &mut rts);
            assert_eq!(rts[0].combat_target, None, "drop an automatic target after a new friendship");
            rpg.faction_runtime.set_ally(101, 103, false, false);
            tick(&mut rpg, &mut rts);
            assert_eq!(rts[0].combat_target, None, "both are allies");
            rts[0].combat_target = Some(3);
            tick(&mut rpg, &mut rts);
            assert_eq!(rts[0].combat_target, Some(3), "direct orders take priority");
        }
        let mut rpg = RpgState::default();
        rpg.faction_runtime.set_ally(101, 102, false, false);
        rpg.faction_runtime.set_ally(101, PLAYER_FACTION_ID, true, false);
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        rts[1].combat_target = Some(PLAYER_REF_ID);
        tick(&mut rpg, &mut rts);
        assert_eq!(rts[0].combat_target, None);
        rpg.pc_enemy_factions.insert(101);
        tick(&mut rpg, &mut rts);
        assert_eq!(rts[0].combat_target, Some(PLAYER_REF_ID));
    }

    #[test]
    fn helpers_do_not_relay_an_inherited_player_target_forever() {
        // A and C share no allegiance. B belongs to both of their groups.
        let esm = ts::esm_with(vec![
            ts::npc(1, &[101], 0, false, None),
            ts::npc(2, &[101, 102], 0, false, None),
            ts::npc(3, &[102], 0, false, None),
        ]);
        let actors: Vec<_> = (1..=3).map(|id| {
            ts::actor(id, Vec3::X.scale(id as f32 * 90.0), None)
        }).collect();
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        let mut tick = |rts: &mut [ActorRuntime]| {
            step_actors_ai_rpg(
                1.0 / 30.0, Vec3::Y.scale(550.0), 0.0, &actors, rts,
                &SpatialCollider::default(), true, Some(&esm), &mut rpg,
            );
        };
        rts[2].combat_target = Some(PLAYER_REF_ID);
        for _ in 0..3 { tick(&mut rts); }
        assert_eq!(rts[1].combat_target, Some(PLAYER_REF_ID), "B helps C");
        assert_eq!(rts[0].combat_target, None, "A is not C's ally");
        rts[2].state = ActorAiState::Dead;
        tick(&mut rts);
        assert_eq!(rts[1].combat_target, None);
        assert!(!rts[0].hostile && !rts[1].hostile);
        // A still responds to a direct attack or order given to B.
        rts[1].combat_target = Some(PLAYER_REF_ID);
        tick(&mut rts);
        assert_eq!(rts[0].combat_target, Some(PLAYER_REF_ID));
    }

    #[test]
    fn passive_companions_defend_only_visible_threats_and_respect_wait() {
        let esm = ts::esm_with(vec![
            ts::npc(1, &[ts::FAC_TOWN], 1, false, Some(ts::WEAP_PISTOL)),
            ts::npc(2, &[ts::FAC_PG], 1, false, None),
        ]);
        let actors = vec![ts::actor(1, Vec3::ZERO, None), ts::actor(2, Vec3::Y.scale(400.0), None)];
        let mut rpg = RpgState::default();
        rpg.companions
            .recruit(&esm, 1, 1, false, "", "", 0, "", "", [0.0; 3], 80.0);
        let c = rpg.companions.get_mut(1).unwrap();
        c.aggressive = false;
        c.stance_wait = true;
        c.equipped_weapon = Some(ts::WEAP_PISTOL);
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        rts[0].attack_cooldown = 0.0;
        let tick = |rpg: &mut RpgState, rts: &mut [ActorRuntime], collider: &SpatialCollider| {
            step_actors_ai_rpg(
                0.05,
                Vec3::Y.scale(1000.0),
                0.0,
                &actors,
                rts,
                collider,
                true,
                Some(&esm),
                rpg,
            )
        };
        let clear = SpatialCollider::default();
        tick(&mut rpg, &mut rts, &clear);
        assert_eq!(rts[0].combat_target, None);
        assert_eq!(rts[1].combat_target, Some(PLAYER_REF_ID));
        tick(&mut rpg, &mut rts, &wall(100.0, 200.0));
        assert_eq!(rts[0].combat_target, None);
        let events = tick(&mut rpg, &mut rts, &clear);
        assert_eq!(rts[0].combat_target, Some(2));
        assert!(!rts[0].hostile);
        assert_eq!(rts[0].pos, Vec3::ZERO);
        assert!(events.tracers.iter().any(|t| t.shooter_idx == 0 && !t.hit_player));
        assert!(rts[1].hp < actors[1].max_hp);
        let [hit] = events.npc_hits.as_slice() else { panic!("expected one companion hit") };
        assert_eq!((hit.attacker_ref_id, hit.victim_ref_id, hit.weapon_id), (1, 2, Some(ts::WEAP_PISTOL)));
    }

    #[test]
    fn scripted_target_beats_nearer_enemies_and_melee_cannot_cross_cover() {
        let actors = vec![
            ts::actor(1, Vec3::ZERO, None),
            ts::actor(2, Vec3::Y.scale(80.0), None),
            ts::actor(3, Vec3::X.scale(40.0), None),
        ];
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        rts[0].attack_cooldown = 0.0;
        rts[0].combat_target = Some(2);
        step_actors_ai(0.05, Vec3::Y.scale(20.0), 0.0, &actors, &mut rts, &wall(30.0, 200.0));
        assert_eq!(rts[1].hp, 80.0);
        let events = step_actors_ai_rpg(
            0.05,
            Vec3::Y.scale(20.0),
            0.0,
            &actors,
            &mut rts,
            &SpatialCollider::default(),
            true,
            None,
            &mut rpg,
        );
        assert!(events.player_hits.is_empty());
        assert_eq!(events.npc_hits.len(), 1);
        assert_eq!(events.npc_hits[0].weapon_id, None);
        assert!(rts[1].hp < 80.0);
        assert_eq!(rts[2].hp, 80.0);
        assert_eq!(rts[1].combat_target, Some(1));
    }

    #[test]
    fn reload_uses_remaining_rounds_and_reachable_csty_cover() {
        use openbryo_formats::esm::CstyRecord;
        let mut esm = ts::esm_with(vec![ts::npc(1, &[], 0, false, Some(ts::WEAP_PISTOL))]);
        let w = esm.weapons.get_mut(&ts::WEAP_PISTOL).unwrap();
        w.combat.ammo_use = 2;
        w.clip_size = 3;
        esm.combat_styles.insert(
            3,
            CstyRecord {
                form_id: 3,
                edid: String::new(),
                dodge_chance: 100,
                lr_chance: 100,
                strafe_mult: 1.0,
                ranged_mult: 1.0,
                cover_search_radius: 140.0,
                take_cover_chance: 100.0,
            },
        );
        let actors = [ts::actor(1, Vec3::ZERO, Some(ts::WEAP_PISTOL))];
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&actors, &rpg);
        rts[0].combat_target = Some(PLAYER_REF_ID);
        rts[0].combat_style_override = Some(3);
        rts[0].attack_cooldown = 0.0;
        rts[0].yaw_rad = actor_facing_yaw_rad(0.0, 1.0, false);
        let mut collider = SpatialCollider::default();
        collider.add_triangle(
            Vec3::new(20.0, 100.0, 0.0),
            Vec3::new(230.0, 100.0, 0.0),
            Vec3::new(20.0, 100.0, 240.0),
        );
        let ev = step_actors_ai_rpg(
            0.05,
            Vec3::Y.scale(400.0),
            0.0,
            &actors,
            &mut rts,
            &collider,
            true,
            Some(&esm),
            &mut rpg,
        );
        assert_eq!(ev.tracers.len(), 1);
        assert_eq!(rts[0].shots_fired, 0);
        assert!((rts[0].attack_cooldown - (0.47 + 1.6)).abs() < 1e-4);
        assert_eq!(rts[0].strafe_dir, -1.0);
        let goal = rts[0].cover_goal.expect("cover available to the right");
        assert!(goal.x > 0.0 && goal.sub(rts[0].pos).length() <= 140.0);
        let x = rts[0].pos.x;
        step_actors_ai_rpg(
            0.05,
            Vec3::Y.scale(400.0),
            0.0,
            &actors,
            &mut rts,
            &collider,
            true,
            Some(&esm),
            &mut rpg,
        );
        assert!(rts[0].pos.x > x);
    }

    #[test]
    fn projectile_preserves_launch_damage_and_stops_at_cover() {
        use openbryo_formats::esm::{AmmoRecord, ProjRecord};
        let (mut esm, mut rpg) = test_weapon();
        let w = esm.weapons.get_mut(&ts::WEAP_PISTOL).unwrap();
        w.combat.projectile_count = 7;
        w.crit_mult = 0.0;
        w.ammo_id = Some(8);
        w.projectile_id = Some(9);
        esm.ammos.insert(
            8,
            AmmoRecord {
                form_id: 8,
                edid: String::new(),
                full_name: String::new(),
                short_name: String::new(),
                abbr: String::new(),
                model: None,
                speed: 0.0,
                flags: 0,
                value: 0,
                clip_rounds: 0,
                weight: 0.0,
                proj_per_shot: 1,
                ammo_effect_ids: vec![],
            },
        );
        esm.projectiles.insert(
            9,
            ProjRecord {
                form_id: 9,
                edid: String::new(),
                full_name: String::new(),
                flags: 0,
                proj_type: 1,
                gravity: 0.0,
                speed: 10000.0,
                range: 200.0,
                light_id: None,
                explosion_id: None,
                impact_force: 0.0,
                explosion_proximity: 0.0,
                explosion_timer: 0.0,
            },
        );
        let mut scene = combat_scene(vec![ts::actor(2, Vec3::Y.scale(150.0), None)]);
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let mut proj = Vec::new();
        let attack = PlayerAttack::equipped(&esm, &rpg, true, StealthMovementKind::Still);
        assert_eq!(attack.pellets, 1, "AMMO slug overrides WEAP buckshot");
        for blocked in [true, false] {
            scene.collider = if blocked {
                wall(10.0, 120.0)
            } else {
                SpatialCollider::default()
            };
            rpg.equipped_weapon = Some(ts::WEAP_PISTOL);
            assert!(attack.consume(&esm, &mut rpg));
            let direct = fire_player_volley(
                attack,
                Vec3::Z.scale(60.0),
                Vec3::Y,
                false,
                &esm,
                &scene,
                &mut rts,
                &mut rpg,
                &mut proj,
            );
            assert!(direct.is_empty());
            assert_eq!(proj.len(), 1);
            rpg.equipped_weapon = None;
            let events = crate::layer3::step_active_projectiles(
                0.05,
                &mut proj,
                &esm,
                &scene,
                &scene.actors,
                &mut rts,
                &mut rpg,
            );
            assert!(proj.is_empty());
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].hits.is_empty(), blocked);
            if !blocked {
                assert_eq!(events[0].hits[0].damage, attack.damage.base);
            }
        }
    }

    #[test]
    fn stealth_states_sneak_crit_ranged_allies_and_ghost_town_gunfight_chain() {
        let esm = ts::esm_with(vec![
            ts::npc(1, &[ts::FAC_PG], 1, false, Some(ts::WEAP_PISTOL)),
            ts::npc(2, &[ts::FAC_TOWN], 1, false, Some(ts::WEAP_PISTOL)),
        ]);
        let collider = SpatialCollider::default();
        let actors = vec![
            ts::actor(1, Vec3::new(0.0, 700.0, 0.0), Some(ts::WEAP_PISTOL)),
            ts::actor(2, Vec3::new(40.0, 120.0, 0.0), Some(ts::WEAP_PISTOL)),
        ];
        let rpg0 = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&actors, &rpg0);
        // Observer 0 is treated as hostile for the stealth checks below.
        runtimes[0].hostile = true;

        // Standing -> Standing
        assert_eq!(
            compute_stealth_state(false, Vec3::ZERO, Vec3::new(0.0, 0.0, 96.0), 50, &actors, &runtimes, &collider),
            StealthState::Standing
        );
        // Crouching far behind the hostile observer with high Sneak -> Hidden
        runtimes[0].yaw_rad = actor_facing_yaw_rad(0.0, 1.0, false);
        runtimes[1].yaw_rad = actor_facing_yaw_rad(0.0, 1.0, false);
        assert_eq!(
            compute_stealth_state(true, Vec3::ZERO, Vec3::new(0.0, 0.0, 64.0), 80, &actors, &runtimes, &collider),
            StealthState::Hidden
        );
        // Crouching right in front of the hostile observer facing us -> Danger
        runtimes[0].yaw_rad = actor_facing_yaw_rad(0.0, -1.0, false);
        assert_eq!(
            compute_stealth_state(true, Vec3::new(0.0, 560.0, 0.0), Vec3::new(0.0, 560.0, 64.0), 15, &actors, &runtimes, &collider),
            StealthState::Danger
        );

        // Data-driven ranged combat: the town NPC (FACT town -> PG = Enemy, AIDT aggressive) fires the
        // WEAP-backed pistol at the Powder Ganger; damage comes from WEAP DATA x skill GMST.
        runtimes[1].attack_cooldown = 0.0;
        let mut rpg_ai = RpgState::default();
        let mut hp_before = runtimes[0].hp;
        let mut fired = false;
        for _ in 0..30 {
            let ev = step_actors_ai_rpg(0.03, Vec3::new(0.0, -2500.0, 0.0), 0.0, &actors, &mut runtimes, &collider, true, Some(&esm), &mut rpg_ai);
            fired |= ev.tracers.iter().any(|t| t.shooter_idx == 1 && !t.hit_player);
            if runtimes[0].hp < hp_before {
                break;
            }
            hp_before = runtimes[0].hp;
        }
        assert!(fired, "town NPC should emit a ranged tracer against the enemy-faction NPC");
        assert!(runtimes[0].hp < 80.0, "enemy-faction NPC should take damage from WEAP-driven gunfire");
        assert!(runtimes[0].hostile, "PG faction (XNAM Enemy to PlayerFaction) + aggression 1 => hostile");
        assert!(!runtimes[1].hostile, "town faction (XNAM Ally to PlayerFaction) must not be hostile");

        // 2x Sneak Attack Critical doubles hitscan damage cleanly
        let scene = combat_scene(actors);
        let mut rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        let out = fire_hitscan_shot_ex(
            Vec3::new(0.0, 0.0, 60.0),
            Vec3::new(0.0, 1.0, 0.0),
            20.0,
            2000.0,
            true,
            &scene,
            &mut rts,
            &mut rpg,
        );
        match out {
            ShotOutcome::Actor(hit) => {
                assert!(hit.sneak_crit);
                assert!((hit.damage - 40.0).abs() < 1e-3);
            }
            other => panic!("expected Actor hit, got {other:?}"),
        }
    }

    #[test]
    fn all_six_classic_fnv_traits_apply_real_mechanical_tradeoffs() {
        let mut base = RpgState::default();
        let tags = [false; 13];
        base.apply_chargen_full([5, 5, 5, 5, 5, 5, 5], tags, "Courier Six", vec![]);

        // 1. Wild Wasteland: unlocks Mojave easter-egg toasts
        assert!(base.wild_wasteland_toast("chargen", false).is_none());
        let mut ww = base.clone();
        ww.apply_chargen_full(
            [5, 5, 5, 5, 5, 5, 5],
            tags,
            "Vegas Ghost",
            vec![Trait::WildWasteland],
        );
        assert_eq!(ww.courier_name, "Vegas Ghost");
        assert!(ww.wild_wasteland_toast("chargen", false).is_some());
        assert!(ww.wild_wasteland_toast("gunfight", true).is_some());

        // 2. Trigger Discipline: +20% firearm VATS accuracy, -15% firearm fire rate
        let mut td = base.clone();
        td.apply_chargen_full(
            [5, 5, 5, 5, 5, 5, 5],
            tags,
            "Courier Six",
            vec![Trait::TriggerDiscipline],
        );
        assert!((td.vats_accuracy_bonus(false) - 20.0).abs() < 1e-4);
        assert_eq!(td.vats_accuracy_bonus(true), 0.0);
        assert!((td.fire_cooldown_multiplier(false) - (1.0 / 0.85)).abs() < 1e-4);
        assert_eq!(td.fire_cooldown_multiplier(true), 1.0);

        // 3. Four Eyes: +1 PER while wearing eyewear/armor, -1 base PER unequipped
        let mut fe = base.clone();
        fe.equipped_armor = None;
        fe.apply_chargen_full(
            [5, 5, 5, 5, 5, 5, 5],
            tags,
            "Courier Six",
            vec![Trait::FourEyes],
        );
        assert_eq!(fe.effective_special()[1], 4);
        fe.equipped_armor = Some(0x0012_3456);
        assert_eq!(fe.effective_special()[1], 6);

        // 4. Good Natured: +5 Speech/Med/Rep/Sci/Barter, -5 Guns/Expl/Melee/Unarmed/Energy
        let mut gn = base.clone();
        gn.apply_chargen_full(
            [5, 5, 5, 5, 5, 5, 5],
            tags,
            "Courier Six",
            vec![Trait::GoodNatured],
        );
        assert_eq!(gn.skill(Skill::Speech), base.skill(Skill::Speech) + 5);
        assert_eq!(gn.skill(Skill::Medicine), base.skill(Skill::Medicine) + 5);
        assert_eq!(gn.skill(Skill::Barter), base.skill(Skill::Barter) + 5);
        assert_eq!(gn.skill(Skill::Guns), base.skill(Skill::Guns) - 5);
        assert_eq!(gn.skill(Skill::Explosives), base.skill(Skill::Explosives) - 5);

        // 5. Heavy Handed: +20% melee/explosive damage, -20% crit bonus
        let mut hh = base.clone();
        hh.apply_chargen_full(
            [5, 5, 5, 5, 5, 5, 5],
            tags,
            "Courier Six",
            vec![Trait::HeavyHanded],
        );
        assert!(
            (hh.weapon_damage_multiplier(true) - base.weapon_damage_multiplier(true) * 1.20).abs()
                < 1e-4
        );
        assert!((hh.explosive_damage_multiplier() - 1.20).abs() < 1e-4);
        assert!((hh.adjust_crit_multiplier(1.5) - 1.3).abs() < 1e-4);
        assert!((hh.adjust_crit_multiplier(2.0) - 1.8).abs() < 1e-4);

        // 6. Small Frame: +1 AGI (and +4 Max AP), -15 max carry weight
        let mut sf = base.clone();
        sf.apply_chargen_full(
            [5, 5, 5, 5, 5, 5, 5],
            tags,
            "Courier Six",
            vec![Trait::SmallFrame],
        );
        assert_eq!(sf.effective_special()[5], 6);
        assert!((sf.max_ap - (base.max_ap + 4.0)).abs() < 1e-3);
        assert!((sf.max_weight() - (base.max_weight() - 15.0)).abs() < 1e-3);
    }

    #[test]
    fn stage1_light_noise_witness_stealth_transitions() {
        let gmst = GmstRules::authentic_fnv_defaults();
        let noon = compute_stealth_light_factor(13.0, false, false);
        let night = compute_stealth_light_factor(2.0, false, false);
        let night_light = compute_stealth_light_factor(2.0, false, true);
        assert!(noon > night * 2.5);
        assert!(night_light > night + 0.50);

        let collider = SpatialCollider::default();
        let witness = ActorInstance {
            form_id: 0x10_4C79,
            base_id: 0x10_4C78,
            race_id: None,
            name: "Chet".into(),
            edid: "GSChet".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 100.0,
            attack_damage: 8.0,
            dt: 0.0,
            has_ranged_weapon: false, equipped_weapon_id: None, initially_dead: false,
            loot_items: Vec::new(),
            transform: Transform {
                translation: Vec3::new(0.0, 200.0, 0.0),
                rotation: Mat3::from_refr_euler(0.0, 0.0, std::f32::consts::PI), // facing -Y toward origin
                scale: 1.0,
            },
            local_aabb: Aabb {
                min: Vec3::new(-20.0, -20.0, 0.0),
                max: Vec3::new(20.0, 20.0, 112.0),
            },
            local_height: 112.0,
            aabb: Aabb {
                min: Vec3::new(-20.0, 180.0, 0.0),
                max: Vec3::new(20.0, 220.0, 112.0),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
        };
        let rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(&[witness.clone()], &rpg);
        rts[0].yaw_rad = actor_facing_yaw_rad(0.0, -1.0, false); // facing -Y

        // 1. Far away at night -> Hidden
        let ev_hidden = evaluate_stealth(&StealthQuery {
            crouching: true,
            player_pos: Vec3::new(0.0, -700.0, 0.0),
            player_eye: Vec3::new(0.0, -700.0, 64.0),
            sneak_skill: 60,
            game_hour: 1.0,
            is_interior: false,
            pipboy_light_on: false,
            movement: StealthMovementKind::Still,
            equipped_armor_weight: 0.0,
            noise_events: &[],
            gmst: &gmst,
            esm: None,
            actors: &[witness.clone()],
            runtimes: &rts,
            collider: &collider,
        });
        assert_eq!(ev_hidden.state, StealthState::Hidden);

        // 2. Close in front of living non-hostile witness -> Detected!
        let ev_det = evaluate_stealth(&StealthQuery {
            crouching: true,
            player_pos: Vec3::new(0.0, 90.0, 0.0),
            player_eye: Vec3::new(0.0, 90.0, 64.0),
            sneak_skill: 30,
            game_hour: 13.0,
            is_interior: false,
            pipboy_light_on: false,
            movement: StealthMovementKind::Still,
            equipped_armor_weight: 0.0,
            noise_events: &[],
            gmst: &gmst,
            esm: None,
            actors: &[witness.clone()],
            runtimes: &rts,
            collider: &collider,
        });
        assert_eq!(ev_det.state, StealthState::Detected);
        assert!(ev_det.detected_by_witness);

        // 3. Hostile at mid range with loud noise pulse -> Caution; close daytime -> Danger!
        rts[0].hostile = true;
        let pulse = [DetectionNoiseEvent {
            pos: Vec3::new(0.0, -250.0, 0.0),
            owner_ref_id: crate::script::PLAYER_REF_ID,
            sound_level: 100.0,
            ttl_secs: 3.0,
        }];
        let ev_caut = evaluate_stealth(&StealthQuery {
            crouching: true,
            player_pos: Vec3::new(0.0, -250.0, 0.0),
            player_eye: Vec3::new(0.0, -250.0, 64.0),
            sneak_skill: 35,
            game_hour: 1.0,
            is_interior: false,
            pipboy_light_on: false,
            movement: StealthMovementKind::Still,
            equipped_armor_weight: 0.0,
            noise_events: &pulse,
            gmst: &gmst,
            esm: None,
            actors: &[witness.clone()],
            runtimes: &rts,
            collider: &collider,
        });
        assert_eq!(ev_caut.state, StealthState::Caution);

        let ev_dng = evaluate_stealth(&StealthQuery {
            crouching: true,
            player_pos: Vec3::new(0.0, 100.0, 0.0),
            player_eye: Vec3::new(0.0, 100.0, 64.0),
            sneak_skill: 20,
            game_hour: 13.0,
            is_interior: false,
            pipboy_light_on: true,
            movement: StealthMovementKind::Sprint,
            equipped_armor_weight: 18.0,
            noise_events: &pulse,
            gmst: &gmst,
            esm: None,
            actors: &[witness],
            runtimes: &rts,
            collider: &collider,
        });
        assert_eq!(ev_dng.state, StealthState::Danger);
    }

    #[test]
    fn xesp_and_cell_respawn_rules() {
        use openbryo_formats::esm::{
            ContRecord, CreaRecord, NpcRecord, ACBS_FLAG_ESSENTIAL, ACBS_FLAG_RESPAWN,
            CONT_FLAG_RESPAWN,
        };
        let mut npcs = HashMap::new();
        npcs.insert(
            0x101,
            NpcRecord {
                form_id: 0x101,
                edid: "Raider".into(),
                full_name: "Raider".into(),
                is_female: false,
                acbs_flags: ACBS_FLAG_RESPAWN,
                level: 2,
                base_health: 50,
                aggression: 2,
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
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        npcs.insert(
            0x102,
            NpcRecord {
                form_id: 0x102,
                edid: "DocUnique".into(),
                full_name: "Doc".into(),
                is_female: false,
                acbs_flags: ACBS_FLAG_ESSENTIAL,
                level: 5,
                base_health: 100,
                aggression: 0,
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
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None, class_id: None, starts_dead: false, repair_skill: 0,
                fggs: None, fgga: None, fgts: None,
                stats: Default::default(),
            },
        );
        let mut creatures = HashMap::new();
        creatures.insert(
            0x201,
            CreaRecord {
                form_id: 0x201,
                edid: "Gecko".into(),
                full_name: "Gecko".into(),
                skeleton_model: None,
                model_parts: Vec::new(),
                voice_type_id: None,
                template_id: None,
                base_scale: 1.0,
                acbs_flags: ACBS_FLAG_RESPAWN,
                level: 1,
                health: 30,
                attack_damage: 6,
                aggression: 2,
                inventory: Vec::new(),
                factions: Vec::new(),
                packages: Vec::new(),
                script_id: None,
                combat_style_id: None,
                body_part_data_id: None, kffz: Vec::new(), cscr: None, starts_dead: false,
                stats: Default::default(),
            },
        );
        let mut containers = HashMap::new();
        containers.insert(
            0x301,
            ContRecord {
                form_id: 0x301,
                edid: "RespawnBox".into(),
                full_name: "Ammo Box".into(),
                model: None,
                items: Vec::new(),
                open_sound_id: None,
                flags: CONT_FLAG_RESPAWN,
            },
        );
        containers.insert(
            0x302,
            ContRecord {
                form_id: 0x302,
                edid: "SafePlayerFootlocker".into(),
                full_name: "Footlocker".into(),
                model: None,
                items: Vec::new(),
                open_sound_id: None,
                flags: 0,
            },
        );
        let mut esm = EsmIndex::from_parts(
            std::path::PathBuf::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            npcs,
            creatures,
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            containers,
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
        // XESP: 0x1000 (initially disabled) <- 0x1001 (normal) & 0x1002 (opposite) <- 0x1003 (normal)
        esm.initially_disabled_refs.insert(0x1000);
        esm.enable_parents.insert(0x1001, (0x1000, false));
        esm.enable_parents.insert(0x1002, (0x1000, true));
        esm.enable_parents.insert(0x1003, (0x1002, false));

        let mut rpg = RpgState::new_game(&esm);
        assert!(!rpg.is_ref_enabled(&esm, 0x1000));
        assert!(!rpg.is_ref_enabled(&esm, 0x1001));
        assert!(rpg.is_ref_enabled(&esm, 0x1002));
        assert!(rpg.is_ref_enabled(&esm, 0x1003));
        // Direct toggle on XESP child must be ignored.
        assert!(!rpg.set_ref_enabled(&esm, 0x1001, true));
        assert!(!rpg.is_ref_enabled(&esm, 0x1001));
        // Toggle root flips whole hierarchy.
        assert!(rpg.set_ref_enabled(&esm, 0x1000, true));
        assert!(rpg.is_ref_enabled(&esm, 0x1001));
        assert!(!rpg.is_ref_enabled(&esm, 0x1002));
        assert!(!rpg.is_ref_enabled(&esm, 0x1003));

        // Cell respawn: cleared cell uses 720h, normal uses 72h; quest-disabled respawning ref stays disabled/dead.
        let rules = GmstRules::authentic_fnv_defaults();
        let cell = 0x5000;
        let cleared_cell = 0x5001;
        rpg.total_game_hours = 22.0; // near midnight
        assert!(!evaluate_cell_respawn(&esm, &rules, &mut rpg, cell, 22.0).respawned);
        assert!(!evaluate_cell_respawn(&esm, &rules, &mut rpg, cleared_cell, 22.0).respawned);
        rpg.cell_cleared_hours.insert(cleared_cell, 22.0);

        rpg.container_contents.insert(0xA1, Vec::new());
        rpg.container_contents.insert(0xA2, Vec::new());
        rpg.container_contents.insert(0xA3, Vec::new()); // quest-disabled respawning container
        rpg.disabled_refs.insert(0xA3);
        rpg.record_container_looted(0xA1, cell, 0x301);
        rpg.record_container_looted(0xA2, cell, 0x302);
        rpg.record_container_looted(0xA3, cell, 0x301);
        rpg.dead_actors.insert(0xB1);
        rpg.dead_actors.insert(0xB2);
        rpg.dead_actors.insert(0xB3);
        rpg.record_actor_death_for_respawn(&esm, 0xB1, 0x101, false, cell);
        rpg.record_actor_death_for_respawn(&esm, 0xB2, 0x102, false, cell);
        rpg.record_actor_death_for_respawn(&esm, 0xB3, 0x201, true, cleared_cell);

        rpg.advance_game_hours(72.0); // crosses 3 midnights -> 94.0
        let rep_norm = evaluate_cell_respawn(&esm, &rules, &mut rpg, cell, 94.0);
        assert!(rep_norm.respawned);
        assert_eq!(rep_norm.containers_reset, vec![0xA1]);
        assert_eq!(rep_norm.actors_respawned, vec![0xB1]);
        assert!(rpg.container_contents.contains_key(&0xA2)); // safe untouched
        assert!(rpg.container_contents.contains_key(&0xA3)); // quest-disabled untouched
        assert!(rpg.dead_actors.contains(&0xB2)); // essential untouched

        // Cleared cell must NOT respawn at +72h
        assert!(!evaluate_cell_respawn(&esm, &rules, &mut rpg, cleared_cell, 94.0).respawned);
        assert!(rpg.dead_actors.contains(&0xB3));
        // Cleared cell respawns at +720h since last visit (94.0 + 720.0 = 814.0)
        let rep_clr = evaluate_cell_respawn(&esm, &rules, &mut rpg, cleared_cell, 814.0);
        assert!(rep_clr.respawned && rep_clr.was_cleared);
        assert_eq!(rep_clr.actors_respawned, vec![0xB3]);
        assert!(!rpg.dead_actors.contains(&0xB3));
    }

    #[test]
    fn combat_ai_turns_smoothly_via_slerp_instead_of_snapping() {
        use crate::actors::ActorInstance;
        use crate::physics::SpatialCollider;
        use openbryo_formats::math::{Aabb, Transform};

        let actor = ActorInstance {
            form_id: 0x5501,
            base_id: 0x5502,
            race_id: None,
            name: "Powder Ganger".into(),
            edid: "TestGanger".into(),
            is_creature: false,
            is_female: false,
            services: 0,
            max_hp: 60.0,
            attack_damage: 8.0,
            dt: 0.0,
            has_ranged_weapon: false,
            loot_items: Vec::new(),
            transform: Transform::IDENTITY,
            local_aabb: Aabb {
                min: Vec3::new(-16.0, -16.0, 0.0),
                max: Vec3::new(16.0, 16.0, 120.0),
            },
            local_height: 120.0,
            aabb: Aabb {
                min: Vec3::new(-16.0, -16.0, 0.0),
                max: Vec3::new(16.0, 16.0, 120.0),
            },
            triangle_count: 0,
            phase: 0.0,
            batches: Vec::new(),
            skin_rig: None,
            initially_dead: false,
            equipped_weapon_id: None,
        };
        let rpg = RpgState::default();
        let mut rts = ActorRuntime::from_scene_actors(std::slice::from_ref(&actor), &rpg);
        // Facing +Y (yaw = 0); player stands directly behind at (0, -240, 0) -> desired yaw = PI.
        rts[0].yaw_rad = 0.0;
        // Scripted `StartCombat player` target (no faction data in this synthetic actor).
        rts[0].combat_target = Some(crate::script::PLAYER_REF_ID);
        let collider = SpatialCollider::default();
        let dt = 0.05f32;
        let _ = step_actors_ai(
            dt,
            Vec3::new(0.0, -240.0, 0.0),
            0.0,
            std::slice::from_ref(&actor),
            &mut rts,
            &collider,
        );
        // Must advance smoothly (~9.5 * 0.05 = 0.475 rad), NOT snap straight to PI!
        let step_mag = rts[0].yaw_rad.abs();
        assert!(
            step_mag > 0.35 && step_mag < 0.65,
            "combat yaw should slerp smoothly (~0.475 rad), got {step_mag}"
        );
    }

    #[test]
    fn med_x_damage_resist_av18_mitigates_weapon_hits_and_caps_at_gmst() {
        let esm = test_dialogue_esm(Default::default());
        let mut rpg = RpgState::default();
        rpg.hp = 200.0;
        rpg.max_hp = 200.0;
        // Apply +25% DamageResist (AV 18, as on Med-X `ChemIncDmgResistPsycho`).
        rpg.cached_stat_mods.apply_av_delta(18, 25.0);
        assert!((rpg.player_dr(&esm) - 25.0).abs() < 1e-4);
        let (dmg, _) = rpg.apply_weapon_hit(&esm, 100.0, Limb::Torso, 1.0);
        assert!((dmg - 75.0).abs() < 1e-3, "expected 75 dmg with 25% DR, got {dmg}");
        // Excessive DR caps at fMaxArmorRating (85%).
        rpg.cached_stat_mods.apply_av_delta(18, 90.0);
        assert!((rpg.player_dr(&esm) - 85.0).abs() < 1e-4);
        let (capped, _) = rpg.apply_weapon_hit(&esm, 100.0, Limb::Torso, 1.0);
        assert!((capped - 15.0).abs() < 1e-3, "expected 15 dmg at 85% DR cap, got {capped}");
    }

    #[test]
    fn apply_level_up_caps_against_unmodified_base_skill_ignoring_armor_bonus() {
        let mut rpg = RpgState::default();
        let idx = Skill::Speech.index();
        let start = rpg.base_skill(Skill::Speech);
        // Simulate Vault 21 Jumpsuit (+2 Speech) equipped during Level Up.
        rpg.cached_stat_mods.skill_delta[idx] = 2;
        rpg.pending_skill_points = 100;
        let need = 100u8.saturating_sub(start);
        let mut add = [0u8; 13];
        add[idx] = need;
        rpg.apply_level_up(add, None).unwrap();
        assert_eq!(
            rpg.base_skill(Skill::Speech),
            100,
            "wearing +2 Speech clothing must not cap permanent base Speech at 98"
        );
        // Removing the clothing must leave permanent Speech at 100.
        rpg.cached_stat_mods.skill_delta[idx] = 0;
        assert_eq!(rpg.skill(Skill::Speech), 100);
    }

    #[test]
    fn traversing_unlocked_xtel_portal_unlocks_asymmetric_partner_unless_script_locked() {
        let mut rpg = RpgState::default();
        let xloc = Some(openbryo_formats::esm::LockData {
            level: 50,
            key_form_id: None,
            flags: 0,
        });
        // Asymmetric XTEL partner (e.g., New Vegas Medical Clinic exit 0x000ED1AA) starts locked by XLOC.
        assert!(rpg.effective_lock(0x000E_D1AA, xloc).is_some());
        rpg.on_traverse_unlocked_portal(0x000E_D1AA);
        assert!(
            rpg.effective_lock(0x000E_D1AA, xloc).is_none(),
            "traversing unlocked partner portal must unlock unscripted XLOC side"
        );
        // An explicit runtime script `Lock` (slot 0xFF04) must remain respected.
        rpg.script_locals.insert((0x000E_D1AB, 0xFF04), 256.0);
        rpg.on_traverse_unlocked_portal(0x000E_D1AB);
        assert!(
            rpg.effective_lock(0x000E_D1AB, xloc).is_some(),
            "runtime script Lock must not be cleared by portal traversal"
        );
    }
}
