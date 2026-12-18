//! Core Fallout RPG state: player stats, inventory/equipment, dialogue trees, quests,
//! container/corpse looting, first-person hitscan combat, and hostile creature AI.

use std::collections::{HashMap, HashSet};

use openbryo_formats::esm::{
    eval_conditions, extract_skill_check, strip_dialogue_stage_tags, ConditionContext,
    DialogueInfo, EsmIndex,
};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};

use crate::actors::{ActorInstance, ActorRaidRole, FactionGroup};
use crate::physics::SpatialCollider;
use crate::scene::{ContainerInstance, Scene};
use crate::script::{ScriptContext, ScriptExecReport, ScriptVm};

pub const BOBBY_PIN_FORM_ID: u32 = 0x0000_000A;

pub const GUIDED_STAGE_TALK_DOC: u16 = 10;
pub const GUIDED_STAGE_LEAVE_CLINIC: u16 = 20;
pub const GUIDED_STAGE_MEET_SUNNY: u16 = 30;
pub const GUIDED_STAGE_CLEAR_GECKOS: u16 = 40;
/// Alias for `GUIDED_STAGE_MEET_RINGO` (kept for backward compatibility with M5/Phase A callers).
pub const GUIDED_STAGE_EXPLORE_MOJAVE: u16 = 50;
pub const GUIDED_STAGE_MEET_RINGO: u16 = 50;
pub const GUIDED_STAGE_RECRUIT_TOWN: u16 = 60;
pub const GUIDED_STAGE_GUNFIGHT: u16 = 70;
pub const GUIDED_STAGE_CH1_COMPLETE: u16 = 80;

/// Authentic 3-stage Doc Mitchell clinic escort progression inside `GSDocMitchellHouse`:
/// `0 = Bedside`, `1 = ToVigorTester`, `2 = ToFrontDoor`, `3 = Complete` (Pip-Boy handed over).
pub const DOC_CLINIC_STAGE_BEDSIDE: u8 = 0;
pub const DOC_CLINIC_STAGE_TO_TESTER: u8 = 1;
pub const DOC_CLINIC_STAGE_TO_FRONT_DOOR: u8 = 2;
pub const DOC_CLINIC_STAGE_COMPLETE: u8 = 3;

/// Exterior landmark coordinates in `WastelandNV` used for authentic on-foot location discovery.
pub const GOODSPRINGS_GAS_STATION_EXT_POS: Vec3 = Vec3 {
    x: -75242.0,
    y: 4076.0,
    z: 8802.0,
};
pub const GOODSPRINGS_CEMETERY_EXT_POS: Vec3 = Vec3 {
    x: -70500.0,
    y: 12500.0,
    z: 9600.0,
};

/// Center of exterior cell `GoodspringsSource (-16, -5)` in WastelandNV world units.
pub const GOODSPRINGS_SOURCE_POS: Vec3 = Vec3 {
    x: -63488.0,
    y: -18432.0,
    z: 7500.0,
};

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
}

/// Classic Fallout: New Vegas Traits selectable during Doc Mitchell's opening evaluation
/// (up to 2 traits, each pairing an iconic wasteland bonus with a genuine mechanical tradeoff).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Trait {
    WildWasteland = 0,
    TriggerDiscipline = 1,
    FourEyes = 2,
    GoodNatured = 3,
    HeavyHanded = 4,
    SmallFrame = 5,
}

impl Trait {
    pub const COUNT: usize = 6;

