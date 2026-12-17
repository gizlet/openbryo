//! Streaming/indexed Bethesda ESM/ESP parser (Fallout 3 / Fallout: New Vegas).

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;

use crate::{normalize_vfs_path, FormatError, Result};

const REC_FLAG_DELETED: u32 = 0x0000_0020;
const REC_FLAG_INITIALLY_DISABLED: u32 = 0x0000_0800;
const REC_FLAG_COMPRESSED: u32 = 0x0004_0000;

/// Base record types that can carry a `MODL` mesh (and optional `MODS` alternate textures).
const BASE_OBJECT_TYPES: &[[u8; 4]] = &[
    *b"STAT", *b"MSTT", *b"ACTI", *b"DOOR", *b"CONT", *b"FURN", *b"TREE", *b"LIGH", *b"MISC",
    *b"WEAP", *b"ARMO", *b"BOOK", *b"ALCH", *b"AMMO", *b"TERM", *b"NOTE", *b"KEYM", *b"TACT",
    *b"IDLM", *b"SCOL",
];

#[derive(Clone, Debug)]
pub struct AltTexture {
    pub node_name: String,
    pub txst_id: u32,
    pub index_3d: i32,
}

/// Classification of Bethesda `FURN` furniture records derived from `MNAM` marker flags,
/// `EDID`, and `FULL` display name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FurnitureKind {
    #[default]
    Other = 0,
    Chair = 1,
    Bench = 2,
    Bed = 3,
}

impl FurnitureKind {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Chair,
            2 => Self::Bench,
            3 => Self::Bed,
            _ => Self::Other,
        }
    }

    pub fn is_sittable(self) -> bool {
        matches!(self, Self::Chair | Self::Bench)
    }

    pub fn is_bed(self) -> bool {
        matches!(self, Self::Bed)
    }
}

/// Classify a `FURN` base record using Fallout: New Vegas `MNAM` marker flags (`bit 31 = Sleep`,
/// `bit 30 = Sit`) together with `EDID` / `FULL` naming cues.
pub fn classify_furniture(edid: &str, full_name: &str, marker_flags: u32) -> FurnitureKind {
    let low = format!("{} {}", edid, full_name).to_ascii_lowercase();
    let is_sleep_flag = (marker_flags & 0x8000_0000) != 0;
    let is_sit_flag = (marker_flags & 0x4000_0000) != 0;

    if is_sleep_flag
        || low.contains("bed")
        || low.contains("mattress")
        || low.contains("sleepingbag")
        || low.contains("cot")
    {
        return FurnitureKind::Bed;
    }

    if is_sit_flag {
        if low.contains("bench")
            || low.contains("couch")
            || low.contains("sofa")
            || low.contains("booth")
            || low.contains("pew")
        {
            return FurnitureKind::Bench;
        }
        return FurnitureKind::Chair;
    }

    if low.contains("bench")
        || low.contains("couch")
        || low.contains("sofa")
        || low.contains("booth")
    {
        FurnitureKind::Bench
    } else if low.contains("chair") || low.contains("stool") || low.contains("seat") {
        FurnitureKind::Chair
    } else {
        FurnitureKind::Other
    }
}

#[derive(Clone, Debug)]
pub struct BaseObject {
    pub form_id: u32,
    pub sig: [u8; 4],
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub alt_textures: Vec<AltTexture>,
    pub open_sound_id: Option<u32>,
    pub close_sound_id: Option<u32>,
    /// Attached object script FormID (`SCRI` on `ACTI`/`CONT`/`DOOR`/`WEAP`/`MISC`/`ALCH`/`FURN`/etc.).
    pub script_id: Option<u32>,
    /// Raw 32-bit `MNAM` furniture marker flags for `FURN` records (`0x8000_0000 = Sleep`, `0x4000_0000 = Sit`).
    pub furn_marker_flags: u32,
}

impl BaseObject {
    /// Classify this base object if it is a `FURN` record.
    pub fn furniture_kind(&self) -> Option<FurnitureKind> {
        if &self.sig == b"FURN" {
            Some(classify_furniture(&self.edid, &self.full_name, self.furn_marker_flags))
        } else {
            None
        }
    }

    /// True if this `ACTI` or `TACT` base object represents an interactive tabletop/world radio.
    pub fn is_radio_object(&self) -> bool {
        if &self.sig != b"ACTI" && &self.sig != b"TACT" {
            return false;
        }
        let edid_low = self.edid.to_ascii_lowercase();
        let name_low = self.full_name.to_ascii_lowercase();
        let model_low = self
            .model
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if edid_low.contains("trigger") || name_low.contains("trigger") {
            return false;
        }
        // Tabletop radios carry radio meshes (`vintageradio`, `jukebox`, `radio`) or explicit `Radio` names.
        if model_low.contains("radio") {
            return true;
        }
        if name_low == "radio" || name_low.contains("radio") || name_low.contains("收音机") {
            return true;
        }
        &self.sig == b"ACTI"
            && (edid_low.starts_with("radio")
                || edid_low.starts_with("nvradio")
                || edid_low.starts_with("vintageradio")
                || edid_low.contains("goodspringsradio"))
    }

    /// True when a world radio starts turned ON by default (e.g. `VintageRadioNVStartON*`).
    pub fn radio_starts_on(&self) -> bool {
        let low = self.edid.to_ascii_lowercase();
        !low.contains("startoff") && !low.contains("_off")
    }
}

#[derive(Clone, Debug)]
pub struct SoundRecord {
    pub form_id: u32,
    pub edid: String,
    /// Normalized VFS path or directory prefix under `sound\...`.
    pub filename: String,
}

#[derive(Clone, Debug)]
pub struct LightRecord {
    pub form_id: u32,
    pub edid: String,
    pub radius: f32,
    pub color: [f32; 3],
    pub flags: u32,
    pub falloff: f32,
    pub fade: f32,
}

impl LightRecord {
    pub fn is_off_by_default(&self) -> bool {
        (self.flags & 0x0020) != 0
    }

    pub fn is_flicker(&self) -> bool {
        (self.flags & (0x0008 | 0x0040 | 0x0080)) != 0
    }
}

#[derive(Clone, Debug)]
pub struct GlobalRecord {
    pub form_id: u32,
    pub edid: String,
    /// `'s'` = short, `'l'` = long, `'f'` = float.
    pub value_type: u8,
    pub value: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptVar {
    pub index: u32,
    /// `0` = float, `1` = int/short/ref.
    pub var_type: u8,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptRecord {
    pub form_id: u32,
    pub edid: String,
    pub script_type: u32,
    pub ref_count: u32,
    pub compiled_size: u32,
    pub var_count: u32,
    pub bytecode: Vec<u8>,
    pub vars: Vec<ScriptVar>,
    pub refs: Vec<u32>,
}

impl ScriptRecord {
    /// Look up a local script variable index (1-based `SLSD` index) by case-insensitive `SCVR` name.
    pub fn find_var_index(&self, name: &str) -> Option<u16> {
        self.vars
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case(name))
            .map(|v| v.index as u16)
    }

    /// Resolve a variable's `SCVR` name from its 1-based `SLSD` index.
    pub fn var_name(&self, idx: u16) -> Option<&str> {
        self.vars
            .iter()
            .find(|v| v.index == idx as u32)
            .map(|v| v.name.as_str())
    }
}

/// Compiled `SCDA` bytecode block + 1-based `SCRO` FormID reference table (used by `INFO` result scripts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledScript {
    pub bytecode: Vec<u8>,
    pub refs: Vec<u32>,
}

/// `REFR` `XLOC` lock metadata for locked doors and containers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockData {
    /// `0` = unlocked, `1..=25` = Very Easy, `26..=50` = Easy, `51..=75` = Average,
    /// `76..=99` = Hard, `100` = Very Hard, `255` = Requires Key.
    pub level: u8,
    pub key_form_id: Option<u32>,
    pub flags: u8,
}

impl LockData {
    pub fn is_locked(&self) -> bool {
        self.level > 0
    }

    pub fn requires_key(&self) -> bool {
        self.level >= 250
    }

    pub fn difficulty_label(&self) -> &'static str {
        match self.level {
            0 => "Unlocked",
            1..=25 => "Very Easy",
            26..=50 => "Easy",
            51..=75 => "Average",
            76..=99 => "Hard",
            100..=249 => "Very Hard",
            _ => "Requires Key",
        }
    }
}

/// Merchant barter service flags bitmask (`NPC_` `AIDT[8..12]`).
pub const AIDT_SERVICE_BARTER_MASK: u32 = 0x0000_07FF;

#[derive(Clone, Debug)]
pub struct NpcRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub is_female: bool,
    pub level: i16,
    pub base_health: i32,
    pub aggression: u8,
    /// `AIDT[8..12]` merchant services bitmask (Weapons/Armor/Alcohol/Books/Food/Chems/Stimpaks/Misc).
    pub services: u32,
    pub race_id: Option<u32>,
    pub voice_type_id: Option<u32>,
    pub template_id: Option<u32>,
    pub hair_id: Option<u32>,
    pub hair_color: Option<[u8; 3]>,
    pub eyes_id: Option<u32>,
    pub head_parts: Vec<u32>,
    pub skeleton_model: Option<String>,
    pub inventory: Vec<u32>,
    pub item_counts: Vec<(u32, i32)>,
    /// `SNAM` faction memberships `(faction_form_id, rank)`.
    pub factions: Vec<(u32, i8)>,
    /// `PKID` ordered Radiant AI package FormIDs attached to this NPC.
    pub packages: Vec<u32>,
    /// `SCRI` attached NPC object script FormID (e.g. `OnDeath` / `GameMode` handlers).
    pub script_id: Option<u32>,
}

impl NpcRecord {
    pub fn is_merchant(&self) -> bool {
        (self.services & AIDT_SERVICE_BARTER_MASK) != 0
    }
}

#[derive(Clone, Debug)]
pub struct CreaRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub skeleton_model: Option<String>,
    pub model_parts: Vec<String>,
    pub voice_type_id: Option<u32>,
    pub template_id: Option<u32>,
    pub base_scale: f32,
    pub level: i16,
    pub health: u16,
    pub attack_damage: i16,
    pub aggression: u8,
    pub inventory: Vec<(u32, i32)>,
    /// `SNAM` faction memberships `(faction_form_id, rank)`.
    pub factions: Vec<(u32, i8)>,
    /// `PKID` ordered Radiant AI package FormIDs attached to this creature (e.g. Victor, Cheyenne).
    pub packages: Vec<u32>,
    /// `SCRI` attached creature object script FormID.
    pub script_id: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct RaceGenderParts {
    pub head_model: Option<String>,
    pub head_tex: Option<String>,
    pub eye_left_model: Option<String>,
    pub eye_right_model: Option<String>,
    pub upper_body_model: Option<String>,
    pub upper_body_tex: Option<String>,
    pub left_hand_model: Option<String>,
    pub right_hand_model: Option<String>,
    pub hand_tex: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RaceRecord {
    pub form_id: u32,
    pub edid: String,
    pub male: RaceGenderParts,
    pub female: RaceGenderParts,
}

#[derive(Clone, Debug)]
pub struct ArmorRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub biped_flags: u32,
    pub male_model: Option<String>,
    pub female_model: Option<String>,
    pub world_model: Option<String>,
    pub male_alt_textures: Vec<AltTexture>,
    pub female_alt_textures: Vec<AltTexture>,
    pub value: i32,
    pub health: i32,
    pub weight: f32,
    pub ar: i16,
    pub dt: f32,
}

#[derive(Clone, Debug)]
pub struct WeaponRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub ammo_id: Option<u32>,
    pub value: i32,
    pub health: i32,
    pub weight: f32,
    pub base_damage: u16,
    pub clip_size: u8,
    pub anim_type: u32,
    pub anim_mult: f32,
    pub reach: f32,
    pub min_spread: f32,
    pub spread: f32,
    pub fire_sound_id: Option<u32>,
    pub dry_fire_sound_id: Option<u32>,
    pub equip_sound_id: Option<u32>,
}

impl WeaponRecord {
    pub fn is_melee(&self) -> bool {
        self.anim_type <= 2
    }

    pub fn is_explosive(&self) -> bool {
        self.anim_type == 10
            || self.anim_type == 11
            || self.edid.to_ascii_lowercase().contains("dynamite")
            || self.edid.to_ascii_lowercase().contains("grenade")
    }

    pub fn fire_cooldown_secs(&self) -> f32 {
        let base = match self.anim_type {
            0..=2 => 0.55, // melee
            3 => 0.24,     // 1H pistol
            4 => 0.12,     // 1H auto
            5 => 0.52,     // 2H rifle / shotgun
            6 => 0.14,     // 2H auto
            _ => 0.45,
        };
        (base / self.anim_mult.clamp(0.4, 3.0)).clamp(0.08, 1.5)
    }
}

#[derive(Clone, Debug)]
pub struct AlchRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub weight: f32,
    pub value: i32,
    pub heal_hp: f32,
    pub rad_delta: f32,
}

#[derive(Clone, Debug)]
pub struct AmmoRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub short_name: String,
    pub model: Option<String>,
    pub speed: f32,
    pub flags: u8,
    pub value: i32,
    pub clip_rounds: u8,
}

#[derive(Clone, Debug)]
pub struct MiscRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub value: i32,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalMenuItem {
    pub label: String,
    pub result_text: String,
    pub note_id: Option<u32>,
}

/// Bethesda `TERM` computer terminal record (`EDID`, `FULL`, `DESC`, `DNAM`, `ITXT`/`RNAM`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub desc: String,
    /// `DNAM[0]`: `0=Very Easy`, `1=Easy`, `2=Average`, `3=Hard`, `4=Very Hard`, `5=Requires Key`.
    pub difficulty: u8,
    /// `DNAM[1]`: bit 0 = Leveled, bit 1 = Unlocked, bit 2 = Alternate Colors, bit 3 = Hide Welcome.
    pub flags: u8,
    pub items: Vec<TerminalMenuItem>,
}

impl TerminalRecord {
    pub fn is_unlocked_by_default(&self) -> bool {
        (self.flags & 0x02) != 0
    }

    pub fn required_science(&self) -> u8 {
        match self.difficulty {
            0 => 0,
            1 => 25,
            2 => 50,
            3 => 75,
            4 => 100,
            _ => 0,
        }
    }

    pub fn difficulty_label(&self) -> &'static str {
        if self.is_unlocked_by_default() {
            return "Unlocked";
        }
        match self.difficulty {
            0 => "Very Easy",
            1 => "Easy",
            2 => "Average",
            3 => "Hard",
            4 => "Very Hard",
            _ => "Requires Key",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ContRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub items: Vec<(u32, i32)>,
    pub open_sound_id: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct FormListRecord {
    pub form_id: u32,
    pub edid: String,
    pub entries: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct LeveledCreatureRecord {
    pub form_id: u32,
    pub edid: String,
    pub entries: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct QuestStage {
    pub index: i16,
    pub log_entry: String,
    /// Stage result scripts (`SCDA` + `SCRO`) executed when `SetStage` transitions to this stage.
    pub result_scripts: Vec<CompiledScript>,
}

#[derive(Clone, Debug)]
pub struct QuestObjective {
    pub index: i32,
    pub text: String,
    /// `QSTA` target reference FormIDs for quest compass/waypoint tracking.
    pub target_refs: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadingScreenRecord {
    pub form_id: u32,
    pub edid: String,
    /// Normalized VFS texture path under `textures\...` (from `ICON`).
    pub icon: String,
    /// Loading screen lore/gameplay tip text (from `DESC`).
    pub desc: String,
}

#[derive(Clone, Debug)]
pub struct QuestRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `SCRI` quest script FormID (runs `Begin GameMode` while quest is active).
    pub script_id: Option<u32>,
    pub stages: Vec<QuestStage>,
    pub objectives: Vec<QuestObjective>,
}

/// Fallout: New Vegas `REPU` faction reputation record (`EDID`, `FULL`, `ICON`, `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct ReputationRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub icon: String,
    /// Fame scale value from `REPU::DATA` (e.g. `15.0` for Goodsprings, `30.0` for Powder Gangers).
    pub positive_threshold: f32,
    /// Infamy scale value from `REPU::DATA` (matches `positive_threshold` in FNV ESM).
    pub negative_threshold: f32,
}

/// `REFR::XPRM` primitive trigger / collision volume bounds (`1 = Box`, `2 = Sphere`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrimitiveBounds {
    pub bounds: [f32; 3],
    pub prim_type: u32,
}

/// FNV `CTDA` dialogue/quest condition subrecord.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Condition {
    /// Raw operator byte: bits 5..7 = comparison (`0:==, 1:!=, 2:>, 3:>=, 4:<, 5:<=`), bit 0 = OR with next.
    pub operator: u8,
    pub comp_val: f32,
    pub func_id: u16,
    pub param1: u32,
    pub param2: u32,
    /// `CTDA[20..24]` run-on target (`0 = Subject`, `1 = Target/Player`, `2 = Reference`).
    pub run_on: u32,
}

impl Condition {
    pub fn is_or(&self) -> bool {
        (self.operator & 0x01) != 0
    }

    pub fn cmp_op(&self) -> u8 {
        (self.operator >> 5) & 0x07
    }

    pub fn compare(&self, lhs: f32) -> bool {
        let rhs = self.comp_val;
        match self.cmp_op() {
            0 => (lhs - rhs).abs() < 1e-3,
            1 => (lhs - rhs).abs() >= 1e-3,
            2 => lhs > rhs,
            3 => lhs >= rhs - 1e-3,
            4 => lhs < rhs,
            5 => lhs <= rhs + 1e-3,
            _ => true,
        }
    }
}

/// Radiant AI `PACK` `PKDT[4]` package type constants (Bethesda Gamebryo / FNV).
pub const PACK_TYPE_FIND: u8 = 0;
pub const PACK_TYPE_FOLLOW: u8 = 1;
pub const PACK_TYPE_ESCORT: u8 = 2;
pub const PACK_TYPE_EAT: u8 = 3;
pub const PACK_TYPE_SLEEP: u8 = 4;
pub const PACK_TYPE_WANDER: u8 = 5;
pub const PACK_TYPE_TRAVEL: u8 = 6;
pub const PACK_TYPE_ACCOMPANY: u8 = 7;
pub const PACK_TYPE_USE_ITEM_AT: u8 = 8;
pub const PACK_TYPE_AMBUSH: u8 = 9;
pub const PACK_TYPE_FLEE_NOT_COMBAT: u8 = 10;
pub const PACK_TYPE_SANDBOX: u8 = 12;
pub const PACK_TYPE_PATROL: u8 = 13;
pub const PACK_TYPE_GUARD: u8 = 14;
pub const PACK_TYPE_DIALOGUE: u8 = 15;

/// `PACK` `PSDT` schedule subrecord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageSchedule {
    pub month: i8,
    pub day_of_week: i8,
    pub date: u8,
    /// `-1` = any hour; `0..=23` = start hour.
    pub hour: i8,
    /// Duration in game hours (`0` = any / indefinite when `hour < 0`, or 1+ hours).
    pub duration: u8,
}

impl Default for PackageSchedule {
    fn default() -> Self {
        Self {
            month: -1,
            day_of_week: -1,
            date: 0,
            hour: -1,
            duration: 0,
        }
    }
}

impl PackageSchedule {
    /// Returns `true` if this package's time window is active at `game_hour` (`0.0..24.0`),
    /// handling `-1` (always active) and midnight wraparound (e.g. `22:00` for `10h` -> `22..24` or `0..8`).
    pub fn is_active_at_hour(&self, game_hour: f32) -> bool {
        if self.hour < 0 || self.duration == 0 || self.duration >= 24 {
            return true;
        }
        let h = game_hour.rem_euclid(24.0);
        let start = (self.hour as f32).rem_euclid(24.0);
        let dur = self.duration as f32;
        let end = start + dur;
        if end <= 24.0 {
            h >= start && h < end
        } else {
            h >= start || h < (end - 24.0)
        }
    }
}

/// `PACK` `PLDT`/`PLD2` location subrecord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageLocation {
    /// `0=NearRef, 1=InCell, 2=NearCurrentLoc, 3=NearEditorLoc, 4=ObjectID, 5=ObjectType, 6=NearLinkedRef`
    pub loc_type: i32,
    pub loc_id: u32,
    pub radius: i32,
}

/// `PACK` `PTDT`/`PTD2` target subrecord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageTarget {
    /// `0=SpecificRef, 1=ObjectID, 2=ObjectType, 3=LinkedRef`
    pub target_type: i32,
    pub target_id: u32,
    pub count_or_dist: i32,
}

/// Bethesda Radiant AI `PACK` record (`EDID`, `PKDT`, `PSDT`, `PLDT`, `PTDT`, `CTDA`).
#[derive(Clone, Debug, PartialEq)]
pub struct PackageRecord {
    pub form_id: u32,
    pub edid: String,
    pub flags: u32,
    pub package_type: u8,
    pub schedule: PackageSchedule,
    pub location: Option<PackageLocation>,
    pub target: Option<PackageTarget>,
    pub conditions: Vec<Condition>,
}

/// Bethesda `MESG` message box & corner notification record (`EDID`, `FULL`, `DESC`, `DNAM`, `ITXT`, `INAM`, `TNAM`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageRecord {
    pub form_id: u32,
    pub edid: String,
    pub title: String,
    pub desc: String,
    /// `DNAM`: bit 0 (`0x01`) = Modal MessageBox (vs corner toast), bit 1 (`0x02`) = Auto-display.
    pub flags: u32,
    pub buttons: Vec<String>,
    pub icon_id: Option<u32>,
    pub display_time: u32,
}

impl MessageRecord {
    pub fn is_message_box(&self) -> bool {
        (self.flags & 0x01) != 0
    }

    pub fn is_auto_display(&self) -> bool {
        (self.flags & 0x02) != 0
    }

    /// Clean Bethesda control-binding macro placeholders (e.g. `&sUActnMenumode;`) into readable hints.
    pub fn cleaned_desc(&self) -> String {
        let mut s = self.desc.replace("\r\n", "\n");
        let replacements = [
            ("&sUActnMenumode;", "press [B / Tab]"),
            ("&-sUActnMenumode;", "[B / Tab]"),
            ("&sUActnUse;", "press [R2 / Click]"),
            ("&sUActnBlock;", "hold [L2 / Right-Click]"),
            ("&sUActnJump;", "press [Y / Space]"),
            ("&sUActnSneak;", "press [L3 / Ctrl]"),
            ("&sUActnVATS;", "press [R1 / V]"),
            ("&sUActnGrab;", "press [A / E]"),
            ("&sUActnActivate;", "press [A / E]"),
            ("&sUActnToggleRun;", "hold [L1 / Shift]"),
            ("&-sUActnForward;", "W"),
            ("&-sUActnSldleft;", "A"),
            ("&-sUActnBack;", "S"),
            ("&-sUActnSldright;", "D"),
        ];
        for (pat, rep) in replacements {
            if s.contains(pat) {
                s = s.replace(pat, rep);
            }
        }
        s.trim().to_string()
    }
}

/// Single NavMesh triangle (`NVTR` 16-byte entry or `NVNM` triangle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavMeshTriangle {
    pub verts: [u16; 3],
    /// Neighbor triangle indices for edges `(v0-v1, v1-v2, v2-v0)`. `0xFFFF` = border edge.
    /// When `(flags & (1 << edge)) != 0`, this value indexes into `NavMeshRecord::external_conns`.
    pub neighbors: [u16; 3],
    pub flags: u32,
}

impl NavMeshTriangle {
    #[inline]
    pub fn is_edge_external(&self, edge: usize) -> bool {
        edge < 3 && (self.flags & (1u32 << edge)) != 0
    }
}

/// Cross-cell NavMesh portal connection (`NVEX` 10-byte entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavMeshExtConn {
    pub flags: u32,
    pub target_navm_id: u32,
    pub target_tri: u16,
}

/// Bethesda `NAVM` navigation mesh record inside interior & exterior `CELL` child groups.
#[derive(Clone, Debug, PartialEq)]
pub struct NavMeshRecord {
    pub form_id: u32,
    pub version: u32,
    pub cell_id: u32,
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<NavMeshTriangle>,
    pub external_conns: Vec<NavMeshExtConn>,
}

/// Evaluation context for `CTDA` dialogue/quest conditions.
#[derive(Clone, Debug, Default)]
pub struct ConditionContext {
    pub speaker_base_id: u32,
    pub speaker_race_id: Option<u32>,
    pub speaker_is_creature: bool,
    pub speaker_is_female: bool,
    pub speaker_voice_type_id: Option<u32>,
    pub speaker_factions: Vec<u32>,
    pub current_cell_id: Option<u32>,
    pub quest_stages: HashMap<u32, i16>,
    pub completed_stages: std::collections::HashSet<(u32, i16)>,
    pub running_quests: std::collections::HashSet<u32>,
    pub dead_actors: std::collections::HashSet<u32>,
    pub globals: HashMap<u32, f32>,
    pub actor_values: HashMap<u32, f32>,
    pub item_counts: HashMap<u32, u32>,
}

/// Key FNV CTDA function IDs.
pub const CTDA_GET_ACTOR_VALUE: u16 = 14;
pub const CTDA_GET_DEAD: u16 = 46;
pub const CTDA_GET_ITEM_COUNT: u16 = 47;
pub const CTDA_GET_QUEST_RUNNING: u16 = 56;
pub const CTDA_GET_STAGE: u16 = 58;
pub const CTDA_GET_STAGE_DONE: u16 = 59;
pub const CTDA_GET_IS_CREATURE: u16 = 64;
pub const CTDA_GET_IN_CELL: u16 = 67;
pub const CTDA_GET_IS_RACE: u16 = 69;
pub const CTDA_GET_IS_SEX: u16 = 70;
pub const CTDA_GET_IN_FACTION: u16 = 71;
pub const CTDA_GET_IS_ID: u16 = 72;
pub const CTDA_GET_GLOBAL_VALUE: u16 = 74;
pub const CTDA_GET_IS_VOICE_TYPE: u16 = 427;

/// Extracted dialogue skill or S.P.E.C.I.A.L. check metadata from an `INFO`'s `CTDA` list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillCheckCond {
    /// FNV Actor Value index (`5..=11` for S.P.E.C.I.A.L., `32` or `34..=45` for the 13 skills).
    pub av_index: u32,
    /// Threshold value (e.g. `25` for `[Explosives 25]`).
    pub threshold: u8,
    /// `true` when this `INFO` is the pass branch (`>=` or `>`), `false` when it is the fail branch (`<` or `<=`).
    pub is_pass_branch: bool,
}

/// Returns `true` if `av_index` is one of FNV's 13 playable skills (`32`, `34..=45`).
#[inline]
pub fn is_fnv_skill_av(av_index: u32) -> bool {
    av_index == 32 || (34..=45).contains(&av_index)
}

/// Returns `true` if `av_index` is one of FNV's 7 S.P.E.C.I.A.L. attributes (`5..=11`).
#[inline]
pub fn is_fnv_special_av(av_index: u32) -> bool {
    (5..=11).contains(&av_index)
}

/// Extract a skill or S.P.E.C.I.A.L. check from an `INFO`'s `CTDA` condition list.
/// When an `INFO` checks both a pass condition (`Speech >= 30`) and an exclusion condition
/// (`Medicine < 30`), prefers the pass branch (`>=` / `>`) and prefers Skills over S.P.E.C.I.A.L.
pub fn extract_skill_check(conditions: &[Condition]) -> Option<SkillCheckCond> {
    let mut best: Option<(u8, SkillCheckCond)> = None;
    for c in conditions {
        if c.func_id != CTDA_GET_ACTOR_VALUE {
            continue;
        }
        let is_skill = is_fnv_skill_av(c.param1);
        let is_special = is_fnv_special_av(c.param1);
        if !is_skill && !is_special {
            continue;
        }
        if !c.comp_val.is_finite() || c.comp_val < 1.0 || c.comp_val > 100.0 {
            continue;
        }
        let cmp = c.cmp_op();
        let is_pass_branch = match cmp {
            2 | 3 => true,  // > or >=
            4 | 5 => false, // < or <=
            _ => continue,
        };
        let threshold = c.comp_val.round().clamp(1.0, 100.0) as u8;
        // Priority: pass+skill (4) > pass+special (3) > fail+skill (2) > fail+special (1)
        let prio = (if is_pass_branch { 2 } else { 0 }) + (if is_skill { 2 } else { 1 });
        let cand = SkillCheckCond {
            av_index: c.param1,
            threshold,
            is_pass_branch,
        };
        if best.map(|(bp, _)| prio > bp).unwrap_or(true) {
            best = Some((prio, cand));
        }
    }
    best.map(|(_, sc)| sc)
}

/// Canonical O(1) lookup key for `voices.obvox`: `"{voicetype_lower}:{info_id:08x}:{resp_num}"`.
pub fn fnv_voice_key(voice_type_edid: &str, info_form_id: u32, resp_num: u8) -> String {
    format!(
        "{}:{:08x}:{}",
        voice_type_edid.to_ascii_lowercase(),
        info_form_id,
        resp_num
    )
}

/// Build the authentic Fallout: New Vegas voice `.ogg` relative path inside `Fallout - Voices1.bsa`
/// following Bethesda GECK's 25-character `quest_topic` filename prefix truncation rule.
pub fn fnv_voice_rel_path(
    plugin_lower: &str,
    voice_type_edid: &str,
    quest_edid: &str,
    dial_edid: &str,
    info_form_id: u32,
    resp_num: u8,
) -> String {
    let vt = voice_type_edid.to_ascii_lowercase();
    let q = quest_edid.to_ascii_lowercase();
    let d = dial_edid.to_ascii_lowercase();
    let prefix = if q.len() + d.len() > 25 {
        let q_take = q.len().min(10);
        let d_take = d.len().min(25usize.saturating_sub(q_take));
        format!("{}_{}", &q[..q_take], &d[..d_take])
    } else {
        format!("{q}_{d}")
    };
    format!("sound\\voice\\{plugin_lower}\\{vt}\\{prefix}_{info_form_id:08x}_{resp_num}.ogg")
}