    pub const ALL: [Self; 6] = [
        Self::WildWasteland,
        Self::TriggerDiscipline,
        Self::FourEyes,
        Self::GoodNatured,
        Self::HeavyHanded,
        Self::SmallFrame,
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
        }
    }

    pub const fn effect_summary(self) -> &'static str {
        match self {
            Self::WildWasteland => "Unlocks bizarre Mojave encounters & easter-egg flavor lines",
            Self::TriggerDiscipline => "+20% V.A.T.S. & firearm accuracy, -15% fire rate",
            Self::FourEyes => "+1 PER while wearing eyewear/armor, -1 base PER",
            Self::GoodNatured => "+5 Speech/Med/Rep/Sci/Barter, -5 Combat skills",
            Self::HeavyHanded => "+20% melee & explosive damage, -20% crit bonus",
            Self::SmallFrame => "+1 AGI, -15 lbs max carry weight",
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
    } else if is_creature {
        dx.atan2(dy)
    } else {
        // Humanoid idle skeletons face local `-X` (`(-cos(yaw), +sin(yaw))` under `from_refr_euler`).
        dy.atan2(-dx)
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InventoryItem {
    pub form_id: u32,
    pub count: u32,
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

/// Authentic discovered-only exterior landmarks available for Pip-Boy DATA Fast Travel.
pub const EXTERIOR_FAST_TRAVEL_TARGETS: &[FastTravelTarget] = &[
    FastTravelTarget {
        label: "Goodsprings",
        cell_spec: "Goodsprings",
        world_edid: "WastelandNV",
        is_exterior: true,
        discovery_key: "Goodsprings",
    },
    FastTravelTarget {
        label: "Goodsprings Source",
        cell_spec: "-16,-5",
        world_edid: "WastelandNV",
        is_exterior: true,
        discovery_key: "Goodsprings Source",
    },
    FastTravelTarget {
        label: "Goodsprings Gas Station",
        cell_spec: "Goodsprings",
        world_edid: "WastelandNV",
        is_exterior: true,
        discovery_key: "Goodsprings Gas Station",
    },
    FastTravelTarget {
        label: "Goodsprings Cemetery",
        cell_spec: "Goodsprings",
        world_edid: "WastelandNV",
        is_exterior: true,
        discovery_key: "Goodsprings Cemetery",
    },
];

/// Authentic Fallout: New Vegas Damage Threshold (DT) combat formula:
/// `dmg = max(base_dmg * 0.2, base_dmg - target_dt) * (2.0 if headshot else 1.0)`.
pub fn compute_damage(base_dmg: f32, target_dt: f32, headshot: bool) -> f32 {
    let base = base_dmg.max(1.0);
    let dt = target_dt.max(0.0);
    let mitigated = (base - dt).max(base * 0.2);
    if headshot {
        mitigated * 2.0
    } else {
        mitigated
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
    /// Up to 2 classic Fallout: New Vegas Traits selected during Doc Mitchell's evaluation.
    pub traits: Vec<Trait>,
    /// 3 Tag Skills (`+15` bonus each) selected on the Vit-o-matic Vigor Tester.
    pub tag_skills: [bool; 13],
    /// Skill points spent on each of the 13 FNV skills during Level-Up.
    pub skill_points_spent: [u8; 13],
    /// Unlocked starter Perks.
    pub perks: Vec<Perk>,
    /// Unspent skill points granted on Level-Up.
    pub pending_skill_points: u32,
    /// Unspent perk selections granted on Level-Up.
    pub pending_perks: u32,
    /// True once the player confirms S.P.E.C.I.A.L. & Tag Skills on the Vit-o-matic Vigor Tester.
    pub char_created: bool,
    /// Dialogue skill-check `INFO` FormIDs that have already awarded first-pass `+15 XP`.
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
    /// Guided Goodsprings opening quest stage (`10 -> 20 -> 30 -> 40 -> 50`).
    pub guided_stage: u16,
    /// Authentic Doc Mitchell clinic escort stage (`0=Bedside, 1=ToVigorTester, 2=ToFrontDoor, 3=Complete`).
    pub doc_clinic_stage: u8,
    /// Whether the Courier has received the Pip-Boy 3000 from Doc Mitchell (`false` on fresh New Game).
    pub has_pipboy: bool,
    /// Discovered exterior Mojave locations eligible for authentic Pip-Boy DATA Fast Travel.
    pub discovered_locations: HashSet<String>,
    /// Optional `--cheats` God Mode (`tgm`): infinite HP, infinite AP, infinite ammo, 0 damage taken.
    pub god_mode: bool,
    /// User-selected tracked active quest FormID from the Pip-Boy DATA tab (`None` = auto follow guided stage).
    pub tracked_quest_id: Option<u32>,
    /// Whether Doc Mitchell's starter kit grant toast has been shown.
    pub starter_kit_announced: bool,
    /// Whether the player ran the optional clinic S.P.E.C.I.A.L. vitals tune-up.
    pub special_tuned_at_clinic: bool,
    pub talked_to_npcs: HashSet<u32>,
    pub geckos_killed: u32,
    /// Runtime `GLOB` values modified by `SCDA` scripts (falls back to `EsmIndex::globals`).
    pub globals: HashMap<u32, f32>,
    /// Door/container `REFR` FormIDs unlocked via lockpicking or `Unlock` script opcode.
    pub unlocked_refs: HashSet<u32>,
    /// `REFR` FormIDs disabled via `Disable`/`MarkForDelete` script opcodes.
    pub disabled_refs: HashSet<u32>,
    /// Persistent script local variables keyed by `(owner_form_id, var_index)`.
    pub script_locals: HashMap<(u32, u16), f32>,
    /// Completed quest stages `(quest_id, stage)`.
    pub completed_stages: HashSet<(u32, i16)>,
    /// Displayed & completed quest objectives `(quest_id, obj_index)`.
    pub displayed_objectives: HashSet<(u32, i32)>,
    pub completed_objectives: HashSet<(u32, i32)>,
    /// Collected notes (`AddNote` / `GetHasNote`).
    pub notes: HashSet<u32>,
    /// Faction reputations `(fame, infamy)` keyed by `REPU` FormID.
    pub reputations: HashMap<u32, (f32, f32)>,
    /// Persistent merchant caps & trading stock keyed by merchant `NPC_` base FormID.
    pub merchant_caps: HashMap<u32, u32>,
    pub merchant_stock: HashMap<u32, Vec<InventoryItem>>,
    /// Phase B: Computer terminal `REFR` FormIDs unlocked via ROBCO Termlink hacking.
    pub hacked_terminals: HashSet<u32>,
    /// Phase B: Target bottles shattered behind Prospector Saloon (`Back in the Saddle`).
    pub broken_bottles: HashSet<u32>,
    pub bottles_shot: u32,
    /// Phase B: Whether the player has crafted at a campfire (`By a Campfire on the Trail`).
    pub campfire_crafted: bool,
    /// Phase B: Whether Sunny Smiles & Cheyenne are actively following the player.
    pub sunny_following: bool,
    /// Phase B: *Ghost Town Gunfight* (`VMS16`) townsfolk recruitment flags & battle progress.
    pub recruited_easy_pete: bool,
    pub recruited_chet: bool,
    pub recruited_doc_mitchell: bool,
    pub recruited_trudy: bool,
    pub powder_gangers_killed: u32,
    pub joe_cobb_killed: bool,
    pub gunfight_started: bool,
    pub gunfight_victory: bool,
    /// PR #13: Live Script Director & Evil Route (*Run Goodsprings Run*, `VMS16b`) progress.
    pub saloon_argument_seen: bool,
    pub evil_route_started: bool,
    pub ringo_killed: bool,
    pub shakedown_chet_done: bool,
    pub shakedown_doc_done: bool,
    pub evil_raid_started: bool,
    pub evil_raid_victory: bool,
    pub goodsprings_defenders_killed: u32,
    /// Transient queue of Fallout top-left Reputation Gained/Lost banners emitted by quest/script actions.
    pub pending_reputation_banners: Vec<crate::director::ReputationBannerEvent>,
    /// Number of witnessed thefts committed locally (repeated `>= 2` turns witnesses hostile).
    pub local_theft_count: u32,
    /// Runtime on/off toggle states for interactive world tabletop radios (`REFR` FormID -> is_on).
    pub radio_states: HashMap<u32, bool>,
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
            traits: Vec::new(),
            tag_skills: [false; 13],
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
            guided_stage: GUIDED_STAGE_TALK_DOC,
            doc_clinic_stage: DOC_CLINIC_STAGE_BEDSIDE,
            has_pipboy: true,
            discovered_locations: HashSet::new(),
            god_mode: false,
            tracked_quest_id: None,
            starter_kit_announced: false,
            special_tuned_at_clinic: false,
            talked_to_npcs: HashSet::new(),
            geckos_killed: 0,
            globals: HashMap::new(),
            unlocked_refs: HashSet::new(),
            disabled_refs: HashSet::new(),
            script_locals: HashMap::new(),
            completed_stages: HashSet::new(),
            displayed_objectives: HashSet::new(),
            completed_objectives: HashSet::new(),
            notes: HashSet::new(),
            reputations: HashMap::new(),
            merchant_caps: HashMap::new(),
            merchant_stock: HashMap::new(),
            hacked_terminals: HashSet::new(),
            broken_bottles: HashSet::new(),
            bottles_shot: 0,
            campfire_crafted: false,
            sunny_following: false,
            recruited_easy_pete: false,
            recruited_chet: false,
            recruited_doc_mitchell: false,
            recruited_trudy: false,
            powder_gangers_killed: 0,
            joe_cobb_killed: false,
            gunfight_started: false,
            gunfight_victory: false,
            saloon_argument_seen: false,
            evil_route_started: false,
            ringo_killed: false,
            shakedown_chet_done: false,
            shakedown_doc_done: false,
            evil_raid_started: false,
            evil_raid_victory: false,
            goodsprings_defenders_killed: 0,
            pending_reputation_banners: Vec::new(),
            local_theft_count: 0,
            radio_states: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TownRecruitKind {
    EasyPete,
    Chet,
    DocMitchell,
    Trudy,
}

#[derive(Clone, Debug)]
pub enum UseItemOutcome {
    EquippedWeapon(String),
    UnequippedWeapon(String),
    EquippedArmor(String),
    UnequippedArmor(String),
    Healed { name: String, amount: f32 },
    NoOp(String),
}

impl RpgState {
    /// Initialize a fresh authentic Fallout: New Vegas Courier save:
    /// wakes up **empty-handed** inside Doc Mitchell's clinic (`0` weapons, `has_pipboy = false`,
    /// `0` caps) until Doc Mitchell hands over the Pip-Boy 3000 + starter gear, Sunny Smiles grants
    /// the Varmint Rifle, and Easy Pete grants Dynamite.
    pub fn new_game(esm: &EsmIndex) -> Self {
        let mut s = Self::default();
        s.caps = 0;
        s.has_pipboy = false;
        s.tracked_quest_id = None;
        s.equipped_weapon = None;
        s.equipped_armor = None;
        s.weapon_holstered = true;
        s.guided_stage = GUIDED_STAGE_TALK_DOC;
        s.doc_clinic_stage = DOC_CLINIC_STAGE_BEDSIDE;
        s.discovered_locations.clear();
        s.god_mode = false;
        s.starter_kit_announced = false;
        s.special_tuned_at_clinic = false;

        // Seed runtime globals from FalloutNV.esm GLOB defaults
        for (&gid, glob) in &esm.globals {
            s.globals.insert(gid, glob.value);
        }

        // Starter Goodsprings quests resolved from FalloutNV.esm QUST records
        if let Some(q) = esm.find_quest_by_edid("VCG01") {
            s.quests.push(QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    "Ain't That a Kick in the Head".to_string()
                },
                stage: 10,
                completed: false,
                objective: "Talk to Doc Mitchell.".to_string(),
            });
        }
        if let Some(q) = esm.find_quest_by_edid("VCG02") {
            let obj = "Meet Sunny Smiles at the Prospector Saloon.".to_string();
            s.quests.push(QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    "Back in the Saddle".to_string()
                },
                stage: 5,
                completed: false,
                objective: obj,
            });
        }
        if let Some(q) = esm.find_quest_by_edid("VMQ01") {
            let obj = q
                .objectives
                .first()
                .map(|o| o.text.clone())
                .unwrap_or_else(|| "Ask around Goodsprings about the men who attacked you.".to_string());
            s.quests.push(QuestProgress {
                quest_id: q.form_id,
                edid: q.edid.clone(),
                title: if !q.full_name.is_empty() {
                    q.full_name.clone()
                } else {
                    "They Went That-a-Way".to_string()
                },
                stage: 10,
                completed: false,
                objective: obj,
            });
        }

        s
    }

    /// Initialize a Courier state pre-equipped with the M3/M4/M5 combat test kit (Pip-Boy 3000,
    /// 9mm Pistol, Varmint Rifle, armor, Stimpaks, Water, Bobby Pins, 50 Caps) for automated
    /// regression tests that expect immediate combat weapons at spawn.
    pub fn new_game_with_test_kit(esm: &EsmIndex) -> Self {
        let mut s = Self::new_game(esm);
        s.caps = 50;
        s.has_pipboy = true;
        s.doc_clinic_stage = DOC_CLINIC_STAGE_COMPLETE;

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

    /// Authentic Doc Mitchell clinic handoff: restores Pip-Boy 3000, Vault 21 Jumpsuit,
    /// 9mm Pistol + 24× 9mm rounds, 3× Stimpak, 2× Purified Water, 5× Bobby Pins, and 25 Caps.
    /// Does NOT grant Varmint Rifle (Sunny Smiles) or Dynamite (Easy Pete).
    /// Returns `true` the first time the kit is granted.
    pub fn grant_doc_mitchell_starter_kit(&mut self, esm: &EsmIndex) -> bool {
        if self.has_pipboy && self.starter_kit_announced {
            return false;
        }
        self.has_pipboy = true;
        self.starter_kit_announced = true;
        self.doc_clinic_stage = DOC_CLINIC_STAGE_COMPLETE;
        self.caps = self.caps.saturating_add(25);

        if let Some(suit) = esm
            .find_armor_by_edid("VaultSuit21")
            .or_else(|| esm.find_armor_by_edid("ArmorLeather"))
        {
            if self.item_count(suit.form_id) == 0 {
                self.add_item(esm, suit.form_id, 1);
            }
            if self.equipped_armor.is_none() {
                self.equipped_armor = Some(suit.form_id);
            }
        }

        if let Some(pistol) = esm
            .find_weapon_by_edid("WeapNV9mmPistol")
            .or_else(|| esm.find_weapon_by_edid("Weap10mmPistol"))
        {
            if self.item_count(pistol.form_id) == 0 {
                self.add_item(esm, pistol.form_id, 1);
            }
            let clip = (pistol.clip_size as u32).max(8);
            self.ammo_in_clip.entry(pistol.form_id).or_insert(clip);
            if let Some(ammo_id) = esm.resolve_weapon_ammo(pistol) {
                self.add_item(esm, ammo_id, 24);
            }
            if self.equipped_weapon.is_none() {
                self.equipped_weapon = Some(pistol.form_id);
                self.weapon_holstered = true;
            }
        }

        if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
            self.add_item(esm, stim.form_id, 3);
        }
        if let Some(water) = esm.find_alch_by_edid("WaterPurified") {
            self.add_item(esm, water.form_id, 2);
        }
        let bobby_id = esm
            .find_misc_by_edid("BobbyPin")
            .map(|m| m.form_id)
            .unwrap_or(BOBBY_PIN_FORM_ID);
        self.add_item(esm, bobby_id, 5);

        if self.guided_stage <= GUIDED_STAGE_TALK_DOC {
            self.guided_stage = GUIDED_STAGE_LEAVE_CLINIC;
        }
        if let Some(q) = self
            .quests
            .iter_mut()
            .find(|q| q.edid.eq_ignore_ascii_case("VCG01"))
        {
            if q.stage < 50 && !q.completed {
                q.stage = 50;
                q.objective = "Leave Doc Mitchell's House into Goodsprings.".to_string();
            }
        }
        true
    }

    /// Authentic Sunny Smiles (*Back in the Saddle*) reward: grants Varmint Rifle + 25× 5.56mm rounds.
    /// Returns `true` the first time granted.
    pub fn grant_sunny_varmint_rifle(&mut self, esm: &EsmIndex) -> bool {
        let Some(rifle) = esm.find_weapon_by_edid("WeapNVVarmintRifle") else {
            return false;
        };
        if self.item_count(rifle.form_id) > 0 {
            return false;
        }
        self.add_item(esm, rifle.form_id, 1);
        let clip = (rifle.clip_size as u32).max(5);
        self.ammo_in_clip.insert(rifle.form_id, clip);
        if let Some(ammo_id) = esm.resolve_weapon_ammo(rifle) {
            self.add_item(esm, ammo_id, 25);
        }
        self.equipped_weapon = Some(rifle.form_id);
        true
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

    /// Returns the FormID of the currently tracked quest (explicit user choice, else auto active quest).
    pub fn effective_tracked_quest_id(&self) -> Option<u32> {
        if let Some(tid) = self.tracked_quest_id {
            if self.quests.iter().any(|q| q.quest_id == tid) {
                return Some(tid);
            }
        }
        let target_edid = match self.guided_stage {
            GUIDED_STAGE_TALK_DOC | GUIDED_STAGE_LEAVE_CLINIC => "VCG01",
            GUIDED_STAGE_MEET_SUNNY | GUIDED_STAGE_CLEAR_GECKOS => "VCG02",
            GUIDED_STAGE_MEET_RINGO | GUIDED_STAGE_RECRUIT_TOWN | GUIDED_STAGE_GUNFIGHT => "VMS16",
            _ => "VMQ01",
        };
        self.quests
            .iter()
            .find(|q| q.edid.eq_ignore_ascii_case(target_edid))
            .or_else(|| self.quests.iter().find(|q| !q.completed))
            .or_else(|| self.quests.first())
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
            self.inventory.push(InventoryItem { form_id, count });
        }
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

    /// Effective S.P.E.C.I.A.L. including trait modifiers (`Four Eyes` PER & `Small Frame` AGI).
    pub fn effective_special(&self) -> [u8; 7] {
        let mut eff = self.special;
        if self.has_trait(Trait::FourEyes) {
            // +1 PER while wearing eyewear/armor; -1 base PER when unarmored.
            if self.equipped_armor.is_some() {
                eff[1] = eff[1].saturating_add(1).min(10);
            } else {
                eff[1] = eff[1].saturating_sub(1).max(1);
            }
        }
        if self.has_trait(Trait::SmallFrame) {
            eff[5] = eff[5].saturating_add(1).min(10);
        }
        eff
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
        (150.0
            + (eff[0] as f32) * 10.0
            + (self.perk_count(Perk::StrongBack) as f32) * 50.0
            - small_frame_penalty)
            .max(50.0)
    }

    pub fn carry_weight(&self, esm: &EsmIndex) -> f32 {
        self.inventory
            .iter()
            .map(|it| esm.item_weight(it.form_id) * it.count as f32)
            .sum()
    }

    pub fn player_dt(&self, esm: &EsmIndex) -> f32 {
        let armor_dt = self
            .equipped_armor
            .and_then(|id| esm.armors.get(&id))
            .map(|a| a.dt)
            .unwrap_or(0.0);
        armor_dt + (self.perk_count(Perk::Toughness) as f32) * 3.0
    }

    /// Effective skill value (`0..=100`) combining effective SPECIAL + Tag (+15) + Trait modifiers + spent points.
    pub fn skill(&self, skill: Skill) -> u8 {
        let eff = self.effective_special();
        let base = compute_base_skill(eff, skill) as i32;
        let idx = skill.index();
        let tag = if self.tag_skills[idx] { 15 } else { 0 };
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

    /// Recompute Max HP and Max AP from effective Endurance, Agility, Level, and Perks (Life Giver).
    pub fn recompute_derived_vitals(&mut self) {
        let eff = self.effective_special();
        let old_max_hp = self.max_hp;
        let old_max_ap = self.max_ap;
        let lvl_bonus = self.level.saturating_sub(1) as f32;
        let new_max_hp = 95.0
            + (eff[2] as f32) * 5.0
            + lvl_bonus * 15.0
            + (self.perk_count(Perk::LifeGiver) as f32) * 30.0;
        let new_max_ap = 65.0 + (eff[5] as f32) * 4.0 + lvl_bonus * 5.0;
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
        self.special_tuned_at_clinic = true;
        if !self.has_pipboy && self.doc_clinic_stage < DOC_CLINIC_STAGE_TO_FRONT_DOOR {
            self.doc_clinic_stage = DOC_CLINIC_STAGE_TO_FRONT_DOOR;
            if let Some(q) = self
                .quests
                .iter_mut()
                .find(|q| q.edid.eq_ignore_ascii_case("VCG01"))
            {
                if !q.completed && q.stage < 40 {
                    q.stage = 40;
                    q.objective = "Follow Doc Mitchell to the clinic front door.".to_string();
                }
            }
        }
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
                let cur = self.skill(sk);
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

    /// Medicine-scaled Stimpak healing: `30 + Medicine * 0.6` HP.
    pub fn stimpak_heal_amount(&self) -> f32 {
        30.0 + (self.skill(Skill::Medicine) as f32) * 0.6
    }

    /// Skill-scaled weapon damage multiplier (`Guns` for firearms, `Melee Weapons`/`Unarmed` for melee),
    /// plus `Heavy Handed` `+20%` melee damage bonus.
    pub fn weapon_damage_multiplier(&self, is_melee: bool) -> f32 {
        let sk = if is_melee {
            self.skill(Skill::MeleeWeapons).max(self.skill(Skill::Unarmed))
        } else {
            self.skill(Skill::Guns)
        };
        let base = 0.80 + (sk as f32 / 100.0) * 0.60;
        if is_melee && self.has_trait(Trait::HeavyHanded) {
            base * 1.20
        } else {
            base
        }
    }

    /// Explosive damage multiplier (`Heavy Handed`: `+20%`).
    pub fn explosive_damage_multiplier(&self) -> f32 {
        if self.has_trait(Trait::HeavyHanded) {
            1.20
        } else {
            1.0
        }
    }

    /// Fire cooldown multiplier (`Trigger Discipline`: `-15%` fire rate -> `1 / 0.85` cooldown on firearms).
    pub fn fire_cooldown_multiplier(&self, is_melee: bool) -> f32 {
        if !is_melee && self.has_trait(Trait::TriggerDiscipline) {
            1.0 / 0.85
        } else {
            1.0
        }
    }

    /// Bonus percentage points to V.A.T.S. & firearm accuracy (`Trigger Discipline`: `+20%`).
    pub fn vats_accuracy_bonus(&self, is_melee: bool) -> f32 {
        if !is_melee && self.has_trait(Trait::TriggerDiscipline) {
            20.0
        } else {
            0.0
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

    /// Equip weapon/armor or consume an Aid item.
    pub fn equip_or_use(&mut self, esm: &EsmIndex, form_id: u32) -> UseItemOutcome {
        let name = esm.item_display_name(form_id);
        if let Some(weap) = esm.weapons.get(&form_id) {
            if self.equipped_weapon == Some(form_id) {
                self.equipped_weapon = None;
                self.weapon_holstered = false;
                return UseItemOutcome::UnequippedWeapon(name);
            }
            self.equipped_weapon = Some(form_id);
            self.weapon_holstered = false;
            let clip_cap = (weap.clip_size as u32).max(1);
            if !weap.is_melee() && !weap.is_explosive() && !self.ammo_in_clip.contains_key(&form_id) {
                // Auto-chamber from reserve ammo if available
                let loaded = if let Some(ammo_id) = esm.resolve_weapon_ammo(weap) {
                    let avail = self.item_count(ammo_id);
                    let take = avail.min(clip_cap);
                    if take > 0 {
                        self.remove_item(ammo_id, take);
                    }
                    take
                } else {
                    clip_cap
                };
                self.ammo_in_clip.insert(form_id, loaded);
            }
            return UseItemOutcome::EquippedWeapon(name);
        }
        if esm.armors.contains_key(&form_id) {
            if self.equipped_armor == Some(form_id) {
                self.equipped_armor = None;
                return UseItemOutcome::UnequippedArmor(name);
            }
            self.equipped_armor = Some(form_id);
            return UseItemOutcome::EquippedArmor(name);
        }
        if let Some(alch) = esm.alchs.get(&form_id) {
            let low = format!("{} {}", alch.edid, alch.full_name).to_ascii_lowercase();
            let heal = if low.contains("stimpak") {
                self.stimpak_heal_amount()
            } else if low.contains("healingpowder") || low.contains("healing powder") {
                36.0
            } else if low.contains("geckosteak") || low.contains("gecko steak") {
                45.0
            } else if low.contains("omelet") {
                60.0
            } else if low.contains("waterpurified") || low.contains("purified water") {
                20.0
            } else if alch.heal_hp > 0.0 {
                alch.heal_hp
            } else {
                15.0
            };
            if self.remove_item(form_id, 1) {
                let before = self.hp;
                self.hp = (self.hp + heal).min(self.max_hp);
                return UseItemOutcome::Healed {
                    name,
                    amount: (self.hp - before).max(0.0),
                };
            }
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
        if weap.is_explosive() {
            let count = self.item_count(wid);
            return Some((name, count, 0, false));
        }
        if weap.is_melee() {
            return Some((name, 0, 0, true));
        }
        let in_clip = *self.ammo_in_clip.get(&wid).unwrap_or(&0);
        let reserve = esm
            .resolve_weapon_ammo(weap)
            .map(|aid| self.item_count(aid))
            .unwrap_or(0);
        Some((name, in_clip, reserve, false))
    }

    /// Consume 1 round from equipped weapon (returns `true` if allowed to fire).
    /// When `god_mode` (`--cheats` TGM) is active, ammo is infinite and always succeeds.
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
        if weap.is_explosive() {
            return self.remove_item(wid, 1);
        }
        if weap.is_melee() {
            return true;
        }
        let entry = self.ammo_in_clip.entry(wid).or_insert(0);
        if *entry > 0 {
            *entry -= 1;
            true
        } else {
            false
        }
    }

    /// Reload equipped weapon from matching reserve ammo. Returns rounds loaded (`0` if already full or empty reserve).
    pub fn reload_equipped(&mut self, esm: &EsmIndex) -> u32 {
        let Some(wid) = self.equipped_weapon else {
            return 0;
        };
        let Some(weap) = esm.weapons.get(&wid) else {
            return 0;
        };
        if weap.is_melee() || weap.is_explosive() {
            return 0;
        }
        let clip_cap = (weap.clip_size as u32).max(1);
        let cur = *self.ammo_in_clip.get(&wid).unwrap_or(&0);
        if cur >= clip_cap {
            return 0;
        }
        let need = clip_cap - cur;
        let Some(ammo_id) = esm.resolve_weapon_ammo(weap) else {
            return 0;
        };
        let avail = self.item_count(ammo_id);
        let load = need.min(avail);
        if load > 0 {
            self.remove_item(ammo_id, load);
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
                let clip_cap = (weap.clip_size as u32).max(1);
                if !weap.is_melee() && !weap.is_explosive() && !self.ammo_in_clip.contains_key(&wid) {
                    let loaded = if let Some(ammo_id) = esm.resolve_weapon_ammo(weap) {
                        let take = self.item_count(ammo_id).min(clip_cap);
                        if take > 0 {
                            self.remove_item(ammo_id, take);
                        }
                        take
                    } else {
                        clip_cap
                    };
                    self.ammo_in_clip.insert(wid, loaded);
                }
            }
            (Some(wid), esm.item_display_name(wid))
        } else {
            (None, "Unarmed".to_string())
        }
    }

    /// Quick-use a Stimpak from inventory (D-Pad Up hotkey).
    pub fn quick_use_stimpak(&mut self, esm: &EsmIndex) -> StimpakOutcome {
        let stim_id = self.inventory.iter().find_map(|it| {
            let a = esm.alchs.get(&it.form_id)?;
            if a.edid.to_ascii_lowercase().contains("stimpak")
                || a.full_name.to_ascii_lowercase().contains("stimpak")
            {
                Some(it.form_id)
            } else {
                None
            }
        });
        let Some(fid) = stim_id else {
            return StimpakOutcome::NoneLeft;
        };
        if self.hp >= self.max_hp - 0.5 {
            return StimpakOutcome::AlreadyFull;
        }
        match self.equip_or_use(esm, fid) {
            UseItemOutcome::Healed { amount, .. } => StimpakOutcome::Healed {
                amount,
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

    /// Record an exterior Mojave location as discovered for authentic Pip-Boy DATA Fast Travel.
    /// Returns `true` if newly discovered.
    pub fn discover_location(&mut self, key: &str) -> bool {
        self.discovered_locations.insert(key.to_string())
    }

    /// Return only discovered exterior Fast Travel destinations (authentic Fallout rules — never
    /// allows teleporting straight into unvisited interiors).
    pub fn discovered_fast_travel_targets(&self) -> Vec<FastTravelTarget> {
        EXTERIOR_FAST_TRAVEL_TARGETS
            .iter()
            .copied()
            .filter(|t| self.discovered_locations.contains(t.discovery_key))
            .collect()
    }

    /// Check proximity to exterior Mojave landmarks while exploring outdoors, returning the newly
    /// discovered landmark key when the Courier first walks near it.
    pub fn check_exterior_discoveries(&mut self, is_interior: bool, player_pos: Vec3) -> Option<&'static str> {
        if is_interior {
            return None;
        }
        let checks: [(&'static str, Vec3, f32); 3] = [
            ("Goodsprings Source", GOODSPRINGS_SOURCE_POS, 2400.0),
            ("Goodsprings Gas Station", GOODSPRINGS_GAS_STATION_EXT_POS, 1450.0),
            ("Goodsprings Cemetery", GOODSPRINGS_CEMETERY_EXT_POS, 1850.0),
        ];
        for (key, center, radius) in checks {
            if !self.discovered_locations.contains(key) {
                let d = (player_pos.x - center.x).hypot(player_pos.y - center.y);
                if d <= radius {
                    self.discovered_locations.insert(key.to_string());
                    return Some(key);
                }
            }
        }
        None
    }

    /// Authentic Sunny Smiles (*Back in the Saddle*) agreement: sets `sunny_following = true`,
    /// grants Varmint Rifle + 25× 5.56mm rounds, and advances `VCG02` to Stage 30 (`CLEAR_GECKOS`).
    /// Never called simply by canceling dialogue!
    pub fn accept_sunny_tutorial(&mut self, esm: &EsmIndex) -> (bool, Option<String>) {
        self.sunny_following = true;
        let granted_rifle = self.grant_sunny_varmint_rifle(esm);
        let mut updated = false;
        if self.guided_stage <= GUIDED_STAGE_MEET_SUNNY {
            self.guided_stage = GUIDED_STAGE_CLEAR_GECKOS;
            updated = true;
        }
        if let Some(q) = self
            .quests
            .iter_mut()
            .find(|q| q.edid.eq_ignore_ascii_case("VCG02"))
        {
            if q.stage < 30 && !q.completed {
                q.stage = 30;
                q.objective =
                    "Shoot 3 bottles behind Saloon or clear Geckos at Goodsprings Source."
                        .to_string();
                updated = true;
            }
        }
        let toast = if updated {
            Some("Quest Updated: Back in the Saddle (Sunny Smiles follows you)".to_string())
        } else {
            None
        };
        (granted_rifle, toast)
    }

    /// `--cheats` Trainer helper: grants the full Chapter 1 weapons & supplies test kit
    /// (9mm Pistol, Varmint Rifle, 10mm Pistol, 10x Dynamite, 200 rounds each, 10 Stimpaks, 10 Bobby Pins).
    pub fn grant_cheat_weapon_kit(&mut self, esm: &EsmIndex) {
        for edid in [
            "WeapNV9mmPistol",
            "WeapNVVarmintRifle",
            "Weap10mmPistol",
        ] {
            if let Some(w) = esm.find_weapon_by_edid(edid) {
                if self.item_count(w.form_id) == 0 {
                    self.add_item(esm, w.form_id, 1);
                }
                let clip = (w.clip_size as u32).max(8);
                self.ammo_in_clip.insert(w.form_id, clip);
                if let Some(aid) = esm.resolve_weapon_ammo(w) {
                    self.add_item(esm, aid, 200);
                }
                if self.equipped_weapon.is_none() {
                    self.equipped_weapon = Some(w.form_id);
                    self.weapon_holstered = false;
                }
            }
        }
        if let Some(dyn_w) = esm.find_weapon_by_edid("WeapNVDynamite") {
            self.add_item(esm, dyn_w.form_id, 10);
        }
        if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
            self.add_item(esm, stim.form_id, 10);
        }
        let bobby = self.bobby_pin_form_id(esm);
        self.add_item(esm, bobby, 10);
    }

    /// Synchronize the guided quest stage when launching directly into a non-clinic cell (e.g.
    /// `--cell Goodsprings`, `--cell GSProspectorSaloonInterior`, or `--cell -16,-5`).
    pub fn sync_guided_stage_for_cell(&mut self, cell_name: &str, display_name: &str) {
        if crate::identity::is_doc_mitchell_house_cell(cell_name, display_name) {
            return;
        }
        if crate::identity::is_goodsprings_source_cell(cell_name, display_name) {
            self.has_pipboy = true;
            self.doc_clinic_stage = DOC_CLINIC_STAGE_COMPLETE;
            self.discover_location("Goodsprings");
            self.discover_location("Goodsprings Source");
            if self.guided_stage < GUIDED_STAGE_CLEAR_GECKOS {
                self.guided_stage = GUIDED_STAGE_CLEAR_GECKOS;
                self.starter_kit_announced = true;
                if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG01")) {
                    q.stage = 100;
                    q.completed = true;
                }
                if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG02")) {
                    q.stage = 30;
                    q.objective = "Clear Geckos at Goodsprings Source.".to_string();
                }
            }
        } else if crate::identity::is_goodsprings_town_or_interior_cell(cell_name, display_name) {
            self.has_pipboy = true;
            self.doc_clinic_stage = DOC_CLINIC_STAGE_COMPLETE;
            self.discover_location("Goodsprings");
            if self.guided_stage < GUIDED_STAGE_MEET_SUNNY {
                self.guided_stage = GUIDED_STAGE_MEET_SUNNY;
                self.starter_kit_announced = true;
                if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG01")) {
                    q.stage = 100;
                    q.completed = true;
                }
                if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG02")) {
                    q.stage = 10;
                    q.objective = "Meet Sunny Smiles at the Prospector Saloon.".to_string();
                }
            }
        }
    }

    /// Human-readable active quest title & objective text for HUD and Pause menu.
    /// Honors the user's explicit `tracked_quest_id` selection from the Pip-Boy DATA tab.
    pub fn active_guided_objective_text(&self, is_interior: bool, scene_name: &str) -> (String, String) {
        if let Some(tid) = self.tracked_quest_id {
            if let Some(q) = self.quests.iter().find(|q| q.quest_id == tid) {
                let obj = if q.objective.trim().is_empty() {
                    q.title.clone()
                } else {
                    q.objective.clone()
                };
                return (q.title.clone(), obj);
            }
        }
        let low = scene_name.to_ascii_lowercase();
        let (title, obj) = match self.guided_stage {
            GUIDED_STAGE_TALK_DOC => {
                let label = match self.doc_clinic_stage {
                    DOC_CLINIC_STAGE_BEDSIDE => "Talk to Doc Mitchell",
                    DOC_CLINIC_STAGE_TO_TESTER => "Follow Doc Mitchell to the Vigor Tester",
                    DOC_CLINIC_STAGE_TO_FRONT_DOOR => "Follow Doc Mitchell to the Front Door",
                    _ => "Leave Doc Mitchell's House",
                };
                ("Ain't That a Kick in the Head", label.to_string())
            }
            GUIDED_STAGE_LEAVE_CLINIC => (
                "Ain't That a Kick in the Head",
                "Leave Doc Mitchell's House".to_string(),
            ),
            GUIDED_STAGE_MEET_SUNNY => {
                let label = if low.contains("saloon") {
                    "Talk to Sunny Smiles"
                } else if is_interior {
                    "Exit to Goodsprings"
                } else {
                    "Meet Sunny Smiles"
                };
                ("Back in the Saddle", label.to_string())
            }
            GUIDED_STAGE_CLEAR_GECKOS => {
                let label = if is_interior {
                    "Exit to Goodsprings"
                } else if self.bottles_shot < 3 && !low.contains("source") {
                    "Shoot Bottles / Clear Geckos"
                } else {
                    "Clear Geckos at GS Source"
                };
                ("Back in the Saddle", label.to_string())
            }
            GUIDED_STAGE_MEET_RINGO => {
                let label = if low.contains("gasstation") {
                    "Talk to Ringo"
                } else if is_interior {
                    "Exit to Goodsprings"
                } else {
                    "Meet Ringo at Gas Station"
                };
                ("Ghost Town Gunfight", label.to_string())
            }
            GUIDED_STAGE_RECRUIT_TOWN => {
                let n = self.recruited_ally_count();
                let label = if n == 0 {
                    "Recruit Townsfolk (0/4)"
                } else {
                    "Return to Ringo / Ready!"
                };
                ("Ghost Town Gunfight", label.to_string())
            }
            GUIDED_STAGE_GUNFIGHT => {
                let rem = self.gunfight_enemies_remaining();
                (
                    "Ghost Town Gunfight",
                    format!("Defeat Joe Cobb & Raiders ({rem} left)"),
                )
            }
            GUIDED_STAGE_CH1_COMPLETE => (
                "They Went That-a-Way",
                "Goodsprings Saved - Head South to Primm".to_string(),
            ),
            _ => (
                "They Went That-a-Way",
                "Explore Goodsprings & Mojave".to_string(),
            ),
        };
        (title.to_string(), obj)
    }

    /// Resolve the live 3D quest objective waypoint and compass bearing for the active guided stage.
    pub fn resolve_quest_waypoint(
        &self,
        player_pos: Vec3,
        player_yaw_deg: f32,
        scene: &Scene,
        runtimes: &[ActorRuntime],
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

        let find_living_actor_by = |pred: fn(&str, u32, &str) -> bool| -> Option<Vec3> {
            scene.actors.iter().enumerate().find_map(|(i, a)| {
                let rt = runtimes.get(i)?;
                if rt.is_alive_active() && pred(&a.edid, a.base_id, &a.name) {
                    Some(rt.pos)
                } else {
                    None
                }
            })
        };

        let find_door_by = |pred: fn(&crate::scene::DoorInstance) -> bool| -> Option<Vec3> {
            scene
                .doors
                .iter()
                .find(|d| pred(d))
                .map(|d| d.aabb.center())
        };

        let find_interior_exit_door = || -> Option<Vec3> {
            scene
                .doors
                .iter()
                .find(|d| crate::identity::door_targets_exterior(d))
                .or_else(|| scene.doors.first())
                .map(|d| d.aabb.center())
        };

        let effective_stage = if let Some(tid) = self.tracked_quest_id {
            if let Some(q) = self.quests.iter().find(|q| q.quest_id == tid) {
                match q.edid.to_ascii_uppercase().as_str() {
                    "VCG01" => {
                        if self.has_pipboy {
                            GUIDED_STAGE_LEAVE_CLINIC
                        } else {
                            GUIDED_STAGE_TALK_DOC
                        }
                    }
                    "VCG02" => {
                        if self.sunny_following {
                            GUIDED_STAGE_CLEAR_GECKOS
                        } else {
                            GUIDED_STAGE_MEET_SUNNY
                        }
                    }
                    "VMS16" => {
                        if self.gunfight_started && !self.gunfight_victory {
                            GUIDED_STAGE_GUNFIGHT
                        } else if self.guided_stage >= GUIDED_STAGE_RECRUIT_TOWN {
                            GUIDED_STAGE_RECRUIT_TOWN
                        } else {
                            GUIDED_STAGE_MEET_RINGO
                        }
                    }
                    "VMQ01" => GUIDED_STAGE_CH1_COMPLETE,
                    _ => self.guided_stage,
                }
            } else {
                self.guided_stage
            }
        } else {
            self.guided_stage
        };

        match effective_stage {
            GUIDED_STAGE_TALK_DOC => {
                let (label, target_pos, kind) = match self.doc_clinic_stage {
                    DOC_CLINIC_STAGE_TO_TESTER => {
                        let tester_pos = scene
                            .activators
                            .iter()
                            .find(|a| a.is_vigor_tester())
                            .map(|a| a.pos);
                        let doc_pos = find_living_actor_by(crate::identity::is_doc_mitchell);
                        // Point at Doc Mitchell while escorting, or directly at the Vigor Tester if closer.
                        let pos = match (doc_pos, tester_pos) {
                            (Some(dp), Some(tp)) if dp.sub(tp).length() < 120.0 => Some(tp),
                            (Some(dp), _) => Some(dp),
                            (None, Some(tp)) => Some(tp),
                            (None, None) => None,
                        };
                        let k = if pos.is_some() {
                            WaypointTargetKind::Actor
                        } else {
                            WaypointTargetKind::None
                        };
                        ("Follow Doc Mitchell to the Vigor Tester", pos, k)
                    }
                    DOC_CLINIC_STAGE_TO_FRONT_DOOR => {
                        let doc_pos = find_living_actor_by(crate::identity::is_doc_mitchell);
                        let door_pos = find_interior_exit_door();
                        let pos = doc_pos.or(door_pos);
                        let k = if doc_pos.is_some() {
                            WaypointTargetKind::Actor
                        } else if door_pos.is_some() {
                            WaypointTargetKind::Door
                        } else {
                            WaypointTargetKind::None
                        };
                        ("Follow Doc Mitchell to the Front Door", pos, k)
                    }
                    _ => {
                        if let Some(pos) = find_living_actor_by(crate::identity::is_doc_mitchell) {
                            ("Talk to Doc Mitchell", Some(pos), WaypointTargetKind::Actor)
                        } else if let Some(pos) = find_door_by(crate::identity::door_targets_doc_house) {
                            ("Enter Doc Mitchell's House", Some(pos), WaypointTargetKind::Door)
                        } else {
                            ("Talk to Doc Mitchell", None, WaypointTargetKind::None)
                        }
                    }
                };
                make("Ain't That a Kick in the Head", label, target_pos, kind)
            }
            GUIDED_STAGE_LEAVE_CLINIC => {
                if scene.is_interior {
                    let pos = find_interior_exit_door();
                    make(
                        "Ain't That a Kick in the Head",
                        "Leave Doc Mitchell's House",
                        pos,
                        if pos.is_some() {
                            WaypointTargetKind::Door
                        } else {
                            WaypointTargetKind::None
                        },
                    )
                } else {
                    make(
                        "Back in the Saddle",
                        "Meet Sunny Smiles",
                        find_door_by(crate::identity::door_targets_saloon),
                        WaypointTargetKind::Door,
                    )
                }
            }
            GUIDED_STAGE_MEET_SUNNY => {
                if let Some(pos) = find_living_actor_by(crate::identity::is_sunny_smiles) {
                    make(
                        "Back in the Saddle",
                        "Talk to Sunny Smiles",
                        Some(pos),
                        WaypointTargetKind::Actor,
                    )
                } else if scene.is_interior {
                    let pos = find_interior_exit_door();
                    make(
                        "Back in the Saddle",
                        "Exit to Goodsprings",
                        pos,
                        if pos.is_some() {
                            WaypointTargetKind::Door
                        } else {
                            WaypointTargetKind::None
                        },
                    )
                } else if let Some(pos) = find_door_by(crate::identity::door_targets_saloon) {
                    make(
                        "Back in the Saddle",
                        "Meet Sunny Smiles",
                        Some(pos),
                        WaypointTargetKind::Door,
                    )
                } else {
                    make(
                        "Back in the Saddle",
                        "Meet Sunny Smiles",
                        None,
                        WaypointTargetKind::None,
                    )
                }
            }
            GUIDED_STAGE_CLEAR_GECKOS => {
                if scene.is_interior {
                    let pos = find_interior_exit_door();
                    make(
                        "Back in the Saddle",
                        "Exit to Goodsprings",
                        pos,
                        if pos.is_some() {
                            WaypointTargetKind::Door
                        } else {
                            WaypointTargetKind::None
                        },
                    )
                } else {
                    // Point to nearest living Gecko if loaded in current grid; otherwise point SE to Goodsprings Source (-16,-5)
                    let nearest_gecko = scene
                        .actors
                        .iter()
                        .enumerate()
                        .filter_map(|(i, a)| {
                            let rt = runtimes.get(i)?;
                            if rt.is_alive_active()
                                && crate::identity::is_gecko(&a.edid, a.base_id, &a.name)
                            {
                                let d2 = rt.pos.sub(player_pos).length_sq();
                                Some((d2, rt.pos))
                            } else {
                                None
                            }
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, pos)| pos);

                    if let Some(pos) = nearest_gecko {
                        make(
                            "Back in the Saddle",
                            "Clear Geckos",
                            Some(pos),
                            WaypointTargetKind::Actor,
                        )
                    } else {
                        make(
                            "Back in the Saddle",
                            "Geckos @ GS Source",
                            Some(GOODSPRINGS_SOURCE_POS),
                            WaypointTargetKind::Location,
                        )
                    }
                }
            }
            GUIDED_STAGE_MEET_RINGO => {
                if let Some(pos) = find_living_actor_by(crate::identity::is_ringo) {
                    make(
                        "Ghost Town Gunfight",
                        "Talk to Ringo",
                        Some(pos),
                        WaypointTargetKind::Actor,
                    )
                } else if scene.is_interior {
                    let pos = find_interior_exit_door();
                    make(
                        "Ghost Town Gunfight",
                        "Exit to Goodsprings",
                        pos,
                        if pos.is_some() {
                            WaypointTargetKind::Door
                        } else {
                            WaypointTargetKind::None
                        },
                    )
                } else if let Some(pos) = find_door_by(crate::identity::door_targets_gas_station) {
                    make(
                        "Ghost Town Gunfight",
                        "Meet Ringo @ Gas Station",
                        Some(pos),
                        WaypointTargetKind::Door,
                    )
                } else {
                    make(
                        "Ghost Town Gunfight",
                        "Meet Ringo @ Gas Station",
                        Some(Vec3::new(-75242.0, 4076.0, 8802.0)),
                        WaypointTargetKind::Location,
                    )
                }
            }
            GUIDED_STAGE_RECRUIT_TOWN => {
                if self.recruited_ally_count() >= 1 {
                    if let Some(pos) = find_living_actor_by(crate::identity::is_ringo) {
                        make(
                            "Ghost Town Gunfight",
                            "Tell Ringo You're Ready",
                            Some(pos),
                            WaypointTargetKind::Actor,
                        )
                    } else if !scene.is_interior {
                        make(
                            "Ghost Town Gunfight",
                            "Start Gunfight / Talk Ringo",
                            find_door_by(crate::identity::door_targets_gas_station),
                            WaypointTargetKind::Door,
                        )
                    } else {
                        make(
                            "Ghost Town Gunfight",
                            "Exit to Goodsprings",
                            find_interior_exit_door(),
                            WaypointTargetKind::Door,
                        )
                    }
                } else if !self.recruited_easy_pete {
                    if let Some(pos) = find_living_actor_by(crate::identity::is_easy_pete) {
                        make(
                            "Ghost Town Gunfight",
                            "Recruit Easy Pete",
                            Some(pos),
                            WaypointTargetKind::Actor,
                        )
                    } else if scene.is_interior {
                        make(
                            "Ghost Town Gunfight",
                            "Exit to Recruit Townsfolk",
                            find_interior_exit_door(),
                            WaypointTargetKind::Door,
                        )
                    } else {
                        make(
                            "Ghost Town Gunfight",
                            "Recruit Goodsprings Allies",
                            Some(Vec3::new(-67845.0, 3334.0, 8391.0)),
                            WaypointTargetKind::Location,
                        )
                    }
                } else {
                    make(
                        "Ghost Town Gunfight",
                        "Recruit Goodsprings Allies",
                        find_door_by(crate::identity::door_targets_saloon),
                        WaypointTargetKind::Door,
                    )
                }
            }
            GUIDED_STAGE_GUNFIGHT => {
                if scene.is_interior {
                    let pos = find_interior_exit_door();
                    make(
                        "Ghost Town Gunfight",
                        "Exit to Street Battle!",
                        pos,
                        if pos.is_some() {
                            WaypointTargetKind::Door
                        } else {
                            WaypointTargetKind::None
                        },
                    )
                } else {
                    let nearest_raider = scene
                        .actors
                        .iter()
                        .enumerate()
                        .filter_map(|(i, a)| {
                            let rt = runtimes.get(i)?;
                            if rt.is_alive_active()
                                && (a.faction == FactionGroup::PowderGangers
                                    || a.raid_role == ActorRaidRole::RaidAttacker)
                            {
                                let d2 = rt.pos.sub(player_pos).length_sq();
                                Some((d2, rt.pos))
                            } else {
                                None
                            }
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, pos)| pos);
                    if let Some(pos) = nearest_raider {
                        make(
                            "Ghost Town Gunfight",
                            "Defeat Joe Cobb & Raiders",
                            Some(pos),
                            WaypointTargetKind::Actor,
                        )
                    } else {
                        make(
                            "Ghost Town Gunfight",
                            "Defend Goodsprings Street",
                            Some(Vec3::new(-68660.0, 2040.0, 8360.0)),
                            WaypointTargetKind::Location,
                        )
                    }
                }
            }
            _ => {
                // Stage 80: Chapter 1 Complete! Point south down Highway 15 toward Primm!
                make(
                    "They Went That-a-Way",
                    "Head South Toward Primm",
                    Some(Vec3::new(-66000.0, -28000.0, 7200.0)),
                    WaypointTargetKind::Location,
                )
            }
        }
    }

    /// Award XP (scaled by Swift Learner perk) and handle level-up progression.
    /// Grants `10 + INT / 2` (+2 per Educated rank) skill points and 1 Perk point per level.
    pub fn award_xp(&mut self, amount: u32) -> Option<String> {
        let swift = self.perk_count(Perk::SwiftLearner);
        let scaled = if swift > 0 {
            ((amount as f32) * (1.0 + 0.15 * swift as f32)).round() as u32
        } else {
            amount
        };
        self.xp = self.xp.saturating_add(scaled);
        let mut leveled = false;
        while self.xp >= self.xp_next {
            self.xp -= self.xp_next;
            self.level += 1;
            self.xp_next = self.level * 200;
            let skill_pts = 10 + (self.special[4] as u32) / 2 + self.perk_count(Perk::Educated) * 2;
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
                    .map(|&(form_id, count)| InventoryItem { form_id, count })
                    .collect()
            })
    }

    pub fn ensure_actor_loot_initialized(&mut self, actor: &ActorInstance) -> &mut Vec<InventoryItem> {
        self.actor_loot.entry(actor.form_id).or_insert_with(|| {
            actor
                .loot_items
                .iter()
                .map(|&(form_id, count)| InventoryItem { form_id, count })
                .collect()
        })
    }

    /// Update quest progression when closing dialogue with an NPC.
    /// Authentic PR #15 behavior:
    /// - Closing bedside dialogue with Doc Mitchell starts Stage 1 (`ToVigorTester`) escort — it
    ///   NEVER skips to `LEAVE_CLINIC` or fakes a Pip-Boy handout while `has_pipboy == false`!
    /// - Closing/canceling dialogue with Sunny Smiles NEVER auto-sets `sunny_following = true` or
    ///   jumps `VCG02` to stage 30; player must explicitly accept her tutorial topic.
    pub fn on_talked_to_npc(&mut self, npc_base_id: u32, npc_name: &str) -> Option<String> {
        self.on_talked_to_actor(npc_base_id, "", npc_name)
    }

    /// Language-agnostic version of [`Self::on_talked_to_npc`] matching on `npc_edid` & `npc_base_id` first.
    pub fn on_talked_to_actor(
        &mut self,
        npc_base_id: u32,
        npc_edid: &str,
        npc_name: &str,
    ) -> Option<String> {
        self.talked_to_npcs.insert(npc_base_id);
        let is_doc = crate::identity::is_doc_mitchell(npc_edid, npc_base_id, npc_name);
        let is_sunny = crate::identity::is_sunny_smiles(npc_edid, npc_base_id, npc_name);
        let is_ringo = crate::identity::is_ringo(npc_edid, npc_base_id, npc_name);

        if is_doc {
            if !self.has_pipboy && self.doc_clinic_stage == DOC_CLINIC_STAGE_BEDSIDE {
                self.doc_clinic_stage = DOC_CLINIC_STAGE_TO_TESTER;
                if let Some(q) = self
                    .quests
                    .iter_mut()
                    .find(|q| q.edid.eq_ignore_ascii_case("VCG01"))
                {
                    if !q.completed && q.stage < 20 {
                        q.stage = 20;
                        q.objective = "Follow Doc Mitchell to the Vit-o-matic Vigor Tester.".to_string();
                    }
                }
            }
            return None;
        } else if is_sunny {
            // Closing or canceling Sunny's dialogue must NOT auto-start her tutorial or set sunny_following.
            return None;
        } else if is_ringo {
            if self.guided_stage == GUIDED_STAGE_MEET_RINGO && !self.gunfight_victory {
                self.guided_stage = GUIDED_STAGE_RECRUIT_TOWN;
                self.upsert_quest_raw(
                    0x0010_4eae,
                    "VMS16",
                    "Ghost Town Gunfight",
                    20,
                    false,
                    "Recruit Easy Pete, Chet, Doc Mitchell, or Trudy, then return to Ringo.",
                );
                return Some("Quest Started: Ghost Town Gunfight".to_string());
            }
        } else if crate::identity::is_goodsprings_hint_npc(npc_edid, npc_base_id, npc_name) {
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMQ01")) {
                if q.stage < 20 && !q.completed {
                    q.stage = 20;
                    q.objective = "Follow the trail south toward Primm and Novac.".to_string();
                    return Some(format!("Quest Updated: {}", q.title));
                }
            }
        }
        None
    }

    /// Update quest progression and authentic exterior location discovery when entering a new cell.
    pub fn on_entered_cell(&mut self, cell_name: &str) -> Option<String> {
        self.on_entered_scene(cell_name, cell_name)
    }

    /// Language-agnostic cell transition handler matching cell `EDID` (`scene.name`) first.
    pub fn on_entered_scene(&mut self, cell_edid: &str, display_name: &str) -> Option<String> {
        let is_source = crate::identity::is_goodsprings_source_cell(cell_edid, display_name);
        let is_goodsprings_ext =
            crate::identity::is_goodsprings_exterior_cell(cell_edid, display_name);

        if is_source {
            let discovered_src = self.discover_location("Goodsprings Source");
            self.discover_location("Goodsprings");
            if discovered_src {
                return Some("Location Discovered: Goodsprings Source".to_string());
            }
        }
        if is_goodsprings_ext {
            let discovered_gs = self.discover_location("Goodsprings");
            let mut completed_vcg01 = false;
            if self.guided_stage <= GUIDED_STAGE_LEAVE_CLINIC {
                self.guided_stage = GUIDED_STAGE_MEET_SUNNY;
                self.starter_kit_announced = true;
                self.doc_clinic_stage = DOC_CLINIC_STAGE_COMPLETE;
                completed_vcg01 = true;
            }
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG01")) {
                if !q.completed {
                    q.stage = 100;
                    q.completed = true;
                    q.objective = "Completed: Stepped out into the Mojave Wasteland.".to_string();
                    completed_vcg01 = true;
                }
            }
            if completed_vcg01 {
                if let Some(q2) = self
                    .quests
                    .iter_mut()
                    .find(|q| q.edid.eq_ignore_ascii_case("VCG02"))
                {
                    if !q2.completed && q2.stage < 10 {
                        q2.stage = 10;
                        q2.objective = "Meet Sunny Smiles at the Prospector Saloon.".to_string();
                    }
                }
                if discovered_gs {
                    return Some(
                        "Discovered: Goodsprings · Quest Completed: Ain't That a Kick in the Head"
                            .to_string(),
                    );
                }
                return Some("Quest Completed: Ain't That a Kick in the Head".to_string());
            }
            if discovered_gs {
                return Some("Location Discovered: Goodsprings".to_string());
            }
        }
        None
    }

    /// Update quest progression when defeating an enemy (legacy name-only wrapper).
    pub fn on_actor_killed(&mut self, actor_name: &str) -> Option<String> {
        self.on_actor_killed_ex(0, "", actor_name)
    }

    /// Language-agnostic kill handler matching `actor_edid` & `actor_base_id` first.
    pub fn on_actor_killed_ex(
        &mut self,
        actor_base_id: u32,
        actor_edid: &str,
        actor_name: &str,
    ) -> Option<String> {
        if crate::identity::is_gecko(actor_edid, actor_base_id, actor_name) {
            self.geckos_killed += 1;
            let mut completed_now = false;
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG02")) {
                if !q.completed {
                    q.stage = 100;
                    q.completed = true;
                    q.objective = format!(
                        "Completed: Defeated {} Gecko(s) around Goodsprings Source.",
                        self.geckos_killed
                    );
                    completed_now = true;
                }
            }
            if self.guided_stage < GUIDED_STAGE_MEET_RINGO {
                self.guided_stage = GUIDED_STAGE_MEET_RINGO;
                self.upsert_quest_raw(
                    0x0010_4eae,
                    "VMS16",
                    "Ghost Town Gunfight",
                    10,
                    false,
                    "Meet Ringo at the Goodsprings Gas Station.",
                );
                completed_now = true;
            }
            if completed_now {
                let _ = self.award_xp(100);
                return Some("Quest Completed: Back in the Saddle (+100 XP)".to_string());
            }
        } else if crate::identity::is_ringo(actor_edid, actor_base_id, actor_name) {
            self.ringo_killed = true;
            // Killing Ringo fails Ghost Town Gunfight & shifts Goodsprings/Powder Gangers REPU!
            let b_gs = self.apply_reputation_simple(
                crate::director::REPU_GOODSPRINGS_ID,
                false,
                6.0,
            );
            let b_pg = self.apply_reputation_simple(
                crate::director::REPU_POWDER_GANGERS_ID,
                true,
                8.0,
            );
            self.pending_reputation_banners.push(b_gs);
            self.pending_reputation_banners.push(b_pg);
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMS16")) {
                q.completed = true;
                q.objective = "Failed: Ringo was eliminated.".to_string();
            }
            if self.evil_route_started && !self.evil_raid_victory {
                let _ = self.award_xp(50);
                self.upsert_quest_raw(
                    0x0015_ec5b,
                    "VMS16b",
                    "Run Goodsprings Run",
                    20,
                    false,
                    "Tell Joe Cobb that Ringo is dead, or shake down Chet at the General Store.",
                );
                return Some(
                    "Ringo eliminated! Report to Joe Cobb or shake down Chet (+50 XP)".to_string(),
                );
            }
            return Some("Ringo killed! Goodsprings Infamy Gained!".to_string());
        } else if self.evil_raid_started
            && !self.evil_raid_victory
            && crate::identity::is_goodsprings_defender(actor_edid, actor_base_id, actor_name)
        {
            self.goodsprings_defenders_killed += 1;
            if self.evil_raid_defenders_remaining() == 0 {
                self.evil_raid_victory = true;
                self.guided_stage = GUIDED_STAGE_CH1_COMPLETE;
                self.caps = self.caps.saturating_add(150);
                let _ = self.award_xp(250);
                // Authentic VMS16b Stage 100 REPU: Powder Gangers Idolized & Goodsprings Vilified!
                let b_pg = self.apply_reputation_simple(
                    crate::director::REPU_POWDER_GANGERS_ID,
                    true,
                    24.0,
                );
                let b_gs = self.apply_reputation_simple(
                    crate::director::REPU_GOODSPRINGS_ID,
                    false,
                    15.0,
                );
                self.pending_reputation_banners.push(b_pg);
                self.pending_reputation_banners.push(b_gs);
                self.upsert_quest_raw(
                    0x0015_ec5b,
                    "VMS16b",
                    "Run Goodsprings Run",
                    100,
                    true,
                    "Completed: Seized Goodsprings for Joe Cobb & the Powder Gangers!",
                );
                if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMS16")) {
                    q.completed = true;
                    q.objective = "Failed: Sided with the Powder Gangers.".to_string();
                }
                if let Some(vmq) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMQ01")) {
                    vmq.stage = 30;
                    vmq.objective = "Head south down Highway 15 toward Primm!".to_string();
                }
                return Some(
                    "Chapter 1 Complete: Run Goodsprings Run! (+250 XP, +150 Caps, Powder Gangers Idolized!)"
                        .to_string(),
                );
            }
        } else if crate::identity::is_powder_ganger(actor_edid, actor_base_id, actor_name) {
            if crate::identity::is_joe_cobb(actor_edid, actor_base_id, actor_name) {
                self.joe_cobb_killed = true;
            } else {
                self.powder_gangers_killed += 1;
            }
            if self.gunfight_started && !self.gunfight_victory && self.gunfight_enemies_remaining() == 0 {
                self.gunfight_victory = true;
                self.guided_stage = GUIDED_STAGE_CH1_COMPLETE;
                self.caps = self.caps.saturating_add(150);
                let _ = self.award_xp(250);
                // Authentic VMS16 Stage 100 REPU: Goodsprings Idolized & Powder Gangers Vilified!
                let b_gs = self.apply_reputation_simple(
                    crate::director::REPU_GOODSPRINGS_ID,
                    true,
                    15.0,
                );
                let b_pg = self.apply_reputation_simple(
                    crate::director::REPU_POWDER_GANGERS_ID,
                    false,
                    30.0,
                );
                self.pending_reputation_banners.push(b_gs);
                self.pending_reputation_banners.push(b_pg);
                self.upsert_quest_raw(
                    0x0010_4eae,
                    "VMS16",
                    "Ghost Town Gunfight",
                    100,
                    true,
                    "Completed: Defended Goodsprings from Joe Cobb & the Powder Gangers!",
                );
                if let Some(vmq) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMQ01")) {
                    vmq.stage = 30;
                    vmq.objective = "Head south down Highway 15 toward Primm!".to_string();
                }
                return Some(
                    "Chapter 1 Complete: Ghost Town Gunfight! (+250 XP, +150 Caps, Goodsprings Idolized!)"
                        .to_string(),
                );
            }
        }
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

    pub fn recruited_ally_count(&self) -> u32 {
        (self.recruited_easy_pete as u32)
            + (self.recruited_chet as u32)
            + (self.recruited_doc_mitchell as u32)
            + (self.recruited_trudy as u32)
    }

    pub fn gunfight_enemies_remaining(&self) -> u32 {
        let cobb = if self.joe_cobb_killed { 0 } else { 1 };
        let raiders = 3u32.saturating_sub(self.powder_gangers_killed);
        cobb + raiders
    }

    pub fn evil_raid_defenders_remaining(&self) -> u32 {
        3u32.saturating_sub(self.goodsprings_defenders_killed)
    }

    /// Apply faction reputation points without requiring `EsmIndex` (using canonical FNV Goodsprings
    /// & Powder Ganger `REPU` thresholds) and build the Fallout Reputation Banner event.
    pub fn apply_reputation_simple(
        &mut self,
        rep_id: u32,
        is_positive: bool,
        points: f32,
    ) -> crate::director::ReputationBannerEvent {
        let (edid, full_name, scale) = if rep_id == crate::director::REPU_GOODSPRINGS_ID {
            ("RepNVGoodsprings", "Goodsprings", 15.0f32)
        } else if rep_id == crate::director::REPU_POWDER_GANGERS_ID {
            ("RepNVPowderGanger", "Powder Gangers", 30.0f32)
        } else {
            ("Faction", "Mojave Faction", 30.0f32)
        };
        let entry = self.reputations.entry(rep_id).or_insert((0.0, 0.0));
        let (old_fame, old_infamy) = *entry;
        if is_positive {
            entry.0 = (entry.0 + points).clamp(0.0, scale);
        } else {
            entry.1 = (entry.1 + points).clamp(0.0, scale);
        }
        let (new_fame, new_infamy) = *entry;
        let old_ft = crate::script::reputation_tier_for_score(old_fame, scale);
        let old_it = crate::script::reputation_tier_for_score(old_infamy, scale);
        let fame_tier = crate::script::reputation_tier_for_score(new_fame, scale);
        let infamy_tier = crate::script::reputation_tier_for_score(new_infamy, scale);
        let (title_en, title_zh) = crate::director::reputation_title(fame_tier, infamy_tier);
        let (delta_label_en, delta_label_zh) = match (is_positive, points >= 0.0) {
            (true, true) => ("Fame Gained!", "声望提升！"),
            (true, false) => ("Fame Lost", "声望下降"),
            (false, true) => ("Infamy Gained!", "恶名增加！"),
            (false, false) => ("Infamy Reduced", "恶名降低"),
        };
        crate::director::ReputationBannerEvent {
            rep_id,
            faction_name_en: crate::director::faction_display_name(edid, full_name, false),
            faction_name_zh: crate::director::faction_display_name(edid, full_name, true),
            delta_label_en,
            delta_label_zh,
            title_en,
            title_zh,
            is_positive,
            tier_changed: old_ft != fame_tier || old_it != infamy_tier,
            fame_tier,
            infamy_tier,
        }
    }

    /// Begin the Evil Route (*Run Goodsprings Run*, `VMS16b`): side with Joe Cobb & Powder Gangers.
    pub fn start_run_goodsprings_run(&mut self, esm: &EsmIndex) -> String {
        self.evil_route_started = true;
        self.sunny_following = false;
        let qid = esm
            .find_quest_by_edid("VMS16b")
            .map(|q| q.form_id)
            .unwrap_or(0x0015_ec5b);
        let (stage, obj) = if self.ringo_killed {
            (
                20,
                "Shake down Chet at the General Store (optional), then tell Joe Cobb you're ready to raid Goodsprings.",
            )
        } else {
            (10, "Kill Ringo at the Goodsprings Gas Station.")
        };
        self.upsert_quest_raw(qid, "VMS16b", "Run Goodsprings Run", stage, false, obj);
        self.tracked_quest_id = Some(qid);
        let b_pg = self.apply_reputation_simple(
            crate::director::REPU_POWDER_GANGERS_ID,
            true,
            4.0,
        );
        self.pending_reputation_banners.push(b_pg);
        "Quest Started: Run Goodsprings Run — Eliminate Ringo at the Gas Station!".to_string()
    }

    /// Evil Route shakedown of Chet at Goodsprings General Store (`[Speech 25]` / `[Barter 25]` or threat).
    pub fn shakedown_chet(&mut self, esm: &EsmIndex, intimidate: bool) -> Result<String, String> {
        if self.shakedown_chet_done {
            return Ok("Chet already handed over armor and ammo for the Powder Gangers.".to_string());
        }
        if !intimidate {
            let sp = self.skill(Skill::Speech);
            let ba = self.skill(Skill::Barter);
            if sp < 25 && ba < 25 {
                return Err(format!(
                    "Requires [Speech 25] or [Barter 25] (current: Speech {sp}, Barter {ba})"
                ));
            }
        }
        self.shakedown_chet_done = true;
        let _ = self.award_xp(20);
        if let Some(arm) = esm.find_armor_by_edid("ArmorLeather") {
            self.add_item(esm, arm.form_id, 1);
        }
        if let Some(ammo) = esm.find_ammo_by_edid("Ammo9mm") {
            self.add_item(esm, ammo.form_id, 36);
        }
        let b_gs = self.apply_reputation_simple(crate::director::REPU_GOODSPRINGS_ID, false, 5.0);
        let b_pg = self.apply_reputation_simple(crate::director::REPU_POWDER_GANGERS_ID, true, 6.0);
        self.pending_reputation_banners.push(b_gs);
        self.pending_reputation_banners.push(b_pg);
        let qid = esm
            .find_quest_by_edid("VMS16b")
            .map(|q| q.form_id)
            .unwrap_or(0x0015_ec5b);
        self.upsert_quest_raw(
            qid,
            "VMS16b",
            "Run Goodsprings Run",
            30,
            false,
            "Return to Joe Cobb when you're ready to take over Goodsprings.",
        );
        Ok(if intimidate {
            "[Intimidate] Chet caved! Seized Leather Armor & 36x 9mm Ammo (+20 XP)".to_string()
        } else {
            "[Speech/Barter 25] Shook down Chet for Leather Armor & 36x 9mm Ammo! (+20 XP)".to_string()
        })
    }

    /// Optional Evil Route shakedown of Doc Mitchell for spare medical supplies.
    pub fn shakedown_doc_mitchell(&mut self, esm: &EsmIndex) -> Result<String, String> {
        if self.shakedown_doc_done {
            return Ok("Doc Mitchell already handed over his spare medical supplies.".to_string());
        }
        let sp = self.skill(Skill::Speech);
        let med = self.skill(Skill::Medicine);
        if sp < 25 && med < 25 {
            return Err(format!(
                "Requires [Speech 25] or [Medicine 25] (current: Speech {sp}, Medicine {med})"
            ));
        }
        self.shakedown_doc_done = true;
        let _ = self.award_xp(15);
        if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
            self.add_item(esm, stim.form_id, 3);
        }
        let b_gs = self.apply_reputation_simple(crate::director::REPU_GOODSPRINGS_ID, false, 4.0);
        let b_pg = self.apply_reputation_simple(crate::director::REPU_POWDER_GANGERS_ID, true, 5.0);
        self.pending_reputation_banners.push(b_gs);
        self.pending_reputation_banners.push(b_pg);
        Ok("[Shakedown] Seized 3x Stimpaks from Doc Mitchell for the Powder Gangers! (+15 XP)"
            .to_string())
    }

    /// Launch the Evil Route takeover battle (*Run Goodsprings Run*, Stage 70):
    /// Joe Cobb & Powder Gangers fight alongside the Courier against Goodsprings defenders!
    pub fn begin_evil_raid(&mut self, esm: &EsmIndex) -> String {
        self.evil_route_started = true;
        self.evil_raid_started = true;
        self.sunny_following = false;
        self.guided_stage = GUIDED_STAGE_GUNFIGHT;
        let qid = esm
            .find_quest_by_edid("VMS16b")
            .map(|q| q.form_id)
            .unwrap_or(0x0015_ec5b);
        self.upsert_quest_raw(
            qid,
            "VMS16b",
            "Run Goodsprings Run",
            70,
            false,
            "Defeat the Goodsprings militia alongside Joe Cobb & the Powder Gangers!",
        );
        self.tracked_quest_id = Some(qid);
        if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VMS16")) {
            q.completed = true;
            q.objective = "Failed: Sided with Joe Cobb & the Powder Gangers.".to_string();
        }
        "Run Goodsprings Run! Marching into Goodsprings with Joe Cobb & the Powder Gangers!"
            .to_string()
    }

    /// Record a shattered Sunset Sarsaparilla target bottle behind Prospector Saloon.
    /// Awards `+35 XP` once all 3 bottles are shattered!
    pub fn on_bottle_shattered(&mut self, bottle_ref_id: u32) -> Option<String> {
        if !self.broken_bottles.insert(bottle_ref_id) {
            return None;
        }
        self.bottles_shot = (self.bottles_shot + 1).min(3);
        if self.bottles_shot >= 3 {
            let _ = self.award_xp(35);
            if let Some(q) = self.quests.iter_mut().find(|q| q.edid.eq_ignore_ascii_case("VCG02")) {
                if !q.completed {
                    q.stage = q.stage.max(25);
                    q.objective = "Follow Sunny Smiles to clear Geckos at Goodsprings Source.".to_string();
                }
            }
            Some("3/3 All Bottles Shattered! (+35 XP)".to_string())
        } else {
            Some(format!("Target Bottle Shattered ({}/3)", self.bottles_shot))
        }
    }

    /// Complete *By a Campfire on the Trail* (`VCG03`, `+50 XP`) on first campfire craft.
    pub fn on_campfire_crafted(&mut self, esm: &EsmIndex, crafted_name: &str) -> String {
        if !self.campfire_crafted {
            self.campfire_crafted = true;
            let _ = self.award_xp(50);
            let qid = esm
                .find_quest_by_edid("VCG03")
                .map(|q| q.form_id)
                .unwrap_or(0x0015_d912);
            self.upsert_quest_raw(
                qid,
                "VCG03",
                "By a Campfire on the Trail",
                100,
                true,
                &format!("Completed: Crafted {crafted_name} at a Mojave campfire."),
            );
            format!("Crafted {crafted_name} - Quest Completed: By a Campfire on the Trail (+50 XP)")
        } else {
            format!("Crafted {crafted_name} at campfire")
        }
    }

    /// Transition *Ghost Town Gunfight* from `Stage 50` (Meet Ringo) -> `Stage 60` (Recruit Townsfolk).
    pub fn start_ghost_town_recruitment(&mut self, esm: &EsmIndex) -> String {
        if self.guided_stage < GUIDED_STAGE_RECRUIT_TOWN {
            self.guided_stage = GUIDED_STAGE_RECRUIT_TOWN;
        }
        let qid = esm
            .find_quest_by_edid("VMS16")
            .map(|q| q.form_id)
            .unwrap_or(0x0010_4eae);
        self.upsert_quest_raw(
            qid,
            "VMS16",
            "Ghost Town Gunfight",
            20,
            false,
            "Recruit Easy Pete, Chet, Doc Mitchell, or Trudy, then tell Ringo you're ready.",
        );
        "Quest Started: Ghost Town Gunfight — Recruit Goodsprings Townsfolk!".to_string()
    }

    /// Recruit one of the 4 Goodsprings allies with their authentic Fallout skill check (`>= 25`).
    pub fn recruit_townsfolk(
        &mut self,
        esm: &EsmIndex,
        who: TownRecruitKind,
    ) -> Result<String, String> {
        if self.guided_stage < GUIDED_STAGE_RECRUIT_TOWN {
            self.guided_stage = GUIDED_STAGE_RECRUIT_TOWN;
        }
        match who {
            TownRecruitKind::EasyPete => {
                if self.recruited_easy_pete {
                    return Ok("Easy Pete already gave you his dynamite stash.".to_string());
                }
                let sk = self.skill(Skill::Explosives);
                if sk < 25 {
                    return Err(format!("Requires [Explosives 25] (current: {sk})"));
                }
                self.recruited_easy_pete = true;
                let _ = self.award_xp(15);
                if let Some(dyn_w) = esm.find_weapon_by_edid("WeapNVDynamite") {
                    self.add_item(esm, dyn_w.form_id, 5);
                }
                Ok("[Explosives 25] Easy Pete gave you 5x Dynamite! (+15 XP)".to_string())
            }
            TownRecruitKind::Chet => {
                if self.recruited_chet {
                    return Ok("Chet already supplied Leather Armor & 9mm Ammo.".to_string());
                }
                let sk = self.skill(Skill::Barter);
                if sk < 25 {
                    return Err(format!("Requires [Barter 25] (current: {sk})"));
                }
                self.recruited_chet = true;
                let _ = self.award_xp(15);
                if let Some(arm) = esm.find_armor_by_edid("ArmorLeather") {
                    self.add_item(esm, arm.form_id, 1);
                }
                if let Some(ammo) = esm.find_ammo_by_edid("Ammo9mm") {
                    self.add_item(esm, ammo.form_id, 36);
                }
                Ok("[Barter 25] Chet supplied Leather Armor & 36x 9mm Ammo! (+15 XP)".to_string())
            }
            TownRecruitKind::DocMitchell => {
                if self.recruited_doc_mitchell {
                    return Ok("Doc Mitchell already supplied extra Stimpaks.".to_string());
                }
                let sk = self.skill(Skill::Medicine);
                if sk < 25 {
                    return Err(format!("Requires [Medicine 25] (current: {sk})"));
                }
                self.recruited_doc_mitchell = true;
                let _ = self.award_xp(15);
                if let Some(stim) = esm.find_alch_by_edid("Stimpak") {
                    self.add_item(esm, stim.form_id, 3);
                }
                Ok("[Medicine 25] Doc Mitchell supplied 3x Stimpaks! (+15 XP)".to_string())
            }
            TownRecruitKind::Trudy => {
                if self.recruited_trudy {
                    return Ok("Trudy is already joining the street defense!".to_string());
                }
                let sk = self.skill(Skill::Speech);
                if sk < 25 {
                    return Err(format!("Requires [Speech 25] (current: {sk})"));
                }
                self.recruited_trudy = true;
                let _ = self.award_xp(15);
                Ok("[Speech 25] Trudy joins Sunny Smiles to defend Goodsprings! (+15 XP)".to_string())
            }
        }
    }

    /// Launch *Ghost Town Gunfight* (`Stage 60 -> 70`): Joe Cobb + 3 Powder Gangers attack Goodsprings!
    pub fn begin_ghost_town_gunfight(&mut self, esm: &EsmIndex) -> String {
        self.guided_stage = GUIDED_STAGE_GUNFIGHT;
        self.gunfight_started = true;
        self.sunny_following = false;
        let qid = esm
            .find_quest_by_edid("VMS16")
            .map(|q| q.form_id)
            .unwrap_or(0x0010_4eae);
        self.upsert_quest_raw(
            qid,
            "VMS16",
            "Ghost Town Gunfight",
            70,
            false,
            "Defeat Joe Cobb and the Powder Gangers on Goodsprings street!",
        );
        "Ghost Town Gunfight! Joe Cobb & Powder Gangers are attacking Goodsprings!".to_string()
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
        let mut completed_stages = self.completed_stages.clone();
        for q in &self.quests {
            quest_stages.insert(q.quest_id, q.stage);
            if !q.completed {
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
        actor_values.insert(16, self.hp); // Health
        for (i, &val) in self.special.iter().enumerate() {
            actor_values.insert(5 + i as u32, val as f32);
        }
        for sk in Skill::ALL {
            actor_values.insert(sk.av_index(), self.skill(sk) as f32);
        }
        ConditionContext {
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            speaker_is_female: false,
            speaker_voice_type_id: None,
            speaker_factions: Vec::new(),
            current_cell_id,
            quest_stages,
            completed_stages,
            running_quests,
            dead_actors: self.dead_actors.clone(),
            globals: self.globals.clone(),
            actor_values,
            item_counts,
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
                ctx.speaker_voice_type_id = c.voice_type_id;
                ctx.speaker_factions = c.factions.iter().map(|&(fid, _)| fid).collect();
            }
        } else if let Some(n) = esm.npcs.get(&speaker_base_id) {
            ctx.speaker_is_female = n.is_female;
            ctx.speaker_voice_type_id = n.voice_type_id;
            ctx.speaker_factions = n.factions.iter().map(|&(fid, _)| fid).collect();
        }
        ctx
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuidedDialogueAction {
    None,
    TuneSpecial,
    AcceptStarterKit,
    StartSunnyFollow,
    AcceptGhostTownGunfight,
    RecruitTownsfolk(TownRecruitKind),
    StartGhostTownGunfight,
    AcceptRunGoodspringsRun,
    ShakedownChetSkill,
    ShakedownChetThreat,
    ShakedownDocMitchell,
    StartEvilRaid,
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

/// Selectable player dialogue option in `DialogueSession`.
#[derive(Clone, Debug)]
pub struct DialogueChoice {
    pub dial_id: u32,
    pub info_idx: Option<usize>,
    pub info_form_id: Option<u32>,
    pub prompt: String,
    pub skill_check: Option<DialogueSkillCheck>,
    pub is_goodbye: bool,
    pub is_barter_shortcut: bool,
    pub guided_action: GuidedDialogueAction,
}

/// Result of selecting a dialogue option (includes any `SCDA` result-script side effects).
#[derive(Clone, Debug, Default)]
pub struct DialogueSelectOutcome {
    pub closed: bool,
    pub open_barter_discount: Option<i32>,
    pub open_chargen: bool,
    pub granted_pipboy_kit: bool,
    pub skill_check_passed: bool,
    pub level_up_toast: Option<String>,
    pub script_report: ScriptExecReport,
}

/// Active branching dialogue conversation driven directly by `FalloutNV.esm` `DIAL`/`INFO` records.
#[derive(Clone, Debug)]
pub struct DialogueSession {
    pub speaker_name: String,
    /// Language-agnostic base record `EDID` resolved from `EsmIndex` (`npcs` / `creatures`).
    pub speaker_edid: String,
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
    pub current_dial_id: u32,
    pub current_page: usize,
    pub current_linked: Vec<u32>,
    pub choices: Vec<DialogueChoice>,
    pub selected: usize,
    pub visited_dials: HashSet<u32>,
}

impl DialogueSession {
    pub fn start(
        esm: &EsmIndex,
        rpg: &RpgState,
        speaker_base_id: u32,
        speaker_name: &str,
        speaker_race_id: Option<u32>,
        speaker_is_creature: bool,
        cell_form_id: Option<u32>,
    ) -> Self {
        let db = esm.dialogue();
        let ctx = rpg.build_condition_context(
            speaker_base_id,
            speaker_race_id,
            speaker_is_creature,
            cell_form_id,
        );

        let mut greeting_pages = Vec::new();
        let mut greeting_resp_nums = Vec::new();
        let mut greeting_info_id = None;
        let mut greeting_quest_id = 0u32;
        let mut greeting_dial_id = 0u32;
        let mut greeting_linked = Vec::new();
        let speaker_edid = esm
            .npcs
            .get(&speaker_base_id)
            .map(|n| n.edid.clone())
            .or_else(|| esm.creatures.get(&speaker_base_id).map(|c| c.edid.clone()))
            .unwrap_or_default();
        let is_doc_intro = crate::identity::is_doc_mitchell(&speaker_edid, speaker_base_id, speaker_name)
            && rpg.guided_stage <= GUIDED_STAGE_TALK_DOC;
        let vcg01_id = esm.find_quest_by_edid("VCG01").map(|q| q.form_id);
        let vms16_id = esm.find_quest_by_edid("VMS16").map(|q| q.form_id);

        if let Some(indices) = db.speaker_infos.get(&speaker_base_id) {
            // Rank GREETING infos: prefer condition-passing, non-combat/non-gunfight greetings with
            // rich authentic text! Uses quest FormID & INFO FormID (100% language-agnostic) alongside
            // English keyword fallback so Chinese/localized ESMs select the exact same greeting.
            let mut best: Option<(i32, &DialogueInfo)> = None;
            for &idx in indices {
                let info = &db.infos[idx];
                let Some(topic) = db.topics.get(&info.dial_id) else {
                    continue;
                };
                if !topic.edid.eq_ignore_ascii_case("GREETING") {
                    continue;
                }
                let cleaned_first = strip_dialogue_stage_tags(&info.responses[0]);
                if cleaned_first.is_empty() {
                    continue;
                }
                let mut score = 0i32;
                let cond_ok = eval_conditions(&info.conditions, &ctx, true);
                if cond_ok {
                    score += 50;
                }
                // Prefer greetings with fewer complex unknown conditions (general/default greetings)
                score -= (info.conditions.len() as i32) * 4;
                // Avoid mid-test/gunfight greetings by Quest/INFO FormID (works in every language!)
                if vms16_id == Some(info.quest_id) && !rpg.gunfight_started && !rpg.gunfight_victory {
                    score -= 40;
                }
                if matches!(
                    info.form_id,
                    0x0010_7222 | 0x0010_7223 | 0x0010_558f
                ) {
                    score -= 40;
                }
                let lower = cleaned_first.to_ascii_lowercase();
                if lower.contains("gunfight")
                    || lower.contains("powder gang")
                    || lower.contains("after this is over")
                    || lower.contains("word. i want you to say")
                    || lower.contains("relax")
                    || lower.contains("finish these tests")
                {
                    score -= 40;
                }
                if is_doc_intro {
                    if vcg01_id == Some(info.quest_id) {
                        score += 60;
                    }
                    // Penalize post-clinic "Welcome back" (`0x00107220`) in every language
                    if info.form_id == 0x0010_7220 || lower.contains("welcome back") {
                        score -= 70;
                    }
                }
                if !info.linked_topics.is_empty() {
                    score += 12;
                }
                let char_len = cleaned_first.chars().count();
                if (12..=240).contains(&char_len) {
                    score += 10;
                }
                if best.map(|(bs, _)| score > bs).unwrap_or(true) {
                    best = Some((score, info));
                }
            }

            if let Some((_, info)) = best {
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
                greeting_dial_id = info.dial_id;
                greeting_linked = info.linked_topics.clone();
            }
        }

        if greeting_pages.is_empty() {
            if is_doc_intro {
                greeting_pages.push(
                    "Easy now, you're awake. Take a moment to get your bearings, check your vitals, and grab your Pip-Boy 3000 before stepping out into Goodsprings."
                        .to_string(),
                );
            } else {
                greeting_pages.push(
                    "Howdy, traveler. Stay safe out there in the Mojave.".to_string(),
                );
            }
        }

        let speaker_is_merchant = esm
            .npcs
            .get(&speaker_base_id)
            .map(|n| n.is_merchant())
            .unwrap_or(false);

        let mut session = Self {
            speaker_name: speaker_name.to_string(),
            speaker_edid,
            speaker_ref_id: speaker_base_id,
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
            current_page: 0,
            current_linked: greeting_linked,
            choices: Vec::new(),
            selected: 0,
            visited_dials: HashSet::new(),
        };
        session.rebuild_choices(esm, rpg);
        session
    }

    pub fn with_speaker_ref(mut self, ref_id: u32) -> Self {
        self.speaker_ref_id = ref_id;
        self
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
        Some((self.current_quest_id, self.current_dial_id, info_id, rnum))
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
                    self.current_dial_id = info.dial_id;
                    self.current_page = 0;
                }
                self.current_linked = info.linked_topics.clone();
                self.rebuild_choices(esm, rpg);
                return false;
            }
        }
        true
    }

    /// Choose the currently highlighted topic and execute its compiled `INFO` `SCDA` result scripts
    /// against `rpg` (handling `ShowBarterMenu`, healing, quest stages, XP, items/caps, unlocks,
    /// and first-pass `+15 XP` dialogue skill checks).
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
            return DialogueSelectOutcome {
                closed: true,
                ..Default::default()
            };
        };
        if choice.is_goodbye {
            return DialogueSelectOutcome {
                closed: true,
                ..Default::default()
            };
        }
        if choice.is_barter_shortcut {
            return DialogueSelectOutcome {
                closed: true,
                open_barter_discount: Some(0),
                ..Default::default()
            };
        }
        match choice.guided_action {
            GuidedDialogueAction::TuneSpecial => {
                if !rpg.special_tuned_at_clinic {
                    rpg.special[1] = (rpg.special[1] + 1).min(10); // Perception
                    rpg.special[5] = (rpg.special[5] + 1).min(10); // Agility
                    rpg.recompute_derived_vitals();
                    rpg.hp = rpg.max_hp;
                    rpg.ap = rpg.max_ap;
                    rpg.special_tuned_at_clinic = true;
                }
                self.current_pages = vec![
                    "Step over to the Vit-o-matic Vigor Tester to dial in your S.P.E.C.I.A.L. attributes and Tag Skills. Grab your Pip-Boy 3000 whenever you're ready to head outside."
                        .to_string(),
                ];
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                let mut report = ScriptExecReport::default();
                report
                    .messages
                    .push("Vit-o-matic Vigor Tester Ready".to_string());
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: true,
                    granted_pipboy_kit: false,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::AcceptStarterKit => {
                let granted_now = rpg.grant_doc_mitchell_starter_kit(esm);
                let toast = rpg.on_talked_to_actor(
                    self.speaker_base_id,
                    &self.speaker_edid,
                    &self.speaker_name,
                );
                let mut report = ScriptExecReport::default();
                if granted_now {
                    report.messages.push(
                        "Received: Pip-Boy 3000, Vault 21 Jumpsuit, 9mm Pistol (24 rds), 3 Stimpaks, 25 Caps"
                            .to_string(),
                    );
                } else if let Some(msg) = toast {
                    report.messages.push(msg);
                }
                return DialogueSelectOutcome {
                    closed: true,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: granted_now,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::StartSunnyFollow => {
                let (granted_rifle, quest_toast) = rpg.accept_sunny_tutorial(esm);
                let _ = rpg.on_talked_to_actor(
                    self.speaker_base_id,
                    &self.speaker_edid,
                    &self.speaker_name,
                );
                self.current_pages = vec![
                    "Alright, take this Varmint Rifle and stick close! Shoot the 3 Sarsaparilla bottles on the fence behind the saloon, or let's head south to Goodsprings Source and clear those Geckos."
                        .to_string(),
                ];
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                let mut report = ScriptExecReport::default();
                if granted_rifle {
                    report
                        .messages
                        .push("Received: Varmint Rifle + 25x 5.56mm Rounds".to_string());
                }
                if let Some(qt) = quest_toast {
                    report.messages.push(qt);
                } else {
                    report
                        .messages
                        .push("Sunny Smiles & Cheyenne are now following you!".to_string());
                }
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::AcceptGhostTownGunfight => {
                let msg = rpg.start_ghost_town_recruitment(esm);
                self.current_pages = vec![
                    "Thank you! Joe Cobb and his Powder Gangers will be coming up the road soon. See if Easy Pete will share his dynamite, check with Chet for gear, Doc Mitchell for stimpaks, and Trudy at the Saloon — then come tell me when you're ready."
                        .to_string(),
                ];
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                let mut report = ScriptExecReport::default();
                report.messages.push(msg);
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::RecruitTownsfolk(kind) => {
                let mut report = ScriptExecReport::default();
                let mut passed = false;
                match rpg.recruit_townsfolk(esm, kind) {
                    Ok(msg) => {
                        passed = true;
                        report.messages.push(msg);
                        self.current_pages = vec![match kind {
                            TownRecruitKind::EasyPete => {
                                "Alright, you seem to know your way around fuses. Take my dynamite stash — just don't blow yourself up!".to_string()
                            }
                            TownRecruitKind::Chet => {
                                "Fine, fine — if the town goes under I'm out of business anyway. Take this Leather Armor and 9mm rounds.".to_string()
                            }
                            TownRecruitKind::DocMitchell => {
                                "You've got steady hands. Take these Stimpaks and watch out for Joe Cobb's crew.".to_string()
                            }
                            TownRecruitKind::Trudy => {
                                "Count me in. Sunny and I will meet you on Goodsprings street when the shooting starts.".to_string()
                            }
                        }];
                    }
                    Err(err_msg) => {
                        report.messages.push(err_msg);
                        self.current_pages = vec![
                            "Sorry, I don't think you're quite ready for that yet. Come back once you've sharpened your skills."
                                .to_string(),
                        ];
                    }
                }
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: passed,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::StartGhostTownGunfight => {
                let msg = rpg.begin_ghost_town_gunfight(esm);
                let mut report = ScriptExecReport::default();
                report.messages.push(msg);
                return DialogueSelectOutcome {
                    closed: true,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::AcceptRunGoodspringsRun => {
                let msg = rpg.start_run_goodsprings_run(esm);
                self.current_pages = vec![
                    "Smart move. First thing: go over to the Goodsprings Gas Station and put Ringo in the ground. Once he's dead, come find me — and if you want to squeeze Chet at the General Store for leather armor and ammo first, even better."
                        .to_string(),
                ];
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                let mut report = ScriptExecReport::default();
                report.messages.push(msg);
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::ShakedownChetSkill | GuidedDialogueAction::ShakedownChetThreat => {
                let intimidate = choice.guided_action == GuidedDialogueAction::ShakedownChetThreat;
                let mut report = ScriptExecReport::default();
                let mut passed = false;
                match rpg.shakedown_chet(esm, intimidate) {
                    Ok(msg) => {
                        passed = true;
                        report.messages.push(msg);
                        self.current_pages = vec![
                            "Alright, alright! Take the leather armor and 9mm ammo — just tell Joe Cobb to leave my store standing!"
                                .to_string(),
                        ];
                    }
                    Err(err_msg) => {
                        report.messages.push(err_msg);
                        self.current_pages = vec![
                            "You're bluffing. I'm not handing over my stock without a real reason."
                                .to_string(),
                        ];
                    }
                }
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: passed,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::ShakedownDocMitchell => {
                let mut report = ScriptExecReport::default();
                let mut passed = false;
                match rpg.shakedown_doc_mitchell(esm) {
                    Ok(msg) => {
                        passed = true;
                        report.messages.push(msg);
                        self.current_pages = vec![
                            "I patched you up and this is how you repay Goodsprings? Fine... take the spare stimpaks and leave me out of it."
                                .to_string(),
                        ];
                    }
                    Err(err_msg) => {
                        report.messages.push(err_msg);
                        self.current_pages = vec![
                            "I'm not handing medical supplies over to Powder Gangers."
                                .to_string(),
                        ];
                    }
                }
                self.current_response_numbers = vec![1];
                self.current_info_id = None;
                self.current_page = 0;
                self.rebuild_choices(esm, rpg);
                return DialogueSelectOutcome {
                    closed: false,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: passed,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::StartEvilRaid => {
                let msg = rpg.begin_evil_raid(esm);
                let mut report = ScriptExecReport::default();
                report.messages.push(msg);
                return DialogueSelectOutcome {
                    closed: true,
                    open_barter_discount: None,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed: false,
                    level_up_toast: None,
                    script_report: report,
                };
            }
            GuidedDialogueAction::None => {}
        }
        let db = esm.dialogue();
        if let Some(idx) = choice.info_idx {
            if let Some(info) = db.infos.get(idx) {
                let mut combined = ScriptExecReport::default();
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

                // Award +15 XP on first successful dialogue skill check!
                let mut skill_check_passed = false;
                let mut level_up_toast = None;
                if let Some(sc) = choice.skill_check {
                    if sc.passed {
                        skill_check_passed = true;
                        if rpg.passed_skill_checks.insert(info.form_id) {
                            combined.xp_awarded = combined.xp_awarded.saturating_add(15);
                            level_up_toast = rpg.award_xp(15);
                            let tag = sc.format_tag_en();
                            combined.messages.push(format!("Skill Check Passed {tag} (+15 XP)"));
                        }
                    }
                }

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
                    self.current_dial_id = info.dial_id;
                    self.current_page = 0;
                }
                self.current_linked = info.linked_topics.clone();
                self.rebuild_choices(esm, rpg);

                let open_barter_discount = combined.open_barter_discount;
                return DialogueSelectOutcome {
                    closed: open_barter_discount.is_some(),
                    open_barter_discount,
                    open_chargen: false,
                    granted_pipboy_kit: false,
                    skill_check_passed,
                    level_up_toast,
                    script_report: combined,
                };
            }
        }
        DialogueSelectOutcome {
            closed: true,
            ..Default::default()
        }
    }

    fn rebuild_choices(&mut self, esm: &EsmIndex, rpg: &RpgState) {
        let db = esm.dialogue();
        let ctx = rpg.build_condition_context(
            self.speaker_base_id,
            self.speaker_race_id,
            self.speaker_is_creature,
            self.cell_form_id,
        );

        let mut choices = Vec::new();
        let mut seen_prompts: HashSet<String> = HashSet::new();
        let mut seen_skill_avs: HashSet<u32> = HashSet::new();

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
        let pick_info_for_topic = |dial_id: u32| -> Option<(usize, u32, String, Option<DialogueSkillCheck>)> {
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
            let mut best: Option<(i32, usize, u32, String, Option<DialogueSkillCheck>)> = None;
            for &idx in info_list {
                let info = &db.infos[idx];
                if let Some(spk) = info.speaker_id {
                    if spk != self.speaker_base_id {
                        continue;
                    }
                } else {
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
                    || prompt.starts_with('<')
                {
                    continue;
                }
                let ok = eval_conditions(&info.conditions, &ctx, true);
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
                let mut score = if ok { 100 } else { 0 };
                // Prefer the exact matching pass/fail skill branch for the player's current skill!
                if let Some(cond) = extract_skill_check(&info.conditions) {
                    let cur = rpg.actor_value(cond.av_index).unwrap_or(15);
                    let player_passes = cur >= cond.threshold;
                    if cond.is_pass_branch == player_passes {
                        score += 45;
                    } else {
                        score -= 35;
                    }
                }
                score -= (info.conditions.len() as i32) * 3;
                if best.as_ref().map(|(bs, _, _, _, _)| score > *bs).unwrap_or(true) {
                    best = Some((score, idx, info.form_id, prompt, sc));
                }
            }
            best.map(|(_, idx, fid, p, sc)| (idx, fid, p, sc))
        };

        // 1. Linked follow-up topics (`TCLT`) from the current response first
        for &dial_id in &self.current_linked {
            if let Some((info_idx, info_fid, prompt, sc)) = pick_info_for_topic(dial_id) {
                let key = prompt.to_ascii_lowercase();
                if seen_prompts.insert(key) {
                    if let Some(s) = sc {
                        seen_skill_avs.insert(s.av_index);
                    }
                    choices.push(DialogueChoice {
                        dial_id,
                        info_idx: Some(info_idx),
                        info_form_id: Some(info_fid),
                        prompt,
                        skill_check: sc,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::None,
                    });
                }
            }
        }

        // 2. Top-level topics (`DATA[1] & 0x02`) spoken by this NPC
        if let Some(indices) = db.speaker_infos.get(&self.speaker_base_id) {
            let mut candidate_dials: Vec<u32> = Vec::new();
            let mut seen_dials = HashSet::new();
            for &idx in indices {
                let dial_id = db.infos[idx].dial_id;
                if !seen_dials.insert(dial_id) {
                    continue;
                }
                if let Some(topic) = db.topics.get(&dial_id) {
                    if topic.dialogue_type == 0
                        && topic.is_top_level()
                        && topic.form_id >= 0x100
                        && !topic.edid.eq_ignore_ascii_case("GREETING")
                    {
                        candidate_dials.push(dial_id);
                    }
                }
            }
            // Fallback if NPC has no flagged top-level topics: collect clean dialogue_type==0 topics
            if candidate_dials.is_empty() && choices.is_empty() {
                for &idx in indices {
                    let dial_id = db.infos[idx].dial_id;
                    if seen_dials.contains(&dial_id) {
                        if let Some(topic) = db.topics.get(&dial_id) {
                            if topic.dialogue_type == 0
                                && topic.form_id >= 0x100
                                && !topic.edid.eq_ignore_ascii_case("GREETING")
                                && !topic.full_name.is_empty()
                                && !topic.full_name.starts_with("PLAYER ")
                                && !candidate_dials.contains(&dial_id)
                            {
                                candidate_dials.push(dial_id);
                            }
                        }
                    }
                }
            }

            // Sort unvisited before visited, then by FormID for deterministic order
            candidate_dials.sort_by_key(|&id| (self.visited_dials.contains(&id), id));

            for dial_id in candidate_dials {
                if choices.len() >= 4 {
                    break;
                }
                if let Some((info_idx, info_fid, prompt, sc)) = pick_info_for_topic(dial_id) {
                    let key = prompt.to_ascii_lowercase();
                    if seen_prompts.insert(key) {
                        if let Some(s) = sc {
                            seen_skill_avs.insert(s.av_index);
                        }
                        choices.push(DialogueChoice {
                            dial_id,
                            info_idx: Some(info_idx),
                            info_form_id: Some(info_fid),
                            prompt,
                            skill_check: sc,
                            is_goodbye: false,
                            is_barter_shortcut: false,
                            guided_action: GuidedDialogueAction::None,
                        });
                    }
                }
            }

            // 2b. Surface authentic FalloutNV.esm CTDA skill-check topics (e.g. Easy Pete's
            // [Explosives 25], Chet's [Barter 25], Doc Mitchell's [Medicine 30]/[Speech 30],
            // Trudy's [Speech 25]/[Barter 20]) selecting the player's matching pass or fail branch!
            let mut skill_candidates: HashMap<u32, (i32, usize, u32, u32, String, DialogueSkillCheck)> =
                HashMap::new();
            for &idx in indices {
                let info = &db.infos[idx];
                let Some(cond) = extract_skill_check(&info.conditions) else {
                    continue;
                };
                if seen_skill_avs.contains(&cond.av_index) {
                    continue;
                }
                let Some(topic) = db.topics.get(&info.dial_id) else {
                    continue;
                };
                if topic.dialogue_type != 0 || topic.edid.eq_ignore_ascii_case("GREETING") {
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
                    || prompt.starts_with('<')
                {
                    continue;
                }
                let current = rpg.actor_value(cond.av_index).unwrap_or(15);
                let passed = current >= cond.threshold;
                let sc = DialogueSkillCheck {
                    av_index: cond.av_index,
                    required: cond.threshold,
                    current,
                    passed,
                };
                // Strongly prefer exact pass/fail branch match for player's current skill level.
                let mut score = if cond.is_pass_branch == passed { 100 } else { 10 };
                if !self.visited_dials.contains(&info.dial_id) {
                    score += 20;
                }
                if cond.is_pass_branch {
                    score += 5;
                }
                let entry = skill_candidates.get(&cond.av_index);
                if entry.map(|e| score > e.0).unwrap_or(true) {
                    skill_candidates.insert(
                        cond.av_index,
                        (score, idx, info.dial_id, info.form_id, prompt, sc),
                    );
                }
            }
            let mut sorted_sc: Vec<_> = skill_candidates.into_iter().collect();
            sorted_sc.sort_by_key(|(av, _)| *av);
            for (av, (_, info_idx, dial_id, info_fid, prompt, sc)) in sorted_sc.into_iter().take(2) {
                let prompt = if !prompt.starts_with('[') {
                    let sk_name = actor_value_name_en(sc.av_index);
                    if sc.passed {
                        format!("[{sk_name} {}] {prompt}", sc.required)
                    } else {
                        format!("[{sk_name} {}/{}] {prompt}", sc.current, sc.required)
                    }
                } else {
                    prompt
                };
                let key = prompt.to_ascii_lowercase();
                if seen_prompts.insert(key) {
                    seen_skill_avs.insert(av);
                    choices.push(DialogueChoice {
                        dial_id,
                        info_idx: Some(info_idx),
                        info_form_id: Some(info_fid),
                        prompt,
                        skill_check: Some(sc),
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::None,
                    });
                }
            }
        }

        // Authentic 3-stage Doc Mitchell clinic dialogue (PR #15):
        // - Stage 0 (Bedside): NO instant [Vigor Tester] popup and NO instant [Ready / Starter Kit]!
        //   Closing bedside greeting triggers Doc Mitchell to briskly escort you to the Vigor Tester.
        // - Stage 1 (At Vigor Tester): offers [Check Vitals / Vigor Tester] if talking to Doc at the tester.
        // - Stage 2 (At Front Door): offers [Ready] Pip-Boy 3000 & starter gear handoff!
        let is_doc_speaker = crate::identity::is_doc_mitchell(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        let is_sunny_speaker = crate::identity::is_sunny_smiles(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        let is_joe_cobb = crate::identity::is_joe_cobb(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        let is_easy_pete = crate::identity::is_easy_pete(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        let is_chet_speaker = crate::identity::is_chet(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        let is_ringo_speaker = crate::identity::is_ringo(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        let is_trudy_speaker = crate::identity::is_trudy(
            &self.speaker_edid,
            self.speaker_base_id,
            &self.speaker_name,
        );
        if is_doc_speaker && rpg.guided_stage <= GUIDED_STAGE_TALK_DOC && !rpg.has_pipboy {
            if rpg.doc_clinic_stage == DOC_CLINIC_STAGE_TO_TESTER && !rpg.char_created {
                choices.push(DialogueChoice {
                    dial_id: 0,
                    info_idx: None,
                    info_form_id: None,
                    prompt: "[Check Vitals / S.P.E.C.I.A.L.] Vit-o-matic Vigor Tester".to_string(),
                    skill_check: None,
                    is_goodbye: false,
                    is_barter_shortcut: false,
                    guided_action: GuidedDialogueAction::TuneSpecial,
                });
            } else if rpg.doc_clinic_stage >= DOC_CLINIC_STAGE_TO_FRONT_DOOR {
                choices.push(DialogueChoice {
                    dial_id: 0,
                    info_idx: None,
                    info_form_id: None,
                    prompt: "[Ready] Take Pip-Boy 3000 & starter gear, head to Goodsprings."
                        .to_string(),
                    skill_check: None,
                    is_goodbye: false,
                    is_barter_shortcut: false,
                    guided_action: GuidedDialogueAction::AcceptStarterKit,
                });
            }
        }

        // Phase B guided choices: Sunny Smiles follow-along, Ringo's Ghost Town Gunfight & Town Recruitment
        if is_sunny_speaker && !rpg.sunny_following && !rpg.gunfight_started {
            choices.insert(
                0,
                DialogueChoice {
                    dial_id: 0,
                    info_idx: None,
                    info_form_id: None,
                    prompt: "[Back in the Saddle] Show me how to shoot bottles & hunt Geckos."
                        .to_string(),
                    skill_check: None,
                    is_goodbye: false,
                    is_barter_shortcut: false,
                    guided_action: GuidedDialogueAction::StartSunnyFollow,
                },
            );
        }
        // PR #13 Evil Route (*Run Goodsprings Run*): Joe Cobb, Chet shakedown, Doc Mitchell shakedown
        if is_joe_cobb && !rpg.gunfight_started && !rpg.gunfight_victory && !rpg.evil_raid_victory {
            if !rpg.evil_route_started {
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: "[Run Goodsprings Run] Count me in — let's take over Goodsprings."
                            .to_string(),
                        skill_check: None,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::AcceptRunGoodspringsRun,
                    },
                );
            } else if rpg.ringo_killed && !rpg.evil_raid_started {
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: "[Run Goodsprings Run] Ringo's dead and we're ready — let's take over Goodsprings!"
                            .to_string(),
                        skill_check: None,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::StartEvilRaid,
                    },
                );
            }
        }
        if rpg.evil_route_started && !rpg.evil_raid_started && !rpg.evil_raid_victory {
            if is_chet_speaker && !rpg.shakedown_chet_done {
                let sp = rpg.skill(Skill::Speech);
                let ba = rpg.skill(Skill::Barter);
                let (av, cur) = if sp >= ba {
                    (Skill::Speech.av_index(), sp)
                } else {
                    (Skill::Barter.av_index(), ba)
                };
                let passed = cur >= 25;
                let sk_name = actor_value_name_en(av);
                let tag = if passed {
                    format!("[{sk_name} 25]")
                } else {
                    format!("[{sk_name} {cur}/25]")
                };
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: "[Threaten] Hand over leather armor & ammo for Joe Cobb, or we burn your store."
                            .to_string(),
                        skill_check: None,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::ShakedownChetThreat,
                    },
                );
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: format!(
                            "{tag} Hand over leather armor and 9mm ammo for the Powder Gangers."
                        ),
                        skill_check: Some(DialogueSkillCheck {
                            av_index: av,
                            required: 25,
                            current: cur,
                            passed,
                        }),
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::ShakedownChetSkill,
                    },
                );
            } else if is_doc_speaker && !rpg.shakedown_doc_done {
                let sp = rpg.skill(Skill::Speech);
                let med = rpg.skill(Skill::Medicine);
                let (av, cur) = if sp >= med {
                    (Skill::Speech.av_index(), sp)
                } else {
                    (Skill::Medicine.av_index(), med)
                };
                let passed = cur >= 25;
                let sk_name = actor_value_name_en(av);
                let tag = if passed {
                    format!("[{sk_name} 25]")
                } else {
                    format!("[{sk_name} {cur}/25]")
                };
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: format!(
                            "{tag} Hand over your spare Stimpaks for Joe Cobb's crew."
                        ),
                        skill_check: Some(DialogueSkillCheck {
                            av_index: av,
                            required: 25,
                            current: cur,
                            passed,
                        }),
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::ShakedownDocMitchell,
                    },
                );
            }
        }

        if is_ringo_speaker && !rpg.gunfight_victory && !rpg.evil_raid_started {
            if rpg.guided_stage < GUIDED_STAGE_RECRUIT_TOWN {
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: "[Ghost Town Gunfight] I'll help you defend Goodsprings from Joe Cobb."
                            .to_string(),
                        skill_check: None,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::AcceptGhostTownGunfight,
                    },
                );
            } else if !rpg.gunfight_started {
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: "[Ghost Town Gunfight] We're ready! Let's take on Joe Cobb on main street."
                            .to_string(),
                        skill_check: None,
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::StartGhostTownGunfight,
                    },
                );
            }
        }
        if rpg.guided_stage == GUIDED_STAGE_RECRUIT_TOWN && !rpg.gunfight_started {
            let push_recruit = |choices: &mut Vec<DialogueChoice>,
                                kind: TownRecruitKind,
                                av: u32,
                                cur: u8,
                                text: &str| {
                let passed = cur >= 25;
                let sk_name = actor_value_name_en(av);
                let tag = if passed {
                    format!("[{sk_name} 25]")
                } else {
                    format!("[{sk_name} {cur}/25]")
                };
                choices.insert(
                    0,
                    DialogueChoice {
                        dial_id: 0,
                        info_idx: None,
                        info_form_id: None,
                        prompt: format!("{tag} {text}"),
                        skill_check: Some(DialogueSkillCheck {
                            av_index: av,
                            required: 25,
                            current: cur,
                            passed,
                        }),
                        is_goodbye: false,
                        is_barter_shortcut: false,
                        guided_action: GuidedDialogueAction::RecruitTownsfolk(kind),
                    },
                );
            };
            if is_easy_pete && !rpg.recruited_easy_pete {
                push_recruit(
                    &mut choices,
                    TownRecruitKind::EasyPete,
                    Skill::Explosives.av_index(),
                    rpg.skill(Skill::Explosives),
                    "We need your dynamite to stop the Powder Gangers.",
                );
            } else if is_chet_speaker && !rpg.recruited_chet {
                push_recruit(
                    &mut choices,
                    TownRecruitKind::Chet,
                    Skill::Barter.av_index(),
                    rpg.skill(Skill::Barter),
                    "Supply the town with armor and ammo for the gunfight.",
                );
            } else if is_doc_speaker && !rpg.recruited_doc_mitchell {
                push_recruit(
                    &mut choices,
                    TownRecruitKind::DocMitchell,
                    Skill::Medicine.av_index(),
                    rpg.skill(Skill::Medicine),
                    "Can you spare medical supplies for the defense of Goodsprings?",
                );
            } else if is_trudy_speaker && !rpg.recruited_trudy {
                push_recruit(
                    &mut choices,
                    TownRecruitKind::Trudy,
                    Skill::Speech.av_index(),
                    rpg.skill(Skill::Speech),
                    "Help us rally Goodsprings against Joe Cobb!",
                );
            }
        }

        // If this NPC is a merchant (`AIDT` barter services) and no choice triggers `ShowBarterMenu`,
        // surface a clean `[Barter]` topic so the player can always trade with merchants.
        // Detect real barter choices via compiled `ShowBarterMenu` opcode (`0x1173`) or topic EDID
        // first so localized Chinese/other ESM barter topics are recognized accurately!
        if self.speaker_is_merchant {
            let show_barter_bytes = crate::script::FN_SHOW_BARTER_MENU.to_le_bytes();
            let has_barter = choices.iter().any(|c| {
                if let Some(info_i) = c.info_idx {
                    if let Some(info) = db.infos.get(info_i) {
                        if info.result_scripts.iter().any(|sc| {
                            sc.bytecode
                                .windows(2)
                                .any(|w| w == show_barter_bytes)
                        }) {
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
                        guided_action: GuidedDialogueAction::None,
                    },
                );
            }
        }

        // Always provide a clean exit option (at Doc's bedside, cue stepping up to follow Doc!)
        let goodbye_prompt = if is_doc_speaker
            && !rpg.has_pipboy
            && rpg.doc_clinic_stage == DOC_CLINIC_STAGE_BEDSIDE
        {
            "Let's take a look around. [Goodbye]".to_string()
        } else {
            "[Goodbye]".to_string()
        };
        choices.push(DialogueChoice {
            dial_id: 0,
            info_idx: None,
            info_form_id: None,
            prompt: goodbye_prompt,
            skill_check: None,
            is_goodbye: true,
            is_barter_shortcut: false,
            guided_action: GuidedDialogueAction::None,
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
    Caution,
    Danger,
}

/// Compute live Fallout Stealth state (`[HIDDEN]` / `[CAUTION]` / `[DANGER]`) from crouch stance,
/// `Sneak` skill (`0..=100`), distance to living hostiles, hostile facing direction, and LOS raycasts.
pub fn compute_stealth_state(
    crouching: bool,
    player_pos: Vec3,
    player_eye: Vec3,
    sneak_skill: u8,
    actors: &[ActorInstance],
    runtimes: &[ActorRuntime],
    collider: &SpatialCollider,
) -> StealthState {
    if !crouching {
        return StealthState::Standing;
    }
    let sneak_factor = (1.0 - (sneak_skill.min(100) as f32) * 0.0062).clamp(0.32, 1.0);
    let mut best = StealthState::Hidden;

    for (actor, rt) in actors.iter().zip(runtimes.iter()) {
        if !rt.is_alive_active() {
            continue;
        }
        let is_threat = rt.hostile
            || actor.faction == FactionGroup::PowderGangers
            || actor.faction == FactionGroup::Wildlife;
        if !is_threat {
            continue;
        }
        let to_player = player_pos.sub(rt.pos);
        let dist = to_player.length();
        if dist > 1400.0 {
            continue;
        }
        let actor_eye = Vec3::new(rt.pos.x, rt.pos.y, rt.pos.z + (actor.local_height * 0.82).max(40.0));
        let eye_delta = player_eye.sub(actor_eye);
        let eye_dist = eye_delta.length().max(1.0);
        let dir = eye_delta.scale(1.0 / eye_dist);
        let has_los = collider
            .raycast_distance(actor_eye, dir, (eye_dist - 24.0).max(1.0))
            .map(|hit_d| hit_d >= eye_dist - 26.0)
            .unwrap_or(true);

        let fwd = Vec3::new(rt.yaw_rad.sin(), rt.yaw_rad.cos(), 0.0);
        let horiz = Vec3::new(to_player.x, to_player.y, 0.0).normalize_or_z();
        let facing_dot = fwd.dot(horiz);
        let facing_mult = if facing_dot > 0.35 {
            1.28
        } else if facing_dot > -0.2 {
            0.85
        } else {
            0.52
        };

        let los_mult = if has_los { 1.0 } else { 0.25 };
        let danger_dist = 320.0 * sneak_factor * facing_mult * los_mult;
        let caution_dist = 780.0 * sneak_factor * facing_mult * los_mult;

        if has_los && (dist <= danger_dist || (rt.state == ActorAiState::Attack && dist <= caution_dist)) {
            return StealthState::Danger;
        }
        if dist <= caution_dist || (rt.state == ActorAiState::Chase && dist <= caution_dist * 1.25) {
            best = StealthState::Caution;
        }
    }

    best
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorAiState {
    Inactive,
    Idle,
    Walk,
    Sit,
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
    pub death_pitch: f32,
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
}

/// Lightweight render pose passed into `openbryo-gfx::Renderer` per actor.
#[derive(Clone, Copy, Debug)]
pub struct ActorRenderPose {
    pub translation: Vec3,
    pub yaw_rad: f32,
    pub death_pitch: f32,
    pub alive: bool,
    pub visible: bool,
    pub world_aabb: Aabb,
    pub kf_animated: bool,
    /// Subtle speaking nod offset (radians) applied on fallback/rigid actors during voice playback.
    pub speaking_nod: f32,
    /// Subtle speaking yaw cadence offset (radians) during voice playback.
    pub speaking_turn: f32,
}

impl ActorRuntime {
    pub fn is_alive_active(&self) -> bool {
        !matches!(self.state, ActorAiState::Dead | ActorAiState::Inactive) && self.hp > 0.0
    }

    pub fn from_scene_actors(actors: &[ActorInstance], rpg: &RpgState) -> Vec<Self> {
        actors
            .iter()
            .enumerate()
            .map(|(idx, a)| {
                let is_dead = rpg.dead_actors.contains(&a.form_id);
                let fwd = a.transform.rotation.mul_vec3(Vec3::Y);
                let yaw_rad = fwd.x.atan2(fwd.y);
                let good_battle = rpg.gunfight_started && !rpg.gunfight_victory;
                let evil_battle = rpg.evil_raid_started && !rpg.evil_raid_victory;
                let any_battle = good_battle || evil_battle;
                let active_role = match a.raid_role {
                    ActorRaidRole::Normal => true,
                    ActorRaidRole::RaidAttacker | ActorRaidRole::RaidDefender => any_battle,
                    ActorRaidRole::CompanionFollower => rpg.sunny_following && !any_battle,
                };
                let state = if is_dead {
                    ActorAiState::Dead
                } else if !active_role {
                    ActorAiState::Inactive
                } else if a.raid_role == ActorRaidRole::CompanionFollower {
                    ActorAiState::Follow
                } else {
                    ActorAiState::Idle
                };
                let hostile = if is_dead || !active_role {
                    false
                } else if a.raid_role == ActorRaidRole::RaidAttacker {
                    good_battle
                } else if a.raid_role == ActorRaidRole::RaidDefender {
                    evil_battle
                } else {
                    a.hostile_by_default
                };
                Self {
                    form_id: a.form_id,
                    hp: if is_dead { 0.0 } else { a.max_hp },
                    max_hp: a.max_hp,
                    hostile,
                    following_player: a.raid_role == ActorRaidRole::CompanionFollower && active_role,
                    state,
                    pos: a.transform.translation,
                    home_pos: a.transform.translation,
                    yaw_rad,
                    death_pitch: if is_dead && a.skin_rig.is_none() {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.0
                    },
                    death_anim_time: if is_dead { 1.5 } else { 0.0 },
                    flinch_timer: 0.0,
                    attack_cooldown: 0.35 + ((idx % 5) as f32) * 0.22,
                    strafe_dir: if idx % 2 == 0 { 1.0 } else { -1.0 },
                    hurt_flash: 0.0,
                    world_aabb: a.aabb,
                    kf_animated: false,
                    speaking_level: 0.0,
                    speaking_phase: (idx as f32) * 0.71,
                }
            })
            .collect()
    }

    pub fn to_render_pose(&self) -> ActorRenderPose {
        let speak_nod = if self.speaking_level > 0.005 && self.state != ActorAiState::Dead {
            let p = self.speaking_phase;
            ((p * 11.5).sin() * 0.65 + (p * 16.2).sin() * 0.35) * 0.045 * self.speaking_level
        } else {
            0.0
        };
        let speak_turn = if self.speaking_level > 0.005 && self.state != ActorAiState::Dead {
            (self.speaking_phase * 5.6).sin() * 0.055 * self.speaking_level
        } else {
            0.0
        };
        ActorRenderPose {
            translation: self.pos,
            yaw_rad: self.yaw_rad,
            death_pitch: self.death_pitch,
            alive: self.state != ActorAiState::Dead,
            visible: self.state != ActorAiState::Inactive,
            world_aabb: self.world_aabb,
            kf_animated: self.kf_animated,
            speaking_nod: speak_nod,
            speaking_turn: speak_turn,
        }
    }

    pub fn update_aabb_public(&mut self, actor: &ActorInstance) {
        self.update_aabb(actor);
    }

    fn update_aabb(&mut self, actor: &ActorInstance) {
        let rot = Mat3::from_refr_euler(self.death_pitch, 0.0, self.yaw_rad);
        let xf = Transform {
            translation: self.pos,
            rotation: rot,
            scale: actor.transform.scale,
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

/// Live 3D gunfire tracer event emitted by ranged NPCs (Powder Gangers & Goodsprings defenders).
#[derive(Clone, Copy, Debug)]
pub struct TracerEvent {
    pub start: Vec3,
    pub end: Vec3,
    pub color: [f32; 3],
    pub shooter_idx: usize,
    pub hit_player: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CombatTickEvents {
    pub player_damage_taken: f32,
    pub attacker_name: Option<String>,
    pub tracers: Vec<TracerEvent>,
    pub npc_kills: Vec<(usize, u32, String)>,
}

/// Synchronize scripted companion & *Ghost Town Gunfight* raid actors with current `RpgState`.
pub fn sync_scripted_actors(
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
                        rt.update_aabb(actor);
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
                        rt.update_aabb(actor);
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
                        rt.update_aabb(actor);
                    }
                } else {
                    rt.state = ActorAiState::Inactive;
                    rt.following_player = false;
                }
            }
        }
    }
}

/// Advance all scene actors' combat/follow AI for one frame.
/// Supports Companion Follow AI, Faction Allies vs Powder Gangers, and Ranged Gunfire with 3D tracers & LOS!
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
/// (`steer_followers = false`) while preserving combat, aggro, and ranged tracers.
pub fn step_actors_ai_ex(
    dt: f32,
    player_foot_pos: Vec3,
    player_dt: f32,
    actors: &[ActorInstance],
    runtimes: &mut [ActorRuntime],
    collider: &SpatialCollider,
    steer_followers: bool,
) -> CombatTickEvents {
    let dt = dt.clamp(0.0001, 0.05);
    let mut events = CombatTickEvents::default();

    const MELEE_AGGRO_RANGE: f32 = 900.0;
    const MELEE_ATTACK_RANGE: f32 = 125.0;
    const RANGED_ENGAGE_RANGE: f32 = 1350.0;
    const RANGED_MIN_DIST: f32 = 340.0;
    const RANGED_MAX_DIST: f32 = 920.0;
    const CHASE_SPEED: f32 = 175.0;
    const FOLLOW_SPACING: f32 = 185.0;

    let snap: Vec<(Vec3, f32, FactionGroup, bool, bool)> = actors
        .iter()
        .zip(runtimes.iter())
        .map(|(a, r)| {
            (
                r.pos,
                a.local_height,
                a.faction,
                r.is_alive_active(),
                r.hostile,
            )
        })
        .collect();

    let mut actor_damage_queue: Vec<(usize, f32)> = Vec::new();

    for i in 0..actors.len().min(runtimes.len()) {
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

        if rt.state == ActorAiState::Inactive {
            continue;
        }
        if rt.state == ActorAiState::Dead {
            rt.death_anim_time += dt;
            if actor.skin_rig.is_none() && rt.death_pitch < std::f32::consts::FRAC_PI_2 {
                rt.death_pitch = (rt.death_pitch + dt * 4.5).min(std::f32::consts::FRAC_PI_2);
                rt.update_aabb(actor);
            }
            continue;
        }

        #[derive(Clone, Copy)]
        enum AiTarget {
            Player(Vec3),
            Actor(usize, Vec3, f32),
        }

        let engage_range = if actor.has_ranged_weapon {
            RANGED_ENGAGE_RANGE
        } else {
            MELEE_AGGRO_RANGE
        };

        let mut chosen_target: Option<(f32, AiTarget)> = None;

        if rt.hostile {
            let d = player_foot_pos.sub(rt.pos).length();
            if d <= engage_range * 1.4 {
                chosen_target = Some((d, AiTarget::Player(player_foot_pos)));
            }
        }

        let can_fight_factions = rt.hostile
            || actor.faction == FactionGroup::PlayerAllies
            || actor.raid_role == ActorRaidRole::RaidDefender
            || actor.raid_role == ActorRaidRole::RaidAttacker
            || rt.following_player;
        if can_fight_factions && actor.faction != FactionGroup::Neutral {
            for (j, &(other_pos, other_h, other_fac, other_alive, other_hostile)) in
                snap.iter().enumerate()
            {
                if j == i || !other_alive {
                    continue;
                }
                if !actor.faction.is_enemy_of(other_fac) {
                    continue;
                }
                if !rt.hostile && !other_hostile {
                    continue;
                }
                let d = other_pos.sub(rt.pos).length();
                if d <= engage_range && chosen_target.map(|(bd, _)| d < bd).unwrap_or(true) {
                    chosen_target = Some((d, AiTarget::Actor(j, other_pos, other_h)));
                }
            }
        }

        let Some((target_dist, target)) = chosen_target else {
            if rt.following_player {
                if steer_followers {
                    let to_p = player_foot_pos.sub(rt.pos);
                    let hdist = (to_p.x * to_p.x + to_p.y * to_p.y).sqrt();
                    if hdist > FOLLOW_SPACING * 1.15 && hdist < 2600.0 {
                        rt.state = ActorAiState::Follow;
                        rt.yaw_rad = to_p.x.atan2(to_p.y);
                        let step = (CHASE_SPEED * 1.12 * dt).min((hdist - FOLLOW_SPACING).max(0.0));
                        if step > 1e-3 && hdist > 1e-3 {
                            let nx = to_p.x / hdist;
                            let ny = to_p.y / hdist;
                            let nxt = Vec3::new(rt.pos.x + nx * step, rt.pos.y + ny * step, rt.pos.z);
                            let res = collider.resolve_capsule_horizontal(nxt, 24.0, 90.0, 28.0);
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
            } else if matches!(
                rt.state,
                ActorAiState::Chase | ActorAiState::Attack | ActorAiState::Follow
            ) {
                rt.state = ActorAiState::Idle;
            }
            continue;
        };

        let (target_pos, target_eye_z) = match target {
            AiTarget::Player(p) => (p, p.z + 96.0),
            AiTarget::Actor(_, p, h) => (p, p.z + (h * 0.65).max(40.0)),
        };
        let to_target = target_pos.sub(rt.pos);
        let horiz_dist = (to_target.x * to_target.x + to_target.y * to_target.y).sqrt();

        if horiz_dist > 1e-3 {
            rt.yaw_rad = to_target.x.atan2(to_target.y);
        }

        if actor.has_ranged_weapon && !actor.is_creature {
            let muzzle = Vec3::new(
                rt.pos.x + rt.yaw_rad.sin() * 24.0,
                rt.pos.y + rt.yaw_rad.cos() * 24.0,
                rt.pos.z + (actor.local_height * 0.76).max(80.0),
            );
            let aim_pt = Vec3::new(target_pos.x, target_pos.y, target_eye_z);
            let shot_vec = aim_pt.sub(muzzle);
            let shot_dist = shot_vec.length().max(1.0);
            let shot_dir = shot_vec.scale(1.0 / shot_dist);
            let has_los = collider
                .raycast_distance(muzzle, shot_dir, (shot_dist - 24.0).max(1.0))
                .map(|wd| wd >= shot_dist - 28.0)
                .unwrap_or(true);

            let mut move_dir = Vec3::ZERO;
            if horiz_dist > RANGED_MAX_DIST || !has_los {
                if horiz_dist > 1e-3 {
                    move_dir = Vec3::new(to_target.x / horiz_dist, to_target.y / horiz_dist, 0.0);
                }
                rt.state = ActorAiState::Chase;
            } else if horiz_dist < RANGED_MIN_DIST {
                if horiz_dist > 1e-3 {
                    move_dir = Vec3::new(-to_target.x / horiz_dist, -to_target.y / horiz_dist, 0.0);
                }
                rt.state = ActorAiState::Attack;
            } else {
                if horiz_dist > 1e-3 {
                    let rx = to_target.y / horiz_dist;
                    let ry = -to_target.x / horiz_dist;
                    move_dir = Vec3::new(rx * rt.strafe_dir * 0.45, ry * rt.strafe_dir * 0.45, 0.0);
                }
                rt.state = ActorAiState::Attack;
            }

            let spd = if rt.state == ActorAiState::Chase {
                CHASE_SPEED * 0.92
            } else {
                CHASE_SPEED * 0.42
            };
            let mlen = move_dir.length();
            if mlen > 1e-3 {
                let step = spd * dt;
                let nxt = Vec3::new(
                    rt.pos.x + (move_dir.x / mlen) * step,
                    rt.pos.y + (move_dir.y / mlen) * step,
                    rt.pos.z,
                );
                let res = collider.resolve_capsule_horizontal(nxt, 24.0, 90.0, 28.0);
                let gz = collider
                    .ground_height_below(res.x, res.y, rt.pos.z + 48.0, 240.0)
                    .map(|(z, _)| z)
                    .or_else(|| collider.terrain().sample(res.x, res.y))
                    .unwrap_or(rt.pos.z);
                rt.pos = Vec3::new(res.x, res.y, gz);
                rt.update_aabb(actor);
            }

            if has_los && target_dist <= RANGED_ENGAGE_RANGE && rt.attack_cooldown <= 0.0 {
                rt.state = ActorAiState::Attack;
                rt.strafe_dir = -rt.strafe_dir;
                let is_ally = actor.faction == FactionGroup::PlayerAllies;
                let tracer_color = if is_ally {
                    [1.0, 0.88, 0.38]
                } else {
                    [1.0, 0.36, 0.16]
                };
                match target {
                    AiTarget::Player(_) => {
                        let raw_dmg = if crate::identity::is_joe_cobb(&actor.edid, actor.base_id, &actor.name) {
                            11.0
                        } else {
                            8.0
                        };
                        let dmg = compute_damage(raw_dmg, player_dt, false);
                        events.player_damage_taken += dmg;
                        events.attacker_name = Some(actor.name.clone());
                        events.tracers.push(TracerEvent {
                            start: muzzle,
                            end: aim_pt,
                            color: tracer_color,
                            shooter_idx: i,
                            hit_player: true,
                        });
                    }
                    AiTarget::Actor(tgt_idx, _, _) => {
                        let dmg = if is_ally { 16.0 } else { 7.0 };
                        actor_damage_queue.push((tgt_idx, dmg));
                        events.tracers.push(TracerEvent {
                            start: muzzle,
                            end: aim_pt,
                            color: tracer_color,
                            shooter_idx: i,
                            hit_player: false,
                        });
                    }
                }
                rt.attack_cooldown = 1.15 + ((actor.phase.sin().abs()) * 0.55);
            }
        } else {
            if horiz_dist <= MELEE_ATTACK_RANGE && to_target.z.abs() < 120.0 {
                rt.state = ActorAiState::Attack;
                if rt.attack_cooldown <= 0.0 {
                    match target {
                        AiTarget::Player(_) => {
                            let dmg = compute_damage(actor.attack_damage, player_dt, false);
                            events.player_damage_taken += dmg;
                            events.attacker_name = Some(actor.name.clone());
                        }
                        AiTarget::Actor(tgt_idx, _, _) => {
                            actor_damage_queue.push((tgt_idx, actor.attack_damage.max(10.0)));
                        }
                    }
                    rt.attack_cooldown = 1.25;
                }
            } else {
                rt.state = ActorAiState::Chase;
                let step =
                    (CHASE_SPEED * dt).min((horiz_dist - MELEE_ATTACK_RANGE * 0.75).max(0.0));
                if step > 1e-3 && horiz_dist > 1e-3 {
                    let nx = to_target.x / horiz_dist;
                    let ny = to_target.y / horiz_dist;
                    let nxt = Vec3::new(rt.pos.x + nx * step, rt.pos.y + ny * step, rt.pos.z);
                    let res = collider.resolve_capsule_horizontal(nxt, 24.0, 90.0, 28.0);
                    let gz = collider
                        .ground_height_below(res.x, res.y, rt.pos.z + 48.0, 240.0)
                        .map(|(z, _)| z)
                        .or_else(|| collider.terrain().sample(res.x, res.y))
                        .unwrap_or(rt.pos.z);
                    rt.pos = Vec3::new(res.x, res.y, gz);
                    rt.update_aabb(actor);
                }
            }
        }
    }

    for (tgt_idx, raw_dmg) in actor_damage_queue {
        if tgt_idx >= actors.len() || tgt_idx >= runtimes.len() {
            continue;
        }
        let tgt_actor = &actors[tgt_idx];
        let tgt_rt = &mut runtimes[tgt_idx];
        if !tgt_rt.is_alive_active() {
            continue;
        }
        let dmg = compute_damage(raw_dmg, tgt_actor.dt, false);
        tgt_rt.hp = (tgt_rt.hp - dmg).max(0.0);
        tgt_rt.hurt_flash = 1.0;
        tgt_rt.flinch_timer = 0.30;
        if tgt_rt.hp <= 0.0 {
            tgt_rt.state = ActorAiState::Dead;
            tgt_rt.hostile = false;
            tgt_rt.death_anim_time = 0.0;
            events
                .npc_kills
                .push((tgt_idx, tgt_actor.form_id, tgt_actor.name.clone()));
        }
    }

    events
}

#[derive(Clone, Debug)]
pub struct ShotHit {
    pub actor_idx: usize,
    pub actor_name: String,
    pub damage: f32,
    pub headshot: bool,
    pub sneak_crit: bool,
    pub hit_point: Vec3,
    pub killed: bool,
    pub xp_awarded: u32,
    pub level_up_toast: Option<String>,
    pub quest_toast: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ShotOutcome {
    Actor(ShotHit),
    Bottle {
        bottle_ref_id: u32,
        hit_point: Vec3,
        toast: String,
        all_shattered: bool,
    },
    Miss {
        end_point: Vec3,
        hit_surface: bool,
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
    let wall_hit = scene.collider.raycast_distance(origin, dir, max_range);
    let wall_dist = wall_hit.unwrap_or(max_range);

    let mut best_actor: Option<(usize, f32)> = None;
    for (idx, rt) in runtimes.iter().enumerate() {
        if !rt.is_alive_active() {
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
        if rpg.broken_bottles.contains(&b.form_id) {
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
            let all_shattered = rpg.bottles_shot >= 3;
            return ShotOutcome::Bottle {
                bottle_ref_id: bottle.form_id,
                hit_point,
                toast,
                all_shattered,
            };
        }
    }

    let Some((actor_idx, hit_t)) = best_actor else {
        return ShotOutcome::Miss {
            end_point: origin.add(dir.scale(wall_dist.min(1800.0))),
            hit_surface: wall_hit.is_some(),
        };
    };
    let actor = &scene.actors[actor_idx];
    let rt = &mut runtimes[actor_idx];

    let hit_point = origin.add(dir.scale(hit_t));
    let aabb_h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(16.0);
    let head_z_thresh = rt.world_aabb.max.z - aabb_h * 0.28;
    let headshot = hit_point.z >= head_z_thresh;

    let base_body = compute_damage(base_dmg, actor.dt, false);
    let head_mult = if headshot {
        rpg.adjust_crit_multiplier(2.0)
    } else {
        1.0
    };
    let sneak_mult = if sneak_crit {
        rpg.adjust_crit_multiplier(2.0)
    } else {
        1.0
    };
    let dmg = base_body * head_mult * sneak_mult;
    rt.hp = (rt.hp - dmg).max(0.0);
    rt.hostile = true;
    rt.hurt_flash = 1.0;
    rt.flinch_timer = 0.34;

    let mut killed = false;
    let mut xp_awarded = 0;
    let mut level_up_toast = None;
    let mut quest_toast = None;

    if rt.hp <= 0.0 {
        rt.state = ActorAiState::Dead;
        rt.hostile = false;
        rt.death_anim_time = 0.0;
        killed = true;
        rpg.dead_actors.insert(actor.form_id);
        xp_awarded = 25;
        level_up_toast = rpg.award_xp(xp_awarded);
        quest_toast = rpg.on_actor_killed_ex(actor.base_id, &actor.edid, &actor.name);
    }

    ShotOutcome::Actor(ShotHit {
        actor_idx,
        actor_name: actor.name.clone(),
        damage: dmg,
        headshot,
        sneak_crit,
        hit_point,
        killed,
        xp_awarded,
        level_up_toast,
        quest_toast,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn guided_goodsprings_quest_chain_transitions_10_to_50() {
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
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_TALK_DOC);
        assert_eq!(rpg.doc_clinic_stage, DOC_CLINIC_STAGE_BEDSIDE);
        assert!(!rpg.has_pipboy);

        // Stage 0 -> 1: Closing bedside greeting transitions to ToVigorTester WITHOUT skipping to LEAVE_CLINIC or granting Pip-Boy!
        let t1 = rpg.on_talked_to_npc(0x0010_4c0c, "Doc Mitchell");
        assert!(t1.is_none(), "bedside close must NOT print fake Pip-Boy toast");
        assert_eq!(rpg.doc_clinic_stage, DOC_CLINIC_STAGE_TO_TESTER);
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_TALK_DOC);
        assert!(!rpg.has_pipboy);

        // Stage 1 -> 2: Completing CharGen at Vigor Tester transitions to ToFrontDoor
        rpg.apply_chargen([6, 6, 6, 5, 6, 6, 5], [false; 13]);
        assert_eq!(rpg.doc_clinic_stage, DOC_CLINIC_STAGE_TO_FRONT_DOOR);
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_TALK_DOC);
        assert!(!rpg.has_pipboy);

        // Stage 2 -> 3: Front Door Handoff grants Pip-Boy & advances to LEAVE_CLINIC
        assert!(rpg.grant_doc_mitchell_starter_kit(&esm));
        assert!(rpg.has_pipboy);
        assert_eq!(rpg.doc_clinic_stage, DOC_CLINIC_STAGE_COMPLETE);
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_LEAVE_CLINIC);

        // Stage 20 -> 30: Exit to Goodsprings discovers "Goodsprings" & completes VCG01
        assert!(rpg.discovered_fast_travel_targets().is_empty());
        let t2 = rpg.on_entered_cell("Goodsprings (-18,0)");
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_MEET_SUNNY);
        assert!(t2.is_some());
        assert!(rpg.discovered_locations.contains("Goodsprings"));
        assert_eq!(rpg.discovered_fast_travel_targets().len(), 1);

        // Sunny Smiles: closing dialogue must NOT auto-follow or jump VCG02!
        let cancel_toast = rpg.on_talked_to_npc(0x0010_4e85, "Sunny Smiles");
        assert!(cancel_toast.is_none());
        assert!(!rpg.sunny_following);
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_MEET_SUNNY);

        // Explicitly accepting Sunny's tutorial DOES follow and advance to Stage 40!
        let (_rifle, t3) = rpg.accept_sunny_tutorial(&esm);
        assert!(rpg.sunny_following);
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_CLEAR_GECKOS);
        assert!(t3.is_some());

        // Stage 40 -> 50: Defeat a Gecko (+100 XP & Back in the Saddle completed)
        let xp_before = rpg.xp;
        let t4 = rpg.on_actor_killed("Young Gecko");
        assert_eq!(rpg.guided_stage, GUIDED_STAGE_EXPLORE_MOJAVE);
        assert_eq!(rpg.xp, xp_before + 100);
        assert!(
            t4.as_deref()
                .unwrap_or("")
                .contains("Back in the Saddle"),
            "expected quest completion toast, got {t4:?}"
        );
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
        assert!(rpg.discovered_fast_travel_targets().is_empty());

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

        // Exterior proximity discovery unlocks ONLY exterior landmarks (never unvisited interiors)
        assert_eq!(
            rpg.check_exterior_discoveries(true, GOODSPRINGS_SOURCE_POS),
            None
        );
        assert_eq!(
            rpg.check_exterior_discoveries(false, GOODSPRINGS_SOURCE_POS),
            Some("Goodsprings Source")
        );
        let targets = rpg.discovered_fast_travel_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].discovery_key, "Goodsprings Source");
        assert!(targets.iter().all(|t| t.is_exterior));
    }

    #[test]
    fn weapon_holster_draw_cycle_and_stimpak_work_cleanly() {
        use openbryo_formats::esm::{AlchRecord, WeaponRecord};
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
        );

        let mut rpg = RpgState::new_game_with_test_kit(&esm);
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

        // Authentic zero-cheat New Game progression: 0 weapons -> Doc Mitchell -> Sunny Smiles!
        let mut fresh = RpgState::new_game(&esm);
        assert!(!fresh.has_pipboy);
        assert_eq!(fresh.owned_weapon_count(&esm), 0);
        assert_eq!(fresh.equipped_weapon, None);
        assert_eq!(fresh.caps, 0);

        assert!(fresh.grant_doc_mitchell_starter_kit(&esm));
        assert!(fresh.has_pipboy);
        assert_eq!(fresh.owned_weapon_count(&esm), 1);
        assert_eq!(fresh.equipped_weapon, Some(0x1001));
        assert_eq!(fresh.item_count(0x1002), 0, "Varmint Rifle must wait for Sunny Smiles");
        assert_eq!(fresh.caps, 25);

        assert!(fresh.grant_sunny_varmint_rifle(&esm));
        assert_eq!(fresh.owned_weapon_count(&esm), 2);
        assert_eq!(fresh.item_count(0x1002), 1);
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

    #[test]
    fn stealth_states_sneak_crit_ranged_allies_and_ghost_town_gunfight_chain() {
        use crate::scene::{CameraSpawn, SceneStats};

        let make_actor = |fid: u32, name: &str, pos: Vec3, faction: FactionGroup, hostile: bool| {
            ActorInstance {
                form_id: fid,
                base_id: fid,
                race_id: None,
                name: name.into(),
                edid: name.into(),
                is_creature: false,
                is_female: false,
                services: 0,
                max_hp: 80.0,
                attack_damage: 10.0,
                dt: 0.0,
                hostile_by_default: hostile,
                faction,
                has_ranged_weapon: true,
                raid_role: ActorRaidRole::Normal,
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
                    min: pos.add(Vec3::new(-20.0, -20.0, 0.0)),
                    max: pos.add(Vec3::new(20.0, 20.0, 120.0)),
                },
                triangle_count: 0,
                phase: 0.0,
                batches: Vec::new(),
                skin_rig: None,
            }
        };

        let collider = SpatialCollider::default();
        let actors = vec![
            make_actor(1, "Joe Cobb", Vec3::new(0.0, 700.0, 0.0), FactionGroup::PowderGangers, true),
            make_actor(2, "Sunny Smiles", Vec3::new(40.0, 120.0, 0.0), FactionGroup::PlayerAllies, false),
        ];
        let rpg0 = RpgState::default();
        let mut runtimes = ActorRuntime::from_scene_actors(&actors, &rpg0);

        // Standing -> Standing
        assert_eq!(
            compute_stealth_state(false, Vec3::ZERO, Vec3::new(0.0, 0.0, 96.0), 50, &actors, &runtimes, &collider),
            StealthState::Standing
        );
        // Crouching far behind Joe Cobb with high Sneak -> Hidden
        runtimes[0].yaw_rad = 0.0; // facing +Y away from player at (0,0)
        assert_eq!(
            compute_stealth_state(true, Vec3::ZERO, Vec3::new(0.0, 0.0, 64.0), 80, &actors, &runtimes, &collider),
            StealthState::Hidden
        );
        // Crouching right in front of Joe Cobb facing us -> Danger
        runtimes[0].yaw_rad = std::f32::consts::PI; // facing -Y toward player
        assert_eq!(
            compute_stealth_state(true, Vec3::new(0.0, 560.0, 0.0), Vec3::new(0.0, 560.0, 64.0), 15, &actors, &runtimes, &collider),
            StealthState::Danger
        );

        // Ranged Gunfire AI: Sunny Smiles (PlayerAllies) actively shoots hostile Joe Cobb (PowderGangers)!
        runtimes[1].attack_cooldown = 0.0;
        let ev = step_actors_ai(0.03, Vec3::new(0.0, -500.0, 0.0), 0.0, &actors, &mut runtimes, &collider);
        assert!(
            ev.tracers.iter().any(|t| t.shooter_idx == 1 && !t.hit_player),
            "Sunny Smiles ally should emit ranged tracer against Joe Cobb"
        );
        assert!(runtimes[0].hp < 80.0, "Joe Cobb should take damage from allied gunfire");

        // 2x Sneak Attack Critical doubles hitscan damage cleanly
        let scene = Scene {
            name: "GS".into(),
            display_name: "GS".into(),
            cell_form_id: None,
            cell_owner_id: None,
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
            actors: actors.clone(),
            world_items: Vec::new(),
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::ZERO,
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };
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

        // Full Ghost Town Gunfight quest chain 50 -> 60 -> 70 -> 80!
        use std::path::PathBuf;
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
        let mut q = RpgState::default();
        q.guided_stage = GUIDED_STAGE_MEET_RINGO;
        let _ = q.start_ghost_town_recruitment(&esm);
        assert_eq!(q.guided_stage, GUIDED_STAGE_RECRUIT_TOWN);

        // Skill check enforcement before & after raising Explosives/Speech >= 25
        assert!(q.recruit_townsfolk(&esm, TownRecruitKind::EasyPete).is_err());
        q.skill_points_spent[Skill::Explosives.index()] = 20;
        q.skill_points_spent[Skill::Speech.index()] = 20;
        assert!(q.recruit_townsfolk(&esm, TownRecruitKind::EasyPete).is_ok());
        assert!(q.recruit_townsfolk(&esm, TownRecruitKind::Trudy).is_ok());
        assert_eq!(q.recruited_ally_count(), 2);

        let _ = q.begin_ghost_town_gunfight(&esm);
        assert_eq!(q.guided_stage, GUIDED_STAGE_GUNFIGHT);
        assert!(q.gunfight_started);

        let caps0 = q.caps;
        assert!(q.on_actor_killed("Powder Ganger").is_none());
        assert!(q.on_actor_killed("Powder Ganger").is_none());
        assert!(q.on_actor_killed("Powder Ganger").is_none());
        let win = q.on_actor_killed("Joe Cobb");
        assert!(win.is_some());
        assert_eq!(q.guided_stage, GUIDED_STAGE_CH1_COMPLETE);
        assert!(q.gunfight_victory);
        assert_eq!(q.caps, caps0 + 150);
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
}