/// Evaluate a single `CTDA` condition. Returns `Some(bool)` for supported functions,
/// or `None` for unknown/untracked engine functions so callers can decide strict vs lenient handling.
pub fn eval_condition(cond: &Condition, ctx: &ConditionContext) -> Option<bool> {
    let val = match cond.func_id {
        CTDA_GET_IS_ID => {
            if ctx.speaker_base_id == cond.param1 {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_IS_CREATURE => {
            if ctx.speaker_is_creature {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_IS_RACE => {
            if ctx.speaker_race_id == Some(cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_IS_SEX => {
            // param1: 0 = Male, 1 = Female
            let matches = (cond.param1 == 1) == ctx.speaker_is_female;
            if matches { 1.0 } else { 0.0 }
        }
        CTDA_GET_IN_FACTION => {
            if ctx.speaker_factions.contains(&cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_IS_VOICE_TYPE => {
            if ctx.speaker_voice_type_id == Some(cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_IN_CELL => {
            if ctx.current_cell_id == Some(cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_DEAD => {
            if ctx.dead_actors.contains(&cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_QUEST_RUNNING => {
            if ctx.running_quests.contains(&cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_STAGE => *ctx.quest_stages.get(&cond.param1).unwrap_or(&0) as f32,
        CTDA_GET_STAGE_DONE => {
            if ctx.completed_stages.contains(&(cond.param1, cond.param2 as i16)) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_GLOBAL_VALUE => *ctx.globals.get(&cond.param1).unwrap_or(&0.0),
        CTDA_GET_ACTOR_VALUE => *ctx.actor_values.get(&cond.param1).unwrap_or(&50.0),
        CTDA_GET_ITEM_COUNT => *ctx.item_counts.get(&cond.param1).unwrap_or(&0) as f32,
        _ => return None,
    };
    Some(cond.compare(val))
}

/// Evaluate a full `CTDA` condition list respecting Bethesda OR-chaining (`operator & 0x01`).
/// Unknown functions treat as `unknown_default`.
pub fn eval_conditions(
    conditions: &[Condition],
    ctx: &ConditionContext,
    unknown_default: bool,
) -> bool {
    let mut i = 0usize;
    while i < conditions.len() {
        let mut group_ok = false;
        loop {
            let c = &conditions[i];
            let res = eval_condition(c, ctx).unwrap_or(unknown_default);
            group_ok |= res;
            let chained_or = c.is_or();
            i += 1;
            if !chained_or || i >= conditions.len() {
                break;
            }
        }
        if !group_ok {
            return false;
        }
    }
    true
}

/// Strip `{voice acting stage directions}` embedded in `FalloutNV.esm` `NAM1` subtitle strings.
pub fn strip_dialogue_stage_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0u32;
    for ch in raw.chars() {
        match ch {
            '{' => depth = depth.saturating_add(1),
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

#[derive(Clone, Debug)]
pub struct DialogueTopic {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `0=Topic, 1=Conversation, 2=Combat, 3=Persuasion, 4=Detection, 5=Service, 6=Misc, 7=Radio`
    pub dialogue_type: u8,
    /// Bit `0x02` = top-level selectable player topic.
    pub flags: u8,
}

impl DialogueTopic {
    pub fn is_top_level(&self) -> bool {
        (self.flags & 0x02) != 0
    }
}

#[derive(Clone, Debug)]
pub struct DialogueInfo {
    pub form_id: u32,
    pub dial_id: u32,
    pub quest_id: u32,
    pub prompt_override: Option<String>,
    pub responses: Vec<String>,
    /// 1-based response indices from `TRDT[12]` aligned 1:1 with `responses` (maps to `..._<n>.ogg`).
    pub response_numbers: Vec<u8>,
    pub conditions: Vec<Condition>,
    pub linked_topics: Vec<u32>,
    pub speaker_id: Option<u32>,
    /// Compiled Begin/End `SCDA` result scripts executed when the player selects this dialogue choice.
    pub result_scripts: Vec<CompiledScript>,
}

#[derive(Clone, Debug, Default)]
pub struct DialogueDatabase {
    pub topics: HashMap<u32, DialogueTopic>,
    pub infos: Vec<DialogueInfo>,
    pub speaker_infos: HashMap<u32, Vec<usize>>,
    pub topic_infos: HashMap<u32, Vec<usize>>,
}

#[derive(Clone, Debug)]
pub struct HairRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub texture: Option<String>,
}

#[derive(Clone, Debug)]
pub struct HeadPartRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug)]
pub struct EyesRecord {
    pub form_id: u32,
    pub edid: String,
    pub texture: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LeveledItemRecord {
    pub form_id: u32,
    pub entries: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct TextureSet {
    pub form_id: u32,
    pub edid: String,
    pub diffuse: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LandTexture {
    pub form_id: u32,
    pub edid: String,
    pub txst_id: Option<u32>,
    pub icon_fallback: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct CellLighting {
    pub ambient: [f32; 3],
    pub directional: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_near: f32,
    pub fog_far: f32,
}

impl Default for CellLighting {
    fn default() -> Self {
        Self {
            ambient: [0.35, 0.33, 0.30],
            directional: [0.75, 0.72, 0.65],
            fog_color: [0.15, 0.14, 0.12],
            fog_near: 200.0,
            fog_far: 8000.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ByteSpan {
    pub offset: u64,
    pub len: u64,
}

#[derive(Clone, Debug)]
pub struct CellMeta {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub is_interior: bool,
    pub flags: u8,
    pub water_height: Option<f32>,
    pub grid: Option<(i32, i32)>,
    pub lighting: Option<CellLighting>,
    pub world_form_id: Option<u32>,
    pub child_grup: Option<ByteSpan>,
    /// Cell-level `XOWN` owner (`NPC_` or `FACT` FormID, e.g. Chet in `GSGeneralStore`, Trudy in Prospector Saloon).
    pub owner_id: Option<u32>,
    /// Optional cell-level `XRNK` faction rank threshold.
    pub owner_rank: Option<i32>,
}

#[derive(Clone, Debug)]
pub struct WorldMeta {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub persistent_grup: Option<ByteSpan>,
    pub cells: Vec<CellMeta>,
    pub grid_index: HashMap<(i32, i32), usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorTeleport {
    pub dest_door_ref_id: u32,
    pub dest_pos: [f32; 3],
    pub dest_rot: [f32; 3],
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorOwner {
    Interior { cell_idx: usize },
    World { world_idx: usize },
}

#[derive(Clone, Debug)]
pub struct PlacedRef {
    pub form_id: u32,
    pub edid: String,
    pub base_id: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
    pub is_map_marker: bool,
    pub xtel: Option<DoorTeleport>,
    pub lock: Option<LockData>,
    pub owner_id: Option<u32>,
    /// Optional `XRNK` faction rank threshold for `XOWN` ownership.
    pub owner_rank: Option<i32>,
    /// `XLKR` Linked Reference FormID (e.g. a `TERM` linked to a locked Safe `REFR`, or patrol chain link).
    pub linked_ref_id: Option<u32>,
    /// `XPRD` Patrol marker idle wait time in seconds.
    pub patrol_idle_secs: Option<f32>,
    /// `XPPA` Marker flag indicating a patrol point.
    pub is_patrol_point: bool,
    /// `INAM` Patrol idle animation FormID (when present on a patrol marker).
    pub patrol_idle_id: Option<u32>,
    /// `XESP` Enable parent FormID + flags (`bit 0 = Set Enable State to Opposite of Parent`).
    pub enable_parent_id: Option<u32>,
    pub enable_parent_flags: u8,
    /// `XPRM` Primitive trigger volume bounds (`1=Box, 2=Sphere, 3=PortalBox`).
    pub primitive: Option<PrimitiveBounds>,
}

#[derive(Clone, Debug)]
pub struct PlacedActor {
    pub form_id: u32,
    pub is_creature: bool,
    pub edid: String,
    pub base_id: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
    pub linked_ref_id: Option<u32>,
    pub patrol_idle_secs: Option<f32>,
    pub enable_parent_id: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct LandLayer {
    pub ltex_id: u32,
    pub quadrant: u8,
    pub layer: i16,
    /// `(pos, opacity)` entries from `VTXT` (`pos = local_y * 17 + local_x`). Empty for `BTXT`.
    pub weights: Vec<(u16, f32)>,
}

#[derive(Clone, Debug)]
pub struct LandData {
    pub form_id: u32,
    /// 33x33 decoded heights in world Z units (`heights[y * 33 + x]`).
    pub heights: Option<Vec<f32>>,
    /// 33x33 unit normals (`normals[y * 33 + x]`).
    pub normals: Option<Vec<[f32; 3]>>,
    /// 33x33 RGB vertex colors (`colors[y * 33 + x]`).
    pub colors: Option<Vec<[u8; 3]>>,
    /// Base textures (`BTXT`), typically up to 4 (one per quadrant 0..4).
    pub base_textures: Vec<LandLayer>,
    /// Alpha overlay textures (`ATXT` + `VTXT`).
    pub alpha_textures: Vec<LandLayer>,
}

#[derive(Clone, Debug, Default)]
pub struct CellContents {
    pub refrs: Vec<PlacedRef>,
    pub actors: Vec<PlacedActor>,
    pub land: Option<LandData>,
    pub navmeshes: Vec<NavMeshRecord>,
}

/// Indexed ESM file supporting fast on-demand loading of individual cells and persistent world refs.
pub struct EsmIndex {
    path: PathBuf,
    pub base_objects: HashMap<u32, BaseObject>,
    pub sounds: HashMap<u32, SoundRecord>,
    pub lights: HashMap<u32, LightRecord>,
    pub npcs: HashMap<u32, NpcRecord>,
    pub creatures: HashMap<u32, CreaRecord>,
    pub races: HashMap<u32, RaceRecord>,
    pub armors: HashMap<u32, ArmorRecord>,
    pub weapons: HashMap<u32, WeaponRecord>,
    pub alchs: HashMap<u32, AlchRecord>,
    pub ammos: HashMap<u32, AmmoRecord>,
    pub miscs: HashMap<u32, MiscRecord>,
    pub containers: HashMap<u32, ContRecord>,
    pub form_lists: HashMap<u32, FormListRecord>,
    pub hairs: HashMap<u32, HairRecord>,
    pub head_parts: HashMap<u32, HeadPartRecord>,
    pub eyes: HashMap<u32, EyesRecord>,
    pub leveled_items: HashMap<u32, LeveledItemRecord>,
    pub leveled_creatures: HashMap<u32, LeveledCreatureRecord>,
    pub quests: HashMap<u32, QuestRecord>,
    pub globals: HashMap<u32, GlobalRecord>,
    pub scripts: HashMap<u32, ScriptRecord>,
    pub voice_types: HashMap<u32, String>,
    pub loading_screens: Vec<LoadingScreenRecord>,
    pub terminals: HashMap<u32, TerminalRecord>,
    pub factions: HashMap<u32, String>,
    pub packages: HashMap<u32, PackageRecord>,
    pub messages: HashMap<u32, MessageRecord>,
    pub reputations: HashMap<u32, ReputationRecord>,
    pub texture_sets: HashMap<u32, TextureSet>,
    pub land_textures: HashMap<u32, LandTexture>,
    pub interior_cells: Vec<CellMeta>,
    pub worlds: Vec<WorldMeta>,
    /// O(1) persistent `REFR` -> owning cell/worldspace index built once at open time.
    pub door_owners: HashMap<u32, DoorOwner>,
    dial_grup: Option<ByteSpan>,
    dialogue_cache: OnceLock<DialogueDatabase>,
}

impl EsmIndex {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        let file_len = file.metadata()?.len();
        let mut reader = BufferedCursor::new(file);

        let mut base_objects = HashMap::new();
        let mut sounds = HashMap::new();
        let mut lights = HashMap::new();
        let mut npcs = HashMap::new();
        let mut creatures = HashMap::new();
        let mut races = HashMap::new();
        let mut armors = HashMap::new();
        let mut weapons = HashMap::new();
        let mut alchs = HashMap::new();
        let mut ammos = HashMap::new();
        let mut miscs = HashMap::new();
        let mut containers = HashMap::new();
        let mut form_lists = HashMap::new();
        let mut hairs = HashMap::new();
        let mut head_parts = HashMap::new();
        let mut eyes = HashMap::new();
        let mut leveled_items = HashMap::new();
        let mut leveled_creatures = HashMap::new();
        let mut quests = HashMap::new();
        let mut globals = HashMap::new();
        let mut scripts = HashMap::new();
        let mut voice_types = HashMap::new();
        let mut loading_screens = Vec::new();
        let mut terminals = HashMap::new();
        let mut factions = HashMap::new();
        let mut packages = HashMap::new();
        let mut messages = HashMap::new();
        let mut reputations = HashMap::new();
        let mut texture_sets = HashMap::new();
        let mut land_textures = HashMap::new();
        let mut interior_cells = Vec::new();
        let mut worlds = Vec::new();
        let mut door_owners = HashMap::new();
        let mut dial_grup = None;

        let mut pos = 0u64;
        let mut hdr = [0u8; 24];
        while pos + 24 <= file_len {
            reader.read_exact_at(pos, &mut hdr)?;
            let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
            if &sig == b"GRUP" {
                let group_size = u32_le(&hdr[4..8]) as u64;
                if group_size < 24 || pos + group_size > file_len {
                    return Err(FormatError::InvalidData(format!(
                        "invalid top-level GRUP size {group_size} at 0x{pos:x}"
                    )));
                }
                let label: [u8; 4] = hdr[8..12].try_into().unwrap();
                let group_end = pos + group_size;

                if BASE_OBJECT_TYPES.contains(&label) {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_base_objects_buf(&data, &mut base_objects)?;
                    match &label {
                        b"LIGH" => parse_lights_buf(&data, &mut lights)?,
                        b"ARMO" => parse_armors_buf(&data, &mut armors)?,
                        b"WEAP" => parse_weapons_buf(&data, &mut weapons)?,
                        b"ALCH" => parse_alchs_buf(&data, &mut alchs)?,
                        b"AMMO" => parse_ammos_buf(&data, &mut ammos)?,
                        b"MISC" => parse_miscs_buf(&data, &mut miscs)?,
                        b"CONT" => parse_containers_buf(&data, &mut containers)?,
                        b"TERM" => parse_terminals_buf(&data, &mut terminals)?,
                        _ => {}
                    }
                } else if &label == b"FACT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_factions_buf(&data, &mut factions)?;
                } else if &label == b"ARMA" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_armors_buf(&data, &mut armors)?;
                } else if &label == b"SOUN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_sounds_buf(&data, &mut sounds)?;
                } else if &label == b"NPC_" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_npcs_buf(&data, &mut npcs)?;
                } else if &label == b"CREA" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_creatures_buf(&data, &mut creatures)?;
                } else if &label == b"RACE" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_races_buf(&data, &mut races)?;
                } else if &label == b"HAIR" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_hairs_buf(&data, &mut hairs)?;
                } else if &label == b"HDPT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_head_parts_buf(&data, &mut head_parts)?;
                } else if &label == b"EYES" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_eyes_buf(&data, &mut eyes)?;
                } else if &label == b"LVLI" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_leveled_items_buf(&data, &mut leveled_items)?;
                } else if &label == b"LVLC" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_leveled_creatures_buf(&data, &mut leveled_creatures)?;
                } else if &label == b"FLST" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_form_lists_buf(&data, &mut form_lists)?;
                } else if &label == b"QUST" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_quests_buf(&data, &mut quests)?;
                } else if &label == b"GLOB" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_globals_buf(&data, &mut globals)?;
                } else if &label == b"SCPT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_scripts_buf(&data, &mut scripts)?;
                } else if &label == b"VTYP" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_voice_types_buf(&data, &mut voice_types)?;
                } else if &label == b"LSCR" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_loading_screens_buf(&data, &mut loading_screens)?;
                } else if &label == b"PACK" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_packages_buf(&data, &mut packages)?;
                } else if &label == b"MESG" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_messages_buf(&data, &mut messages)?;
                } else if &label == b"REPU" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_reputations_buf(&data, &mut reputations)?;
                } else if &label == b"DIAL" {
                    dial_grup = Some(ByteSpan {
                        offset: pos + 24,
                        len: group_size - 24,
                    });
                } else if &label == b"TXST" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_txst_buf(&data, &mut texture_sets)?;
                } else if &label == b"LTEX" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_ltex_buf(&data, &mut land_textures)?;
                } else if &label == b"CELL" {
                    index_cell_group(
                        &mut reader,
                        pos + 24,
                        group_end,
                        None,
                        None,
                        false,
                        &mut interior_cells,
                        None,
                        &mut door_owners,
                    )?;
                } else if &label == b"WRLD" {
                    index_wrld_group(
                        &mut reader,
                        pos + 24,
                        group_end,
                        &mut worlds,
                        &mut door_owners,
                    )?;
                }
                pos = group_end;
            } else {
                let data_size = u32_le(&hdr[4..8]) as u64;
                pos = pos
                    .checked_add(24 + data_size)
                    .ok_or_else(|| FormatError::InvalidData("ESM record offset overflow".into()))?;
            }
        }

        Ok(Self {
            path,
            base_objects,
            sounds,
            lights,
            npcs,
            creatures,
            races,
            armors,
            weapons,
            alchs,
            ammos,
            miscs,
            containers,
            form_lists,
            hairs,
            head_parts,
            eyes,
            leveled_items,
            leveled_creatures,
            quests,
            globals,
            scripts,
            voice_types,
            loading_screens,
            terminals,
            factions,
            packages,
            messages,
            reputations,
            texture_sets,
            land_textures,
            interior_cells,
            worlds,
            door_owners,
            dial_grup,
            dialogue_cache: OnceLock::new(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn dial_grup(&self) -> Option<ByteSpan> {
        self.dial_grup
    }

    /// Construct an `EsmIndex` directly from pre-baked binary index parts (used by `openbryo-pack`).
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        path: PathBuf,
        base_objects: HashMap<u32, BaseObject>,
        sounds: HashMap<u32, SoundRecord>,
        lights: HashMap<u32, LightRecord>,
        npcs: HashMap<u32, NpcRecord>,
        creatures: HashMap<u32, CreaRecord>,
        races: HashMap<u32, RaceRecord>,
        armors: HashMap<u32, ArmorRecord>,
        weapons: HashMap<u32, WeaponRecord>,
        alchs: HashMap<u32, AlchRecord>,
        ammos: HashMap<u32, AmmoRecord>,
        miscs: HashMap<u32, MiscRecord>,
        containers: HashMap<u32, ContRecord>,
        form_lists: HashMap<u32, FormListRecord>,
        hairs: HashMap<u32, HairRecord>,
        head_parts: HashMap<u32, HeadPartRecord>,
        eyes: HashMap<u32, EyesRecord>,
        leveled_items: HashMap<u32, LeveledItemRecord>,
        leveled_creatures: HashMap<u32, LeveledCreatureRecord>,
        quests: HashMap<u32, QuestRecord>,
        globals: HashMap<u32, GlobalRecord>,
        scripts: HashMap<u32, ScriptRecord>,
        texture_sets: HashMap<u32, TextureSet>,
        land_textures: HashMap<u32, LandTexture>,
        interior_cells: Vec<CellMeta>,
        worlds: Vec<WorldMeta>,
        door_owners: HashMap<u32, DoorOwner>,
        dial_grup: Option<ByteSpan>,
        dialogue: Option<DialogueDatabase>,
    ) -> Self {
        let dialogue_cache = OnceLock::new();
        if let Some(db) = dialogue {
            let _ = dialogue_cache.set(db);
        }
        Self {
            path,
            base_objects,
            sounds,
            lights,
            npcs,
            creatures,
            races,
            armors,
            weapons,
            alchs,
            ammos,
            miscs,
            containers,
            form_lists,
            hairs,
            head_parts,
            eyes,
            leveled_items,
            leveled_creatures,
            quests,
            globals,
            scripts,
            voice_types: HashMap::new(),
            loading_screens: Vec::new(),
            terminals: HashMap::new(),
            factions: HashMap::new(),
            packages: HashMap::new(),
            messages: HashMap::new(),
            reputations: HashMap::new(),
            texture_sets,
            land_textures,
            interior_cells,
            worlds,
            door_owners,
            dial_grup,
            dialogue_cache,
        }
    }

    pub fn with_voice_types(mut self, voice_types: HashMap<u32, String>) -> Self {
        self.voice_types = voice_types;
        self
    }

    pub fn with_loading_screens(mut self, loading_screens: Vec<LoadingScreenRecord>) -> Self {
        self.loading_screens = loading_screens;
        self
    }

    pub fn with_terminals(mut self, terminals: HashMap<u32, TerminalRecord>) -> Self {
        self.terminals = terminals;
        self
    }

    pub fn with_factions(mut self, factions: HashMap<u32, String>) -> Self {
        self.factions = factions;
        self
    }

    pub fn with_packages(mut self, packages: HashMap<u32, PackageRecord>) -> Self {
        self.packages = packages;
        self
    }

    pub fn with_messages(mut self, messages: HashMap<u32, MessageRecord>) -> Self {
        self.messages = messages;
        self
    }

    pub fn with_reputations(mut self, reputations: HashMap<u32, ReputationRecord>) -> Self {
        self.reputations = reputations;
        self
    }

    pub fn find_reputation_by_edid(&self, edid: &str) -> Option<&ReputationRecord> {
        self.reputations
            .values()
            .find(|r| r.edid.eq_ignore_ascii_case(edid))
    }

    /// Resolve attached `SCRI` script FormID for any base object (`ACTI`/`CONT`/`DOOR`/`WEAP`/
    /// `MISC`/`ALCH`/`FURN`/`NPC_`/`CREA`), following up to 3 `TPLT` template hops for actors.
    pub fn resolve_object_script(&self, base_id: u32) -> Option<u32> {
        if let Some(b) = self.base_objects.get(&base_id) {
            if b.script_id.is_some() {
                return b.script_id;
            }
        }
        let mut cur = base_id;
        for _ in 0..4 {
            if let Some(n) = self.npcs.get(&cur) {
                if n.script_id.is_some() {
                    return n.script_id;
                }
                match n.template_id {
                    Some(t) => cur = t,
                    None => break,
                }
            } else {
                break;
            }
        }
        let mut cur = base_id;
        for _ in 0..4 {
            if let Some(c) = self.creatures.get(&cur) {
                if c.script_id.is_some() {
                    return c.script_id;
                }
                match c.template_id {
                    Some(t) => cur = t,
                    None => break,
                }
            } else {
                break;
            }
        }
        None
    }

    pub fn find_package_by_edid(&self, edid: &str) -> Option<&PackageRecord> {
        self.packages
            .values()
            .find(|p| p.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_message_by_edid(&self, edid: &str) -> Option<&MessageRecord> {
        self.messages
            .values()
            .find(|m| m.edid.eq_ignore_ascii_case(edid))
    }

    /// Resolve ordered `PKID` Radiant AI packages for an `NPC_` or `CREA`, following up to 3 `TPLT` hops.
    pub fn resolve_actor_packages(&self, base_id: u32, is_creature: bool) -> Vec<u32> {
        let mut cur = base_id;
        for _ in 0..4 {
            if is_creature {
                let Some(c) = self.creatures.get(&cur) else {
                    break;
                };
                if !c.packages.is_empty() {
                    return c.packages.clone();
                }
                match c.template_id {
                    Some(t) => cur = t,
                    None => break,
                }
            } else {
                let Some(n) = self.npcs.get(&cur) else {
                    break;
                };
                if !n.packages.is_empty() {
                    return n.packages.clone();
                }
                match n.template_id {
                    Some(t) => cur = t,
                    None => break,
                }
            }
        }
        Vec::new()
    }

    pub fn find_terminal_by_edid(&self, edid: &str) -> Option<&TerminalRecord> {
        self.terminals
            .values()
            .find(|t| t.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_faction_edid(&self, faction_id: u32) -> Option<&str> {
        self.factions.get(&faction_id).map(String::as_str)
    }

    /// Resolve the `VTYP` Voice Type EDID (e.g. `"MaleUniqueDocMitchell"`, `"RobotVictor"`)
    /// for an `NPC_` or `CREA` base FormID, following up to 3 `TPLT` template hops.
    pub fn resolve_actor_voice_type(&self, base_id: u32, is_creature: bool) -> Option<&str> {
        let mut cur = base_id;
        for _ in 0..4 {
            if is_creature {
                let c = self.creatures.get(&cur)?;
                if let Some(vt) = c.voice_type_id {
                    if let Some(edid) = self.voice_types.get(&vt) {
                        return Some(edid.as_str());
                    }
                }
                cur = c.template_id?;
            } else {
                let n = self.npcs.get(&cur)?;
                if let Some(vt) = n.voice_type_id {
                    if let Some(edid) = self.voice_types.get(&vt) {
                        return Some(edid.as_str());
                    }
                }
                cur = n.template_id?;
            }
        }
        None
    }

    /// Lazily load and cache the full `DIAL` + child `INFO` dialogue database on first access.
    pub fn dialogue(&self) -> &DialogueDatabase {
        self.dialogue_cache.get_or_init(|| {
            let Some(span) = self.dial_grup else {
                return DialogueDatabase::default();
            };
            let Ok(mut file) = File::open(&self.path) else {
                return DialogueDatabase::default();
            };
            let Ok(buf) = read_span(&mut file, span.offset, span.len) else {
                return DialogueDatabase::default();
            };
            parse_dialogue_buf(&buf).unwrap_or_default()
        })
    }

    /// Resolve a weapon's `NAM0` ammo reference to a concrete `AMMO` FormID (following `FLST` lists).
    pub fn resolve_weapon_ammo(&self, weap: &WeaponRecord) -> Option<u32> {
        let id = weap.ammo_id?;
        if self.ammos.contains_key(&id) {
            return Some(id);
        }
        if let Some(flst) = self.form_lists.get(&id) {
            for &entry in &flst.entries {
                if self.ammos.contains_key(&entry) {
                    return Some(entry);
                }
            }
        }
        None
    }

    /// Resolve a possibly leveled item (`LVLI`) FormID to a concrete inventory item FormID.
    pub fn resolve_leveled_item(&self, item_id: u32, depth: u8) -> Option<u32> {
        if self.weapons.contains_key(&item_id)
            || self.armors.contains_key(&item_id)
            || self.alchs.contains_key(&item_id)
            || self.ammos.contains_key(&item_id)
            || self.miscs.contains_key(&item_id)
        {
            return Some(item_id);
        }
        if depth == 0 {
            return None;
        }
        let lvli = self.leveled_items.get(&item_id)?;
        for &entry in &lvli.entries {
            if let Some(resolved) = self.resolve_leveled_item(entry, depth - 1) {
                return Some(resolved);
            }
        }
        None
    }

    /// Resolve a possibly leveled creature (`LVLC`) FormID to a concrete `CREA` FormID.
    pub fn resolve_leveled_creature(&self, id: u32, depth: u8) -> Option<u32> {
        if self.creatures.contains_key(&id) {
            return Some(id);
        }
        if depth == 0 {
            return None;
        }
        let lvlc = self.leveled_creatures.get(&id)?;
        for &entry in &lvlc.entries {
            if let Some(resolved) = self.resolve_leveled_creature(entry, depth - 1) {
                return Some(resolved);
            }
        }
        None
    }

    pub fn find_weapon_by_edid(&self, edid: &str) -> Option<&WeaponRecord> {
        self.weapons
            .values()
            .find(|w| w.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_armor_by_edid(&self, edid: &str) -> Option<&ArmorRecord> {
        self.armors
            .values()
            .find(|a| a.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_alch_by_edid(&self, edid: &str) -> Option<&AlchRecord> {
        self.alchs
            .values()
            .find(|a| a.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_ammo_by_edid(&self, edid: &str) -> Option<&AmmoRecord> {
        self.ammos
            .values()
            .find(|a| a.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_misc_by_edid(&self, edid: &str) -> Option<&MiscRecord> {
        self.miscs
            .values()
            .find(|m| m.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_quest_by_edid(&self, edid: &str) -> Option<&QuestRecord> {
        self.quests
            .values()
            .find(|q| q.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_global_by_edid(&self, edid: &str) -> Option<&GlobalRecord> {
        self.globals
            .values()
            .find(|g| g.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_script_by_edid(&self, edid: &str) -> Option<&ScriptRecord> {
        self.scripts
            .values()
            .find(|s| s.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_container_by_edid(&self, edid: &str) -> Option<&ContRecord> {
        self.containers
            .values()
            .find(|c| c.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_npc_by_edid(&self, edid: &str) -> Option<&NpcRecord> {
        self.npcs
            .values()
            .find(|n| n.edid.eq_ignore_ascii_case(edid))
    }

    pub fn item_display_name(&self, form_id: u32) -> String {
        if let Some(w) = self.weapons.get(&form_id) {
            return if !w.full_name.is_empty() {
                w.full_name.clone()
            } else {
                w.edid.clone()
            };
        }
        if let Some(a) = self.armors.get(&form_id) {
            return if !a.full_name.is_empty() {
                a.full_name.clone()
            } else {
                a.edid.clone()
            };
        }
        if let Some(a) = self.alchs.get(&form_id) {
            return if !a.full_name.is_empty() {
                a.full_name.clone()
            } else {
                a.edid.clone()
            };
        }
        if let Some(a) = self.ammos.get(&form_id) {
            return if !a.full_name.is_empty() {
                a.full_name.clone()
            } else {
                a.edid.clone()
            };
        }
        if let Some(m) = self.miscs.get(&form_id) {
            return if !m.full_name.is_empty() {
                m.full_name.clone()
            } else {
                m.edid.clone()
            };
        }
        if let Some(b) = self.base_objects.get(&form_id) {
            return if !b.full_name.is_empty() {
                b.full_name.clone()
            } else {
                b.edid.clone()
            };
        }
        format!("Item 0x{form_id:08x}")
    }

    pub fn item_weight(&self, form_id: u32) -> f32 {
        if let Some(w) = self.weapons.get(&form_id) {
            return w.weight;
        }
        if let Some(a) = self.armors.get(&form_id) {
            return a.weight;
        }
        if let Some(a) = self.alchs.get(&form_id) {
            return a.weight;
        }
        if let Some(m) = self.miscs.get(&form_id) {
            return m.weight;
        }
        0.0
    }

    pub fn item_value(&self, form_id: u32) -> i32 {
        if let Some(w) = self.weapons.get(&form_id) {
            return w.value;
        }
        if let Some(a) = self.armors.get(&form_id) {
            return a.value;
        }
        if let Some(a) = self.alchs.get(&form_id) {
            return a.value;
        }
        if let Some(a) = self.ammos.get(&form_id) {
            return a.value;
        }
        if let Some(m) = self.miscs.get(&form_id) {
            return m.value;
        }
        0
    }

    /// Resolve a `TXST` FormID into its normalized VFS texture path (`textures\...`).
    pub fn resolve_txst_diffuse(&self, txst_id: u32) -> Option<String> {
        let txst = self.texture_sets.get(&txst_id)?;
        let raw = txst.diffuse.as_deref()?;
        Some(ensure_textures_prefix(raw))
    }

    /// Resolve a `LTEX` FormID into its normalized VFS texture path (`textures\...`).
    pub fn resolve_ltex_diffuse(&self, ltex_id: u32) -> Option<String> {
        let ltex = self.land_textures.get(&ltex_id)?;
        if let Some(txst_id) = ltex.txst_id {
            if let Some(p) = self.resolve_txst_diffuse(txst_id) {
                return Some(p);
            }
        }
        ltex.icon_fallback
            .as_deref()
            .map(ensure_textures_prefix)
    }

    pub fn find_world(&self, edid: &str) -> Option<&WorldMeta> {
        self.worlds
            .iter()
            .find(|w| w.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_interior_cell(&self, edid: &str) -> Option<&CellMeta> {
        let alias = if edid.eq_ignore_ascii_case("GSVictorsShack") {
            "GSShackVictorInt"
        } else {
            edid
        };
        self.interior_cells
            .iter()
            .find(|c| c.edid.eq_ignore_ascii_case(alias) || c.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_exterior_cell_by_edid<'a>(
        &'a self,
        world_edid: &str,
        cell_edid: &str,
    ) -> Option<(&'a WorldMeta, &'a CellMeta)> {
        if let Some(world) = self.find_world(world_edid) {
            if let Some(cell) = world
                .cells
                .iter()
                .find(|c| c.edid.eq_ignore_ascii_case(cell_edid))
            {
                return Some((world, cell));
            }
        }
        for world in &self.worlds {
            if let Some(cell) = world
                .cells
                .iter()
                .find(|c| c.edid.eq_ignore_ascii_case(cell_edid))
            {
                return Some((world, cell));
            }
        }
        None
    }

    pub fn find_exterior_cell_by_grid<'a>(
        &'a self,
        world_edid: &str,
        gx: i32,
        gy: i32,
    ) -> Option<(&'a WorldMeta, &'a CellMeta)> {
        let world = self.find_world(world_edid)?;
        let &idx = world.grid_index.get(&(gx, gy))?;
        Some((world, &world.cells[idx]))
    }

    /// Load `REFR` and `LAND` records from a cell's child `GRUP` byte span.
    pub fn load_cell_contents(&self, span: ByteSpan) -> Result<CellContents> {
        let mut file = File::open(&self.path)?;
        let buf = read_span(&mut file, span.offset, span.len)?;
        let mut out = CellContents::default();
        parse_cell_children_buf(&buf, &mut out, None)?;
        Ok(out)
    }

    /// Load persistent `REFR`s and `ACHR`/`ACRE` actors for a worldspace within XY bounds.
    pub fn load_persistent_in_bounds(
        &self,
        world: &WorldMeta,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
    ) -> Result<CellContents> {
        let Some(span) = world.persistent_grup else {
            return Ok(CellContents::default());
        };
        let mut file = File::open(&self.path)?;
        let buf = read_span(&mut file, span.offset, span.len)?;
        let mut out = CellContents::default();
        parse_cell_children_buf(&buf, &mut out, Some((min_x, max_x, min_y, max_y)))?;
        Ok(out)
    }

    /// Load persistent `REFR`s for a worldspace whose `(x, y)` falls within `[min_x, max_x] x [min_y, max_y]`.
    pub fn load_persistent_refrs_in_bounds(
        &self,
        world: &WorldMeta,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
    ) -> Result<Vec<PlacedRef>> {
        Ok(self
            .load_persistent_in_bounds(world, min_x, max_x, min_y, max_y)?
            .refrs)
    }

    /// Resolve a set of destination door `REFR` FormIDs to their owning interior cell or worldspace
    /// in O(1) memory with ZERO disk seeks (backed by `self.door_owners` built during `EsmIndex::open`).
    pub fn resolve_door_owners(&self, door_ref_ids: &[u32]) -> HashMap<u32, DoorOwner> {
        let mut found = HashMap::with_capacity(door_ref_ids.len());
        for &id in door_ref_ids {
            if let Some(&owner) = self.door_owners.get(&id) {
                found.insert(id, owner);
            }
        }
        found
    }
}

/// Forward-friendly buffered reader that uses `seek_relative` on small forward skips so the
/// 256 KiB read buffer stays hot across sequential ESM header scans (huge win on TF cards!).
struct BufferedCursor {
    reader: BufReader<File>,
    pos: u64,
}

impl BufferedCursor {
    fn new(file: File) -> Self {
        Self {
            reader: BufReader::with_capacity(256 * 1024, file),
            pos: 0,
        }
    }

    fn seek_to(&mut self, target: u64) -> Result<()> {
        if target == self.pos {
            return Ok(());
        }
        if target > self.pos {
            let delta = target - self.pos;
            if delta <= 256 * 1024 {
                self.reader.seek_relative(delta as i64)?;
                self.pos = target;
                return Ok(());
            }
        }
        self.reader.seek(SeekFrom::Start(target))?;
        self.pos = target;
        Ok(())
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.seek_to(offset)?;
        self.reader.read_exact(buf)?;
        self.pos += buf.len() as u64;
        Ok(())
    }

    fn read_span(&mut self, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.seek_to(offset)?;
        let mut buf = vec![0u8; len as usize];
        self.reader.read_exact(&mut buf)?;
        self.pos += len;
        Ok(buf)
    }
}

pub fn ensure_sound_prefix(raw: &str) -> String {
    let norm = normalize_vfs_path(raw);
    if norm.starts_with("sound\\") {
        norm
    } else {
        format!("sound\\{norm}")
    }
}

pub fn ensure_textures_prefix(raw: &str) -> String {
    let norm = normalize_vfs_path(raw);
    if norm.starts_with("textures\\") {
        norm
    } else {
        format!("textures\\{norm}")
    }
}

pub fn ensure_meshes_prefix(raw: &str) -> String {
    let norm = normalize_vfs_path(raw);
    if norm.starts_with("meshes\\") {
        norm
    } else {
        format!("meshes\\{norm}")
    }
}

fn read_span(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

#[allow(clippy::too_many_arguments)]
fn index_cell_group(
    reader: &mut BufferedCursor,
    mut pos: u64,
    end: u64,
    world_form_id: Option<u32>,
    world_idx: Option<usize>,
    is_world_root: bool,
    out_cells: &mut Vec<CellMeta>,
    mut persistent_out: Option<&mut Option<ByteSpan>>,
    door_owners: &mut HashMap<u32, DoorOwner>,
) -> Result<()> {
    let mut hdr = [0u8; 24];
    let mut last_cell_was_persistent = false;
    while pos + 24 <= end {
        reader.read_exact_at(pos, &mut hdr)?;
        let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
        if &sig == b"GRUP" {
            let group_size = u32_le(&hdr[4..8]) as u64;
            if group_size < 24 || pos + group_size > end {
                break;
            }
            let gtype = u32_le(&hdr[12..16]);
            let group_end = pos + group_size;
            match gtype {
                2 | 3 | 4 | 5 => {
                    index_cell_group(
                        reader,
                        pos + 24,
                        group_end,
                        world_form_id,
                        world_idx,
                        false,
                        out_cells,
                        None,
                        door_owners,
                    )?;
                }
                6 => {
                    let span = ByteSpan {
                        offset: pos + 24,
                        len: group_size - 24,
                    };
                    if last_cell_was_persistent {
                        if let Some(slot) = persistent_out.as_deref_mut() {
                            *slot = Some(span);
                        }
                        if let Some(wi) = world_idx {
                            index_persistent_refrs_in_child_grup(
                                reader,
                                span,
                                DoorOwner::World { world_idx: wi },
                                door_owners,
                            )?;
                        }
                    } else if let Some(last) = out_cells.last_mut() {
                        last.child_grup = Some(span);
                        // For interior cells, also index persistent REFRs (gtype == 8) for O(1) XTEL lookup.
                        if world_idx.is_none() {
                            let cell_idx = out_cells.len() - 1;
                            index_persistent_refrs_in_child_grup(
                                reader,
                                span,
                                DoorOwner::Interior { cell_idx },
                                door_owners,
                            )?;
                        }
                    }
                    last_cell_was_persistent = false;
                }
                _ => {}
            }
            pos = group_end;
        } else {
            let data_size = u32_le(&hdr[4..8]) as u64;
            let flags = u32_le(&hdr[8..12]);
            let form_id = u32_le(&hdr[12..16]);
            let rec_end = pos + 24 + data_size;
            if rec_end > end {
                break;
            }
            if &sig == b"CELL" {
                let raw = reader.read_span(pos + 24, data_size)?;
                let body = maybe_decompress(flags, &raw)?;
                let meta = parse_cell_meta(form_id, world_form_id, &body);
                if is_world_root && persistent_out.is_some() {
                    last_cell_was_persistent = true;
                } else {
                    last_cell_was_persistent = false;
                    out_cells.push(meta);
                }
            }
            pos = rec_end;
        }
    }
    Ok(())
}

/// Index ONLY `gtype == 8` (Persistent Children) `REFR` FormIDs inside a cell child `GRUP` (`gtype == 6`),
/// skipping `gtype == 9` (Temporary Children) without reading their bytes.
fn index_persistent_refrs_in_child_grup(
    reader: &mut BufferedCursor,
    span: ByteSpan,
    owner: DoorOwner,
    door_owners: &mut HashMap<u32, DoorOwner>,
) -> Result<()> {
    let mut pos = span.offset;
    let end = span.offset + span.len;
    let mut hdr = [0u8; 24];
    while pos + 24 <= end {
        reader.read_exact_at(pos, &mut hdr)?;
        let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
        let size = u32_le(&hdr[4..8]) as u64;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > end {
                break;
            }
            let gtype = u32_le(&hdr[12..16]);
            if gtype == 8 {
                let buf = reader.read_span(pos + 24, size - 24)?;
                index_refr_headers_buf(&buf, owner, door_owners);
            }
            pos += size;
        } else {
            let form_id = u32_le(&hdr[12..16]);
            if &sig == b"REFR" {
                door_owners.insert(form_id, owner);
            }
            let rec_end = pos + 24 + size;
            if rec_end > end {
                break;
            }
            pos = rec_end;
        }
    }
    Ok(())
}

fn index_refr_headers_buf(buf: &[u8], owner: DoorOwner, door_owners: &mut HashMap<u32, DoorOwner>) {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            index_refr_headers_buf(&buf[pos + 24..pos + size], owner, door_owners);
            pos += size;
            continue;
        }
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if &sig == b"REFR" {
            door_owners.insert(form_id, owner);
        }
        if pos + 24 + size > buf.len() {
            break;
        }
        pos += 24 + size;
    }
}

fn index_wrld_group(
    reader: &mut BufferedCursor,
    mut pos: u64,
    end: u64,
    out_worlds: &mut Vec<WorldMeta>,
    door_owners: &mut HashMap<u32, DoorOwner>,
) -> Result<()> {
    let mut hdr = [0u8; 24];
    while pos + 24 <= end {
        reader.read_exact_at(pos, &mut hdr)?;
        let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
        if &sig == b"GRUP" {
            let group_size = u32_le(&hdr[4..8]) as u64;
            if group_size < 24 || pos + group_size > end {
                break;
            }
            let gtype = u32_le(&hdr[12..16]);
            let group_end = pos + group_size;
            if gtype == 1 {
                let world_idx = out_worlds.len().saturating_sub(1);
                if let Some(world) = out_worlds.last_mut() {
                    let wid = world.form_id;
                    index_cell_group(
                        reader,
                        pos + 24,
                        group_end,
                        Some(wid),
                        Some(world_idx),
                        true,
                        &mut world.cells,
                        Some(&mut world.persistent_grup),
                        door_owners,
                    )?;
                    for (idx, cell) in world.cells.iter().enumerate() {
                        if let Some(g) = cell.grid {
                            world.grid_index.insert(g, idx);
                        }
                    }
                }
            }
            pos = group_end;
        } else {
            let data_size = u32_le(&hdr[4..8]) as u64;
            let flags = u32_le(&hdr[8..12]);
            let form_id = u32_le(&hdr[12..16]);
            let rec_end = pos + 24 + data_size;
            if rec_end > end {
                break;
            }
            if &sig == b"WRLD" {
                let raw = reader.read_span(pos + 24, data_size)?;
                let body = maybe_decompress(flags, &raw)?;
                let mut edid = String::new();
                let mut full_name = String::new();
                for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                    match &sub_sig {
                        b"EDID" => edid = read_cstr(sub_data),
                        b"FULL" => full_name = read_cstr(sub_data),
                        _ => {}
                    }
                }
                out_worlds.push(WorldMeta {
                    form_id,
                    edid,
                    full_name,
                    persistent_grup: None,
                    cells: Vec::new(),
                    grid_index: HashMap::new(),
                });
            }
            pos = rec_end;
        }
    }
    Ok(())
}

fn parse_cell_meta(form_id: u32, world_form_id: Option<u32>, body: &[u8]) -> CellMeta {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut is_interior = world_form_id.is_none();
    let mut flags = if is_interior { 0x01u8 } else { 0u8 };
    let mut raw_water: Option<f32> = None;
    let mut grid = None;
    let mut lighting = None;
    let mut owner_id = None;
    let mut owner_rank = None;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"FULL" => full_name = read_cstr(data),
            b"DATA" if !data.is_empty() => {
                flags = data[0];
                is_interior = (flags & 0x01) != 0;
            }
            b"XOWN" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    owner_id = Some(id);
                }
            }
            b"XRNK" if data.len() >= 4 => {
                owner_rank = Some(i32_le(&data[0..4]));
            }
            b"XCLW" if data.len() >= 4 => {
                let h = f32_le(&data[0..4]);
                if h.is_finite() && h.abs() < 1e9 && h > -1e9 {
                    raw_water = Some(h);
                }
            }
            b"XCLC" if data.len() >= 8 => {
                let gx = i32_le(&data[0..4]);
                let gy = i32_le(&data[4..8]);
                grid = Some((gx, gy));
            }
            b"XCLL" if data.len() >= 20 => {
                let amb = [
                    data[0] as f32 / 255.0,
                    data[1] as f32 / 255.0,
                    data[2] as f32 / 255.0,
                ];
                let dir = [
                    data[4] as f32 / 255.0,
                    data[5] as f32 / 255.0,
                    data[6] as f32 / 255.0,
                ];
                let fog = [
                    data[8] as f32 / 255.0,
                    data[9] as f32 / 255.0,
                    data[10] as f32 / 255.0,
                ];
                let fog_near = f32_le(&data[12..16]);
                let fog_far = f32_le(&data[16..20]);
                lighting = Some(CellLighting {
                    ambient: amb,
                    directional: dir,
                    fog_color: fog,
                    fog_near,
                    fog_far,
                });
            }
            _ => {}
        }
    }

    let water_height = if (flags & 0x02) != 0 {
        raw_water
    } else {
        None
    };

    CellMeta {
        form_id,
        edid,
        full_name,
        is_interior,
        flags,
        water_height,
        grid,
        lighting,
        world_form_id,
        child_grup: None,
        owner_id,
        owner_rank,
    }
}

fn parse_base_objects_buf(buf: &[u8], out: &mut HashMap<u32, BaseObject>) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_base_objects_buf(&buf[pos + 24..pos + size], out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut full_name = String::new();
            let mut model = None;
            let mut ground_model = None;
            let mut alt_textures = Vec::new();
            let mut open_sound_id = None;
            let mut close_sound_id = None;
            let mut script_id = None;
            let mut furn_marker_flags = 0u32;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                    b"SCRI" if sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            script_id = Some(id);
                        }
                    }
                    b"MNAM" if &sig == b"FURN" && sub_data.len() >= 4 => {
                        furn_marker_flags = u32_le(&sub_data[0..4]);
                    }
                    b"MODL" if model.is_none() => {
                        let m = read_cstr(sub_data);
                        if !m.is_empty() {
                            model = Some(ensure_meshes_prefix(&m));
                        }
                    }
                    b"MOD2" if &sig == b"ARMO" && ground_model.is_none() => {
                        let m = read_cstr(sub_data);
                        if !m.is_empty() {
                            ground_model = Some(ensure_meshes_prefix(&m));
                        }
                    }
                    b"MODS" => {
                        parse_mods_subrecord(sub_data, &mut alt_textures);
                    }
                    b"SNAM" if (&sig == b"DOOR" || &sig == b"CONT") && sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            open_sound_id = Some(id);
                        }
                    }
                    b"ANAM" if &sig == b"DOOR" && sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            close_sound_id = Some(id);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(gm) = ground_model {
                model = Some(gm);
            }
            out.insert(
                form_id,
                BaseObject {
                    form_id,
                    sig,
                    edid,
                    full_name,
                    model,
                    alt_textures,
                    open_sound_id,
                    close_sound_id,
                    script_id,
                    furn_marker_flags,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_sounds_buf(buf: &[u8], out: &mut HashMap<u32, SoundRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"SOUN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut filename = String::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        filename = ensure_sound_prefix(&s);
                    }
                }
                _ => {}
            }
        }
        if !filename.is_empty() {
            out.insert(
                form_id,
                SoundRecord {
                    form_id,
                    edid,
                    filename,
                },
            );
        }
        Ok(())
    })
}

fn parse_lights_buf(buf: &[u8], out: &mut HashMap<u32, LightRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LIGH" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut radius = 0.0f32;
        let mut color = [1.0f32, 0.9, 0.75];
        let mut lflags = 0u32;
        let mut falloff = 1.0f32;
        let mut fade = 1.0f32;
        let mut has_data = false;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 16 => {
                    has_data = true;
                    radius = u32_le(&sub_data[4..8]) as f32;
                    color = [
                        sub_data[8] as f32 / 255.0,
                        sub_data[9] as f32 / 255.0,
                        sub_data[10] as f32 / 255.0,
                    ];
                    lflags = u32_le(&sub_data[12..16]);
                    if sub_data.len() >= 20 {
                        let f = f32_le(&sub_data[16..20]);
                        if f.is_finite() && f > 0.0 {
                            falloff = f;
                        }
                    }
                }
                b"FNAM" if sub_data.len() >= 4 => {
                    let f = f32_le(&sub_data[0..4]);
                    if f.is_finite() && f > 0.0 {
                        fade = f;
                    }
                }
                _ => {}
            }
        }
        if has_data {
            out.insert(
                form_id,
                LightRecord {
                    form_id,
                    edid,
                    radius,
                    color,
                    flags: lflags,
                    falloff,
                    fade,
                },
            );
        }
        Ok(())
    })
}

fn parse_npcs_buf(buf: &[u8], out: &mut HashMap<u32, NpcRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"NPC_" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut is_female = false;
        let mut level = 1i16;
        let mut base_health = 50i32;
        let mut aggression = 0u8;
        let mut services = 0u32;
        let mut race_id = None;
        let mut voice_type_id = None;
        let mut template_id = None;
        let mut hair_id = None;
        let mut hair_color = None;
        let mut eyes_id = None;
        let mut head_parts = Vec::new();
        let mut skeleton_model = None;
        let mut inventory = Vec::new();
        let mut item_counts = Vec::new();
        let mut factions = Vec::new();
        let mut packages = Vec::new();
        let mut script_id = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"SCRI" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        script_id = Some(id);
                    }
                }
                b"ACBS" if sub_data.len() >= 4 => {
                    is_female = (u32_le(&sub_data[0..4]) & 0x0001) != 0;
                    if sub_data.len() >= 10 {
                        level = i16::from_le_bytes([sub_data[8], sub_data[9]]);
                    }
                }
                b"DATA" if sub_data.len() >= 4 => {
                    let h = i32_le(&sub_data[0..4]);
                    if h > 0 {
                        base_health = h;
                    }
                }
                b"AIDT" if !sub_data.is_empty() => {
                    aggression = sub_data[0];
                    if sub_data.len() >= 12 {
                        services = u32_le(&sub_data[8..12]);
                    }
                }
                b"RNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        race_id = Some(id);
                    }
                }
                b"VTCK" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        voice_type_id = Some(id);
                    }
                }
                b"TPLT" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        template_id = Some(id);
                    }
                }
                b"HNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        hair_id = Some(id);
                    }
                }
                b"HCLR" if sub_data.len() >= 3 => {
                    hair_color = Some([sub_data[0], sub_data[1], sub_data[2]]);
                }
                b"ENAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        eyes_id = Some(id);
                    }
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        head_parts.push(id);
                    }
                }
                b"MODL" if skeleton_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        skeleton_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"CNTO" if sub_data.len() >= 4 => {
                    let item_id = u32_le(&sub_data[0..4]);
                    let count = if sub_data.len() >= 8 {
                        i32_le(&sub_data[4..8]).max(1)
                    } else {
                        1
                    };
                    if item_id != 0 {
                        inventory.push(item_id);
                        item_counts.push((item_id, count));
                    }
                }
                b"SNAM" if sub_data.len() >= 5 => {
                    let fid = u32_le(&sub_data[0..4]);
                    let rank = sub_data[4] as i8;
                    if fid != 0 {
                        factions.push((fid, rank));
                    }
                }
                b"PKID" if sub_data.len() >= 4 => {
                    let pid = u32_le(&sub_data[0..4]);
                    if pid != 0 {
                        packages.push(pid);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            NpcRecord {
                form_id,
                edid,
                full_name,
                is_female,
                level,
                base_health,
                aggression,
                services,
                race_id,
                voice_type_id,
                template_id,
                hair_id,
                hair_color,
                eyes_id,
                head_parts,
                skeleton_model,
                inventory,
                item_counts,
                factions,
                packages,
                script_id,
            },
        );
        Ok(())
    })
}

fn parse_creatures_buf(buf: &[u8], out: &mut HashMap<u32, CreaRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CREA" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut skeleton_model = None;
        let mut model_parts = Vec::new();
        let mut voice_type_id = None;
        let mut template_id = None;
        let mut base_scale = 1.0f32;
        let mut level = 1i16;
        let mut health = 0u16;
        let mut attack_damage = 0i16;
        let mut aggression = 0u8;
        let mut inventory = Vec::new();
        let mut factions = Vec::new();
        let mut packages = Vec::new();
        let mut script_id = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"SCRI" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        script_id = Some(id);
                    }
                }
                b"MODL" if skeleton_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        skeleton_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"NIFZ" => {
                    for part in sub_data.split(|&b| b == 0) {
                        if !part.is_empty() {
                            model_parts.push(String::from_utf8_lossy(part).into_owned());
                        }
                    }
                }
                b"VTCK" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        voice_type_id = Some(id);
                    }
                }
                b"TPLT" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        template_id = Some(id);
                    }
                }
                b"BNAM" if sub_data.len() >= 4 => {
                    let sc = f32_le(&sub_data[0..4]);
                    if sc.is_finite() && sc > 0.05 && sc < 20.0 {
                        base_scale = sc;
                    }
                }
                b"ACBS" if sub_data.len() >= 10 => {
                    level = i16::from_le_bytes([sub_data[8], sub_data[9]]);
                }
                b"DATA" if sub_data.len() >= 10 => {
                    health = u16::from_le_bytes([sub_data[4], sub_data[5]]);
                    attack_damage = i16::from_le_bytes([sub_data[8], sub_data[9]]);
                }
                b"AIDT" if !sub_data.is_empty() => {
                    aggression = sub_data[0];
                }
                b"CNTO" if sub_data.len() >= 8 => {
                    let item_id = u32_le(&sub_data[0..4]);
                    let count = i32_le(&sub_data[4..8]).max(1);
                    if item_id != 0 {
                        inventory.push((item_id, count));
                    }
                }
                b"SNAM" if sub_data.len() >= 5 => {
                    let fid = u32_le(&sub_data[0..4]);
                    let rank = sub_data[4] as i8;
                    if fid != 0 {
                        factions.push((fid, rank));
                    }
                }
                b"PKID" if sub_data.len() >= 4 => {
                    let pid = u32_le(&sub_data[0..4]);
                    if pid != 0 {
                        packages.push(pid);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CreaRecord {
                form_id,
                edid,
                full_name,
                skeleton_model,
                model_parts,
                voice_type_id,
                template_id,
                base_scale,
                level,
                health,
                attack_damage,
                aggression,
                inventory,
                factions,
                packages,
                script_id,
            },
        );
        Ok(())
    })
}

fn parse_races_buf(buf: &[u8], out: &mut HashMap<u32, RaceRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"RACE" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut male = RaceGenderParts::default();
        let mut female = RaceGenderParts::default();
        // section: 0=none, 1=NAM0 (head), 2=NAM1 (body)
        let mut section = 0u8;
        let mut is_female = false;
        let mut cur_indx = u32::MAX;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"NAM0" => {
                    section = 1;
                    cur_indx = u32::MAX;
                }
                b"NAM1" => {
                    section = 2;
                    cur_indx = u32::MAX;
                }
                b"MNAM" => {
                    is_female = false;
                    cur_indx = u32::MAX;
                }
                b"FNAM" => {
                    is_female = true;
                    cur_indx = u32::MAX;
                }
                b"INDX" if sub_data.len() >= 4 => {
                    cur_indx = u32_le(&sub_data[0..4]);
                }
                b"MODL" => {
                    let s = read_cstr(sub_data);
                    if s.is_empty() || !s.to_ascii_lowercase().ends_with(".nif") {
                        continue;
                    }
                    let path = ensure_meshes_prefix(&s);
                    let target = if is_female { &mut female } else { &mut male };
                    match (section, cur_indx) {
                        (1, 0) => target.head_model = Some(path),
                        (1, 6) => target.eye_left_model = Some(path),
                        (1, 7) => target.eye_right_model = Some(path),
                        (2, 0) => target.upper_body_model = Some(path),
                        (2, 1) => target.left_hand_model = Some(path),
                        (2, 2) => target.right_hand_model = Some(path),
                        _ => {}
                    }
                }
                b"ICON" => {
                    let s = read_cstr(sub_data);
                    if s.is_empty() || !s.to_ascii_lowercase().ends_with(".dds") {
                        continue;
                    }
                    let path = ensure_textures_prefix(&s);
                    let target = if is_female { &mut female } else { &mut male };
                    match (section, cur_indx) {
                        (1, 0) => target.head_tex = Some(path),
                        (2, 0) => target.upper_body_tex = Some(path),
                        (2, 1) | (2, 2) => {
                            if target.hand_tex.is_none() {
                                target.hand_tex = Some(path);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            RaceRecord {
                form_id,
                edid,
                male,
                female,
            },
        );
        Ok(())
    })
}

fn parse_armors_buf(buf: &[u8], out: &mut HashMap<u32, ArmorRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if (&sig != b"ARMO" && &sig != b"ARMA") || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut biped_flags = 0u32;
        let mut male_model = None;
        let mut female_model = None;
        let mut world_model = None;
        let mut male_alt_textures = Vec::new();
        let mut female_alt_textures = Vec::new();
        let mut value = 0i32;
        let mut health = 100i32;
        let mut weight = 0.0f32;
        let mut ar = 0i16;
        let mut dt = 0.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"BMDT" if sub_data.len() >= 4 => biped_flags = u32_le(&sub_data[0..4]),
                b"MODL" if male_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        male_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"MOD2" if world_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        world_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"MOD3" if female_model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        female_model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"MODS" => parse_mods_subrecord(sub_data, &mut male_alt_textures),
                b"MO3S" => parse_mods_subrecord(sub_data, &mut female_alt_textures),
                b"DATA" if sub_data.len() >= 12 => {
                    value = i32_le(&sub_data[0..4]);
                    health = i32_le(&sub_data[4..8]);
                    let w = f32_le(&sub_data[8..12]);
                    if w.is_finite() && w >= 0.0 {
                        weight = w;
                    }
                }
                b"DNAM" if sub_data.len() >= 2 => {
                    ar = i16::from_le_bytes([sub_data[0], sub_data[1]]);
                    if sub_data.len() >= 8 {
                        let d = f32_le(&sub_data[4..8]);
                        if d.is_finite() && d >= 0.0 {
                            dt = d;
                        }
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ArmorRecord {
                form_id,
                edid,
                full_name,
                biped_flags,
                male_model,
                female_model,
                world_model,
                male_alt_textures,
                female_alt_textures,
                value,
                health,
                weight,
                ar,
                dt,
            },
        );
        Ok(())
    })
}

fn parse_weapons_buf(buf: &[u8], out: &mut HashMap<u32, WeaponRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"WEAP" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut model = None;
        let mut ammo_id = None;
        let mut value = 0i32;
        let mut health = 100i32;
        let mut weight = 0.0f32;
        let mut base_damage = 10u16;
        let mut clip_size = 0u8;
        let mut anim_type = 3u32;
        let mut anim_mult = 1.0f32;
        let mut reach = 1.0f32;
        let mut min_spread = 0.5f32;
        let mut spread = 1.0f32;
        let mut snam_sound = None;
        let mut xnam_sound = None;
        let mut dry_fire_sound_id = None;
        let mut equip_sound_id = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"NAM0" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        ammo_id = Some(id);
                    }
                }
                b"DATA" if sub_data.len() >= 15 => {
                    value = i32_le(&sub_data[0..4]);
                    health = i32_le(&sub_data[4..8]);
                    let w = f32_le(&sub_data[8..12]);
                    if w.is_finite() && w >= 0.0 {
                        weight = w;
                    }
                    base_damage = u16::from_le_bytes([sub_data[12], sub_data[13]]);
                    clip_size = sub_data[14];
                }
                b"DNAM" if sub_data.len() >= 24 => {
                    anim_type = u32_le(&sub_data[0..4]);
                    let am = f32_le(&sub_data[4..8]);
                    if am.is_finite() && am > 0.05 {
                        anim_mult = am;
                    }
                    let rc = f32_le(&sub_data[8..12]);
                    if rc.is_finite() && rc >= 0.0 {
                        reach = rc;
                    }
                    let ms = f32_le(&sub_data[16..20]);
                    if ms.is_finite() {
                        min_spread = ms;
                    }
                    let sp = f32_le(&sub_data[20..24]);
                    if sp.is_finite() {
                        spread = sp;
                    }
                }
                b"XNAM" if sub_data.len() >= 4 && xnam_sound.is_none() => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        xnam_sound = Some(id);
                    }
                }
                b"SNAM" if sub_data.len() >= 4 && snam_sound.is_none() => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        snam_sound = Some(id);
                    }
                }
                b"TNAM" if sub_data.len() >= 4 && dry_fire_sound_id.is_none() => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        dry_fire_sound_id = Some(id);
                    }
                }
                b"NAM9" if sub_data.len() >= 4 && equip_sound_id.is_none() => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        equip_sound_id = Some(id);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            WeaponRecord {
                form_id,
                edid,
                full_name,
                model,
                ammo_id,
                value,
                health,
                weight,
                base_damage,
                clip_size,
                anim_type,
                anim_mult,
                reach,
                min_spread,
                spread,
                fire_sound_id: xnam_sound.or(snam_sound),
                dry_fire_sound_id,
                equip_sound_id,
            },
        );
        Ok(())
    })
}

fn parse_alchs_buf(buf: &[u8], out: &mut HashMap<u32, AlchRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"ALCH" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut model = None;
        let mut weight = 0.0f32;
        let mut value = 0i32;
        let mut cur_efid = 0u32;
        let mut max_heal_hp = 0.0f32;
        let mut rad_delta = 0.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"DATA" if sub_data.len() >= 4 => {
                    let w = f32_le(&sub_data[0..4]);
                    if w.is_finite() && w >= 0.0 {
                        weight = w;
                    }
                }
                b"ENIT" if sub_data.len() >= 4 => {
                    value = i32_le(&sub_data[0..4]);
                }
                b"EFID" if sub_data.len() >= 4 => {
                    cur_efid = u32_le(&sub_data[0..4]);
                }
                b"EFIT" if sub_data.len() >= 20 => {
                    let mag = u32_le(&sub_data[0..4]);
                    let dur = u32_le(&sub_data[8..12]);
                    let actor_val = i32_le(&sub_data[16..20]);
                    let total = (mag as f32) * (dur.max(1) as f32);
                    // ActorValue 16 = Health; MGEF 0x0000014e = RestoreHealth; 0x0009fe63 = Stimpak
                    if actor_val == 16 || cur_efid == 0x0000_014e || cur_efid == 0x0009_fe63 {
                        if total > max_heal_hp {
                            max_heal_hp = total;
                        }
                    } else if actor_val == 54 {
                        // Radiation (negative for RadAway, positive for irradiated food)
                        if cur_efid == 0x0001_517a {
                            rad_delta = -total.max(rad_delta.abs());
                        } else if rad_delta >= 0.0 {
                            rad_delta = rad_delta.max(total);
                        }
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            AlchRecord {
                form_id,
                edid,
                full_name,
                model,
                weight,
                value,
                heal_hp: max_heal_hp,
                rad_delta,
            },
        );
        Ok(())
    })
}

fn parse_ammos_buf(buf: &[u8], out: &mut HashMap<u32, AmmoRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"AMMO" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut short_name = String::new();
        let mut model = None;
        let mut speed = 1.0f32;
        let mut aflags = 0u8;
        let mut value = 1i32;
        let mut clip_rounds = 1u8;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"ONAM" if short_name.is_empty() => short_name = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"DATA" if sub_data.len() >= 13 => {
                    speed = f32_le(&sub_data[0..4]);
                    aflags = sub_data[4];
                    value = i32_le(&sub_data[8..12]);
                    clip_rounds = sub_data[12];
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            AmmoRecord {
                form_id,
                edid,
                full_name,
                short_name,
                model,
                speed,
                flags: aflags,
                value,
                clip_rounds,
            },
        );
        Ok(())
    })
}

fn parse_miscs_buf(buf: &[u8], out: &mut HashMap<u32, MiscRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"MISC" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut model = None;
        let mut value = 0i32;
        let mut weight = 0.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"DATA" if sub_data.len() >= 8 => {
                    value = i32_le(&sub_data[0..4]);
                    let w = f32_le(&sub_data[4..8]);
                    if w.is_finite() && w >= 0.0 {
                        weight = w;
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            MiscRecord {
                form_id,
                edid,
                full_name,
                model,
                value,
                weight,
            },
        );
        Ok(())
    })
}

fn parse_containers_buf(buf: &[u8], out: &mut HashMap<u32, ContRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CONT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut model = None;
        let mut items = Vec::new();
        let mut open_sound_id = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"CNTO" if sub_data.len() >= 8 => {
                    let item_id = u32_le(&sub_data[0..4]);
                    let count = i32_le(&sub_data[4..8]).max(1);
                    if item_id != 0 {
                        items.push((item_id, count));
                    }
                }
                b"SNAM" if sub_data.len() >= 4 && open_sound_id.is_none() => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        open_sound_id = Some(id);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ContRecord {
                form_id,
                edid,
                full_name,
                model,
                items,
                open_sound_id,
            },
        );
        Ok(())
    })
}

fn parse_form_lists_buf(buf: &[u8], out: &mut HashMap<u32, FormListRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"FLST" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut entries = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"LNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        entries.push(id);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            FormListRecord {
                form_id,
                edid,
                entries,
            },
        );
        Ok(())
    })
}

fn parse_leveled_creatures_buf(
    buf: &[u8],
    out: &mut HashMap<u32, LeveledCreatureRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LVLC" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut entries = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"LVLO" if sub_data.len() >= 8 => {
                    let id = u32_le(&sub_data[4..8]);
                    if id != 0 {
                        entries.push(id);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            LeveledCreatureRecord {
                form_id,
                edid,
                entries,
            },
        );
        Ok(())
    })
}

fn parse_quests_buf(buf: &[u8], out: &mut HashMap<u32, QuestRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"QUST" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut script_id = None;
        let mut stages: Vec<QuestStage> = Vec::new();
        let mut objectives: Vec<QuestObjective> = Vec::new();
        let mut cur_stage_idx: Option<usize> = None;
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();
        let mut cur_obj_idx: Option<usize> = None;

        let flush_stage_script = |stages: &mut [QuestStage],
                                  cur_stage_idx: Option<usize>,
                                  cur_scda: &mut Option<Vec<u8>>,
                                  cur_scro: &mut Vec<u32>| {
            if let Some(bytecode) = cur_scda.take() {
                if !bytecode.is_empty() {
                    if let Some(si) = cur_stage_idx {
                        stages[si].result_scripts.push(CompiledScript {
                            bytecode,
                            refs: std::mem::take(cur_scro),
                        });
                        return;
                    }
                }
            }
            cur_scro.clear();
        };

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"SCRI" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        script_id = Some(id);
                    }
                }
                b"INDX" if sub_data.len() >= 2 => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                    let idx = i16::from_le_bytes([sub_data[0], sub_data[1]]);
                    if let Some(existing) = stages.iter().position(|s| s.index == idx) {
                        cur_stage_idx = Some(existing);
                    } else {
                        stages.push(QuestStage {
                            index: idx,
                            log_entry: String::new(),
                            result_scripts: Vec::new(),
                        });
                        cur_stage_idx = Some(stages.len() - 1);
                    }
                }
                b"CNAM" => {
                    if let Some(si) = cur_stage_idx {
                        let txt = read_cstr(sub_data);
                        if !txt.is_empty() && stages[si].log_entry.is_empty() {
                            stages[si].log_entry = txt;
                        }
                    }
                }
                b"SCHR" | b"NEXT" => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                }
                b"SCDA" if !sub_data.is_empty() && cur_stage_idx.is_some() => {
                    cur_scda = Some(sub_data.to_vec());
                }
                b"SCRO" if sub_data.len() >= 4 && cur_stage_idx.is_some() => {
                    cur_scro.push(u32_le(&sub_data[0..4]));
                }
                b"QOBJ" if sub_data.len() >= 4 => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                    cur_stage_idx = None;
                    let idx = i32_le(&sub_data[0..4]);
                    objectives.push(QuestObjective {
                        index: idx,
                        text: String::new(),
                        target_refs: Vec::new(),
                    });
                    cur_obj_idx = Some(objectives.len() - 1);
                }
                b"NNAM" => {
                    if let Some(oi) = cur_obj_idx {
                        let txt = read_cstr(sub_data);
                        if !txt.is_empty() {
                            objectives[oi].text = txt;
                        }
                    }
                }
                b"QSTA" if sub_data.len() >= 4 => {
                    if let Some(oi) = cur_obj_idx {
                        let target_ref = u32_le(&sub_data[0..4]);
                        if target_ref != 0 && !objectives[oi].target_refs.contains(&target_ref) {
                            objectives[oi].target_refs.push(target_ref);
                        }
                    }
                }
                _ => {}
            }
        }
        flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
        objectives.retain(|o| !o.text.is_empty() || !o.target_refs.is_empty());
        objectives.sort_by_key(|o| o.index);
        stages.sort_by_key(|s| s.index);
        out.insert(
            form_id,
            QuestRecord {
                form_id,
                edid,
                full_name,
                script_id,
                stages,
                objectives,
            },
        );
        Ok(())
    })
}

fn parse_dialogue_buf(buf: &[u8]) -> Result<DialogueDatabase> {
    let mut db = DialogueDatabase::default();
    let mut pos = 0usize;
    let mut current_dial_id: Option<u32> = None;

    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            let gtype = u32_le(&buf[pos + 12..pos + 16]);
            if gtype == 7 {
                let dial_id = current_dial_id.unwrap_or_else(|| u32_le(&buf[pos + 8..pos + 12]));
                parse_topic_info_children(&buf[pos + 24..pos + size], dial_id, &mut db)?;
            }
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"DIAL" && (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut full_name = String::new();
            let mut dialogue_type = 0u8;
            let mut dflags = 0u8;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                    b"DATA" if !sub_data.is_empty() => {
                        dialogue_type = sub_data[0];
                        if sub_data.len() >= 2 {
                            dflags = sub_data[1];
                        }
                    }
                    _ => {}
                }
            }
            db.topics.insert(
                form_id,
                DialogueTopic {
                    form_id,
                    edid,
                    full_name,
                    dialogue_type,
                    flags: dflags,
                },
            );
            current_dial_id = Some(form_id);
        }
        pos += 24 + size;
    }

    Ok(db)
}

fn parse_topic_info_children(
    buf: &[u8],
    dial_id: u32,
    db: &mut DialogueDatabase,
) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"INFO" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut quest_id = 0u32;
        let mut prompt_override = None;
        let mut responses = Vec::new();
        let mut response_numbers = Vec::new();
        let mut pending_resp_num: Option<u8> = None;
        let mut conditions = Vec::new();
        let mut linked_topics = Vec::new();
        let mut speaker_ids = Vec::new();
        let mut speaker_override = None;
        let mut result_scripts: Vec<CompiledScript> = Vec::new();
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"QSTI" if sub_data.len() >= 4 => {
                    quest_id = u32_le(&sub_data[0..4]);
                }
                b"RNAM" if prompt_override.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        prompt_override = Some(s);
                    }
                }
                b"TRDT" if sub_data.len() >= 13 => {
                    let rn = sub_data[12];
                    if rn > 0 {
                        pending_resp_num = Some(rn);
                    }
                }
                b"NAM1" => {
                    let s = read_cstr(sub_data);
                    let rnum = pending_resp_num
                        .take()
                        .unwrap_or((responses.len() + 1).min(255) as u8);
                    if !s.is_empty() {
                        responses.push(s);
                        response_numbers.push(rnum);
                    }
                }
                b"TCLT" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        linked_topics.push(id);
                    }
                }
                b"NAME" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        speaker_override = Some(id);
                    }
                }
                b"SCHR" | b"NEXT" => {
                    if let Some(bytecode) = cur_scda.take() {
                        if !bytecode.is_empty() {
                            result_scripts.push(CompiledScript {
                                bytecode,
                                refs: std::mem::take(&mut cur_scro),
                            });
                        } else {
                            cur_scro.clear();
                        }
                    } else {
                        cur_scro.clear();
                    }
                }
                b"SCDA" if !sub_data.is_empty() => {
                    cur_scda = Some(sub_data.to_vec());
                }
                b"SCRO" if sub_data.len() >= 4 => {
                    cur_scro.push(u32_le(&sub_data[0..4]));
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    let operator = sub_data[0];
                    let comp_val = f32_le(&sub_data[4..8]);
                    let func_id = u16::from_le_bytes([sub_data[8], sub_data[9]]);
                    let param1 = u32_le(&sub_data[12..16]);
                    let param2 = u32_le(&sub_data[16..20]);
                    let run_on = if sub_data.len() >= 24 {
                        u32_le(&sub_data[20..24])
                    } else {
                        0
                    };
                    let cond = Condition {
                        operator,
                        comp_val,
                        func_id,
                        param1,
                        param2,
                        run_on,
                    };
                    if func_id == CTDA_GET_IS_ID
                        && cond.cmp_op() == 0
                        && (comp_val - 1.0).abs() < 0.01
                        && param1 != 0
                        && !speaker_ids.contains(&param1)
                    {
                        speaker_ids.push(param1);
                    }
                    conditions.push(cond);
                }
                _ => {}
            }
        }
        if let Some(bytecode) = cur_scda.take() {
            if !bytecode.is_empty() {
                result_scripts.push(CompiledScript {
                    bytecode,
                    refs: cur_scro,
                });
            }
        }

        if responses.is_empty() {
            return Ok(());
        }
        if let Some(ov) = speaker_override {
            if !speaker_ids.contains(&ov) {
                speaker_ids.push(ov);
            }
        }
        let primary_speaker = speaker_ids.first().copied();
        let idx = db.infos.len();
        db.infos.push(DialogueInfo {
            form_id,
            dial_id,
            quest_id,
            prompt_override,
            responses,
            response_numbers,
            conditions,
            linked_topics,
            speaker_id: primary_speaker,
            result_scripts,
        });
        db.topic_infos.entry(dial_id).or_default().push(idx);
        for spk in speaker_ids {
            db.speaker_infos.entry(spk).or_default().push(idx);
        }
        Ok(())
    })
}

fn parse_voice_types_buf(buf: &[u8], out: &mut HashMap<u32, String>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"VTYP" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            if &sub_sig == b"EDID" {
                let edid = read_cstr(sub_data);
                if !edid.is_empty() {
                    out.insert(form_id, edid);
                }
                break;
            }
        }
        Ok(())
    })
}

fn parse_factions_buf(buf: &[u8], out: &mut HashMap<u32, String>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"FACT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            if &sub_sig == b"EDID" {
                let edid = read_cstr(sub_data);
                if !edid.is_empty() {
                    out.insert(form_id, edid);
                }
                break;
            }
        }
        Ok(())
    })
}

fn parse_terminals_buf(buf: &[u8], out: &mut HashMap<u32, TerminalRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"TERM" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut desc = String::new();
        let mut difficulty = 0u8;
        let mut tflags = 0u8;
        let mut items: Vec<TerminalMenuItem> = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"DESC" => desc = read_cstr(sub_data),
                b"DNAM" if !sub_data.is_empty() => {
                    difficulty = sub_data[0];
                    if sub_data.len() >= 2 {
                        tflags = sub_data[1];
                    }
                }
                b"ITXT" => {
                    let label = read_cstr(sub_data);
                    items.push(TerminalMenuItem {
                        label,
                        result_text: String::new(),
                        note_id: None,
                    });
                }
                b"RNAM" => {
                    if let Some(last) = items.last_mut() {
                        last.result_text = read_cstr(sub_data);
                    }
                }
                b"TNAM" if sub_data.len() >= 4 => {
                    if let Some(last) = items.last_mut() {
                        let nid = u32_le(&sub_data[0..4]);
                        if nid != 0 {
                            last.note_id = Some(nid);
                        }
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            TerminalRecord {
                form_id,
                edid,
                full_name,
                desc,
                difficulty,
                flags: tflags,
                items,
            },
        );
        Ok(())
    })
}

fn parse_globals_buf(buf: &[u8], out: &mut HashMap<u32, GlobalRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"GLOB" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut value_type = b'f';
        let mut value = 0.0f32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" if !sub_data.is_empty() => value_type = sub_data[0],
                b"FLTV" if sub_data.len() >= 4 => {
                    let v = f32_le(&sub_data[0..4]);
                    if v.is_finite() {
                        value = v;
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            GlobalRecord {
                form_id,
                edid,
                value_type,
                value,
            },
        );
        Ok(())
    })
}

fn parse_scripts_buf(buf: &[u8], out: &mut HashMap<u32, ScriptRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"SCPT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut ref_count = 0u32;
        let mut compiled_size = 0u32;
        let mut var_count = 0u32;
        let mut script_type = 0u32;
        let mut bytecode = Vec::new();
        let mut vars = Vec::new();
        let mut pending_var: Option<(u32, u8)> = None;
        let mut refs = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"SCHR" if sub_data.len() >= 20 => {
                    ref_count = u32_le(&sub_data[4..8]);
                    compiled_size = u32_le(&sub_data[8..12]);
                    var_count = u32_le(&sub_data[12..16]);
                    script_type = u32_le(&sub_data[16..20]);
                }
                b"SCDA" => {
                    bytecode = sub_data.to_vec();
                }
                b"SLSD" if sub_data.len() >= 17 => {
                    let idx = u32_le(&sub_data[0..4]);
                    let vtype = sub_data[16];
                    pending_var = Some((idx, vtype));
                }
                b"SCVR" => {
                    let name = read_cstr(sub_data);
                    if let Some((index, var_type)) = pending_var.take() {
                        vars.push(ScriptVar {
                            index,
                            var_type,
                            name,
                        });
                    }
                }
                b"SCRO" if sub_data.len() >= 4 => {
                    refs.push(u32_le(&sub_data[0..4]));
                }
                // Deliberately ignore SCTX (copyrighted script source text).
                _ => {}
            }
        }
        out.insert(
            form_id,
            ScriptRecord {
                form_id,
                edid,
                script_type,
                ref_count,
                compiled_size,
                var_count,
                bytecode,
                vars,
                refs,
            },
        );
        Ok(())
    })
}

fn parse_loading_screens_buf(buf: &[u8], out: &mut Vec<LoadingScreenRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LSCR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut icon = String::new();
        let mut desc = String::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"ICON" if icon.is_empty() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        icon = ensure_textures_prefix(&s);
                    }
                }
                b"DESC" if desc.is_empty() => {
                    desc = read_cstr(sub_data).trim().to_string();
                }
                _ => {}
            }
        }
        if !desc.is_empty() || !icon.is_empty() {
            out.push(LoadingScreenRecord {
                form_id,
                edid,
                icon,
                desc,
            });
        }
        Ok(())
    })
}

fn parse_packages_buf(buf: &[u8], out: &mut HashMap<u32, PackageRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"PACK" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut pk_flags = 0u32;
        let mut package_type = PACK_TYPE_SANDBOX;
        let mut schedule = PackageSchedule::default();
        let mut location: Option<PackageLocation> = None;
        let mut location_alt: Option<PackageLocation> = None;
        let mut target: Option<PackageTarget> = None;
        let mut conditions = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"PKDT" if sub_data.len() >= 5 => {
                    pk_flags = u32_le(&sub_data[0..4]);
                    package_type = sub_data[4];
                }
                b"PSDT" if sub_data.len() >= 5 => {
                    let month = sub_data[0] as i8;
                    let day_of_week = sub_data[1] as i8;
                    let date = sub_data[2];
                    let hour = sub_data[3] as i8;
                    let dur_raw = if sub_data.len() >= 8 {
                        i32_le(&sub_data[4..8])
                    } else {
                        sub_data[4] as i32
                    };
                    let duration = dur_raw.clamp(0, 255) as u8;
                    schedule = PackageSchedule {
                        month,
                        day_of_week,
                        date,
                        hour,
                        duration,
                    };
                }
                b"PLDT" if sub_data.len() >= 12 => {
                    location = Some(PackageLocation {
                        loc_type: i32_le(&sub_data[0..4]),
                        loc_id: u32_le(&sub_data[4..8]),
                        radius: i32_le(&sub_data[8..12]),
                    });
                }
                b"PLD2" if sub_data.len() >= 12 => {
                    location_alt = Some(PackageLocation {
                        loc_type: i32_le(&sub_data[0..4]),
                        loc_id: u32_le(&sub_data[4..8]),
                        radius: i32_le(&sub_data[8..12]),
                    });
                }
                b"PTDT" | b"PTD2" if sub_data.len() >= 12 && target.is_none() => {
                    target = Some(PackageTarget {
                        target_type: i32_le(&sub_data[0..4]),
                        target_id: u32_le(&sub_data[4..8]),
                        count_or_dist: i32_le(&sub_data[8..12]),
                    });
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    let operator = sub_data[0];
                    let comp_val = f32_le(&sub_data[4..8]);
                    let func_id = u16::from_le_bytes([sub_data[8], sub_data[9]]);
                    let param1 = u32_le(&sub_data[12..16]);
                    let param2 = u32_le(&sub_data[16..20]);
                    let run_on = if sub_data.len() >= 24 {
                        u32_le(&sub_data[20..24])
                    } else {
                        0
                    };
                    conditions.push(Condition {
                        operator,
                        comp_val,
                        func_id,
                        param1,
                        param2,
                        run_on,
                    });
                }
                _ => {}
            }
        }
        // If PLDT has loc_type 3/2 with no ref but PLD2 specifies a concrete ref (like SunnyMeetPlayer),
        // prefer concrete location when location is None.
        let final_loc = location.or(location_alt);
        out.insert(
            form_id,
            PackageRecord {
                form_id,
                edid,
                flags: pk_flags,
                package_type,
                schedule,
                location: final_loc,
                target,
                conditions,
            },
        );
        Ok(())
    })
}

fn parse_messages_buf(buf: &[u8], out: &mut HashMap<u32, MessageRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"MESG" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut title = String::new();
        let mut desc = String::new();
        let mut dnam_flags = 0u32;
        let mut buttons = Vec::new();
        let mut icon_id = None;
        let mut display_time = 0u32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if title.is_empty() => title = read_cstr(sub_data),
                b"DESC" if desc.is_empty() => desc = read_cstr(sub_data),
                b"DNAM" if sub_data.len() >= 4 => dnam_flags = u32_le(&sub_data[0..4]),
                b"DNAM" if !sub_data.is_empty() => dnam_flags = sub_data[0] as u32,
                b"INAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        icon_id = Some(id);
                    }
                }
                b"TNAM" if sub_data.len() >= 4 => display_time = u32_le(&sub_data[0..4]),
                b"ITXT" => {
                    let label = read_cstr(sub_data);
                    if !label.is_empty() {
                        buttons.push(label);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            MessageRecord {
                form_id,
                edid,
                title,
                desc,
                flags: dnam_flags,
                buttons,
                icon_id,
                display_time,
            },
        );
        Ok(())
    })
}

fn parse_reputations_buf(buf: &[u8], out: &mut HashMap<u32, ReputationRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"REPU" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut icon = String::new();
        let mut scale_val = 30.0f32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"ICON" if icon.is_empty() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        icon = ensure_textures_prefix(&s);
                    }
                }
                b"DATA" if sub_data.len() >= 4 => {
                    let v = f32_le(&sub_data[0..4]);
                    if v.is_finite() && v > 0.0 {
                        scale_val = v;
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ReputationRecord {
                form_id,
                edid,
                full_name,
                icon,
                positive_threshold: scale_val,
                negative_threshold: scale_val,
            },
        );
        Ok(())
    })
}

fn parse_hairs_buf(buf: &[u8], out: &mut HashMap<u32, HairRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"HAIR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut model = None;
        let mut texture = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"ICON" if texture.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        texture = Some(ensure_textures_prefix(&s));
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            HairRecord {
                form_id,
                edid,
                model,
                texture,
            },
        );
        Ok(())
    })
}

fn parse_head_parts_buf(buf: &[u8], out: &mut HashMap<u32, HeadPartRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"HDPT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut model = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" if model.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            HeadPartRecord {
                form_id,
                edid,
                model,
            },
        );
        Ok(())
    })
}

fn parse_eyes_buf(buf: &[u8], out: &mut HashMap<u32, EyesRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"EYES" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut texture = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"ICON" if texture.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        texture = Some(ensure_textures_prefix(&s));
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            EyesRecord {
                form_id,
                edid,
                texture,
            },
        );
        Ok(())
    })
}

fn parse_leveled_items_buf(buf: &[u8], out: &mut HashMap<u32, LeveledItemRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LVLI" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut entries = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            if &sub_sig == b"LVLO" && sub_data.len() >= 8 {
                let item_id = u32_le(&sub_data[4..8]);
                if item_id != 0 {
                    entries.push(item_id);
                }
            }
        }
        out.insert(form_id, LeveledItemRecord { form_id, entries });
        Ok(())
    })
}

fn walk_records<F>(buf: &[u8], mut f: F) -> Result<()>
where
    F: FnMut([u8; 4], u32, u32, &[u8]) -> Result<()>,
{
    fn inner<F>(buf: &[u8], f: &mut F) -> Result<()>
    where
        F: FnMut([u8; 4], u32, u32, &[u8]) -> Result<()>,
    {
        let mut pos = 0usize;
        while pos + 24 <= buf.len() {
            let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
            let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
            if &sig == b"GRUP" {
                if size < 24 || pos + size > buf.len() {
                    break;
                }
                inner(&buf[pos + 24..pos + size], f)?;
                pos += size;
                continue;
            }
            let flags = u32_le(&buf[pos + 8..pos + 12]);
            let form_id = u32_le(&buf[pos + 12..pos + 16]);
            if pos + 24 + size > buf.len() {
                break;
            }
            f(sig, flags, form_id, &buf[pos + 24..pos + 24 + size])?;
            pos += 24 + size;
        }
        Ok(())
    }
    inner(buf, &mut f)
}

fn parse_mods_subrecord(data: &[u8], out: &mut Vec<AltTexture>) {
    if data.len() < 4 {
        return;
    }
    let count = u32_le(&data[0..4]) as usize;
    let mut cur = 4usize;
    for _ in 0..count {
        if cur + 4 > data.len() {
            break;
        }
        let name_len = u32_le(&data[cur..cur + 4]) as usize;
        cur += 4;
        if cur + name_len + 8 > data.len() {
            break;
        }
        let node_name = String::from_utf8_lossy(&data[cur..cur + name_len])
            .trim_end_matches('\0')
            .to_string();
        cur += name_len;
        let txst_id = u32_le(&data[cur..cur + 4]);
        let index_3d = i32_le(&data[cur + 4..cur + 8]);
        cur += 8;
        out.push(AltTexture {
            node_name,
            txst_id,
            index_3d,
        });
    }
}

fn parse_txst_buf(buf: &[u8], out: &mut HashMap<u32, TextureSet>) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_txst_buf(&buf[pos + 24..pos + size], out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"TXST" && (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut diffuse = None;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"TX00" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            diffuse = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            out.insert(
                form_id,
                TextureSet {
                    form_id,
                    edid,
                    diffuse,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_ltex_buf(buf: &[u8], out: &mut HashMap<u32, LandTexture>) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_ltex_buf(&buf[pos + 24..pos + size], out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"LTEX" && (flags & REC_FLAG_DELETED) == 0 {
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut txst_id = None;
            let mut icon_fallback = None;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"TNAM" if sub_data.len() >= 4 => {
                        let id = u32_le(&sub_data[0..4]);
                        if id != 0 {
                            txst_id = Some(id);
                        }
                    }
                    b"ICON" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            icon_fallback = Some(s);
                        }
                    }
                    _ => {}
                }
            }
            out.insert(
                form_id,
                LandTexture {
                    form_id,
                    edid,
                    txst_id,
                    icon_fallback,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_cell_children_buf(
    buf: &[u8],
    out: &mut CellContents,
    xy_bounds: Option<(f32, f32, f32, f32)>,
) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_cell_children_buf(&buf[pos + 24..pos + size], out, xy_bounds)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if (flags & REC_FLAG_DELETED) == 0 {
            let init_disabled = (flags & REC_FLAG_INITIALLY_DISABLED) != 0;
            match &sig {
                b"REFR" => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    if let Some(refr) = parse_refr(form_id, &body) {
                        // Skip initially-disabled static clutter, but preserve initially-disabled
                        // `XPRM` trigger volumes (e.g. `GSJoeCobbTriggerRef`) for the ScriptDirector!
                        if init_disabled && refr.primitive.is_none() {
                            pos += 24 + size;
                            continue;
                        }
                        let in_bounds = match xy_bounds {
                            Some((min_x, max_x, min_y, max_y)) => {
                                refr.pos[0] >= min_x
                                    && refr.pos[0] <= max_x
                                    && refr.pos[1] >= min_y
                                    && refr.pos[1] <= max_y
                            }
                            None => true,
                        };
                        if in_bounds {
                            out.refrs.push(refr);
                        }
                    }
                }
                b"ACHR" | b"ACRE" => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    if let Some(actor) = parse_actor_ref(form_id, &sig == b"ACRE", &body) {
                        // Preserve named interior actors enabled post-clinic (TrudyRef & GSJoeCobbRef
                        // in GSProspectorSaloonInterior) while keeping anonymous initially-disabled
                        // post-takeover spawns hidden.
                        if init_disabled && (xy_bounds.is_some() || actor.edid.is_empty()) {
                            pos += 24 + size;
                            continue;
                        }
                        let in_bounds = match xy_bounds {
                            Some((min_x, max_x, min_y, max_y)) => {
                                actor.pos[0] >= min_x
                                    && actor.pos[0] <= max_x
                                    && actor.pos[1] >= min_y
                                    && actor.pos[1] <= max_y
                            }
                            None => true,
                        };
                        if in_bounds {
                            out.actors.push(actor);
                        }
                    }
                }
                b"LAND" if !init_disabled && xy_bounds.is_none() => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    out.land = Some(parse_land(form_id, &body));
                }
                b"NAVM" if !init_disabled && xy_bounds.is_none() => {
                    let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                    if let Some(navm) = parse_navm(form_id, &body) {
                        out.navmeshes.push(navm);
                    }
                }
                _ => {}
            }
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_refr(form_id: u32, body: &[u8]) -> Option<PlacedRef> {
    let mut edid = String::new();
    let mut base_id = None;
    let mut pos_rot = None;
    let mut scale = 1.0f32;
    let mut is_map_marker = false;
    let mut xtel = None;
    let mut lock = None;
    let mut owner_id = None;
    let mut owner_rank = None;
    let mut linked_ref_id = None;
    let mut patrol_idle_secs = None;
    let mut is_patrol_point = false;
    let mut patrol_idle_id = None;
    let mut enable_parent_id = None;
    let mut enable_parent_flags = 0u8;
    let mut primitive = None;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => base_id = Some(u32_le(&data[0..4])),
            b"DATA" if data.len() >= 24 => {
                pos_rot = Some((
                    [
                        f32_le(&data[0..4]),
                        f32_le(&data[4..8]),
                        f32_le(&data[8..12]),
                    ],
                    [
                        f32_le(&data[12..16]),
                        f32_le(&data[16..20]),
                        f32_le(&data[20..24]),
                    ],
                ));
            }
            b"XSCL" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s > 1e-4 {
                    scale = s;
                }
            }
            b"XMRK" => is_map_marker = true,
            b"XLOC" if !data.is_empty() => {
                let level = data[0];
                let key_form_id = if data.len() >= 8 {
                    let k = u32_le(&data[4..8]);
                    if k != 0 { Some(k) } else { None }
                } else {
                    None
                };
                let flags = if data.len() >= 9 { data[8] } else { 0 };
                lock = Some(LockData {
                    level,
                    key_form_id,
                    flags,
                });
            }
            b"XOWN" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    owner_id = Some(id);
                }
            }
            b"XRNK" if data.len() >= 4 => {
                owner_rank = Some(i32_le(&data[0..4]));
            }
            b"XLKR" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    linked_ref_id = Some(id);
                }
            }
            b"XPRD" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s >= 0.0 {
                    patrol_idle_secs = Some(s);
                }
            }
            b"XPPA" => {
                is_patrol_point = true;
            }
            b"INAM" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    patrol_idle_id = Some(id);
                }
            }
            b"XESP" if data.len() >= 5 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    enable_parent_id = Some(id);
                    enable_parent_flags = data[4];
                }
            }
            b"XPRM" if data.len() >= 32 => {
                let bx = f32_le(&data[0..4]);
                let by = f32_le(&data[4..8]);
                let bz = f32_le(&data[8..12]);
                let prim_type = u32_le(&data[28..32]);
                if bx.is_finite() && by.is_finite() && bz.is_finite() {
                    primitive = Some(PrimitiveBounds {
                        bounds: [bx.abs(), by.abs(), bz.abs()],
                        prim_type,
                    });
                }
            }
            b"XTEL" if data.len() >= 28 => {
                let dest_door_ref_id = u32_le(&data[0..4]);
                let dest_pos = [
                    f32_le(&data[4..8]),
                    f32_le(&data[8..12]),
                    f32_le(&data[12..16]),
                ];
                let dest_rot = [
                    f32_le(&data[16..20]),
                    f32_le(&data[20..24]),
                    f32_le(&data[24..28]),
                ];
                let flags = if data.len() >= 32 {
                    u32_le(&data[28..32])
                } else {
                    0
                };
                if dest_door_ref_id != 0
                    && dest_pos.iter().all(|v| v.is_finite())
                    && dest_rot.iter().all(|v| v.is_finite())
                {
                    xtel = Some(DoorTeleport {
                        dest_door_ref_id,
                        dest_pos,
                        dest_rot,
                        flags,
                    });
                }
            }
            _ => {}
        }
    }

    let base_id = base_id?;
    let (pos, rot) = pos_rot?;
    Some(PlacedRef {
        form_id,
        edid,
        base_id,
        pos,
        rot,
        scale,
        is_map_marker,
        xtel,
        lock,
        owner_id,
        owner_rank,
        linked_ref_id,
        patrol_idle_secs,
        is_patrol_point,
        patrol_idle_id,
        enable_parent_id,
        enable_parent_flags,
        primitive,
    })
}

fn parse_actor_ref(form_id: u32, is_creature: bool, body: &[u8]) -> Option<PlacedActor> {
    let mut edid = String::new();
    let mut base_id = None;
    let mut pos_rot = None;
    let mut scale = 1.0f32;
    let mut linked_ref_id = None;
    let mut patrol_idle_secs = None;
    let mut enable_parent_id = None;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => base_id = Some(u32_le(&data[0..4])),
            b"DATA" if data.len() >= 24 => {
                pos_rot = Some((
                    [
                        f32_le(&data[0..4]),
                        f32_le(&data[4..8]),
                        f32_le(&data[8..12]),
                    ],
                    [
                        f32_le(&data[12..16]),
                        f32_le(&data[16..20]),
                        f32_le(&data[20..24]),
                    ],
                ));
            }
            b"XSCL" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s > 0.05 && s < 20.0 {
                    scale = s;
                }
            }
            b"XLKR" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    linked_ref_id = Some(id);
                }
            }
            b"XPRD" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s >= 0.0 {
                    patrol_idle_secs = Some(s);
                }
            }
            b"XESP" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    enable_parent_id = Some(id);
                }
            }
            _ => {}
        }
    }

    let base_id = base_id?;
    let (pos, rot) = pos_rot?;
    Some(PlacedActor {
        form_id,
        is_creature,
        edid,
        base_id,
        pos,
        rot,
        scale,
        linked_ref_id,
        patrol_idle_secs,
        enable_parent_id,
    })
}

/// Parse a Bethesda `NAVM` record (supports both native Fallout 3/NV split `NVER`/`DATA`/`NVVX`/`NVTR`/`NVEX`
/// subrecords and monolithic `NVNM` format).
fn parse_navm(form_id: u32, body: &[u8]) -> Option<NavMeshRecord> {
    let mut version = 11u32;
    let mut cell_id = 0u32;
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<NavMeshTriangle> = Vec::new();
    let mut external_conns: Vec<NavMeshExtConn> = Vec::new();

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"NVER" if data.len() >= 4 => {
                version = u32_le(&data[0..4]);
            }
            b"DATA" if data.len() >= 12 => {
                cell_id = u32_le(&data[0..4]);
            }
            b"NVVX" => {
                vertices.reserve(data.len() / 12);
                for chunk in data.chunks_exact(12) {
                    let x = f32_le(&chunk[0..4]);
                    let y = f32_le(&chunk[4..8]);
                    let z = f32_le(&chunk[8..12]);
                    if x.is_finite() && y.is_finite() && z.is_finite() {
                        vertices.push([x, y, z]);
                    } else {
                        vertices.push([0.0, 0.0, 0.0]);
                    }
                }
            }
            b"NVTR" => {
                triangles.reserve(data.len() / 16);
                for chunk in data.chunks_exact(16) {
                    let v0 = u16::from_le_bytes([chunk[0], chunk[1]]);
                    let v1 = u16::from_le_bytes([chunk[2], chunk[3]]);
                    let v2 = u16::from_le_bytes([chunk[4], chunk[5]]);
                    let n0 = u16::from_le_bytes([chunk[6], chunk[7]]);
                    let n1 = u16::from_le_bytes([chunk[8], chunk[9]]);
                    let n2 = u16::from_le_bytes([chunk[10], chunk[11]]);
                    let flags = u32_le(&chunk[12..16]);
                    triangles.push(NavMeshTriangle {
                        verts: [v0, v1, v2],
                        neighbors: [n0, n1, n2],
                        flags,
                    });
                }
            }
            b"NVEX" => {
                external_conns.reserve(data.len() / 10);
                for chunk in data.chunks_exact(10) {
                    let flags = u32_le(&chunk[0..4]);
                    let target_navm_id = u32_le(&chunk[4..8]);
                    let target_tri = u16::from_le_bytes([chunk[8], chunk[9]]);
                    external_conns.push(NavMeshExtConn {
                        flags,
                        target_navm_id,
                        target_tri,
                    });
                }
            }
            b"NVNM" if data.len() >= 16 => {
                // Monolithic NVNM fallback: [version:u32][magic/unk:u32][world/cell:u32][cell_or_grid:u32][vcnt:u32][verts...][tcnt:u32][tris...]
                // Also handles compact [version:u32][cell_id:u32][vcnt:u32][verts...][tcnt:u32][tris...]
                let ver = u32_le(&data[0..4]);
                version = ver;
                let try_compact = |off: usize| -> Option<(u32, Vec<[f32; 3]>, Vec<NavMeshTriangle>)> {
                    if off + 8 > data.len() {
                        return None;
                    }
                    let cid = u32_le(&data[off..off + 4]);
                    let vcnt = u32_le(&data[off + 4..off + 8]) as usize;
                    let v_start = off + 8;
                    let v_end = v_start.checked_add(vcnt.checked_mul(12)?)?;
                    if v_end + 4 > data.len() {
                        return None;
                    }
                    let tcnt = u32_le(&data[v_end..v_end + 4]) as usize;
                    let t_start = v_end + 4;
                    let t_end = t_start.checked_add(tcnt.checked_mul(16)?)?;
                    if t_end > data.len() {
                        return None;
                    }
                    let mut vs = Vec::with_capacity(vcnt);
                    for c in data[v_start..v_end].chunks_exact(12) {
                        vs.push([f32_le(&c[0..4]), f32_le(&c[4..8]), f32_le(&c[8..12])]);
                    }
                    let mut ts = Vec::with_capacity(tcnt);
                    for c in data[t_start..t_end].chunks_exact(16) {
                        ts.push(NavMeshTriangle {
                            verts: [
                                u16::from_le_bytes([c[0], c[1]]),
                                u16::from_le_bytes([c[2], c[3]]),
                                u16::from_le_bytes([c[4], c[5]]),
                            ],
                            neighbors: [
                                u16::from_le_bytes([c[6], c[7]]),
                                u16::from_le_bytes([c[8], c[9]]),
                                u16::from_le_bytes([c[10], c[11]]),
                            ],
                            flags: u32_le(&c[12..16]),
                        });
                    }
                    Some((cid, vs, ts))
                };
                if let Some((cid, vs, ts)) = try_compact(4).or_else(|| try_compact(12)) {
                    cell_id = cid;
                    vertices = vs;
                    triangles = ts;
                }
            }
            _ => {}
        }
    }

    if vertices.is_empty() || triangles.is_empty() {
        return None;
    }
    Some(NavMeshRecord {
        form_id,
        version,
        cell_id,
        vertices,
        triangles,
        external_conns,
    })
}

fn parse_land(form_id: u32, body: &[u8]) -> LandData {
    let mut heights = None;
    let mut normals = None;
    let mut colors = None;
    let mut base_textures = Vec::new();
    let mut alpha_textures: Vec<LandLayer> = Vec::new();

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"VHGT" if data.len() >= 4 + 33 * 33 => {
                let base_offset = f32_le(&data[0..4]);
                let deltas = &data[4..4 + 33 * 33];
                let mut h = vec![0.0f32; 33 * 33];
                let mut row_acc = base_offset;
                for y in 0..33 {
                    row_acc += (deltas[y * 33] as i8) as f32;
                    h[y * 33] = row_acc * 8.0;
                    let mut col_acc = row_acc;
                    for x in 1..33 {
                        col_acc += (deltas[y * 33 + x] as i8) as f32;
                        h[y * 33 + x] = col_acc * 8.0;
                    }
                }
                heights = Some(h);
            }
            b"VNML" if data.len() >= 33 * 33 * 3 => {
                let mut n = Vec::with_capacity(33 * 33);
                for chunk in data[..33 * 33 * 3].chunks_exact(3) {
                    let nx = (chunk[0] as i8) as f32;
                    let ny = (chunk[1] as i8) as f32;
                    let nz = (chunk[2] as i8) as f32;
                    let len = (nx * nx + ny * ny + nz * nz).sqrt();
                    if len > 1e-4 {
                        n.push([nx / len, ny / len, nz / len]);
                    } else {
                        n.push([0.0, 0.0, 1.0]);
                    }
                }
                normals = Some(n);
            }
            b"VCLR" if data.len() >= 33 * 33 * 3 => {
                let mut c = Vec::with_capacity(33 * 33);
                for chunk in data[..33 * 33 * 3].chunks_exact(3) {
                    c.push([chunk[0], chunk[1], chunk[2]]);
                }
                colors = Some(c);
            }
            b"BTXT" if data.len() >= 8 => {
                base_textures.push(LandLayer {
                    ltex_id: u32_le(&data[0..4]),
                    quadrant: data[4],
                    layer: i16::from_le_bytes([data[6], data[7]]),
                    weights: Vec::new(),
                });
            }
            b"ATXT" if data.len() >= 8 => {
                alpha_textures.push(LandLayer {
                    ltex_id: u32_le(&data[0..4]),
                    quadrant: data[4],
                    layer: i16::from_le_bytes([data[6], data[7]]),
                    weights: Vec::new(),
                });
            }
            b"VTXT" => {
                if let Some(last) = alpha_textures.last_mut() {
                    for chunk in data.chunks_exact(8) {
                        let pos = u16::from_le_bytes([chunk[0], chunk[1]]);
                        let opacity = f32_le(&chunk[4..8]);
                        if pos < 17 * 17 && opacity.is_finite() {
                            last.weights.push((pos, opacity.clamp(0.0, 1.0)));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    LandData {
        form_id,
        heights,
        normals,
        colors,
        base_textures,
        alpha_textures,
    }
}

fn maybe_decompress<'a>(flags: u32, raw: &'a [u8]) -> Result<std::borrow::Cow<'a, [u8]>> {
    if (flags & REC_FLAG_COMPRESSED) == 0 {
        return Ok(std::borrow::Cow::Borrowed(raw));
    }
    if raw.len() < 4 {
        return Err(FormatError::InvalidData(
            "compressed ESM record shorter than 4 bytes".into(),
        ));
    }
    let uncomp_len = u32_le(&raw[0..4]) as usize;
    let mut dec = ZlibDecoder::new(&raw[4..]);
    let mut out = Vec::with_capacity(uncomp_len.min(32 * 1024 * 1024));
    dec.read_to_end(&mut out)?;
    Ok(std::borrow::Cow::Owned(out))
}

struct SubrecordIter<'a> {
    buf: &'a [u8],
    pos: usize,
    pending_xxxx_len: Option<usize>,
}

impl<'a> SubrecordIter<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            pos: 0,
            pending_xxxx_len: None,
        }
    }
}

impl<'a> Iterator for SubrecordIter<'a> {
    type Item = ([u8; 4], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.pos + 6 > self.buf.len() {
                return None;
            }
            let sig: [u8; 4] = self.buf[self.pos..self.pos + 4].try_into().unwrap();
            let raw_len = u16::from_le_bytes([self.buf[self.pos + 4], self.buf[self.pos + 5]]) as usize;
            self.pos += 6;
            let len = self.pending_xxxx_len.take().unwrap_or(raw_len);
            if self.pos + len > self.buf.len() {
                return None;
            }
            let payload = &self.buf[self.pos..self.pos + len];
            self.pos += len;
            if &sig == b"XXXX" && payload.len() >= 4 {
                self.pending_xxxx_len = Some(u32_le(&payload[0..4]) as usize);
                continue;
            }
            return Some((sig, payload));
        }
    }
}

fn read_cstr(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

#[inline]
fn u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn i32_le(b: &[u8]) -> i32 {
    i32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn f32_le(b: &[u8]) -> f32 {
    f32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn rec(sig: &[u8; 4], flags: u32, form_id: u32, body: &[u8]) -> Vec<u8> {
        let payload = if (flags & REC_FLAG_COMPRESSED) != 0 {
            let mut p = Vec::new();
            p.extend_from_slice(&(body.len() as u32).to_le_bytes());
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(body).unwrap();
            p.extend_from_slice(&enc.finish().unwrap());
            p
        } else {
            body.to_vec()
        };
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&form_id.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn grup(label: &[u8; 4], gtype: u32, children: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GRUP");
        out.extend_from_slice(&((24 + children.len()) as u32).to_le_bytes());
        out.extend_from_slice(label);
        out.extend_from_slice(&gtype.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(children);
        out
    }

    #[test]
    fn esm_roundtrip_base_land_and_persistent_refr() {
        let mut esm_bytes = Vec::new();
        // TES4 header
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));
        // TXST
        let txst_body = [sub(b"EDID", b"DirtTXST\0"), sub(b"TX00", b"landscape\\dirt.dds\0")].concat();
        esm_bytes.extend_from_slice(&grup(b"TXST", 0, &rec(b"TXST", 0, 0x100, &txst_body)));
        // LTEX
        let ltex_body = [sub(b"EDID", b"DirtLTEX\0"), sub(b"TNAM", &0x100u32.to_le_bytes())].concat();
        esm_bytes.extend_from_slice(&grup(b"LTEX", 0, &rec(b"LTEX", 0, 0x200, &ltex_body)));
        // STAT
        let stat_body = [sub(b"EDID", b"HouseStat\0"), sub(b"MODL", b"architecture\\house.nif\0")].concat();
        esm_bytes.extend_from_slice(&grup(b"STAT", 0, &rec(b"STAT", 0, 0x300, &stat_body)));

        // WRLD with persistent REFR + exterior cell (-1, 0) containing compressed LAND + REFR
        let mut refr_data = Vec::new();
        for f in [-2000.0f32, 1000.0, 50.0, 0.0, 0.0, 1.5] {
            refr_data.extend_from_slice(&f.to_le_bytes());
        }
        let persist_refr_body = [sub(b"NAME", &0x300u32.to_le_bytes()), sub(b"DATA", &refr_data)].concat();
        let persist_cell = rec(b"CELL", 0, 0x401, &sub(b"DATA", &[0u8]));
        let persist_children = grup(&0x401u32.to_le_bytes(), 6, &grup(&0x401u32.to_le_bytes(), 8, &rec(b"REFR", 0, 0x501, &persist_refr_body)));

        // Compressed LAND with flat base height 10.0 -> world Z = 80.0
        let mut vhgt = Vec::new();
        vhgt.extend_from_slice(&10.0f32.to_le_bytes());
        vhgt.extend_from_slice(&[0u8; 33 * 33 + 3]);
        let mut btxt = Vec::new();
        btxt.extend_from_slice(&0x200u32.to_le_bytes());
        btxt.extend_from_slice(&[0u8, 0, 0, 0]);
        let land_body = [sub(b"VHGT", &vhgt), sub(b"BTXT", &btxt)].concat();
        let land_rec = rec(b"LAND", REC_FLAG_COMPRESSED, 0x601, &land_body);

        let mut ext_cell_body = sub(b"EDID", b"TestTown\0");
        ext_cell_body.extend_from_slice(&sub(b"DATA", &[0u8]));
        ext_cell_body.extend_from_slice(&sub(b"XCLC", &[(-1i32).to_le_bytes(), 0i32.to_le_bytes()].concat()));
        let ext_cell = rec(b"CELL", 0, 0x402, &ext_cell_body);
        let ext_children = grup(&0x402u32.to_le_bytes(), 6, &grup(&0x402u32.to_le_bytes(), 9, &land_rec));
        let subblock = grup(&0u32.to_le_bytes(), 5, &[ext_cell, ext_children].concat());
        let block = grup(&0u32.to_le_bytes(), 4, &subblock);

        let wrld_rec = rec(b"WRLD", 0, 0x400, &sub(b"EDID", b"TestWorld\0"));
        let wrld_children = grup(&0x400u32.to_le_bytes(), 1, &[persist_cell, persist_children, block].concat());
        esm_bytes.extend_from_slice(&grup(b"WRLD", 0, &[wrld_rec, wrld_children].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_test_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();

        let esm = EsmIndex::open(&tmp).unwrap();
        assert_eq!(
            esm.resolve_ltex_diffuse(0x200).as_deref(),
            Some("textures\\landscape\\dirt.dds")
        );
        assert_eq!(
            esm.base_objects.get(&0x300).unwrap().model.as_deref(),
            Some("meshes\\architecture\\house.nif")
        );
        let (world, cell) = esm.find_exterior_cell_by_edid("TestWorld", "TestTown").unwrap();
        assert_eq!(cell.grid, Some((-1, 0)));

        let contents = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
        let land = contents.land.unwrap();
        assert_eq!(land.heights.as_ref().unwrap()[0], 80.0);
        assert_eq!(land.base_textures[0].ltex_id, 0x200);

        let persist = esm
            .load_persistent_refrs_in_bounds(world, -4096.0, 0.0, 0.0, 4096.0)
            .unwrap();
        assert_eq!(persist.len(), 1);
        assert_eq!(persist[0].base_id, 0x300);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn esm_parses_xtel_ligh_water_and_actors() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // SOUN
        let soun_body = [sub(b"EDID", b"DoorOpenSfx\0"), sub(b"FNAM", b"fx\\drs\\open.wav\0")].concat();
        esm_bytes.extend_from_slice(&grup(b"SOUN", 0, &rec(b"SOUN", 0, 0x10, &soun_body)));

        // DOOR with FULL and SNAM
        let door_body = [
            sub(b"EDID", b"FrontDoor\0"),
            sub(b"FULL", b"Wooden Door\0"),
            sub(b"MODL", b"architecture\\door.nif\0"),
            sub(b"SNAM", &0x10u32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"DOOR", 0, &rec(b"DOOR", 0, 0x20, &door_body)));

        // LIGH with DATA + FNAM
        let mut ldata = Vec::new();
        ldata.extend_from_slice(&(-1i32).to_le_bytes()); // time
        ldata.extend_from_slice(&350u32.to_le_bytes()); // radius
        ldata.extend_from_slice(&[255u8, 200, 120, 0]); // rgba
        ldata.extend_from_slice(&0x0008u32.to_le_bytes()); // flicker flag
        ldata.extend_from_slice(&1.5f32.to_le_bytes()); // falloff
        ldata.extend_from_slice(&90.0f32.to_le_bytes()); // fov
        let ligh_body = [
            sub(b"EDID", b"WarmLamp\0"),
            sub(b"DATA", &ldata),
            sub(b"FNAM", &1.75f32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"LIGH", 0, &rec(b"LIGH", 0, 0x30, &ligh_body)));

        // RACE
        let race_body = [
            sub(b"EDID", b"HumanRace\0"),
            sub(b"NAM0", &[]),
            sub(b"MNAM", &[]),
            sub(b"INDX", &0u32.to_le_bytes()),
            sub(b"MODL", b"characters\\head\\head.nif\0"),
            sub(b"ICON", b"characters\\male\\head.dds\0"),
            sub(b"NAM1", &[]),
            sub(b"MNAM", &[]),
            sub(b"INDX", &0u32.to_le_bytes()),
            sub(b"MODL", b"characters\\_male\\upper.nif\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"RACE", 0, &rec(b"RACE", 0, 0x40, &race_body)));

        // ARMO
        let armo_body = [
            sub(b"EDID", b"Jacket\0"),
            sub(b"BMDT", &[0x04, 0, 0, 0, 0, 0, 0, 0]),
            sub(b"MODL", b"armor\\jacket_m.nif\0"),
            sub(b"MOD3", b"armor\\jacket_f.nif\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"ARMO", 0, &rec(b"ARMO", 0, 0x50, &armo_body)));

        // NPC_
        let mut cnto = Vec::new();
        cnto.extend_from_slice(&0x50u32.to_le_bytes());
        cnto.extend_from_slice(&1i32.to_le_bytes());
        let npc_body = [
            sub(b"EDID", b"DocNpc\0"),
            sub(b"FULL", b"Doc Test\0"),
            sub(b"ACBS", &0u32.to_le_bytes()),
            sub(b"RNAM", &0x40u32.to_le_bytes()),
            sub(b"CNTO", &cnto),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"NPC_", 0, &rec(b"NPC_", 0, 0x60, &npc_body)));

        // CREA
        let crea_body = [
            sub(b"EDID", b"BotCrea\0"),
            sub(b"FULL", b"Victor Bot\0"),
            sub(b"MODL", b"creatures\\bot\\skeleton.nif\0"),
            sub(b"NIFZ", b"bot.nif\0screen.nif\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"CREA", 0, &rec(b"CREA", 0, 0x70, &crea_body)));

        // Interior CELL with water flag (0x03), XCLW=128.0, XTEL door (0x801 -> 0x901), ACHR, ACRE
        let mut xtel = Vec::new();
        xtel.extend_from_slice(&0x901u32.to_le_bytes());
        for f in [100.0f32, 200.0, 300.0, 0.0, 0.0, 1.57] {
            xtel.extend_from_slice(&f.to_le_bytes());
        }
        xtel.extend_from_slice(&0u32.to_le_bytes());
        let pos_bytes = |x: f32, y: f32, z: f32| -> Vec<u8> {
            [x, y, z, 0.0, 0.0, 0.0]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect()
        };
        let door_refr = rec(
            b"REFR",
            0,
            0x801,
            &[
                sub(b"NAME", &0x20u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(10.0, 20.0, 30.0)),
                sub(b"XTEL", &xtel),
            ]
            .concat(),
        );
        let achr_rec = rec(
            b"ACHR",
            0,
            0x802,
            &[
                sub(b"NAME", &0x60u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(50.0, 60.0, 0.0)),
            ]
            .concat(),
        );
        let acre_rec = rec(
            b"ACRE",
            0,
            0x803,
            &[
                sub(b"NAME", &0x70u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(80.0, 90.0, 0.0)),
            ]
            .concat(),
        );

        let int_cell_body = [
            sub(b"EDID", b"TestHouse\0"),
            sub(b"FULL", b"Test House\0"),
            sub(b"DATA", &[0x03u8]),
            sub(b"XCLW", &128.0f32.to_le_bytes()),
        ]
        .concat();
        let int_cell = rec(b"CELL", 0, 0x800, &int_cell_body);
        let int_children = grup(
            &0x800u32.to_le_bytes(),
            6,
            &grup(&0x800u32.to_le_bytes(), 8, &[door_refr, achr_rec, acre_rec].concat()),
        );
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &[int_cell, int_children].concat()));

        // WRLD with persistent destination door 0x901
        let ext_door_refr = rec(
            b"REFR",
            0,
            0x901,
            &[
                sub(b"NAME", &0x20u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes(100.0, 200.0, 300.0)),
            ]
            .concat(),
        );
        let persist_cell = rec(b"CELL", 0, 0x902, &sub(b"DATA", &[0u8]));
        let persist_children = grup(
            &0x902u32.to_le_bytes(),
            6,
            &grup(&0x902u32.to_le_bytes(), 8, &ext_door_refr),
        );
        let wrld_rec = rec(
            b"WRLD",
            0,
            0x900,
            &[sub(b"EDID", b"Mojave\0"), sub(b"FULL", b"Mojave Wasteland\0")].concat(),
        );
        let wrld_children = grup(&0x900u32.to_le_bytes(), 1, &[persist_cell, persist_children].concat());
        esm_bytes.extend_from_slice(&grup(b"WRLD", 0, &[wrld_rec, wrld_children].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_m2_test_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        assert_eq!(esm.sounds.get(&0x10).unwrap().filename, "sound\\fx\\drs\\open.wav");
        assert_eq!(esm.base_objects.get(&0x20).unwrap().full_name, "Wooden Door");
        assert_eq!(esm.base_objects.get(&0x20).unwrap().open_sound_id, Some(0x10));

        let light = esm.lights.get(&0x30).unwrap();
        assert_eq!(light.radius, 350.0);
        assert!(light.is_flicker());
        assert!((light.fade - 1.75).abs() < 1e-4);

        assert_eq!(esm.races.get(&0x40).unwrap().male.head_model.as_deref(), Some("meshes\\characters\\head\\head.nif"));
        assert_eq!(esm.armors.get(&0x50).unwrap().biped_flags, 0x04);
        assert_eq!(esm.npcs.get(&0x60).unwrap().full_name, "Doc Test");
        assert_eq!(esm.creatures.get(&0x70).unwrap().model_parts, vec!["bot.nif", "screen.nif"]);

        let house = esm.find_interior_cell("TestHouse").unwrap();
        assert_eq!(house.full_name, "Test House");
        assert_eq!(house.water_height, Some(128.0));

        let contents = esm.load_cell_contents(house.child_grup.unwrap()).unwrap();
        assert_eq!(contents.refrs.len(), 1);
        let xtel_parsed = contents.refrs[0].xtel.unwrap();
        assert_eq!(xtel_parsed.dest_door_ref_id, 0x901);
        assert_eq!(xtel_parsed.dest_pos, [100.0, 200.0, 300.0]);
        assert_eq!(contents.actors.len(), 2);
        assert!(!contents.actors[0].is_creature);
        assert!(contents.actors[1].is_creature);

        let owners = esm.resolve_door_owners(&[0x901, 0x801]);
        assert_eq!(owners.get(&0x901), Some(&DoorOwner::World { world_idx: 0 }));
        assert_eq!(owners.get(&0x801), Some(&DoorOwner::Interior { cell_idx: 0 }));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn esm_parses_m3_rpg_items_dialogue_conditions_and_quests() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // AMMO + FLST
        let mut ammo_data = Vec::new();
        ammo_data.extend_from_slice(&1.0f32.to_le_bytes());
        ammo_data.extend_from_slice(&[0u8, 0, 0, 0]);
        ammo_data.extend_from_slice(&1i32.to_le_bytes());
        ammo_data.push(20);
        let ammo_body = [
            sub(b"EDID", b"Ammo9mm\0"),
            sub(b"FULL", b"9mm Round\0"),
            sub(b"ONAM", b"9mm\0"),
            sub(b"DATA", &ammo_data),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"AMMO", 0, &rec(b"AMMO", 0, 0x1001, &ammo_body)));

        let flst_body = [
            sub(b"EDID", b"AmmoList9mm\0"),
            sub(b"LNAM", &0x1001u32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"FLST", 0, &rec(b"FLST", 0, 0x1002, &flst_body)));

        // WEAP
        let mut wdata = Vec::new();
        wdata.extend_from_slice(&100i32.to_le_bytes()); // value
        wdata.extend_from_slice(&150i32.to_le_bytes()); // health
        wdata.extend_from_slice(&1.5f32.to_le_bytes()); // weight
        wdata.extend_from_slice(&16u16.to_le_bytes()); // base dmg
        wdata.push(13); // clip
        let mut wdnam = vec![0u8; 24];
        wdnam[0..4].copy_from_slice(&3u32.to_le_bytes()); // 1H pistol
        wdnam[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        let weap_body = [
            sub(b"EDID", b"WeapNV9mmPistol\0"),
            sub(b"FULL", b"9mm Pistol\0"),
            sub(b"MODL", b"weapons\\1handpistol\\9mm.nif\0"),
            sub(b"NAM0", &0x1002u32.to_le_bytes()),
            sub(b"DATA", &wdata),
            sub(b"DNAM", &wdnam),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"WEAP", 0, &rec(b"WEAP", 0, 0x1003, &weap_body)));

        // ARMO with DT=6.0
        let mut adata = Vec::new();
        adata.extend_from_slice(&160i32.to_le_bytes());
        adata.extend_from_slice(&150i32.to_le_bytes());
        adata.extend_from_slice(&15.0f32.to_le_bytes());
        let mut adnam = Vec::new();
        adnam.extend_from_slice(&0i16.to_le_bytes());
        adnam.extend_from_slice(&0u16.to_le_bytes());
        adnam.extend_from_slice(&6.0f32.to_le_bytes());
        let armo_body = [
            sub(b"EDID", b"ArmorLeather\0"),
            sub(b"FULL", b"Leather Armor\0"),
            sub(b"MOD2", b"armor\\leather\\go.nif\0"),
            sub(b"DATA", &adata),
            sub(b"DNAM", &adnam),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"ARMO", 0, &rec(b"ARMO", 0, 0x1004, &armo_body)));

        // ALCH (Stimpak)
        let mut efit = Vec::new();
        efit.extend_from_slice(&36u32.to_le_bytes()); // mag
        efit.extend_from_slice(&0u32.to_le_bytes()); // area
        efit.extend_from_slice(&0u32.to_le_bytes()); // dur
        efit.extend_from_slice(&0u32.to_le_bytes()); // type
        efit.extend_from_slice(&16i32.to_le_bytes()); // Health AV
        let alch_body = [
            sub(b"EDID", b"Stimpak\0"),
            sub(b"FULL", b"Stimpak\0"),
            sub(b"DATA", &0.0f32.to_le_bytes()),
            sub(b"ENIT", &[75i32.to_le_bytes(), 0i32.to_le_bytes()].concat()),
            sub(b"EFID", &0x0000_014eu32.to_le_bytes()),
            sub(b"EFIT", &efit),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"ALCH", 0, &rec(b"ALCH", 0, 0x1005, &alch_body)));

        // CONT
        let cnto = [0x1005u32.to_le_bytes(), 2i32.to_le_bytes()].concat();
        let cont_body = [
            sub(b"EDID", b"FirstAidBox\0"),
            sub(b"FULL", b"First Aid Box\0"),
            sub(b"CNTO", &cnto),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"CONT", 0, &rec(b"CONT", 0, 0x1006, &cont_body)));

        // QUST
        let qust_body = [
            sub(b"EDID", b"VCG01\0"),
            sub(b"FULL", b"Ain't That a Kick in the Head\0"),
            sub(b"INDX", &10i16.to_le_bytes()),
            sub(b"CNAM", b"Woke up in Doc Mitchell's house.\0"),
            sub(b"QOBJ", &10i32.to_le_bytes()),
            sub(b"NNAM", b"Talk to Doc Mitchell.\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"QUST", 0, &rec(b"QUST", 0, 0x1007, &qust_body)));

        // DIAL + child INFO GRUP (gtype=7) with GetIsID CTDA + stage tag + multi-page NAM1
        let mut ctda = vec![0u8; 28];
        ctda[0] = 0; // ==
        ctda[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        ctda[8..10].copy_from_slice(&CTDA_GET_IS_ID.to_le_bytes());
        ctda[12..16].copy_from_slice(&0x0010_4c0cu32.to_le_bytes());
        let info_body = [
            sub(b"QSTI", &0x1007u32.to_le_bytes()),
            sub(b"RNAM", b"What town is this?\0"),
            sub(b"NAM1", b"{warm}This here's Goodsprings.\0"),
            sub(b"NAM1", b"Named after the water.\0"),
            sub(b"CTDA", &ctda),
            sub(b"TCLT", &0x2002u32.to_le_bytes()),
        ]
        .concat();
        let dial_rec = rec(
            b"DIAL",
            0,
            0x2001,
            &[
                sub(b"EDID", b"DocTownTopic\0"),
                sub(b"FULL", b"InternalTown\0"),
                sub(b"DATA", &[0u8, 2u8]),
            ]
            .concat(),
        );
        let dial_children = grup(&0x2001u32.to_le_bytes(), 7, &rec(b"INFO", 0, 0x2101, &info_body));
        esm_bytes.extend_from_slice(&grup(b"DIAL", 0, &[dial_rec, dial_children].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_m3_test_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        let weap = esm.find_weapon_by_edid("WeapNV9mmPistol").unwrap();
        assert_eq!(weap.base_damage, 16);
        assert_eq!(weap.clip_size, 13);
        assert_eq!(esm.resolve_weapon_ammo(weap), Some(0x1001));

        let armo = esm.find_armor_by_edid("ArmorLeather").unwrap();
        assert!((armo.dt - 6.0).abs() < 1e-4);
        assert_eq!(
            esm.base_objects.get(&0x1004).unwrap().model.as_deref(),
            Some("meshes\\armor\\leather\\go.nif")
        );

        let stim = esm.find_alch_by_edid("Stimpak").unwrap();
        assert!((stim.heal_hp - 36.0).abs() < 1e-4);

        let cont = esm.containers.get(&0x1006).unwrap();
        assert_eq!(cont.items, vec![(0x1005, 2)]);

        let qust = esm.find_quest_by_edid("VCG01").unwrap();
        assert_eq!(qust.full_name, "Ain't That a Kick in the Head");
        assert_eq!(qust.objectives.len(), 1);

        let dlg = esm.dialogue();
        let doc_infos = dlg.speaker_infos.get(&0x0010_4c0c).unwrap();
        assert_eq!(doc_infos.len(), 1);
        let info = &dlg.infos[doc_infos[0]];
        assert_eq!(info.prompt_override.as_deref(), Some("What town is this?"));
        assert_eq!(info.responses.len(), 2);
        assert_eq!(
            strip_dialogue_stage_tags(&info.responses[0]),
            "This here's Goodsprings."
        );
        assert_eq!(info.linked_topics, vec![0x2002]);

        let mut ctx = ConditionContext {
            speaker_base_id: 0x0010_4c0c,
            ..Default::default()
        };
        assert!(eval_conditions(&info.conditions, &ctx, true));
        ctx.speaker_base_id = 0x9999;
        assert!(!eval_conditions(&info.conditions, &ctx, true));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn esm_parses_m4_glob_scpt_info_scripts_xloc_and_aidt_services() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // GLOB
        let glob_body = [
            sub(b"EDID", b"VNight\0"),
            sub(b"FNAM", b"s"),
            sub(b"FLTV", &1.0f32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"GLOB", 0, &rec(b"GLOB", 0, 0x3001, &glob_body)));

        // SCPT
        let mut schr = vec![0u8; 20];
        schr[4..8].copy_from_slice(&1u32.to_le_bytes()); // ref_count
        schr[8..12].copy_from_slice(&4u32.to_le_bytes()); // compiled_size
        schr[12..16].copy_from_slice(&1u32.to_le_bytes()); // var_count
        let mut slsd = vec![0u8; 24];
        slsd[0..4].copy_from_slice(&1u32.to_le_bytes());
        slsd[16] = 1; // int
        let scpt_body = [
            sub(b"EDID", b"TestScript\0"),
            sub(b"SCHR", &schr),
            sub(b"SCDA", &[0x1d, 0x00, 0x00, 0x00]),
            sub(b"SLSD", &slsd),
            sub(b"SCVR", b"bDone\0"),
            sub(b"SCRO", &0x3001u32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"SCPT", 0, &rec(b"SCPT", 0, 0x3002, &scpt_body)));

        // NPC_ with AIDT merchant services (0x047f at bytes 8..12)
        let mut aidt = vec![0u8; 20];
        aidt[0] = 1; // aggression
        aidt[8..12].copy_from_slice(&0x0000_047fu32.to_le_bytes());
        let npc_body = [
            sub(b"EDID", b"GSChet\0"),
            sub(b"FULL", b"Chet\0"),
            sub(b"AIDT", &aidt),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"NPC_", 0, &rec(b"NPC_", 0, 0x3003, &npc_body)));

        // DIAL/INFO with two compiled result scripts (Begin + End separated by SCHR)
        let info_body = [
            sub(b"NAM1", b"Sure, take a look.\0"),
            sub(b"SCHR", &schr),
            sub(b"SCDA", &[0x73, 0x11, 0x02, 0x00, 0x00, 0x00]), // ShowBarterMenu
            sub(b"SCRO", &0x14u32.to_le_bytes()),
            sub(b"NEXT", &[]),
            sub(b"SCHR", &schr),
            sub(b"SCDA", &[0x77, 0x11, 0x07, 0x00, 0x01, 0x00, 0x6e, 0x19, 0x00, 0x00, 0x00]), // RewardXP 25
            sub(b"SCRO", &0x3003u32.to_le_bytes()),
        ]
        .concat();
        let dial_rec = rec(
            b"DIAL",
            0,
            0x3010,
            &[sub(b"EDID", b"BarterTopic\0"), sub(b"FULL", b"Trade\0"), sub(b"DATA", &[0u8, 2u8])]
                .concat(),
        );
        let dial_ch = grup(&0x3010u32.to_le_bytes(), 7, &rec(b"INFO", 0, 0x3011, &info_body));
        esm_bytes.extend_from_slice(&grup(b"DIAL", 0, &[dial_rec, dial_ch].concat()));

        // Interior CELL with locked REFR (XLOC level=50, key=0x9999, XOWN=0x3003)
        let mut xloc = vec![0u8; 20];
        xloc[0] = 50;
        xloc[4..8].copy_from_slice(&0x9999u32.to_le_bytes());
        xloc[8] = 0x04;
        let pos_bytes: Vec<u8> = [10.0f32, 20.0, 30.0, 0.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let locked_refr = rec(
            b"REFR",
            0,
            0x3021,
            &[
                sub(b"NAME", &0x100u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes),
                sub(b"XLOC", &xloc),
                sub(b"XOWN", &0x3003u32.to_le_bytes()),
            ]
            .concat(),
        );
        let cell_rec = rec(
            b"CELL",
            0,
            0x3020,
            &[sub(b"EDID", b"LockRoom\0"), sub(b"DATA", &[1u8])].concat(),
        );
        let cell_ch = grup(
            &0x3020u32.to_le_bytes(),
            6,
            &grup(&0x3020u32.to_le_bytes(), 8, &locked_refr),
        );
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &[cell_rec, cell_ch].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_m4_test_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        let g = esm.find_global_by_edid("VNight").unwrap();
        assert_eq!(g.value_type, b's');
        assert!((g.value - 1.0).abs() < 1e-4);

        let sc = esm.find_script_by_edid("TestScript").unwrap();
        assert_eq!(sc.bytecode, vec![0x1d, 0x00, 0x00, 0x00]);
        assert_eq!(sc.vars.len(), 1);
        assert_eq!(sc.vars[0].name, "bDone");
        assert_eq!(sc.refs, vec![0x3001]);

        let chet = esm.find_npc_by_edid("GSChet").unwrap();
        assert!(chet.is_merchant());
        assert_eq!(chet.services, 0x047f);

        let dlg = esm.dialogue();
        assert_eq!(dlg.infos.len(), 1);
        assert_eq!(dlg.infos[0].result_scripts.len(), 2);
        assert_eq!(dlg.infos[0].result_scripts[0].refs, vec![0x14]);
        assert_eq!(dlg.infos[0].result_scripts[1].refs, vec![0x3003]);

        let cmeta = esm.find_interior_cell("LockRoom").unwrap();
        let contents = esm.load_cell_contents(cmeta.child_grup.unwrap()).unwrap();
        let lock = contents.refrs[0].lock.unwrap();
        assert_eq!(lock.level, 50);
        assert_eq!(lock.key_form_id, Some(0x9999));
        assert_eq!(lock.difficulty_label(), "Easy");
        assert_eq!(contents.refrs[0].owner_id, Some(0x3003));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn esm_vtyp_voice_path_and_ctda_skill_check_extraction() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));
        esm_bytes.extend_from_slice(&grup(
            b"VTYP",
            0,
            &rec(b"VTYP", 0, 0x0010_512f, &sub(b"EDID", b"MaleUniqueDocMitchell\0")),
        ));
        let npc_body = [
            sub(b"EDID", b"DocMitchell\0"),
            sub(b"FULL", b"Doc Mitchell\0"),
            sub(b"VTCK", &0x0010_512fu32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"NPC_", 0, &rec(b"NPC_", 0, 0x0010_4c0c, &npc_body)));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_vtyp_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();
        assert_eq!(
            esm.resolve_actor_voice_type(0x0010_4c0c, false),
            Some("MaleUniqueDocMitchell")
        );
        let _ = std::fs::remove_file(&tmp);

        // Verify Bethesda GECK 25-char truncation rule matches real FalloutNV Voices1.bsa layout
        assert_eq!(
            fnv_voice_rel_path(
                "falloutnv.esm",
                "FemaleAdult01Default",
                "VCG02",
                "VCG02GSSunnySmilesTopic001",
                0x0010_b753,
                1
            ),
            "sound\\voice\\falloutnv.esm\\femaleadult01default\\vcg02_vcg02gssunnysmilesto_0010b753_1.ogg"
        );
        assert_eq!(
            fnv_voice_rel_path(
                "falloutnv.esm",
                "MaleUniqueDocMitchell",
                "VFreeformGoodsprings",
                "GREETING",
                0x0015_ed5d,
                1
            ),
            "sound\\voice\\falloutnv.esm\\maleuniquedocmitchell\\vfreeformg_greeting_0015ed5d_1.ogg"
        );

        // Verify CTDA skill check extraction prefers pass branch over exclusion fail branch
        let c_speech_pass = Condition {
            operator: 3 << 5, // >=
            comp_val: 30.0,
            func_id: CTDA_GET_ACTOR_VALUE,
            param1: 43, // Speech
            param2: 0,
            run_on: 1,
        };
        let c_med_fail = Condition {
            operator: 4 << 5, // <
            comp_val: 30.0,
            func_id: CTDA_GET_ACTOR_VALUE,
            param1: 37, // Medicine
            param2: 0,
            run_on: 1,
        };
        let sc = extract_skill_check(&[c_med_fail, c_speech_pass]).unwrap();
        assert_eq!(sc.av_index, 43);
        assert_eq!(sc.threshold, 30);
        assert!(sc.is_pass_branch);

        let sc_fail_only = extract_skill_check(&[c_med_fail]).unwrap();
        assert_eq!(sc_fail_only.av_index, 37);
        assert_eq!(sc_fail_only.threshold, 30);
        assert!(!sc_fail_only.is_pass_branch);
    }

    #[test]
    fn esm_lscr_loading_screens_parse_desc_and_normalized_icon() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));
        let lscr1 = rec(
            b"LSCR",
            0,
            0x0016_6d93,
            &[
                sub(b"EDID", b"MojaveLoadScreen01\0"),
                sub(b"ICON", b"Interface\\Loading\\loading_desktop01.dds\0"),
                sub(
                    b"DESC",
                    b"Use V.A.T.S. to target specific body parts in combat.\0",
                ),
            ]
            .concat(),
        );
        let lscr_deleted = rec(
            b"LSCR",
            REC_FLAG_DELETED,
            0x0016_6d94,
            &[
                sub(b"EDID", b"DeletedTip\0"),
                sub(b"DESC", b"Should be skipped.\0"),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"LSCR", 0, &[lscr1, lscr_deleted].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_lscr_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(esm.loading_screens.len(), 1);
        assert_eq!(esm.loading_screens[0].form_id, 0x0016_6d93);
        assert_eq!(esm.loading_screens[0].edid, "MojaveLoadScreen01");
        assert_eq!(
            esm.loading_screens[0].icon,
            "textures\\interface\\loading\\loading_desktop01.dds"
        );
        assert!(esm.loading_screens[0].desc.contains("V.A.T.S."));
    }

    #[test]
    fn esm_term_fact_and_xlkr_parse_cleanly() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        let term_body = [
            sub(b"EDID", b"DefaultUnlockTermDESK1Easy\0"),
            sub(b"FULL", b"Terminal\0"),
            sub(b"MODL", b"Clutter\\Terminal\\TerminalDesk01.NIF\0"),
            sub(b"DESC", b"SoftLock Solutions, Inc\r\n> Welcome, USER\0"),
            sub(b"DNAM", &[1u8, 0, 5, 0]),
            sub(b"ITXT", b"Disengage Lock\0"),
            sub(b"RNAM", b"Clearance granted, Unlocking...\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"TERM", 0, &rec(b"TERM", 0, 0x0006_4b87, &term_body)));

        let fact_body = sub(b"EDID", b"GoodspringsPowderGangFaction\0");
        esm_bytes.extend_from_slice(&grup(b"FACT", 0, &rec(b"FACT", 0, 0x0010_4c7e, &fact_body)));

        let mut snam = Vec::new();
        snam.extend_from_slice(&0x0010_4c7eu32.to_le_bytes());
        snam.push(0u8);
        snam.extend_from_slice(&[0u8; 3]);
        let npc_body = [
            sub(b"EDID", b"GSJoeCobb\0"),
            sub(b"FULL", b"Joe Cobb\0"),
            sub(b"SNAM", &snam),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"NPC_", 0, &rec(b"NPC_", 0, 0x0010_4c67, &npc_body)));

        let cell_rec = rec(b"CELL", 0, 0x0010_8f39, &sub(b"EDID", b"GSSchoolHouse\0"));
        let mut pos_data = Vec::new();
        for f in [487.6f32, -1862.8, 3403.1, 0.0, 0.0, 0.0] {
            pos_data.extend_from_slice(&f.to_le_bytes());
        }
        let term_refr = rec(
            b"REFR",
            0,
            0x0011_a30a,
            &[
                sub(b"NAME", &0x0006_4b87u32.to_le_bytes()),
                sub(b"XLKR", &0x0011_64c0u32.to_le_bytes()),
                sub(b"DATA", &pos_data),
            ]
            .concat(),
        );
        let cell_ch = grup(
            &0x0010_8f39u32.to_le_bytes(),
            6,
            &grup(&0x0010_8f39u32.to_le_bytes(), 8, &term_refr),
        );
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &[cell_rec, cell_ch].concat()));

        let tmp = std::env::temp_dir().join(format!("openbryo_esm_term_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        let term = esm.find_terminal_by_edid("DefaultUnlockTermDESK1Easy").unwrap();
        assert_eq!(term.difficulty, 1);
        assert_eq!(term.required_science(), 25);
        assert!(!term.is_unlocked_by_default());
        assert_eq!(term.items.len(), 1);
        assert_eq!(term.items[0].label, "Disengage Lock");
        assert!(term.items[0].result_text.contains("Unlocking"));

        assert_eq!(
            esm.find_faction_edid(0x0010_4c7e),
            Some("GoodspringsPowderGangFaction")
        );
        let cobb = esm.find_npc_by_edid("GSJoeCobb").unwrap();
        assert_eq!(cobb.factions, vec![(0x0010_4c7e, 0)]);

        let cell = esm.find_interior_cell("GSSchoolHouse").unwrap();
        let contents = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
        assert_eq!(contents.refrs[0].linked_ref_id, Some(0x0011_64c0));
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn esm_pack_navm_mesg_pkid_and_patrol_refr_parse_cleanly() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // PACK 1: Patrol with PKDT, PSDT (22:00 for 10h midnight wrap), PLDT, PTDT, CTDA
        let mut pkdt = Vec::new();
        pkdt.extend_from_slice(&0x0000_1000u32.to_le_bytes()); // flags
        pkdt.push(PACK_TYPE_PATROL);
        pkdt.extend_from_slice(&[0u8; 7]);
        let mut psdt = Vec::new();
        psdt.extend_from_slice(&[0xFFu8, 0xFF, 0x00, 22u8]); // month=-1, day=-1, date=0, hour=22
        psdt.extend_from_slice(&10i32.to_le_bytes()); // dur=10
        let mut pldt = Vec::new();
        pldt.extend_from_slice(&0i32.to_le_bytes()); // NearRef
        pldt.extend_from_slice(&0x0016_adc6u32.to_le_bytes());
        pldt.extend_from_slice(&512i32.to_le_bytes());
        let mut ptdt = Vec::new();
        ptdt.extend_from_slice(&0i32.to_le_bytes()); // SpecificRef
        ptdt.extend_from_slice(&0x0000_0014u32.to_le_bytes());
        ptdt.extend_from_slice(&256i32.to_le_bytes());
        let mut ctda = vec![0u8; 24];
        ctda[0] = 0; // ==
        ctda[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        ctda[8..10].copy_from_slice(&CTDA_GET_IS_VOICE_TYPE.to_le_bytes());
        ctda[12..16].copy_from_slice(&0x0010_512eu32.to_le_bytes());
        let pack_body = [
            sub(b"EDID", b"VGSVictorCircuitPatrol\0"),
            sub(b"PKDT", &pkdt),
            sub(b"PSDT", &psdt),
            sub(b"PLDT", &pldt),
            sub(b"PTDT", &ptdt),
            sub(b"CTDA", &ctda),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(
            b"PACK",
            0,
            &rec(b"PACK", 0, 0x0016_addc, &pack_body),
        ));

        // MESG: Modal MessageBox with 2 buttons
        let mesg_body = [
            sub(b"EDID", b"CGTutorialPipboy\0"),
            sub(b"FULL", b"Pip-Boy 3000\0"),
            sub(b"DESC", b"To bring up your Pip-Boy, &sUActnMenumode;.\0"),
            sub(b"DNAM", &0x01u32.to_le_bytes()),
            sub(b"INAM", &0x0006_0c28u32.to_le_bytes()),
            sub(b"TNAM", &10u32.to_le_bytes()),
            sub(b"ITXT", b"Got it\0"),
            sub(b"ITXT", b"More Help\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(
            b"MESG",
            0,
            &rec(b"MESG", 0, 0x0009_871a, &mesg_body),
        ));

        // NPC_ with PKID
        let npc_body = [
            sub(b"EDID", b"DocMitchell\0"),
            sub(b"FULL", b"Doc Mitchell\0"),
            sub(b"PKID", &0x0016_addcu32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(b"NPC_", 0, 0x0010_4c0c, &npc_body),
        ));

        // CREA with PKID
        let crea_body = [
            sub(b"EDID", b"Victor\0"),
            sub(b"FULL", b"Victor\0"),
            sub(b"PKID", &0x0016_addcu32.to_le_bytes()),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(
            b"CREA",
            0,
            &rec(b"CREA", 0, 0x0010_3dfd, &crea_body),
        ));

        // Interior CELL with patrol REFR (XLKR, XPRD, XPPA, INAM, XESP) + native FNV NAVM + NVNM NAVM
        let pos_bytes: Vec<u8> = [100.0f32, 200.0, 50.0, 0.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let patrol_refr = rec(
            b"REFR",
            0,
            0x0016_adc6,
            &[
                sub(b"EDID", b"PatrolPt1\0"),
                sub(b"NAME", &0x0000_0034u32.to_le_bytes()),
                sub(b"DATA", &pos_bytes),
                sub(b"XLKR", &0x0016_adc7u32.to_le_bytes()),
                sub(b"XPRD", &3.5f32.to_le_bytes()),
                sub(b"XPPA", &[]),
                sub(b"INAM", &0x0007_1ee3u32.to_le_bytes()),
                sub(b"XESP", &[0x01, 0x02, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00]),
            ]
            .concat(),
        );

        let mut nav_data = Vec::new();
        for v in [0x0010_3df9u32, 4, 2, 1, 0, 0] {
            nav_data.extend_from_slice(&v.to_le_bytes());
        }
        let mut nvvx = Vec::new();
        for p in [
            [0.0f32, 0.0, 0.0],
            [100.0, 0.0, 0.0],
            [100.0, 100.0, 0.0],
            [0.0, 100.0, 0.0],
        ] {
            for c in p {
                nvvx.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut nvtr = Vec::new();
        // Tri 0: verts (0,1,2), neighbors (FFFF, 0[ext], 1), flags=0x0002 (edge 1 external)
        for u in [0u16, 1, 2, 0xFFFF, 0, 1] {
            nvtr.extend_from_slice(&u.to_le_bytes());
        }
        nvtr.extend_from_slice(&0x0002u32.to_le_bytes());
        // Tri 1: verts (0,2,3), neighbors (0, FFFF, FFFF), flags=0
        for u in [0u16, 2, 3, 0, 0xFFFF, 0xFFFF] {
            nvtr.extend_from_slice(&u.to_le_bytes());
        }
        nvtr.extend_from_slice(&0u32.to_le_bytes());
        let mut nvex = Vec::new();
        nvex.extend_from_slice(&0u32.to_le_bytes());
        nvex.extend_from_slice(&0x0017_7f71u32.to_le_bytes());
        nvex.extend_from_slice(&42u16.to_le_bytes());
        let navm_rec = rec(
            b"NAVM",
            0,
            0x0010_8724,
            &[
                sub(b"NVER", &11u32.to_le_bytes()),
                sub(b"DATA", &nav_data),
                sub(b"NVVX", &nvvx),
                sub(b"NVTR", &nvtr),
                sub(b"NVEX", &nvex),
            ]
            .concat(),
        );

        let cell_rec = rec(
            b"CELL",
            0,
            0x0010_3df9,
            &[sub(b"EDID", b"GSDocMitchellHouse\0"), sub(b"DATA", &[1u8])].concat(),
        );
        let cell_ch = grup(
            &0x0010_3df9u32.to_le_bytes(),
            6,
            &grup(
                &0x0010_3df9u32.to_le_bytes(),
                9,
                &[patrol_refr, navm_rec].concat(),
            ),
        );
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &[cell_rec, cell_ch].concat()));

        let tmp = std::env::temp_dir().join(format!(
            "openbryo_esm_living_world_{}.tmp",
            std::process::id()
        ));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        let pack = esm.find_package_by_edid("VGSVictorCircuitPatrol").unwrap();
        assert_eq!(pack.package_type, PACK_TYPE_PATROL);
        assert_eq!(pack.flags, 0x0000_1000);
        assert_eq!(pack.schedule.hour, 22);
        assert_eq!(pack.schedule.duration, 10);
        assert!(pack.schedule.is_active_at_hour(23.5));
        assert!(pack.schedule.is_active_at_hour(4.0));
        assert!(!pack.schedule.is_active_at_hour(14.0));
        assert_eq!(pack.location.unwrap().loc_id, 0x0016_adc6);
        assert_eq!(pack.target.unwrap().target_id, 0x0000_0014);
        assert_eq!(pack.conditions.len(), 1);
        assert_eq!(pack.conditions[0].func_id, CTDA_GET_IS_VOICE_TYPE);

        let mut ctx = ConditionContext {
            speaker_voice_type_id: Some(0x0010_512e),
            ..Default::default()
        };
        assert!(eval_conditions(&pack.conditions, &ctx, false));
        ctx.speaker_voice_type_id = Some(0x0000_0001);
        assert!(!eval_conditions(&pack.conditions, &ctx, false));

        let mesg = esm.find_message_by_edid("CGTutorialPipboy").unwrap();
        assert!(mesg.is_message_box());
        assert_eq!(mesg.title, "Pip-Boy 3000");
        assert_eq!(mesg.buttons, vec!["Got it", "More Help"]);
        assert!(mesg.cleaned_desc().contains("[B / Tab]"));

        assert_eq!(
            esm.resolve_actor_packages(0x0010_4c0c, false),
            vec![0x0016_addc]
        );
        assert_eq!(
            esm.resolve_actor_packages(0x0010_3dfd, true),
            vec![0x0016_addc]
        );

        let cell = esm.find_interior_cell("GSDocMitchellHouse").unwrap();
        let contents = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
        assert_eq!(contents.refrs.len(), 1);
        assert_eq!(contents.refrs[0].linked_ref_id, Some(0x0016_adc7));
        assert_eq!(contents.refrs[0].patrol_idle_secs, Some(3.5));
        assert!(contents.refrs[0].is_patrol_point);
        assert_eq!(contents.refrs[0].patrol_idle_id, Some(0x0007_1ee3));
        assert_eq!(contents.refrs[0].enable_parent_id, Some(0x0003_0201));

        assert_eq!(contents.navmeshes.len(), 1);
        let nav = &contents.navmeshes[0];
        assert_eq!(nav.version, 11);
        assert_eq!(nav.cell_id, 0x0010_3df9);
        assert_eq!(nav.vertices.len(), 4);
        assert_eq!(nav.triangles.len(), 2);
        assert!(nav.triangles[0].is_edge_external(1));
        assert_eq!(nav.external_conns.len(), 1);
        assert_eq!(nav.external_conns[0].target_navm_id, 0x0017_7f71);
        assert_eq!(nav.external_conns[0].target_tri, 42);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn real_fnv_esm_parses_goodsprings_packages_navm_and_mesg_if_present() {
        let esm_path = Path::new("/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm");
        if !esm_path.is_file() {
            return;
        }
        let esm = EsmIndex::open(esm_path).expect("open real FalloutNV.esm");
        assert!(esm.packages.len() > 3000, "expected >3000 PACK records");
        assert!(esm.messages.len() > 800, "expected >800 MESG records");

        // Verify Goodsprings actors have real PKIDs
        for (edid, is_crea) in [
            ("DocMitchell", false),
            ("GSSunnySmiles", false),
            ("GSTrudy", false),
            ("GSEasyPete", false),
            ("GSChet", false),
            ("Victor", true),
        ] {
            let fid = if is_crea {
                esm.creatures
                    .values()
                    .find(|c| c.edid.eq_ignore_ascii_case(edid))
                    .map(|c| c.form_id)
            } else {
                esm.find_npc_by_edid(edid).map(|n| n.form_id)
            }
            .unwrap_or_else(|| panic!("missing actor {edid}"));
            let pks = esm.resolve_actor_packages(fid, is_crea);
            assert!(
                !pks.is_empty(),
                "expected non-empty PKID packages for {edid}"
            );
        }
        let victor_patrol = esm
            .find_package_by_edid("VGSVictorCircuitPatrol")
            .expect("VGSVictorCircuitPatrol");
        assert_eq!(victor_patrol.package_type, PACK_TYPE_PATROL);
        assert!(esm.find_message_by_edid("CGTutorialPipboy").is_some());

        // Verify real NAVM triangles load for all key Goodsprings interiors + exterior!
        for cname in [
            "GSDocMitchellHouse",
            "GSProspectorSaloonInterior",
            "GSGeneralStore",
            "GSGasStation",
        ] {
            let cell = esm.find_interior_cell(cname).unwrap();
            let contents = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
            let tri_count: usize = contents.navmeshes.iter().map(|n| n.triangles.len()).sum();
            assert!(
                tri_count >= 20,
                "expected >=20 NAVM tris in {cname}, got {tri_count}"
            );
        }
        let (_, gs_cell) = esm
            .find_exterior_cell_by_edid("WastelandNV", "Goodsprings")
            .unwrap();
        let gs_contents = esm.load_cell_contents(gs_cell.child_grup.unwrap()).unwrap();
        let gs_tris: usize = gs_contents.navmeshes.iter().map(|n| n.triangles.len()).sum();
        assert!(
            gs_tris >= 200,
            "expected >=200 NAVM tris in Goodsprings exterior, got {gs_tris}"
        );
    }

    #[test]
    fn esm_scpt_qust_stage_scripts_xprm_scri_and_repu_parse_cleanly() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // SCPT with SCHR, SLSD, SCVR, SCRO, SCDA (and SCTX that must NOT be retained)
        let mut scpt_body = Vec::new();
        scpt_body.extend_from_slice(&sub(b"EDID", b"TestTriggerScript\0"));
        let mut schr = vec![0u8; 20];
        schr[4..8].copy_from_slice(&1u32.to_le_bytes()); // ref_count
        schr[8..12].copy_from_slice(&4u32.to_le_bytes()); // compiled_size
        schr[12..16].copy_from_slice(&2u32.to_le_bytes()); // var_count
        schr[16..20].copy_from_slice(&0u32.to_le_bytes()); // object script
        scpt_body.extend_from_slice(&sub(b"SCHR", &schr));
        scpt_body.extend_from_slice(&sub(b"SCDA", &[0x1D, 0x00, 0x00, 0x00]));
        scpt_body.extend_from_slice(&sub(b"SCTX", b"scn TestTriggerScript\n"));
        let mut slsd1 = vec![0u8; 24];
        slsd1[0..4].copy_from_slice(&1u32.to_le_bytes());
        slsd1[16] = 1; // int/short
        scpt_body.extend_from_slice(&sub(b"SLSD", &slsd1));
        scpt_body.extend_from_slice(&sub(b"SCVR", b"bTriggered\0"));
        let mut slsd2 = vec![0u8; 24];
        slsd2[0..4].copy_from_slice(&2u32.to_le_bytes());
        slsd2[16] = 0; // float
        scpt_body.extend_from_slice(&sub(b"SLSD", &slsd2));
        scpt_body.extend_from_slice(&sub(b"SCVR", b"fTimer\0"));
        scpt_body.extend_from_slice(&sub(b"SCRO", &0x0010_4EAEu32.to_le_bytes()));
        esm_bytes.extend_from_slice(&grup(
            b"SCPT",
            0,
            &rec(b"SCPT", 0, 0x0010_521F, &scpt_body),
        ));

        // ACTI with SCRI
        let mut acti_body = Vec::new();
        acti_body.extend_from_slice(&sub(b"EDID", b"TestTriggerActi\0"));
        acti_body.extend_from_slice(&sub(b"SCRI", &0x0010_521Fu32.to_le_bytes()));
        esm_bytes.extend_from_slice(&grup(
            b"ACTI",
            0,
            &rec(b"ACTI", 0, 0x0010_521D, &acti_body),
        ));

        // NPC_ with SCRI
        let mut npc_body = Vec::new();
        npc_body.extend_from_slice(&sub(b"EDID", b"TestRingo\0"));
        npc_body.extend_from_slice(&sub(b"FULL", b"Ringo\0"));
        npc_body.extend_from_slice(&sub(b"SCRI", &0x0010_521Fu32.to_le_bytes()));
        esm_bytes.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(b"NPC_", 0, 0x0010_4C70, &npc_body),
        ));

        // QUST with SCRI, INDX stage result SCDA + SCRO (even without CNAM), and QOBJ + QSTA
        let mut qust_body = Vec::new();
        qust_body.extend_from_slice(&sub(b"EDID", b"VMS16b\0"));
        qust_body.extend_from_slice(&sub(b"FULL", b"Run Goodsprings Run\0"));
        qust_body.extend_from_slice(&sub(b"SCRI", &0x0010_521Fu32.to_le_bytes()));
        qust_body.extend_from_slice(&sub(b"INDX", &100i16.to_le_bytes()));
        qust_body.extend_from_slice(&sub(b"SCDA", &[0x1D, 0x00, 0x00, 0x00]));
        qust_body.extend_from_slice(&sub(b"SCRO", &0x0015_58E6u32.to_le_bytes()));
        qust_body.extend_from_slice(&sub(b"QOBJ", &10i32.to_le_bytes()));
        qust_body.extend_from_slice(&sub(b"NNAM", b"Kill Ringo.\0"));
        qust_body.extend_from_slice(&sub(b"QSTA", &0x0010_4C70u32.to_le_bytes()));
        esm_bytes.extend_from_slice(&grup(
            b"QUST",
            0,
            &rec(b"QUST", 0, 0x0015_EC5B, &qust_body),
        ));

        // REPU record
        let mut repu_body = Vec::new();
        repu_body.extend_from_slice(&sub(b"EDID", b"RepNVGoodsprings\0"));
        repu_body.extend_from_slice(&sub(b"FULL", b"Goodsprings\0"));
        repu_body.extend_from_slice(&sub(b"DATA", &15.0f32.to_le_bytes()));
        esm_bytes.extend_from_slice(&grup(
            b"REPU",
            0,
            &rec(b"REPU", 0, 0x0010_4C22, &repu_body),
        ));

        // CELL with XPRM TriggerBox REFR
        let mut cell_body = Vec::new();
        cell_body.extend_from_slice(&sub(b"EDID", b"TestSaloon\0"));
        cell_body.extend_from_slice(&sub(b"DATA", &[1u8]));
        let cell_rec = rec(b"CELL", 0, 0x0010_6185, &cell_body);
        let mut refr_body = Vec::new();
        refr_body.extend_from_slice(&sub(b"EDID", b"TestTriggerRef\0"));
        refr_body.extend_from_slice(&sub(b"NAME", &0x0010_521Du32.to_le_bytes()));
        let mut xprm = Vec::new();
        for v in [140.0f32, 300.0, 110.0, 0.8, 0.2, 0.1, 0.5] {
            xprm.extend_from_slice(&v.to_le_bytes());
        }
        xprm.extend_from_slice(&1u32.to_le_bytes()); // Box
        refr_body.extend_from_slice(&sub(b"XPRM", &xprm));
        let mut rdata = Vec::new();
        for v in [-225.0f32, -255.0, 3570.0, 0.0, 0.0, 0.0] {
            rdata.extend_from_slice(&v.to_le_bytes());
        }
        refr_body.extend_from_slice(&sub(b"DATA", &rdata));
        let refr_rec = rec(b"REFR", 0, 0x0010_521E, &refr_body);
        let cell_children = grup(&0x0010_6185u32.to_le_bytes(), 6, &refr_rec);
        let mut cell_all = Vec::new();
        cell_all.extend_from_slice(&cell_rec);
        cell_all.extend_from_slice(&cell_children);
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &cell_all));

        let tmp = std::env::temp_dir().join("openbryo_pr13_esm_test.esm");
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        let sc = esm.scripts.get(&0x0010_521F).unwrap();
        assert_eq!(sc.compiled_size, 4);
        assert_eq!(sc.var_count, 2);
        assert_eq!(sc.find_var_index("bTriggered"), Some(1));
        assert_eq!(sc.find_var_index("fTimer"), Some(2));
        assert_eq!(sc.refs, vec![0x0010_4EAE]);

        assert_eq!(esm.resolve_object_script(0x0010_521D), Some(0x0010_521F));
        assert_eq!(esm.resolve_object_script(0x0010_4C70), Some(0x0010_521F));

        let q = esm.quests.get(&0x0015_EC5B).unwrap();
        assert_eq!(q.script_id, Some(0x0010_521F));
        assert_eq!(q.stages.len(), 1);
        assert_eq!(q.stages[0].index, 100);
        assert_eq!(q.stages[0].result_scripts.len(), 1);
        assert_eq!(q.stages[0].result_scripts[0].refs, vec![0x0015_58E6]);
        assert_eq!(q.objectives[0].target_refs, vec![0x0010_4C70]);

        let rep = esm.find_reputation_by_edid("RepNVGoodsprings").unwrap();
        assert_eq!(rep.full_name, "Goodsprings");
        assert!((rep.positive_threshold - 15.0).abs() < 0.01);

        let cell = esm.find_interior_cell("TestSaloon").unwrap();
        let contents = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
        let prim = contents.refrs[0].primitive.expect("XPRM primitive");
        assert_eq!(prim.prim_type, 1);
        assert!((prim.bounds[0] - 140.0).abs() < 0.01);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn real_fnv_esm_parses_repu_xprm_triggers_and_quest_stage_scripts_if_present() {
        let esm_path = Path::new("/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm");
        if !esm_path.is_file() {
            return;
        }
        let esm = EsmIndex::open(esm_path).expect("open real FalloutNV.esm");
        assert!(esm.reputations.len() >= 10, "expected >=10 REPU records");
        let rep_gs = esm
            .find_reputation_by_edid("RepNVGoodsprings")
            .expect("RepNVGoodsprings");
        assert_eq!(rep_gs.full_name, "Goodsprings");
        assert!((rep_gs.positive_threshold - 15.0).abs() < 0.1);
        let rep_pg = esm
            .find_reputation_by_edid("RepNVPowderGanger")
            .expect("RepNVPowderGanger");
        assert_eq!(rep_pg.full_name, "Powder Gangers");
        assert!((rep_pg.positive_threshold - 30.0).abs() < 0.1);

        let vms16 = esm.find_quest_by_edid("VMS16").expect("VMS16");
        assert!(vms16.script_id.is_some());
        let st100 = vms16.stages.iter().find(|s| s.index == 100).expect("VMS16 stage 100");
        assert!(!st100.result_scripts.is_empty(), "VMS16 stage 100 has SCDA result script");

        let vms16b = esm.find_quest_by_edid("VMS16b").expect("VMS16b");
        assert!(vms16b.script_id.is_some());
        let st100b = vms16b.stages.iter().find(|s| s.index == 100).expect("VMS16b stage 100");
        assert!(!st100b.result_scripts.is_empty(), "VMS16b stage 100 has SCDA result script");

        let saloon = esm.find_interior_cell("GSProspectorSaloonInterior").unwrap();
        let sc = esm.load_cell_contents(saloon.child_grup.unwrap()).unwrap();
        let cobb_trig = sc
            .refrs
            .iter()
            .find(|r| r.edid.eq_ignore_ascii_case("GSJoeCobbTriggerRef"))
            .expect("GSJoeCobbTriggerRef in Saloon");
        let prim = cobb_trig.primitive.expect("GSJoeCobbTriggerRef XPRM");
        assert_eq!(prim.prim_type, 1);
        assert!(esm.resolve_object_script(cobb_trig.base_id).is_some());
    }

    #[test]
    fn esm_parses_xown_xrnk_furn_classification_and_radio_acti() {
        let chair_body = [
            sub(b"EDID", b"Chair01F\0"),
            sub(b"FULL", b"Chair\0"),
            sub(b"MODL", b"Furniture\\Chair01.nif\0"),
            sub(b"MNAM", &0x4000_0004u32.to_le_bytes()),
        ]
        .concat();
        let bench_body = [
            sub(b"EDID", b"SubCouchDirty01F\0"),
            sub(b"FULL", b"Ruined Couch\0"),
            sub(b"MODL", b"Furniture\\Couch01.nif\0"),
            sub(b"MNAM", &0x4000_0007u32.to_le_bytes()),
        ]
        .concat();
        let bed_body = [
            sub(b"EDID", b"NVbedtwin01\0"),
            sub(b"FULL", b"Bed\0"),
            sub(b"MODL", b"Furniture\\Bed01.nif\0"),
            sub(b"MNAM", &0x8000_0001u32.to_le_bytes()),
        ]
        .concat();
        let radio_body = [
            sub(b"EDID", b"VintageRadioNVStartONCountry\0"),
            sub(b"FULL", b"Radio\0"),
            sub(b"MODL", b"Clutter\\VintageRadio\\VintageRadio01.NIF\0"),
        ]
        .concat();
        let item_body = [
            sub(b"EDID", b"TestOwnedPistol\0"),
            sub(b"FULL", b"Silenced .22 Pistol\0"),
            sub(b"MODL", b"Weapons\\Pistol.nif\0"),
        ]
        .concat();

        let cell_body = [
            sub(b"EDID", b"TestOwnedStore\0"),
            sub(b"FULL", b"Owned General Store\0"),
            sub(b"DATA", &[0x01]),
            sub(b"XOWN", &0x0010_4C78u32.to_le_bytes()),
            sub(b"XRNK", &2i32.to_le_bytes()),
        ]
        .concat();
        let mut pos_rot = Vec::new();
        for f in [10.0f32, 20.0, 30.0, 0.0, 0.0, 1.5] {
            pos_rot.extend_from_slice(&f.to_le_bytes());
        }
        let refr_owned_body = [
            sub(b"NAME", &0x0000_9005u32.to_le_bytes()),
            sub(b"XOWN", &0x0010_4C78u32.to_le_bytes()),
            sub(b"XRNK", &1i32.to_le_bytes()),
            sub(b"DATA", &pos_rot),
        ]
        .concat();
        let refr_bed_body = [
            sub(b"NAME", &0x0000_9003u32.to_le_bytes()),
            sub(b"DATA", &pos_rot),
        ]
        .concat();

        let furn_grup = grup(
            b"FURN",
            0,
            &[
                rec(b"FURN", 0, 0x0000_9001, &chair_body),
                rec(b"FURN", 0, 0x0000_9002, &bench_body),
                rec(b"FURN", 0, 0x0000_9003, &bed_body),
            ]
            .concat(),
        );
        let acti_grup = grup(b"ACTI", 0, &rec(b"ACTI", 0, 0x0000_9004, &radio_body));
        let weap_grup = grup(b"WEAP", 0, &rec(b"WEAP", 0, 0x0000_9005, &item_body));
        let cell_id_bytes = 0x0000_9100u32.to_le_bytes();
        let cell_children = grup(
            &cell_id_bytes,
            6,
            &grup(
                &cell_id_bytes,
                9,
                &[
                    rec(b"REFR", 0, 0x0000_9201, &refr_owned_body),
                    rec(b"REFR", 0, 0x0000_9202, &refr_bed_body),
                ]
                .concat(),
            ),
        );
        let cell_grup = grup(
            b"CELL",
            0,
            &[rec(b"CELL", 0, 0x0000_9100, &cell_body), cell_children].concat(),
        );
        let esm_bytes = [
            rec(b"TES4", 0, 0, &[]),
            furn_grup,
            acti_grup,
            weap_grup,
            cell_grup,
        ]
        .concat();

        let tmp = std::env::temp_dir().join("openbryo_pr14_xown_furn_test.esm");
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        assert_eq!(
            esm.base_objects.get(&0x9001).unwrap().furniture_kind(),
            Some(FurnitureKind::Chair)
        );
        assert_eq!(
            esm.base_objects.get(&0x9002).unwrap().furniture_kind(),
            Some(FurnitureKind::Bench)
        );
        assert_eq!(
            esm.base_objects.get(&0x9003).unwrap().furniture_kind(),
            Some(FurnitureKind::Bed)
        );
        let radio = esm.base_objects.get(&0x9004).unwrap();
        assert!(radio.is_radio_object());
        assert!(radio.radio_starts_on());

        let cell = esm.find_interior_cell("TestOwnedStore").unwrap();
        assert_eq!(cell.owner_id, Some(0x0010_4C78));
        assert_eq!(cell.owner_rank, Some(2));
        let cc = esm.load_cell_contents(cell.child_grup.unwrap()).unwrap();
        assert_eq!(cc.refrs[0].owner_id, Some(0x0010_4C78));
        assert_eq!(cc.refrs[0].owner_rank, Some(1));
        assert_eq!(cc.refrs[1].owner_id, None);
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn real_fnv_esm_parses_xown_furniture_and_radios_if_present() {
        let esm_path = Path::new("/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm");
        if !esm_path.is_file() {
            return;
        }
        let esm = EsmIndex::open(esm_path).expect("open real FalloutNV.esm");

        // Owned interiors vs unowned clinic/shack
        let store = esm.find_interior_cell("GSGeneralStore").unwrap();
        assert!(store.owner_id.is_some(), "GSGeneralStore should have Chet cell XOWN");
        let saloon = esm.find_interior_cell("GSProspectorSaloonInterior").unwrap();
        assert!(saloon.owner_id.is_some(), "GSProspectorSaloonInterior should have Trudy cell XOWN");
        let clinic = esm.find_interior_cell("GSDocMitchellHouse").unwrap();
        assert_eq!(clinic.owner_id, None, "GSDocMitchellHouse cell itself is unowned");
        let victor = esm.find_interior_cell("GSShackVictorInt").unwrap();
        assert_eq!(victor.owner_id, None, "Victor's Shack cell is unowned");

        // Real REFR XOWN in GSGeneralStore
        let store_c = esm.load_cell_contents(store.child_grup.unwrap()).unwrap();
        let owned_count = store_c.refrs.iter().filter(|r| r.owner_id.is_some()).count();
        assert!(owned_count >= 3, "expected >= 3 explicit REFR XOWN in GSGeneralStore, got {owned_count}");

        // Real FURN chairs & beds in Victor's Shack & Doc Mitchell's House
        let victor_c = esm.load_cell_contents(victor.child_grup.unwrap()).unwrap();
        let mut has_unowned_bed = false;
        let mut has_bench = false;
        let mut has_radio = false;
        for r in &victor_c.refrs {
            if let Some(base) = esm.base_objects.get(&r.base_id) {
                match base.furniture_kind() {
                    Some(FurnitureKind::Bed) if r.owner_id.is_none() => has_unowned_bed = true,
                    Some(FurnitureKind::Bench) => has_bench = true,
                    _ => {}
                }
                if base.is_radio_object() {
                    has_radio = true;
                }
            }
        }
        assert!(has_unowned_bed, "expected unowned Bed in GSShackVictorInt");
        assert!(has_bench, "expected Ruined Couch Bench in GSShackVictorInt");
        assert!(has_radio, "expected interactive tabletop Radio in GSShackVictorInt");

        // Real tabletop radio in Prospector Saloon
        let saloon_c = esm.load_cell_contents(saloon.child_grup.unwrap()).unwrap();
        let saloon_radios = saloon_c
            .refrs
            .iter()
            .filter(|r| esm.base_objects.get(&r.base_id).map(|b| b.is_radio_object()).unwrap_or(false))
            .count();
        assert!(saloon_radios >= 1, "expected tabletop Radio in GSProspectorSaloonInterior");
    }
}
