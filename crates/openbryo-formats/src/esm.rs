//! Streaming/indexed Bethesda ESM/ESP parser (Fallout 3 / Fallout: New Vegas).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;

use crate::{normalize_vfs_path, FormatError, Result};

pub const REC_FLAG_MASTER: u32 = 0x0000_0001;
pub const REC_FLAG_DELETED: u32 = 0x0000_0020;
pub const REC_FLAG_INITIALLY_DISABLED: u32 = 0x0000_0800;
const REC_FLAG_COMPRESSED: u32 = 0x0004_0000;
const REC_FLAG_STARTS_DEAD: u32 = 0x0008_0000;
/// Record header flag `0x0400` (`Persistent` reference).
const REC_FLAG_PERSISTENT: u32 = 0x0000_0400;

/// `NPC_` / `CREA` `ACBS[0..4]` bitflags (Fallout 3 / Fallout: New Vegas).
pub const ACBS_FLAG_FEMALE: u32 = 0x0000_0001;
pub const ACBS_FLAG_ESSENTIAL: u32 = 0x0000_0002;
pub const ACBS_FLAG_RESPAWN: u32 = 0x0000_0008;

/// `CONT` `DATA[0]` bitflags (`0x02` = Respawns on cell reset).
pub const CONT_FLAG_RESPAWN: u8 = 0x02;

/// `REFR`/`ACHR`/`ACRE` `XESP` enable-parent flags.
pub const XESP_FLAG_OPPOSITE: u8 = 0x01;
pub const XESP_FLAG_POP_IN: u8 = 0x02;

/// Base record types that can carry a `MODL` mesh (and optional `MODS` alternate textures).
const BASE_OBJECT_TYPES: &[[u8; 4]] = &[
    *b"STAT", *b"MSTT", *b"ACTI", *b"DOOR", *b"CONT", *b"FURN", *b"TREE", *b"LIGH", *b"MISC",
    *b"WEAP", *b"ARMO", *b"BOOK", *b"ALCH", *b"AMMO", *b"TERM", *b"NOTE", *b"KEYM", *b"TACT",
    *b"IDLM", *b"SCOL", *b"PWAT", *b"INGR",
];

/// Every Bethesda ESM/ESP record signature parsed by `EsmIndex` (top-level + `TES4` + cell/world/dialogue children).
/// Covers all 108/108 distinct record signatures present in Fallout: New Vegas (`FalloutNV.esm`).
pub const PARSED_RECORD_SIGNATURES: &[[u8; 4]] = &[
    *b"TES4", *b"STAT", *b"MSTT", *b"ACTI", *b"DOOR", *b"CONT", *b"FURN", *b"TREE", *b"LIGH",
    *b"MISC", *b"WEAP", *b"ARMO", *b"BOOK", *b"ALCH", *b"AMMO", *b"TERM", *b"NOTE", *b"KEYM",
    *b"TACT", *b"IDLM", *b"SCOL", *b"PWAT", *b"INGR", *b"FACT", *b"AMEF", *b"CSNO", *b"CCRD",
    *b"CDCK", *b"CMNY", *b"ARMA", *b"SOUN", *b"NPC_", *b"CREA", *b"RACE", *b"HAIR", *b"HDPT",
    *b"EYES", *b"LVLI", *b"LVLC", *b"FLST", *b"QUST", *b"GLOB", *b"SCPT", *b"VTYP", *b"LSCR",
    *b"PACK", *b"MESG", *b"REPU", *b"IMAD", *b"IMGS", *b"IDLE", *b"MUSC", *b"MGEF", *b"SPEL",
    *b"GMST", *b"PERK", *b"ENCH", *b"PROJ", *b"EXPL", *b"BPTD", *b"CSTY", *b"RCCT", *b"RCPE",
    *b"IMOD", *b"WTHR", *b"CLMT", *b"LVLN", *b"DIAL", *b"TXST", *b"LTEX", *b"CELL", *b"WRLD",
    *b"REGN", *b"NAVI", *b"LGTM", *b"WATR", *b"CHAL", *b"CHIP", *b"CLAS", *b"AVIF", *b"MICN",
    *b"IPCT", *b"IPDS", *b"RGDL", *b"EFSH", *b"GRAS", *b"CAMS", *b"CPTH", *b"ADDN", *b"LSCT",
    *b"HUNG", *b"DEHY", *b"SLPD", *b"RADS", *b"ECZN", *b"DOBJ", *b"DEBR", *b"MSET", *b"ALOC",
    *b"ASPC", *b"ANIO", *b"INFO", *b"REFR", *b"ACHR", *b"ACRE", *b"PGRE", *b"NAVM", *b"LAND",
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
    pub desc: String,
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

/// `SOUN::SNDD` / `SOUN::SNDX` bitflags.
pub const SOUN_FLAG_RANDOM_FREQ_SHIFT: u16 = 0x0001;
pub const SOUN_FLAG_PLAY_AT_RANDOM: u16 = 0x0002;
pub const SOUN_FLAG_ENV_IGNORED: u16 = 0x0004;
pub const SOUN_FLAG_RANDOM_LOCATION: u16 = 0x0008;
pub const SOUN_FLAG_LOOPING: u16 = 0x0010;
pub const SOUN_FLAG_MENU_SOUND: u16 = 0x0020;
pub const SOUN_FLAG_IS_2D: u16 = 0x0040;
pub const SOUN_FLAG_IS_360_LFE: u16 = 0x0080;
pub const SOUN_FLAG_DIALOGUE_SOUND: u16 = 0x0100;
pub const SOUN_FLAG_ENVELOPE_FAST: u16 = 0x0200;
pub const SOUN_FLAG_ENVELOPE_SLOW: u16 = 0x0400;
pub const SOUN_FLAG_RADIUS_2D: u16 = 0x0800;
pub const SOUN_FLAG_MUTE_WHEN_SUBMERGED: u16 = 0x1000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoundRecord {
    pub form_id: u32,
    pub edid: String,
    /// Normalized VFS path or directory prefix under `sound\...`.
    pub filename: String,
    /// Minimum attenuation distance byte (`* 5.0` Gamebryo units).
    pub min_atten_dist: u8,
    /// Maximum attenuation distance byte (`* 100.0` Gamebryo units; `0` -> `1000.0`).
    pub max_atten_dist: u8,
    /// Frequency adjustment percent offset (`-100..=100`).
    pub freq_adj: i8,
    /// `SOUN_FLAG_*` bitmask from `SNDD`/`SNDX` bytes `4..6`.
    pub flags: u16,
    /// Static attenuation in hundredths of dB (centibels; positive attenuates).
    pub static_atten_cb: i16,
    /// Stop time byte (`b * 24.0 / 256.0` hours).
    pub stop_time: u8,
    /// Start time byte (`b * 24.0 / 256.0` hours).
    pub start_time: u8,
}

impl SoundRecord {
    /// True when this sound is scheduled to play at `hour` (`0.0..24.0`).
    /// When `start_time == stop_time`, plays 24 hours a day.
    #[inline]
    pub fn is_active_at_hour(&self, hour: f32) -> bool {
        if self.start_time == self.stop_time {
            return true;
        }
        let start = (self.start_time as f32) * (24.0 / 256.0);
        let stop = (self.stop_time as f32) * (24.0 / 256.0);
        let h = hour.rem_euclid(24.0);
        if start < stop {
            h >= start && h < stop
        } else {
            h >= start || h < stop
        }
    }

    #[inline]
    pub fn min_dist_units(&self) -> f32 {
        (self.min_atten_dist as f32) * 5.0
    }

    #[inline]
    pub fn max_dist_units(&self) -> f32 {
        if self.max_atten_dist == 0 {
            1000.0
        } else {
            (self.max_atten_dist as f32) * 100.0
        }
    }

    #[inline]
    pub fn static_gain(&self) -> f32 {
        10.0f32
            .powf(-(self.static_atten_cb.max(0) as f32) / 2000.0)
            .clamp(0.0, 1.0)
    }

    #[inline]
    pub fn is_looping(&self) -> bool {
        (self.flags & SOUN_FLAG_LOOPING) != 0
    }

    #[inline]
    pub fn is_2d(&self) -> bool {
        (self.flags & SOUN_FLAG_IS_2D) != 0
    }

    #[inline]
    pub fn is_random_freq(&self) -> bool {
        (self.flags & SOUN_FLAG_RANDOM_FREQ_SHIFT) != 0
    }

    #[inline]
    pub fn mute_when_submerged(&self) -> bool {
        (self.flags & SOUN_FLAG_MUTE_WHEN_SUBMERGED) != 0
    }

    #[inline]
    pub fn base_pitch_rate(&self) -> f32 {
        (1.0 + (self.freq_adj.clamp(-100, 100) as f32) / 100.0).clamp(0.25, 4.0)
    }
}

/// Bethesda `TACT` Talking Activator record (e.g. radio stations, PA speakers, intercoms).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TactRecord {
    pub form_id: u32,
    pub edid: String,
    pub name: String,
    pub model: Option<String>,
    /// `VNAM`: Voice Type (`VTYP`) FormID.
    pub voice_type_id: Option<u32>,
    /// `SNAM`: Looping sound (`SOUN`) FormID.
    pub loop_sound_id: Option<u32>,
    /// `INAM`: Radio template (`SOUN`) FormID.
    pub radio_template_id: Option<u32>,
    /// `SCRI`: Attached object script (`SCPT`) FormID.
    pub script_id: Option<u32>,
}

/// Placed persistent radio broadcast transmitter collected from `REFR::XRDO`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RadioTransmitter {
    pub refr_id: u32,
    pub base_id: u32,
    pub world_or_cell_id: u32,
    pub pos: [f32; 3],
    pub radius: f32,
    /// `XRDO` broadcast type: `0 = Radius`, `1 = Everywhere`, `2 = Worldspace+LinkedInteriors`,
    /// `3 = LinkedInteriors`, `4 = CurrentCellOnly`.
    pub broadcast_type: u8,
    pub static_pct: f32,
    pub name: String,
    pub voice_type_id: Option<u32>,
    pub initially_disabled: bool,
}

/// FNV `LIGH::DATA` bitflags.
pub const LIGH_FLAG_DYNAMIC: u32 = 0x0001;
pub const LIGH_FLAG_CAN_CARRY: u32 = 0x0002;
pub const LIGH_FLAG_NEGATIVE: u32 = 0x0004;
pub const LIGH_FLAG_FLICKER: u32 = 0x0008;
pub const LIGH_FLAG_OFF_BY_DEFAULT: u32 = 0x0020;
pub const LIGH_FLAG_FLICKER_SLOW: u32 = 0x0040;
pub const LIGH_FLAG_PULSE: u32 = 0x0080;
pub const LIGH_FLAG_PULSE_SLOW: u32 = 0x0100;
pub const LIGH_FLAG_SPOT_LIGHT: u32 = 0x0200;
pub const LIGH_FLAG_SPOT_SHADOW: u32 = 0x0400;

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
        (self.flags & LIGH_FLAG_OFF_BY_DEFAULT) != 0
    }

    pub fn is_negative(&self) -> bool {
        (self.flags & LIGH_FLAG_NEGATIVE) != 0
    }

    pub fn is_flicker_fast(&self) -> bool {
        (self.flags & LIGH_FLAG_FLICKER) != 0
    }

    pub fn is_flicker_slow(&self) -> bool {
        (self.flags & LIGH_FLAG_FLICKER_SLOW) != 0
    }

    pub fn is_pulse_fast(&self) -> bool {
        (self.flags & LIGH_FLAG_PULSE) != 0
    }

    pub fn is_pulse_slow(&self) -> bool {
        (self.flags & LIGH_FLAG_PULSE_SLOW) != 0
    }

    pub fn is_spot_light(&self) -> bool {
        (self.flags & (LIGH_FLAG_SPOT_LIGHT | LIGH_FLAG_SPOT_SHADOW)) != 0
    }

    pub fn is_flicker(&self) -> bool {
        (self.flags
            & (LIGH_FLAG_FLICKER
                | LIGH_FLAG_FLICKER_SLOW
                | LIGH_FLAG_PULSE
                | LIGH_FLAG_PULSE_SLOW))
            != 0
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
    /// `0` = float/ref, `1` = int/short.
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

/// Sentinel high-16-bit tag stored in `ScriptRecord::refs` / `CompiledScript::refs` for
/// Gamebryo `SCRV` (local `ref` variable index) entries so 1-based `SCRO`/`SCRV` reference
/// indices stay 100% aligned with compiled `SCDA` bytecode!
/// Low 16 bits hold the 1-based local variable index (`var_idx`).
pub const SCRV_REF_TAG: u32 = 0xFFFF_0000;

/// Compiled `SCDA` bytecode block + 1-based `SCRO`/`SCRV` reference table (used by `INFO`/`QUST`/`PACK` result scripts).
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
/// Merchant repair service flag (`NPC_` `AIDT[8..12]` / `CLAS` `DATA[20..24]`).
pub const AIDT_SERVICE_REPAIR: u32 = 0x0002_0000;

#[derive(Clone, Debug)]
pub struct NpcRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub is_female: bool,
    /// Raw `ACBS[0..4]` bitflags (`0x01` Female, `0x02` Essential, `0x08` Respawn).
    pub acbs_flags: u32,
    pub level: i16,
    pub base_health: i32,
    pub aggression: u8,
    /// `AIDT[8..12]` merchant services bitmask (Weapons/Armor/Alcohol/Books/Food/Chems/Stimpaks/Misc/Repair).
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
    /// `ZNAM` attached `CSTY` Combat Style FormID.
    pub combat_style_id: Option<u32>,
    /// `CNAM` attached `CLAS` NPC Class FormID.
    pub class_id: Option<u32>,
    /// True when the `NPC_` record header carries `0x0008_0000` (`StartsDead`).
    pub starts_dead: bool,
    /// Effective Repair skill parsed from `DNAM` (`base[7] + offset[7]`, `0` when absent/Pack v24).
    pub repair_skill: u8,
    /// FaceGen symmetric geometry morph weights (`FGGS`, 50 `f32` = 200 B; `None` if absent/all-zero).
    pub fggs: Option<[f32; 50]>,
    /// FaceGen asymmetric geometry morph weights (`FGGA`, 30 `f32` = 120 B; `None` if absent/all-zero).
    pub fgga: Option<[f32; 30]>,
    /// FaceGen symmetric texture tint weights (`FGTS`, 50 `f32` = 200 B; `None` if absent/all-zero).
    pub fgts: Option<[f32; 50]>,
    /// Milestone M12 (Pack v32): `ACBS`/`AIDT`/`DATA`/`DNAM` base stats (SPECIAL, skills, AI traits).
    pub stats: ActorBaseStats,
}

/// `ACBS[0..4]` flag `0x80`: `ACBS.level` is a PC level multiplier scaled by `1000`.
pub const ACBS_FLAG_PC_LEVEL_MULT: u32 = 0x0000_0080;
/// `ACBS[22..24]` template flags (`TPLT` "Use ..." toggles).
pub const TPLT_USE_TRAITS: u16 = 0x0001;
pub const TPLT_USE_STATS: u16 = 0x0002;
pub const TPLT_USE_FACTIONS: u16 = 0x0004;
pub const TPLT_USE_ACTOR_EFFECTS: u16 = 0x0008;
pub const TPLT_USE_AI_DATA: u16 = 0x0010;
pub const TPLT_USE_AI_PACKAGES: u16 = 0x0020;
pub const TPLT_USE_MODEL_ANIM: u16 = 0x0040;
pub const TPLT_USE_BASE_DATA: u16 = 0x0080;
pub const TPLT_USE_INVENTORY: u16 = 0x0100;
pub const TPLT_USE_SCRIPT: u16 = 0x0200;

/// `AIDT[0]` aggression levels.
pub const AGGRESSION_UNAGGRESSIVE: u8 = 0;
pub const AGGRESSION_AGGRESSIVE: u8 = 1;
pub const AGGRESSION_VERY_AGGRESSIVE: u8 = 2;
pub const AGGRESSION_FRENZIED: u8 = 3;

/// Order of the 14 FNV skill actor values (`AV 32..=45`) as stored in `NPC_::DNAM`.
pub const FNV_SKILL_AV_BASE: u32 = 32;
/// Actor value index of `Guns` (`DNAM` skill slot 9).
pub const AV_GUNS: u32 = 41;
pub const AV_ENERGY_WEAPONS: u32 = 34;
pub const AV_MELEE_WEAPONS: u32 = 38;
pub const AV_UNARMED: u32 = 45;
pub const AV_EXPLOSIVES: u32 = 35;
pub const AV_BIG_GUNS: u32 = 33;

/// Milestone M12: base actor statistics parsed from `NPC_`/`CREA` `ACBS`, `AIDT`, `DATA`, `DNAM`.
///
/// Layouts were confirmed against `FalloutNV.esm`:
/// - `ACBS` (24 B): flags u32, fatigue u16, barter gold u16, level i16, calc min u16, calc max u16,
///   speed mult u16, karma f32, disposition base i16, template flags u16.
/// - `AIDT` (20 B): aggression, confidence, energy, responsibility, mood, 3 unused, services u32,
///   teaches i8, max training u8, assistance u8, aggro radius behavior u8, aggro radius i32.
/// - `NPC_::DATA` (11 B): base health i32 + 7 SPECIAL bytes.
/// - `NPC_::DNAM` (28 B): 14 skill values + 14 skill offsets (AV 32..=45 order).
/// - `CREA::DATA` (17 B): type, combat skill, magic skill, stealth skill, health u16, 2 unused,
///   damage i16, 7 SPECIAL bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActorBaseStats {
    /// `false` for records decoded from Pack v13..=v31 (stats absent) or synthetic tests.
    pub parsed: bool,
    pub special: [u8; 7],
    /// Effective skills (base + offset) in `AV 32..=45` order; all zero for creatures.
    pub skills: [u8; 14],
    pub fatigue: u16,
    pub barter_gold: u16,
    pub calc_min_level: u16,
    pub calc_max_level: u16,
    pub speed_mult: u16,
    pub karma: f32,
    pub disposition_base: i16,
    pub template_flags: u16,
    pub confidence: u8,
    pub energy: u8,
    pub responsibility: u8,
    pub mood: u8,
    pub assistance: u8,
    pub aggro_radius_behavior: u8,
    pub aggro_radius: i32,
    /// `CREA::DATA[0]` creature type (`0=Animal .. 7=Giant`).
    pub creature_type: u8,
    pub combat_skill: u8,
    pub magic_skill: u8,
    pub stealth_skill: u8,
}

impl Default for ActorBaseStats {
    fn default() -> Self {
        Self {
            parsed: false,
            special: [5; 7],
            skills: [0; 14],
            fatigue: 0,
            barter_gold: 0,
            calc_min_level: 0,
            calc_max_level: 0,
            speed_mult: 100,
            karma: 0.0,
            disposition_base: 35,
            template_flags: 0,
            confidence: 2,
            energy: 50,
            responsibility: 50,
            mood: 0,
            assistance: 0,
            aggro_radius_behavior: 0,
            aggro_radius: 0,
            creature_type: 0,
            combat_skill: 0,
            magic_skill: 0,
            stealth_skill: 0,
        }
    }
}

impl ActorBaseStats {
    /// Effective skill value for actor value `av` (`32..=45`), or `None` outside the skill range.
    pub fn skill_av(&self, av: u32) -> Option<u8> {
        if (FNV_SKILL_AV_BASE..FNV_SKILL_AV_BASE + 14).contains(&av) {
            Some(self.skills[(av - FNV_SKILL_AV_BASE) as usize])
        } else {
            None
        }
    }

    fn apply_acbs(&mut self, d: &[u8]) {
        if d.len() < 24 {
            return;
        }
        self.parsed = true;
        self.fatigue = u16::from_le_bytes([d[4], d[5]]);
        self.barter_gold = u16::from_le_bytes([d[6], d[7]]);
        self.calc_min_level = u16::from_le_bytes([d[10], d[11]]);
        self.calc_max_level = u16::from_le_bytes([d[12], d[13]]);
        self.speed_mult = u16::from_le_bytes([d[14], d[15]]);
        let k = f32_le(&d[16..20]);
        self.karma = if k.is_finite() { k } else { 0.0 };
        self.disposition_base = i16::from_le_bytes([d[20], d[21]]);
        self.template_flags = u16::from_le_bytes([d[22], d[23]]);
    }

    fn apply_aidt(&mut self, d: &[u8]) {
        if d.len() < 5 {
            return;
        }
        self.parsed = true;
        self.confidence = d[1];
        self.energy = d[2];
        self.responsibility = d[3];
        self.mood = d[4];
        if d.len() >= 20 {
            self.assistance = d[14];
            self.aggro_radius_behavior = d[15];
            self.aggro_radius = i32_le(&d[16..20]);
        }
    }

    /// Parse `ACBS`/`AIDT`/`DATA`/`DNAM` of an `NPC_` record body.
    pub fn parse_npc(body: &[u8]) -> Self {
        let mut s = Self::default();
        for (sig, d) in SubrecordIter::new(body) {
            match &sig {
                b"ACBS" => s.apply_acbs(d),
                b"AIDT" => s.apply_aidt(d),
                b"DATA" if d.len() >= 11 => {
                    s.parsed = true;
                    s.special.copy_from_slice(&d[4..11]);
                }
                b"DNAM" if d.len() >= 28 => {
                    s.parsed = true;
                    for i in 0..14 {
                        let v = d[i] as i32 + (d[14 + i] as i8) as i32;
                        s.skills[i] = v.clamp(0, 100) as u8;
                    }
                }
                _ => {}
            }
        }
        s
    }

    /// Parse `ACBS`/`AIDT`/`DATA` of a `CREA` record body.
    pub fn parse_crea(body: &[u8]) -> Self {
        let mut s = Self::default();
        for (sig, d) in SubrecordIter::new(body) {
            match &sig {
                b"ACBS" => s.apply_acbs(d),
                b"AIDT" => s.apply_aidt(d),
                b"DATA" if d.len() >= 17 => {
                    s.parsed = true;
                    s.creature_type = d[0];
                    s.combat_skill = d[1];
                    s.magic_skill = d[2];
                    s.stealth_skill = d[3];
                    s.special.copy_from_slice(&d[10..17]);
                }
                _ => {}
            }
        }
        s
    }
}

/// Effective actor level honoring `ACBS` PC-level-mult (`level/1000 × pc_level`, clamped to calc min/max).
pub fn effective_actor_level(acbs_flags: u32, level: i16, stats: &ActorBaseStats, pc_level: u32) -> u32 {
    if (acbs_flags & ACBS_FLAG_PC_LEVEL_MULT) != 0 {
        let mult = (level.max(0) as f32) / 1000.0;
        let mut lv = (mult * pc_level.max(1) as f32).round().max(1.0) as u32;
        if stats.calc_min_level > 0 {
            lv = lv.max(stats.calc_min_level as u32);
        }
        if stats.calc_max_level > 0 {
            lv = lv.min(stats.calc_max_level as u32);
        }
        lv.max(1)
    } else {
        level.max(1) as u32
    }
}

impl NpcRecord {
    /// Effective level honoring the `ACBS` PC-level-mult flag.
    pub fn effective_level(&self, pc_level: u32) -> u32 {
        effective_actor_level(self.acbs_flags, self.level, &self.stats, pc_level)
    }

    pub fn is_merchant(&self) -> bool {
        (self.services & AIDT_SERVICE_BARTER_MASK) != 0
    }

    pub fn offers_repair(&self) -> bool {
        (self.services & AIDT_SERVICE_REPAIR) != 0
    }

    /// True when `ACBS` bit `0x08` (`Respawn`) is set (generic non-unique respawning NPCs).
    pub fn respawns(&self) -> bool {
        (self.acbs_flags & ACBS_FLAG_RESPAWN) != 0
    }

    /// True when `ACBS` bit `0x02` (`Essential`) is set.
    pub fn is_essential(&self) -> bool {
        (self.acbs_flags & ACBS_FLAG_ESSENTIAL) != 0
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
    /// Raw `ACBS[0..4]` bitflags (`0x02` Essential, `0x08` Respawn).
    pub acbs_flags: u32,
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
    /// `ZNAM` attached `CSTY` Combat Style FormID.
    pub combat_style_id: Option<u32>,
    /// `PNAM` attached `BPTD` Body Part Data FormID.
    pub body_part_data_id: Option<u32>,
    /// `KFFZ` NUL-separated list of explicit creature `.kf` animation filenames.
    pub kffz: Vec<String>,
    /// `CSCR` inherited creature animation/sound template FormID (`CREA`).
    pub cscr: Option<u32>,
    /// True when the `CREA` record header carries `0x0008_0000` (`StartsDead`).
    pub starts_dead: bool,
    /// Milestone M12 (Pack v32): `ACBS`/`AIDT`/`DATA` base stats (SPECIAL, combat skill, AI traits).
    pub stats: ActorBaseStats,
}

impl CreaRecord {
    /// Effective level honoring the `ACBS` PC-level-mult flag.
    pub fn effective_level(&self, pc_level: u32) -> u32 {
        effective_actor_level(self.acbs_flags, self.level, &self.stats, pc_level)
    }

    /// True when `ACBS` bit `0x08` (`Respawn`) is set.
    pub fn respawns(&self) -> bool {
        (self.acbs_flags & ACBS_FLAG_RESPAWN) != 0
    }

    /// True when `ACBS` bit `0x02` (`Essential`) is set.
    pub fn is_essential(&self) -> bool {
        (self.acbs_flags & ACBS_FLAG_ESSENTIAL) != 0
    }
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

/// Biped slot flag for Pip-Boy (`ARMO`/`ARMA` `BMDT` bit 6).
pub const BMDT_PIPBOY: u32 = 1 << 6;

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
    /// `EITM` attached `ENCH` object enchantment FormID (bonus SPECIAL/skills/DT/RadResist).
    pub enchantment_id: Option<u32>,
    /// `REPL` attached `FLST` repair item list FormID.
    pub repair_list_id: Option<u32>,
    /// `SCRI` attached object script FormID (used by FNV faction disguise armors).
    pub script_id: Option<u32>,
    /// `BIPL` attached `FLST` Biped Model List FormID (references `ARMA` gloves/sleeves/addons).
    pub biped_model_list_id: Option<u32>,
}

/// Bethesda Fallout: New Vegas `WEAP::DNAM` weapon mod effect codes (`DNAM[140..152]`).
pub const WEAP_MOD_NONE: u32 = 0;
pub const WEAP_MOD_INCREASE_DAMAGE: u32 = 1;
pub const WEAP_MOD_INCREASE_CLIP: u32 = 2;
pub const WEAP_MOD_DECREASE_SPREAD: u32 = 3;
pub const WEAP_MOD_DECREASE_WEIGHT: u32 = 4;
pub const WEAP_MOD_REGENERATE_AMMO: u32 = 5;
pub const WEAP_MOD_REGENERATE_AMMO_ALT: u32 = 6;
pub const WEAP_MOD_DECREASE_EQUIP_TIME: u32 = 7;
pub const WEAP_MOD_INCREASE_FIRE_RATE: u32 = 8;
pub const WEAP_MOD_INCREASE_PROJ_SPEED: u32 = 9;
pub const WEAP_MOD_INCREASE_MAX_COND: u32 = 10;
pub const WEAP_MOD_SILENCE: u32 = 11;
pub const WEAP_MOD_SPLIT_BEAM: u32 = 12;
pub const WEAP_MOD_VATS_BONUS: u32 = 13;
pub const WEAP_MOD_INCREASE_ZOOM: u32 = 14;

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
    /// `DNAM[36..40]` attached `PROJ` projectile FormID.
    pub projectile_id: Option<u32>,
    /// `EITM` attached `ENCH` object enchantment FormID.
    pub enchantment_id: Option<u32>,
    /// `REPL` attached `FLST` repair item list FormID.
    pub repair_list_id: Option<u32>,
    /// `CRDT[0..2]` critical hit bonus damage.
    pub crit_damage: i16,
    /// `CRDT[4..8]` critical hit chance multiplier.
    pub crit_mult: f32,
    /// `WMI1`/`WMI2`/`WMI3` attachable `IMOD` weapon modification FormIDs (slots 0..=2).
    pub mod_ids: [Option<u32>; 3],
    /// `DNAM[140..152]` effect codes + `DNAM[152..164]` effect values for slots 0..=2.
    pub mod_effects: [(u32, f32); 3],
    /// `INAM` attached `IPDS` Impact Data Set FormID.
    pub impact_data_set_id: Option<u32>,
    /// `WNAM` optional 1st-person `STAT` model FormID.
    pub first_person_model_id: Option<u32>,
    /// `DNAM[15]` reload animation index (`0 = A .. 22 = W`, `255 = default`).
    pub reload_anim: u8,
    /// `DNAM[41]` attack animation group index (`255 = default`).
    pub attack_anim: u8,
    /// `DNAM[88..92]` animation shots per second (`fire_rate`, `0.0` if absent).
    pub fire_rate: f32,
    /// `EAMT` optional embedded weapon ammo/actor value.
    pub embedded_ammo: Option<u16>,
    /// Milestone M12 (Pack v32): remaining `DNAM` combat fields.
    pub combat: WeaponCombatData,
}

/// `WEAP::DNAM[12]` flag `0x02`: automatic weapon (uses `DNAM[64]` fire rate).
pub const WEAP_FLAG1_AUTOMATIC: u8 = 0x02;

/// Milestone M12: `WEAP::DNAM` combat fields beyond the legacy subset.
///
/// Offsets confirmed on `FalloutNV.esm` (`WeapNV9mmPistol`, `WeapNVCaravanShotgun` (7 projectiles),
/// `WeapNV9mmSubmachineGun` (automatic, 11 shots/s), `WeapNVVarmintRifle`, `WeapNVMachete`):
/// `12` flags1 u8, `14` ammo use u8, `40` base VATS to-hit u8, `42` projectile count u8,
/// `44`/`48` min/max range f32, `56` flags2 u32, `60` anim attack mult f32, `64` fire rate f32,
/// `68` AP override f32, `92` anim reload time f32, `104` skill AV i32, `116` limb damage mult f32,
/// `120` resist AV i32, `128`/`132` semi-auto fire delay min/max f32, `168` strength req u32,
/// `200` skill req u32.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponCombatData {
    /// `false` when the `DNAM` extension is absent (Pack v13..=v31 or synthetic weapons).
    pub parsed: bool,
    pub flags1: u8,
    pub ammo_use: u8,
    pub vats_to_hit: u8,
    pub projectile_count: u8,
    pub min_range: f32,
    pub max_range: f32,
    pub flags2: u32,
    pub anim_attack_mult: f32,
    /// Shots per second for automatic weapons.
    pub auto_fire_rate: f32,
    pub ap_override: f32,
    pub anim_reload_time: f32,
    /// Governing skill actor value (`-1`/`0` when unset).
    pub skill_av: i32,
    pub limb_damage_mult: f32,
    pub resist_av: i32,
    pub semi_auto_delay_min: f32,
    pub semi_auto_delay_max: f32,
    pub strength_req: u32,
    pub skill_req: u32,
}

impl Default for WeaponCombatData {
    fn default() -> Self {
        Self {
            parsed: false,
            flags1: 0,
            ammo_use: 1,
            vats_to_hit: 0,
            projectile_count: 1,
            min_range: 0.0,
            max_range: 0.0,
            flags2: 0,
            anim_attack_mult: 1.0,
            auto_fire_rate: 0.0,
            ap_override: 0.0,
            anim_reload_time: 0.0,
            skill_av: -1,
            limb_damage_mult: 1.0,
            resist_av: -1,
            semi_auto_delay_min: 0.0,
            semi_auto_delay_max: 0.0,
            strength_req: 0,
            skill_req: 0,
        }
    }
}

impl WeaponCombatData {
    /// Parse the extended combat fields from a full-length (`>= 204` B) FNV `WEAP::DNAM`.
    pub fn parse_dnam(d: &[u8]) -> Self {
        let mut c = Self::default();
        if d.len() < 136 {
            return c;
        }
        let fin = |v: f32, dflt: f32| if v.is_finite() { v } else { dflt };
        c.parsed = true;
        c.flags1 = d[12];
        c.ammo_use = d[14];
        c.vats_to_hit = d[40];
        c.projectile_count = d[42].max(1);
        c.min_range = fin(f32_le(&d[44..48]), 0.0).max(0.0);
        c.max_range = fin(f32_le(&d[48..52]), 0.0).max(0.0);
        c.flags2 = u32_le(&d[56..60]);
        c.anim_attack_mult = fin(f32_le(&d[60..64]), 1.0);
        c.auto_fire_rate = fin(f32_le(&d[64..68]), 0.0).max(0.0);
        c.ap_override = fin(f32_le(&d[68..72]), 0.0);
        c.anim_reload_time = fin(f32_le(&d[92..96]), 0.0).max(0.0);
        c.skill_av = i32_le(&d[104..108]);
        c.limb_damage_mult = fin(f32_le(&d[116..120]), 1.0);
        c.resist_av = i32_le(&d[120..124]);
        c.semi_auto_delay_min = fin(f32_le(&d[128..132]), 0.0).max(0.0);
        c.semi_auto_delay_max = fin(f32_le(&d[132..136]), 0.0).max(0.0);
        if d.len() >= 172 {
            c.strength_req = u32_le(&d[168..172]);
        }
        if d.len() >= 204 {
            c.skill_req = u32_le(&d[200..204]);
        }
        c
    }

    pub fn is_automatic(&self) -> bool {
        (self.flags1 & WEAP_FLAG1_AUTOMATIC) != 0
    }
}

impl WeaponRecord {
    /// Governing skill actor value: `DNAM[104]` when parsed, else derived from the animation type.
    pub fn governing_skill_av(&self) -> u32 {
        if self.combat.parsed && self.combat.skill_av >= FNV_SKILL_AV_BASE as i32 && self.combat.skill_av < 46 {
            return self.combat.skill_av as u32;
        }
        match self.anim_type {
            0 => AV_UNARMED,
            1 | 2 => AV_MELEE_WEAPONS,
            10..=13 => AV_EXPLOSIVES,
            _ => AV_GUNS,
        }
    }

    /// Seconds between consecutive shots of an NPC firing this weapon.
    ///
    /// Automatic weapons use `DNAM[64]` fire rate; semi-automatic weapons use the animation
    /// shots-per-second (`DNAM[88]`) plus the mean semi-auto fire delay (`DNAM[128..136]`).
    /// Returns `None` when neither rate is authored (legacy pack data).
    pub fn refire_interval_secs(&self) -> Option<f32> {
        if self.combat.parsed && self.combat.is_automatic() && self.combat.auto_fire_rate > 0.0 {
            return Some(1.0 / self.combat.auto_fire_rate);
        }
        if self.fire_rate > 0.0 {
            let delay = if self.combat.parsed {
                0.5 * (self.combat.semi_auto_delay_min + self.combat.semi_auto_delay_max)
            } else {
                0.0
            };
            return Some(1.0 / self.fire_rate + delay);
        }
        None
    }

    pub fn anim_prefix(&self) -> &'static str {
        match self.anim_type {
            0 => "h2h",
            1 => "1hm",
            2 => "2hm",
            3 | 4 => "1hp",
            5 | 7 => "2hr",
            6 => "2ha",
            8 => "2hh",
            9 => "2hl",
            10 | 13 => "1gt",
            11 | 12 => "1gm",
            _ => "1hp",
        }
    }

    pub fn reload_anim_letter(&self) -> char {
        if self.reload_anim < 26 {
            (b'a' + self.reload_anim) as char
        } else {
            'a'
        }
    }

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
    /// `ENIT[4..8]` ingestible flags (e.g. `0x02` = Food, `0x04` = Medicine).
    pub enit_flags: u32,
    /// `ENIT[8..12]` optional addiction `SPEL` FormID.
    pub addiction_id: Option<u32>,
    /// `ENIT[12..16]` addiction probability (`0.0..=1.0`).
    pub addiction_chance: f32,
    /// `ENIT[16..20]` consume sound / withdrawal reference FormID.
    pub withdrawal_effect_id: Option<u32>,
}

/// Single `EFID`/`EFIT` effect entry attached to a `SPEL`, `ENCH`, or `ALCH` record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpellEffectEntry {
    pub mgef_id: u32,
    pub magnitude: f32,
    pub area: u32,
    pub duration: u32,
    /// `EFIT[16..20]` Actor Value override (`-1` when unused / inherited from `MGEF`).
    pub actor_value: i32,
}

/// Bethesda `MGEF` magic/actor effect record (`EDID`, `FULL`, `DATA` flags, base cost, associated item, archetype, AV).
#[derive(Clone, Debug, PartialEq)]
pub struct MagicEffectRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `DATA[0..4]` raw MGEF flags (`0x0000_0004` = Detrimental, `0x0000_0001` = Hostile, `0x0000_0002` = Recover).
    pub flags: u32,
    /// `DATA[4..8]` base casting cost.
    pub base_cost: f32,
    /// `DATA[8..12]` associated FormID (e.g. `SCPT` when `archetype == 1`).
    pub associated_item: u32,
    /// `DATA[64..68]`: `0` = Value Modifier, `1` = Script (`Begin ScriptEffectStart`/`Update`/`Finish`), `31` = Cure Addiction, `34` = Stimpak.
    pub archetype: u32,
    /// `DATA[68..72]` affected FNV Actor Value index (`-1` if none).
    pub actor_value: i32,
    /// `DATA[8..12]`: associated `SCPT` FormID when `archetype == 1`.
    pub script_id: Option<u32>,
}

impl MagicEffectRecord {
    #[inline]
    pub fn is_detrimental(&self) -> bool {
        (self.flags & 0x0000_0004) != 0
    }

    #[inline]
    pub fn is_recover(&self) -> bool {
        (self.flags & 0x0000_0002) != 0
    }
}

/// Bethesda `SPEL` actor-effect / spell record (`EDID`, `FULL`, `EFID`/`EFIT` list).
#[derive(Clone, Debug, PartialEq)]
pub struct SpellRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub effects: Vec<SpellEffectEntry>,
}

/// Bethesda `ENCH` object enchantment record (`ARMO`/`WEAP` via `EITM`).
#[derive(Clone, Debug, PartialEq)]
pub struct EnchRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `ENIT[0..4]`: `2` = Weapon, `3` = Apparel.
    pub ench_type: u32,
    pub effects: Vec<SpellEffectEntry>,
}

/// Typed `GMST` (Game Setting) payload parsed from `EDID` prefix (`f*`/`i*`/`s*`) + `DATA`.
#[derive(Clone, Debug, PartialEq)]
pub enum GmstValue {
    Float(f32),
    Int(i32),
    Str(String),
}

/// Bethesda `GMST` Game Setting record (`EDID` + typed `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct GmstRecord {
    pub form_id: u32,
    pub edid: String,
    pub value: GmstValue,
}

/// Bethesda `PERK` `PRKE` effect entry payload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PerkEntryKind {
    /// `PRKE[0] == 0`: advance a quest stage.
    Quest { quest_id: u32, stage: u8 },
    /// `PRKE[0] == 1`: grant a passive `SPEL` ability (e.g. `StrongBack`, `LifeGiver`, `Finesse`).
    Ability { spell_id: u32 },
    /// `PRKE[0] == 2`: engine entry point (`DATA[0]` entry_point, `DATA[1]` function, `EPFD` float).
    EntryPoint {
        entry_point: u8,
        function: u8,
        value: f32,
    },
}

/// Single `PRKE..PRKF` effect entry inside a `PERK` record.
#[derive(Clone, Debug, PartialEq)]
pub struct PerkEffectEntry {
    pub rank: u8,
    pub priority: u8,
    pub kind: PerkEntryKind,
    pub conditions: Vec<Condition>,
}

/// Bethesda `PERK` record (`EDID`, `FULL`, `DESC`, `DATA`, top-level `CTDA`, `PRKE` entries).
#[derive(Clone, Debug, PartialEq)]
pub struct PerkRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub desc: String,
    pub is_trait: bool,
    pub min_level: u8,
    pub num_ranks: u8,
    pub is_playable: bool,
    pub is_hidden: bool,
    pub conditions: Vec<Condition>,
    pub entries: Vec<PerkEffectEntry>,
}

/// Bethesda `PROJ` Projectile record (`EDID`, `FULL`, `DATA` flags/type/gravity/speed/range/explosion/light/force).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `DATA[0..2]` flags (`0x0001`=Hitscan, `0x0002`=Explosion, `0x0004`=AltTrigger, `0x0008`=MuzzleFlash).
    pub flags: u16,
    /// `DATA[2..4]` projectile type (`1`=Missile, `2`=Lobber, `4`=Beam, `8`=Flame, `16`=ContinuousBeam).
    pub proj_type: u16,
    pub gravity: f32,
    pub speed: f32,
    pub range: f32,
    pub light_id: Option<u32>,
    pub explosion_id: Option<u32>,
    pub impact_force: f32,
    /// `DATA[28..32]` proximity trigger radius (world units, `> 0` for mines).
    pub explosion_proximity: f32,
    /// `DATA[32..36]` fuse timer in seconds (e.g. `2.5` for Dynamite/Frag Grenade, `3.0` for Mines).
    pub explosion_timer: f32,
}

impl ProjRecord {
    #[inline]
    pub fn is_hitscan(&self) -> bool {
        (self.flags & 0x0001) != 0
    }

    #[inline]
    pub fn has_explosion(&self) -> bool {
        (self.flags & 0x0002) != 0 || self.explosion_id.is_some()
    }

    #[inline]
    pub fn is_alt_trigger(&self) -> bool {
        (self.flags & 0x0004) != 0
    }

    #[inline]
    pub fn has_muzzle_flash(&self) -> bool {
        (self.flags & 0x0008) != 0
    }

    #[inline]
    pub fn is_beam(&self) -> bool {
        self.proj_type == 4 || self.proj_type == 16
    }

    #[inline]
    pub fn is_lobber(&self) -> bool {
        self.proj_type == 2
    }

    /// `DATA[0..2]` `0x0020` (CanBeDisabled) / `0x0040` (CanBePickedUp) — true for mines & remote C-4.
    #[inline]
    pub fn can_be_disabled_or_picked_up(&self) -> bool {
        (self.flags & 0x0060) != 0
    }

    /// True for Bethesda proximity mines (`Frag Mine`, `Powder Charge`, `Bottlecap Mine`, etc.).
    #[inline]
    pub fn is_proximity_mine(&self) -> bool {
        self.can_be_disabled_or_picked_up()
            && self.is_alt_trigger()
            && (self.explosion_proximity > 0.0
                || self.edid.to_ascii_lowercase().contains("mine"))
    }

    /// True for remotely detonated charges (`C-4` — pick-up-able without proximity alt-trigger).
    #[inline]
    pub fn is_remote_explosive(&self) -> bool {
        self.can_be_disabled_or_picked_up() && !self.is_alt_trigger()
    }
}

/// Bethesda `EXPL` Explosion record (`EDID`, `FULL`, `DATA` force/damage/radius/is_radius/flags).
#[derive(Clone, Debug, PartialEq)]
pub struct ExplRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub force: f32,
    pub damage: f32,
    pub radius: f32,
    pub light_id: Option<u32>,
    pub sound_id: Option<u32>,
    pub flags: u32,
    pub is_radius: f32,
}

/// `BPTD::BPND[4]` body-part bitflags.
pub const BPND_FLAG_SEVERABLE: u8 = 0x01;
pub const BPND_FLAG_IK_DATA: u8 = 0x02;
pub const BPND_FLAG_IK_BIPED: u8 = 0x04;
pub const BPND_FLAG_EXPLODABLE: u8 = 0x08;
pub const BPND_FLAG_IS_HEAD: u8 = 0x10;
pub const BPND_FLAG_HEADTRACKING: u8 = 0x20;
pub const BPND_FLAG_TO_HIT_ABSOLUTE: u8 = 0x40;

/// Single body part entry inside a `BPTD` record (`BPTN`/`BPNN`/`BPNT`/`BPNI`/`BPND`/`NAM1`/`NAM4`).
#[derive(Clone, Debug, PartialEq)]
pub struct BodyPartEntry {
    pub name: String,
    pub node_name: String,
    pub vats_target: String,
    pub ik_data_start: String,
    pub damage_mult: f32,
    pub flags: u8,
    /// `BPND[5]`: `0=Torso, 1=Head1, 2=Head2, 3=LeftArm1, 5=RightArm1, 7=LeftLeg1, 10=RightLeg1, ...`
    pub part_type: u8,
    /// `BPND[6]` limb health percentage of actor max HP (e.g. `20` Head, `60` Torso, `25` Limbs).
    pub health_percent: u8,
    /// `BPND[7]` Actor Value (`25=Head, 26=Torso, 27=LeftArm, 28=RightArm, 29=LeftLeg, 30=RightLeg`).
    pub actor_value: u8,
    /// `BPND[8]` base V.A.T.S. to-hit chance percentage (`0..=100`).
    pub to_hit_chance: u8,
    /// `BPND[9]` chance (0..=100) for explodable limb destruction.
    pub explodable_chance: u8,
    /// `BPND[10..12]` number of gore `DEBR` chunks spawned on explosion.
    pub explodable_debris_count: u16,
    /// `BPND[12..16]` `DEBR` FormID spawned on explosion.
    pub explodable_debris_id: Option<u32>,
    /// `BPND[16..20]` `EXPL` FormID triggered on explosion.
    pub explodable_explosion_id: Option<u32>,
    /// `BPND[20..24]` head-tracking max angle in degrees.
    pub tracking_max_angle: f32,
    /// `BPND[24..28]` debris scale on explosion.
    pub explodable_debris_scale: f32,
    /// `BPND[28..32]` number of gore `DEBR` chunks spawned on sever.
    pub severable_debris_count: i32,
    /// `BPND[32..36]` `DEBR` FormID spawned on sever.
    pub severable_debris_id: Option<u32>,
    /// `BPND[36..40]` `EXPL` FormID triggered on sever.
    pub severable_explosion_id: Option<u32>,
    /// `BPND[40..44]` debris scale on sever.
    pub severable_debris_scale: f32,
    /// `BPND[44..56]` gore positioning translation offset.
    pub gore_translate: [f32; 3],
    /// `BPND[56..68]` gore positioning Euler rotation.
    pub gore_rotate: [f32; 3],
    /// `BPND[68..72]` `IPDS` blood-spout impact dataset on sever.
    pub severable_impact_dataset_id: Option<u32>,
    /// `BPND[72..76]` `IPDS` blood-spout impact dataset on explosion.
    pub explodable_impact_dataset_id: Option<u32>,
    /// `BPND[76]` blood decal count on sever.
    pub severable_decal_count: u8,
    /// `BPND[77]` blood decal count on explosion.
    pub explodable_decal_count: u8,
    /// `BPND[80..84]` replacement gore stump mesh scale.
    pub limb_replacement_scale: f32,
    /// `NAM1` limb-replacement gore mesh path (normalized `meshes\...`).
    pub replacement_model: Option<String>,
    /// `NAM4` skeleton target bone name for gore effects positioning.
    pub gore_target_bone: String,
}

impl Default for BodyPartEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            node_name: String::new(),
            vats_target: String::new(),
            ik_data_start: String::new(),
            damage_mult: 1.0,
            flags: 0,
            part_type: 0,
            health_percent: 25,
            actor_value: 26,
            to_hit_chance: 50,
            explodable_chance: 0,
            explodable_debris_count: 0,
            explodable_debris_id: None,
            explodable_explosion_id: None,
            tracking_max_angle: 0.0,
            explodable_debris_scale: 1.0,
            severable_debris_count: 0,
            severable_debris_id: None,
            severable_explosion_id: None,
            severable_debris_scale: 1.0,
            gore_translate: [0.0; 3],
            gore_rotate: [0.0; 3],
            severable_impact_dataset_id: None,
            explodable_impact_dataset_id: None,
            severable_decal_count: 0,
            explodable_decal_count: 0,
            limb_replacement_scale: 1.0,
            replacement_model: None,
            gore_target_bone: String::new(),
        }
    }
}

impl BodyPartEntry {
    #[inline]
    pub fn is_severable(&self) -> bool {
        (self.flags & BPND_FLAG_SEVERABLE) != 0
    }

    #[inline]
    pub fn is_explodable(&self) -> bool {
        (self.flags & BPND_FLAG_EXPLODABLE) != 0
    }
}

/// Bethesda `BPTD` Body Part Data record (`EDID`, `MODL`, body parts list, optional `RAGA` ragdoll).
#[derive(Clone, Debug, PartialEq)]
pub struct BptdRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub parts: Vec<BodyPartEntry>,
    /// Optional `RAGA` `RGDL` Ragdoll FormID associated with this body part data.
    pub ragdoll_id: Option<u32>,
}

/// Bethesda `CSTY` Combat Style record (`EDID`, `CSTD` + `CSSD` tactical combat parameters).
#[derive(Clone, Debug, PartialEq)]
pub struct CstyRecord {
    pub form_id: u32,
    pub edid: String,
    /// `CSTD[0]` dodge chance (`0..=100`).
    pub dodge_chance: u8,
    /// `CSTD[1]` left/right dodge bias (`0..=100`).
    pub lr_chance: u8,
    /// Strafe speed / frequency multiplier derived from `CSTD`/`CSSD`.
    pub strafe_mult: f32,
    /// Preferred ranged distance multiplier from `CSSD`.
    pub ranged_mult: f32,
    /// `CSSD[0..4]` cover search radius (world units).
    pub cover_search_radius: f32,
    /// `CSSD[4..8]` take cover chance (`0.0..=100.0`).
    pub take_cover_chance: f32,
}

/// Bethesda `RCCT` Recipe Category record (`Campfire`, `Workbench`, `Reloading Bench`, subcategories).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcctRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub flags: u8,
}

/// Bethesda `RCPE` Crafting Recipe record (`EDID`, `FULL`, `DATA`, `CTDA`, `RCIL`/`RCOD`/`RCQY`).
#[derive(Clone, Debug, PartialEq)]
pub struct RcpeRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `DATA[0..4]` required Skill Actor Value (`-1` = none, `44` = Survival, `39` = Repair, `40` = Science).
    pub skill_av: i32,
    /// `DATA[4..8]` minimum skill level required.
    pub skill_level: u32,
    /// `DATA[8..12]` workbench `RCCT` category FormID (`Campfire`, `Workbench`, `Reloading Bench`).
    pub category_id: u32,
    /// `DATA[12..16]` `RCCT` subcategory FormID.
    pub subcategory_id: u32,
    pub conditions: Vec<Condition>,
    /// Input ingredients `(item_form_id, quantity)`.
    pub inputs: Vec<(u32, u32)>,
    /// Output products `(item_form_id, quantity)`.
    pub outputs: Vec<(u32, u32)>,
}

/// Bethesda `IMOD` Weapon Item Modification record (`EDID`, `FULL`, `DESC`, `DATA` value/weight).
#[derive(Clone, Debug, PartialEq)]
pub struct ImodRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub desc: String,
    pub value: i32,
    pub weight: f32,
}

/// RGBA color keyframes for one `WTHR::NAM0` channel across Sunrise / Day / Sunset / Night.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WthrColorSlots {
    pub sunrise: [u8; 4],
    pub day: [u8; 4],
    pub sunset: [u8; 4],
    pub night: [u8; 4],
}

/// Bethesda `WTHR` Weather record (`EDID`, `NAM0` sky/fog/clouds/ambient/sunlight/horizon colors, `FNAM` fog distances, `DATA` wind/precip).
#[derive(Clone, Debug, PartialEq)]
pub struct WthrRecord {
    pub form_id: u32,
    pub edid: String,
    pub sky_upper: WthrColorSlots,
    pub fog: WthrColorSlots,
    pub clouds_lower: WthrColorSlots,
    pub ambient: WthrColorSlots,
    pub sunlight: WthrColorSlots,
    pub sun: WthrColorSlots,
    pub stars: WthrColorSlots,
    pub sky_lower: WthrColorSlots,
    pub horizon: WthrColorSlots,
    pub clouds_upper: WthrColorSlots,
    pub fog_day_near: f32,
    pub fog_day_far: f32,
    pub fog_night_near: f32,
    pub fog_night_far: f32,
    pub wind_speed: u8,
    pub cloud_speed: u8,
    pub trans_delta: u8,
    pub sun_glare: u8,
    pub sun_damage: u8,
    pub precip_flags: u8,
}

/// Bethesda `CLMT` Climate record (`EDID`, `WLST` weather chance table, `TNAM` sunrise/sunset times).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClmtRecord {
    pub form_id: u32,
    pub edid: String,
    /// `(weather_form_id, chance_weight)` entries from `WLST`.
    pub weather_chances: Vec<(u32, u32)>,
    /// `TNAM[0..4]` encoded in 10-minute increments since midnight (e.g. `36` = 06:00).
    pub sunrise_begin: u8,
    pub sunrise_end: u8,
    pub sunset_begin: u8,
    pub sunset_end: u8,
    pub volatility: u8,
}

/// Single `LVLO` leveled entry inside an `LVLN` Leveled NPC list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeveledNpcEntry {
    pub level: u16,
    pub npc_id: u32,
    pub count: u16,
}

/// Bethesda `LVLN` Leveled NPC record (`EDID`, `LVLF` flags, `LVLO` entries).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeveledNpcRecord {
    pub form_id: u32,
    pub edid: String,
    /// `LVLF`: bit `0x01` = Calculate from all levels <= player level, bit `0x02` = Calculate for each item.
    pub flags: u8,
    pub entries: Vec<LeveledNpcEntry>,
}

/// Bethesda `AMEF` Ammo Effect record (`EDID`, `FULL`, `DATA`: type_code, operation, value).
/// - `type_code`: `0=DamageMod`, `1=DRMod`, `2=DTMod`, `3=SpreadMod`, `4=ConditionMod`, `5=FatigueMod`.
/// - `operation`: `0=Add`, `1=Multiply`, `2=Subtract`.
#[derive(Clone, Debug, PartialEq)]
pub struct AmmoEffectRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub type_code: u32,
    pub operation: u32,
    pub value: f32,
}

/// Single `FACT::XNAM` inter-faction reaction entry.
/// - `group_combat_reaction`: `0=Neutral`, `1=Enemy`, `2=Ally`, `3=Friend`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactionReaction {
    pub faction_id: u32,
    pub modifier: i32,
    pub group_combat_reaction: u32,
}

/// Full Bethesda `FACT` record (`EDID`, `FULL`, `DATA` flags, `XNAM` reaction table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactionRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub flags: u32,
    pub reactions: Vec<FactionReaction>,
}

#[derive(Clone, Debug)]
pub struct AmmoRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub short_name: String,
    /// `QNAM` short variant abbreviation (e.g. `"AP"`, `"HP"`, `"+P"`, `"Sur"`).
    pub abbr: String,
    pub model: Option<String>,
    pub speed: f32,
    pub flags: u8,
    pub value: i32,
    pub clip_rounds: u8,
    /// `DAT2[8..12]` per-round weight in pounds (enforced in Hardcore Mode).
    pub weight: f32,
    /// `DAT2[0..4]` projectiles per shot (`0` or `1` = single projectile; shotgun buckshot > 1).
    pub proj_per_shot: u32,
    /// Repeating `RCIL` attached `AMEF` Ammo Effect FormIDs.
    pub ammo_effect_ids: Vec<u32>,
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

#[derive(Clone, Debug, PartialEq, Default)]
pub struct TerminalMenuItem {
    pub label: String,
    pub result_text: String,
    pub note_id: Option<u32>,
    /// `ANAM` menu item flags (`0x01` = Add Note, `0x02` = Force Redraw).
    pub flags: u8,
    /// `INAM` attached `NOTE` FormID displayed/added when activated.
    pub item_id: Option<u32>,
    /// `TNAM` sub-menu `TERM` FormID (when present).
    pub sub_menu_id: Option<u32>,
    /// `SCDA` compiled result-script bytecode attached to this terminal entry.
    pub result_script: Vec<u8>,
    /// One-based SCRO/SCRV table local to this entry, in subrecord order.
    pub result_refs: Vec<u32>,
    /// Visibility and eligibility of this command, in CTDA evaluation order.
    pub conditions: Vec<Condition>,
}

/// Bethesda `TERM` computer terminal record (`EDID`, `FULL`, `DESC`, `DNAM`, `ITXT`/`RNAM`).
#[derive(Clone, Debug, PartialEq)]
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
    /// `DATA[0]` container flags (`0x02` = Respawns on cell reset).
    pub flags: u8,
}

impl ContRecord {
    /// True when `DATA` bit `0x02` (`Respawns`) is set.
    pub fn respawns(&self) -> bool {
        (self.flags & CONT_FLAG_RESPAWN) != 0
    }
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
    /// Parallel `LVLO` minimum-level thresholds per entry (empty in legacy packs < v29).
    pub entry_levels: Vec<u16>,
}

/// `QSDT[0]` flag bit: reaching this quest stage marks the quest completed.
pub const QUEST_STAGE_COMPLETE: u8 = 0x01;
/// `QSDT[0]` flag bit: reaching this quest stage marks the quest failed.
pub const QUEST_STAGE_FAIL: u8 = 0x02;

#[derive(Clone, Debug)]
pub struct QuestStage {
    pub index: i16,
    pub log_entry: String,
    /// `QSDT[0]` stage flags (`0x01` = Complete Quest, `0x02` = Fail Quest).
    pub flags: u8,
    /// Stage result scripts (`SCDA` + `SCRO`) executed when `SetStage` transitions to this stage.
    pub result_scripts: Vec<CompiledScript>,
}

#[derive(Clone, Debug)]
pub struct QuestObjective {
    pub index: i32,
    pub text: String,
    /// `QSTA` target reference FormIDs for quest compass/waypoint tracking.
    pub target_refs: Vec<u32>,
    /// Optional `CTDA` conditions attached to each `QSTA` target `(ref_id, conditions)`.
    pub target_conditions: Vec<(u32, Vec<Condition>)>,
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
    /// `DATA[0]` quest flags (bit `0x01` = Start Game Enabled, `0x04` = Allow Repeated Conversation Topics, `0x10` = Allow Repeated Stages).
    pub flags: u8,
    /// `DATA[1]` quest dialogue priority (`0..=255`; higher wins `GREETING` & topic precedence).
    pub priority: u8,
    /// `SCRI` quest script FormID (runs `Begin GameMode` while quest is active).
    pub script_id: Option<u32>,
    pub stages: Vec<QuestStage>,
    pub objectives: Vec<QuestObjective>,
}

impl QuestRecord {
    /// True when `DATA[0] & 0x01` (**Start Game Enabled**) is set in the ESM.
    #[inline]
    pub fn is_start_game_enabled(&self) -> bool {
        (self.flags & 0x01) != 0
    }
}

/// Keyframed RGBA color point inside a Bethesda `IMAD` (ImageSpace Modifier) subrecord (`NAM3` / `TNAM`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImadColorKey {
    /// Normalized timeline position (`0.0..=1.0` of `ImadRecord::duration`).
    pub time: f32,
    pub rgba: [f32; 4],
}

/// Keyframed scalar float point inside a Bethesda `IMAD` subrecord (`BNAM` / `VNAM` / `RNAM`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImadFloatKey {
    /// Normalized timeline position (`0.0..=1.0` of `ImadRecord::duration`).
    pub time: f32,
    pub value: f32,
}

/// Sampled frame-by-frame output of an active `IMAD` modifier (rendered with zero FBO overhead).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImadSample {
    /// Full-screen fade overlay color (`r, g, b, alpha`), e.g. black fade or bright clinic wake-up flash.
    pub fade_rgba: [f32; 4],
    /// Full-screen color tint overlay (`r, g, b, alpha`), e.g. `Addiction01ISFX` groggy amber tint.
    pub tint_rgba: [f32; 4],
    /// Groggy blur/haze intensity (`0.0..=1.0`, normalized from `BNAM`).
    pub blur_strength: f32,
    /// Double-vision / camera sway intensity (`0.0..=1.0`, derived from `VNAM` + `BNAM`).
    pub wobble_strength: f32,
    /// Radial vignette strength (`0.0..=1.0`, derived from `RNAM` + `BNAM`).
    pub vignette_strength: f32,
}

/// Bethesda `IMAD` ImageSpace Modifier record (`EDID`, `DNAM`, `BNAM`, `VNAM`, `RNAM`, `TNAM`, `NAM3`).
#[derive(Clone, Debug, PartialEq)]
pub struct ImadRecord {
    pub form_id: u32,
    pub edid: String,
    pub animatable: bool,
    pub duration: f32,
    pub fade_keys: Vec<ImadColorKey>,
    pub tint_keys: Vec<ImadColorKey>,
    pub blur_keys: Vec<ImadFloatKey>,
    pub wobble_keys: Vec<ImadFloatKey>,
    pub radial_keys: Vec<ImadFloatKey>,
    /// True for static full-blackout modifiers whose cinematic brightness multiplier is zeroed (`MQ08AllBlackedOutISFX`).
    pub is_blackout: bool,
}

impl ImadRecord {
    /// Evaluate keyframed visual parameters at `elapsed_secs`.
    pub fn sample_at(&self, elapsed_secs: f32) -> ImadSample {
        let u = if self.animatable && self.duration > 1e-4 {
            (elapsed_secs / self.duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut fade_rgba = sample_imad_color(&self.fade_keys, u);
        if self.is_blackout && fade_rgba[3] < 0.99 {
            fade_rgba = [0.0, 0.0, 0.0, 1.0];
        }
        let tint_rgba = sample_imad_color(&self.tint_keys, u);
        let blur_raw = sample_imad_float(&self.blur_keys, u).max(0.0);
        let wobble_raw = sample_imad_float(&self.wobble_keys, u).max(0.0);
        let radial_raw = sample_imad_float(&self.radial_keys, u).max(0.0);

        let blur_strength = (blur_raw / 5.0).clamp(0.0, 1.0);
        let wobble_strength = (wobble_raw * 6.0 + blur_strength * 0.25).clamp(0.0, 1.0);
        let vignette_strength = (radial_raw * 1.4 + blur_strength * 0.45).clamp(0.0, 1.0);
        ImadSample {
            fade_rgba,
            tint_rgba,
            blur_strength,
            wobble_strength,
            vignette_strength,
        }
    }
}

fn sample_imad_color(keys: &[ImadColorKey], u: f32) -> [f32; 4] {
    if keys.is_empty() {
        return [0.0; 4];
    }
    if keys.len() == 1 || u <= keys[0].time {
        return keys[0].rgba;
    }
    for w in keys.windows(2) {
        let (a, b) = (w[0], w[1]);
        if u <= b.time {
            let span = (b.time - a.time).max(1e-5);
            let t = ((u - a.time) / span).clamp(0.0, 1.0);
            return [
                a.rgba[0] + (b.rgba[0] - a.rgba[0]) * t,
                a.rgba[1] + (b.rgba[1] - a.rgba[1]) * t,
                a.rgba[2] + (b.rgba[2] - a.rgba[2]) * t,
                a.rgba[3] + (b.rgba[3] - a.rgba[3]) * t,
            ];
        }
    }
    keys[keys.len() - 1].rgba
}

fn sample_imad_float(keys: &[ImadFloatKey], u: f32) -> f32 {
    if keys.is_empty() {
        return 0.0;
    }
    if keys.len() == 1 || u <= keys[0].time {
        return keys[0].value;
    }
    for w in keys.windows(2) {
        let (a, b) = (w[0], w[1]);
        if u <= b.time {
            let span = (b.time - a.time).max(1e-5);
            let t = ((u - a.time) / span).clamp(0.0, 1.0);
            return a.value + (b.value - a.value) * t;
        }
    }
    keys[keys.len() - 1].value
}

/// Bethesda `IMGS` ImageSpace record (`EDID`, `DNAM` cinematic saturation/brightness/contrast/tint).
#[derive(Clone, Debug, PartialEq)]
pub struct ImgsRecord {
    pub form_id: u32,
    pub edid: String,
    pub saturation: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub tint_amount: f32,
    pub tint_color: [f32; 3],
}

/// Bethesda `IDLE` Idle Animation record (`EDID`, `MODL` `.kf` path, `DATA` flags/loop, `ANAM` parent/sibling links).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleRecord {
    pub form_id: u32,
    pub edid: String,
    /// Normalized VFS `.kf` path under `meshes\...` from `MODL`.
    pub kf_path: Option<String>,
    /// `DATA[0]` animation flags / group section.
    pub anim_flags: u8,
    /// `DATA[1]` minimum loop count.
    pub loop_min: u8,
    /// `DATA[2]` maximum loop count.
    pub loop_max: u8,
    /// `ANAM[0..4]` parent `IDLE` FormID.
    pub parent_id: Option<u32>,
    /// `ANAM[4..8]` previous sibling `IDLE` FormID.
    pub prev_sibling_id: Option<u32>,
}

/// Bethesda `RGDL` Ragdoll Data record (Pack v23 / M9b).
#[derive(Clone, Debug, PartialEq)]
pub struct RgdlRecord {
    pub form_id: u32,
    pub edid: String,
    pub version: u32,
    pub num_bones: u32,
    pub unused_data: u32,
    pub feedback_type: u8,
    pub foot_ik: u8,
    pub look_ik: u8,
    pub grab_ik: u8,
    pub match_pose: u8,
    pub unused_byte: u8,
    /// `XNAM`: sample/actor base FormID (`CREA`/`NPC_`).
    pub actor_base_id: Option<u32>,
    /// `TNAM`: template `BPTD` body part data / `CREA` / `RACE` FormID.
    pub body_part_data_id: Option<u32>,
    /// `RAFD`: 60-byte (15×`f32`) feedback & settling tuning parameters.
    pub feedback_data: Vec<f32>,
    /// `RAPS`: 24-byte (6×`f32`) pose matching parameters.
    pub pose_matching_data: Vec<f32>,
    /// `RAFB`: dynamic bone indices (packed little-endian `u16` pairs).
    pub dynamic_bone_bytes: Vec<u8>,
    /// `ANAM`: death pose `.psa`/`.kf` path (prefixed with `meshes\`).
    pub death_pose_path: Option<String>,
}

impl RgdlRecord {
    /// Dynamic bone indices decoded from `RAFB` little-endian `u16` pairs.
    pub fn dynamic_bones(&self) -> Vec<u16> {
        self.dynamic_bone_bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    }

    /// Settling angular/linear damping factor from `RAFD` (clamped safe default `0.85`).
    pub fn damping_factor(&self) -> f32 {
        self.feedback_data
            .get(4)
            .copied()
            .filter(|v| v.is_finite() && *v > 0.01 && *v <= 5.0)
            .unwrap_or(0.85)
    }
}

/// Bethesda `IDLM` Idle Marker record (`IDLF`/`IDLC`/`IDLT`/`IDLA`, Pack v23 / M9b).
#[derive(Clone, Debug, PartialEq)]
pub struct IdleMarkerRecord {
    pub form_id: u32,
    pub edid: String,
    pub flags: u8,
    pub idle_timer: f32,
    pub idle_ids: Vec<u32>,
}

/// Bethesda `CSNO` Casino Data record (`EDID`, `FULL`, 56-byte `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct CsnoRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `DATA[0..4]`: fraction of shoe remaining before reshuffling (`0.20..0.40`).
    pub decks_shuffle_percent: f32,
    /// `DATA[4..8]`: Blackjack natural payout ratio (`1.2` = 6:5, `1.5` = 3:2).
    pub blackjack_payout_ratio: f32,
    /// `DATA[8..36]`: 7 slot-machine reel symbol stop weights/counts.
    pub slot_reel_stops: [u32; 7],
    /// `DATA[36..40]`: number of decks in the Blackjack shoe (`1..=4`).
    pub number_of_decks: u32,
    /// `DATA[40..44]`: cumulative net winnings threshold triggering a gambling ban (e.g. `2500..15000`).
    pub max_winnings: u32,
    /// `DATA[44..48]`: `CHIP` casino chip FormID.
    pub chip_form_id: Option<u32>,
    /// `DATA[48..52]`: companion `QUST` winnings-tracking quest FormID.
    pub winnings_quest_id: Option<u32>,
    /// `DATA[52..56]`: casino flags (`bit 0` = dealer stays on soft 17).
    pub flags: u32,
}

impl CsnoRecord {
    #[inline]
    pub fn display_name(&self) -> &str {
        if self.full_name.is_empty() {
            &self.edid
        } else {
            &self.full_name
        }
    }

    #[inline]
    pub fn dealer_stays_on_soft_17(&self) -> bool {
        (self.flags & 0x01) != 0
    }

    /// Compute authentic Fallout: New Vegas 0..=4 comp/ban tier from cumulative net winnings:
    /// `0` = none, `1` = 25%, `2` = 50%, `3` = 75%, `4` = `>= max_winnings` (banned from gambling).
    #[inline]
    pub fn winnings_level(&self, net_winnings: i64) -> u8 {
        if self.max_winnings == 0 || net_winnings <= 0 {
            return 0;
        }
        let max_w = i64::from(self.max_winnings);
        if net_winnings >= max_w {
            4
        } else if net_winnings * 4 >= max_w * 3 {
            3
        } else if net_winnings * 2 >= max_w {
            2
        } else if net_winnings * 4 >= max_w {
            1
        } else {
            0
        }
    }

    /// Generic `(min_bet, max_bet)` table limits scaled from `max_winnings`.
    #[inline]
    pub fn table_bet_limits(&self) -> (u32, u32) {
        if self.max_winnings >= 12_000 {
            (10, 200)
        } else if self.max_winnings >= 8_000 {
            (10, 200)
        } else {
            (5, 100)
        }
    }
}

/// Bethesda `CCRD` Caravan Card record (`EDID`, `FULL`, two `INTV` suit/value, `DATA` cap value).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CcrdRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// First `INTV`: `1=Hearts, 2=Spades, 3=Diamonds, 4=Clubs, 5=Joker`.
    pub suit: u8,
    /// Second `INTV`: `1=Ace, 2..=10, 12=Jack, 13=Queen, 14=King, 15=Joker`.
    pub value: u8,
    /// `DATA`: bottle-cap value.
    pub cap_value: u32,
}

/// Bethesda `CDCK` Caravan Deck record (`EDID`, `FULL`, repeated `CARD` FormIDs, `DATA` count).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdckRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub card_ids: Vec<u32>,
    pub declared_count: u32,
}

/// Bethesda `CMNY` Currency record (`EDID`, `FULL`, `DATA` cap value).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmnyRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub cap_value: u32,
}

/// Bethesda `MUSC` Music Type record (`EDID`, `FNAM` music file path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MuscRecord {
    pub form_id: u32,
    pub edid: String,
    /// Music path from `FNAM` (e.g. `music\special\maintitle.mp3`).
    pub filename: String,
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
    /// Raw operator byte: bits 5..7 = comparison (`0:==, 1:!=, 2:>, 3:>=, 4:<, 5:<=`),
    /// bit 0 = OR with next, bit 1 = run on target, bit 2 = use `GLOB` FormID in `comp_val` bytes.
    pub operator: u8,
    pub comp_val: f32,
    pub func_id: u16,
    pub param1: u32,
    pub param2: u32,
    /// `CTDA[20..24]` run-on target (`0 = Subject`, `1 = Target/Player`, `2 = Reference`, `3 = Combat Target`, `4 = Linked Ref`).
    pub run_on: u32,
    /// `CTDA[24..28]` explicit reference FormID when `run_on == 2` (`0` otherwise / legacy Pack v13–v19).
    pub reference: u32,
}

impl Condition {
    pub fn is_or(&self) -> bool {
        (self.operator & 0x01) != 0
    }

    pub fn use_global(&self) -> bool {
        (self.operator & 0x04) != 0
    }

    pub fn cmp_op(&self) -> u8 {
        (self.operator >> 5) & 0x07
    }

    pub fn compare(&self, lhs: f32) -> bool {
        self.compare_rhs(lhs, self.comp_val)
    }

    pub fn compare_rhs(&self, lhs: f32, rhs: f32) -> bool {
        match self.cmp_op() {
            0 => (lhs - rhs).abs() < 1e-3,
            1 => (lhs - rhs).abs() >= 1e-3,
            2 => lhs > rhs,
            3 => lhs >= rhs - 1e-3,
            4 => lhs < rhs,
            5 => lhs <= rhs + 1e-3,
            _ => false,
        }
    }
}

/// Quantize a single FNV reputation tally (fame or infamy) into `0..=3` against `REPU::DATA`.
#[inline]
pub fn reputation_axis_tier(score: f32, threshold_scale: f32) -> u8 {
    let scale = threshold_scale.max(5.0);
    let pct = (score / scale) * 100.0;
    if pct >= 75.0 {
        3
    } else if pct >= 40.0 {
        2
    } else if pct >= 10.0 {
        1
    } else {
        0
    }
}

/// Canonical Fallout: New Vegas `GetReputationThreshold(rep, axis)` (`0 = Mixed`, `1 = Good`, `2 = Bad`).
/// Returns `0..=6` following the 4×4 fame/infamy matrix (`1` = Neutral across all axes when `(0, 0)`).
pub fn reputation_threshold_value(
    fame: f32,
    infamy: f32,
    pos_scale: f32,
    neg_scale: f32,
    axis: i32,
) -> u8 {
    let f = reputation_axis_tier(fame, pos_scale);
    let i = reputation_axis_tier(infamy, neg_scale);
    match (f, i) {
        (0, 0) => if matches!(axis, 0 | 1 | 2) { 1 } else { 0 }, // Neutral
        // Good axis (1)
        (1, 0) => if axis == 1 { 4 } else { 0 }, // Accepted
        (2, 0) => if axis == 1 { 5 } else { 0 }, // Liked
        (3, 0) => if axis == 1 { 6 } else { 0 }, // Idolized
        (2, 1) => if axis == 1 { 2 } else { 0 }, // Smiling Troublemaker
        (3, 1) => if axis == 1 { 3 } else { 0 }, // Good-Natured Rascal
        // Bad axis (2)
        (0, 1) => if axis == 2 { 4 } else { 0 }, // Shunned
        (0, 2) => if axis == 2 { 5 } else { 0 }, // Hated
        (0, 3) => if axis == 2 { 6 } else { 0 }, // Vilified
        (1, 2) => if axis == 2 { 2 } else { 0 }, // Sneering Punk
        (1, 3) => if axis == 2 { 3 } else { 0 }, // Merciful Thug
        // Mixed axis (0)
        (3, 2) | (2, 3) => if axis == 0 { 2 } else { 0 }, // Dark Hero / Soft-Hearted Devil
        (1, 1) => if axis == 0 { 3 } else { 0 },          // Mixed
        (2, 2) => if axis == 0 { 4 } else { 0 },          // Unpredictable
        (3, 3) => if axis == 0 { 5 } else { 0 },          // Wild Child
        _ => 0,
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

/// Bethesda Radiant AI `PACK` record (`EDID`, `PKDT`, `PSDT`, `PLDT`, `PTDT`, `CTDA`, `POBA`/`POEA`/`POCA`).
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
    pub on_begin_script: Option<CompiledScript>,
    pub on_end_script: Option<CompiledScript>,
    pub on_change_script: Option<CompiledScript>,
}

/// Bethesda `MESG` message box & corner notification record (`EDID`, `FULL`, `DESC`, `DNAM`, `ITXT`, `INAM`, `TNAM`).
#[derive(Clone, Debug, PartialEq)]
pub struct MessageRecord {
    pub form_id: u32,
    pub edid: String,
    pub title: String,
    pub desc: String,
    /// `DNAM`: bit 0 (`0x01`) = Modal MessageBox (vs corner toast), bit 1 (`0x02`) = Auto-display.
    pub flags: u32,
    pub buttons: Vec<String>,
    /// Each ITXT retains its original button index even when hidden by CTDA.
    pub button_conditions: Vec<Vec<Condition>>,
    pub icon_id: Option<u32>,
    pub display_time: u32,
}

impl MessageRecord {
    /// GetButtonPressed uses the ITXT index in the record, including hidden buttons.
    pub fn visible_button_indices(&self, esm: &EsmIndex, ctx: &ConditionContext) -> Vec<usize> {
        self.buttons.iter().enumerate().filter_map(|(index, label)| {
            let conditions = self.button_conditions.get(index).map(Vec::as_slice).unwrap_or(&[]);
            (!label.trim().is_empty() && eval_conditions_with_esm(conditions, ctx, esm)).then_some(index)
        }).collect()
    }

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

/// NavMesh door portal entry (`NVDP` 8-byte entry: `door_ref_id: u32, tri_idx: u16, _pad: u16`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavMeshDoorPortal {
    pub door_ref_id: u32,
    pub tri_idx: u16,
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
    /// `NVDP` teleport-door triangle links inside this NavMesh.
    pub door_portals: Vec<NavMeshDoorPortal>,
}

/// Camera offsets in world units along right, left, back and front of a VATS shot.
/// The probe horizon is a lower bound for an unobstructed rail, never a wall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VatsCameraSpace {
    pub area_free: [f32; 4],
    pub target_visible: [f32; 4],
}

impl VatsCameraSpace {
    pub const LIMIT: f32 = 512.0;
}

/// Evaluation context for `CTDA` dialogue/quest/package conditions.
#[derive(Clone, Debug, Default)]
pub struct ConditionContext {
    pub speaker_ref_id: u32,
    pub speaker_base_id: u32,
    pub speaker_race_id: Option<u32>,
    pub speaker_is_creature: bool,
    pub speaker_is_female: bool,
    pub player_is_female: bool,
    pub speaker_voice_type_id: Option<u32>,
    pub speaker_factions: Vec<u32>,
    /// Script edits may postdate the last director snapshot.
    pub actor_dispositions: HashMap<u32, i32>,
    pub ref_ownership_overrides: HashMap<u32, Option<u32>>,
    /// Exists only during selection of a path for the current VATS shot.
    pub vats_camera: Option<VatsCameraSpace>,
    /// Target (`CTDA run_on == 1`) reference FormID (`0` defaults to Player `0x0000_0014`).
    pub target_ref_id: u32,
    /// Target (`CTDA run_on == 1`) base FormID (`0` resolves the target reference).
    pub target_base_id: u32,
    /// XLKR of the calling reference, for CTDA Run On Linked Reference.
    pub linked_ref_id: Option<u32>,
    pub current_cell_id: Option<u32>,
    pub current_worldspace_id: Option<u32>,
    pub is_interior: bool,
    pub quest_stages: HashMap<u32, i16>,
    pub completed_stages: std::collections::HashSet<(u32, i16)>,
    pub running_quests: std::collections::HashSet<u32>,
    pub completed_quests: std::collections::HashSet<u32>,
    pub displayed_objectives: std::collections::HashSet<(u32, i32)>,
    pub completed_objectives: std::collections::HashSet<(u32, i32)>,
    pub script_locals: HashMap<(u32, u16), f32>,
    pub dead_actors: std::collections::HashSet<u32>,
    pub dead_base_counts: HashMap<u32, u32>,
    pub disabled_refs: std::collections::HashSet<u32>,
    pub enabled_refs: std::collections::HashSet<u32>,
    pub talking_refs: crate::factions::SceneActivity,
    pub globals: HashMap<u32, f32>,
    pub actor_values: HashMap<u32, f32>,
    pub item_counts: HashMap<u32, u32>,
    pub player_tag_skills: [bool; 13],
    pub player_perks: std::collections::HashSet<u32>,
    pub player_notes: std::collections::HashSet<u32>,
    pub reputations: HashMap<u32, (f32, f32)>,
    pub is_hardcore: bool,
    pub distance_to_player: Option<f32>,
    /// Player character level (`GetLevel` `CTDA 80`, defaults to `1` when `0`).
    pub player_level: u32,
    /// Factions currently hostile to the player (`GetPCEnemyOfFaction` / `GetActorFactionPlayerEnemy`).
    pub pc_enemy_factions: std::collections::HashSet<u32>,
    /// Refs explicitly unlocked via `Unlock` or lockpicking.
    pub unlocked_refs: std::collections::HashSet<u32>,
    /// Refs marked destroyed via `SetDestroyed` / destruction stage.
    pub destroyed_refs: std::collections::HashSet<u32>,
    /// Actor refs/base IDs the player has already spoken to (`GetTalkedToPC`).
    pub talked_to_npcs: std::collections::HashSet<u32>,
    /// Player currently equipped weapon/armor FormIDs (`GetEquipped`).
    pub equipped_items: std::collections::HashSet<u32>,
    /// Active combat actor reference FormIDs (`IsInCombat`).
    pub combat_refs: std::collections::HashSet<u32>,
    /// Reference FormIDs loaded in the current active cell/scene (`GetInSameCell`).
    pub in_scene_refs: std::collections::HashSet<u32>,
    /// Current in-game hour `0.0..24.0` (`GetCurrentTime`).
    pub current_hour: Option<f32>,
    /// Player weapon drawn state (`IsWeaponOut`).
    pub weapon_out: bool,
    /// Player sitting state (`0` = not sitting, `3` = sitting).
    pub player_sitting: u8,
    /// Player health ratio `0.0..=1.0` (`GetHealthPercentage`).
    pub player_hp_pct: f32,
    /// Optional deterministic/rolled `GetRandomPercent` (`0..=99`); `None` means no sample is available.
    pub random_percent: Option<f32>,
    /// Milestone M11: dismembered body-part bitmask per actor ref (`0x01=Head..0x20=RLeg`) for `IsLimbGone`.
    pub dismembered_actors: HashMap<u32, u8>,
    /// Milestone M11: global gore-disabled flag for `IsGoreDisabled`.
    pub gore_disabled: bool,
    /// Milestone M12: live actor / lock / door snapshot of the loaded scene.
    pub world: std::sync::Arc<WorldSnapshot>,
    /// Milestone M12: runtime faction memberships & reaction overrides.
    pub faction_runtime: crate::factions::FactionRuntime,
}

/// Milestone M12: per-actor live state exported to `CTDA` evaluation and script opcodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActorConditionState {
    pub base_id: u32,
    pub is_creature: bool,
    pub creature_type: u8,
    pub pos: [f32; 3],
    pub health: f32,
    pub max_health: f32,
    pub level: u32,
    pub dead: bool,
    pub unconscious: bool,
    pub essential: bool,
    pub in_combat: bool,
    /// Current combat target reference (`0` = none).
    pub combat_target: u32,
    /// Observer currently detects the player (collider LOS + per-observer stealth).
    pub detects_player: bool,
    /// Collider line-of-sight from this actor's eyes to the player's eyes.
    pub los_to_player: bool,
    /// Other loaded actor refs this actor has line of sight to.
    pub los_refs: Vec<u32>,
    pub sleeping: bool,
    /// `GetSitting` value (`0` = not sitting, `3` = sitting).
    pub sitting: u8,
    /// `PACK` FormID currently selected by Radiant AI (`0` = none).
    pub current_package: u32,
    /// `PKDT` type of `current_package` (`-1` = none).
    pub current_package_type: i32,
    pub knocked_state: u8,
    pub weapon_out: bool,
    pub alerted: bool,
    pub sneaking: bool,
    /// Equipped weapon `DNAM` animation type (`-1` = unarmed / none).
    pub weapon_anim_type: i32,
    pub aggression: u8,
    pub confidence: u8,
    pub energy: u8,
    pub responsibility: u8,
    pub mood: u8,
    pub assistance: u8,
    pub special: [u8; 7],
    pub skills: [u8; 14],
    pub speed_mult: f32,
    pub karma: f32,
    /// Limb conditions `[Head, Torso, LeftArm, RightArm, LeftLeg, RightLeg]` (`0..=100`).
    pub limb_conditions: [f32; 6],
    pub items: Vec<(u32, u32)>,
    pub equipped: Vec<u32>,
    /// Effective faction memberships (base `SNAM` + runtime edits).
    pub factions: Vec<(u32, i8)>,
}

impl ActorConditionState {
    pub fn health_percentage(&self) -> Option<f32> {
        if self.dead {
            Some(0.0)
        } else if self.health.is_finite() && self.max_health.is_finite() && self.max_health > 0.0 {
            Some((self.health / self.max_health).clamp(0.0, 1.0))
        } else {
            None
        }
    }

    /// Procedure numbers follow xNVSE GameForms.h TESPackage::eProcedure and FNV IDLE CTDAs.
    /// Subprocedures (e.g. travel to a bed before sleeping) depend on the live state.
    pub fn ai_procedure(
        &self,
        talking: bool,
        activity: Option<&crate::factions::ActorActivity>,
    ) -> Option<i32> {
        if self.dead {
            return None;
        }
        if activity.is_some_and(|a| a.fleeing) {
            return Some(if self.in_combat { 16 } else { 34 });
        }
        if self.in_combat {
            return Some(13);
        }
        if self.knocked_state == 2 {
            return Some(21);
        }
        if talking {
            return Some(4);
        }
        if self.sleeping {
            return Some(8);
        }
        if self.current_package == 0 {
            return None;
        }
        if activity.and_then(|a| a.finished_package) == Some(self.current_package) {
            return Some(17);
        }
        Some(match u8::try_from(self.current_package_type).ok()? {
            PACK_TYPE_TRAVEL => 0,
            PACK_TYPE_WANDER => 7,
            PACK_TYPE_EAT if self.sitting == 3 => 10,
            PACK_TYPE_FOLLOW => 11,
            PACK_TYPE_ESCORT => 12,
            PACK_TYPE_FLEE_NOT_COMBAT => 34,
            PACK_TYPE_DIALOGUE => 4,
            PACK_TYPE_ACCOMPANY => 27,
            PACK_TYPE_PATROL => 41,
            PACK_TYPE_GUARD => 44,
            PACK_TYPE_SANDBOX => 45,
            _ => return None,
        })
    }

    /// Base actor value (no damage applied) for FNV AV index `av`.
    pub fn base_actor_value(&self, av: u32) -> Option<f32> {
        Some(match av {
            0 => self.aggression as f32,
            1 => self.confidence as f32,
            2 => self.energy as f32,
            3 => self.responsibility as f32,
            4 => self.mood as f32,
            5..=11 => self.special[(av - 5) as usize] as f32,
            16 => self.max_health,
            21 => self.speed_mult,
            23 => self.karma,
            25..=30 => 100.0,
            32..=45 => self.skills[(av - 32) as usize] as f32,
            57 => self.assistance as f32,
            _ => return None,
        })
    }

    /// Current actor value (health / limb damage applied) for FNV AV index `av`.
    pub fn actor_value(&self, av: u32) -> Option<f32> {
        match av {
            16 => Some(self.health),
            25..=30 => Some(self.limb_conditions[(av - 25) as usize]),
            _ => self.base_actor_value(av),
        }
    }
}

/// Milestone M12: snapshot of the loaded world consumed by `CTDA` and script opcodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldSnapshot {
    pub actors: HashMap<u32, ActorConditionState>,
    /// Loaded doors/containers: `ref -> (lock level, currently locked)` from `REFR::XLOC` + runtime state.
    pub locks: HashMap<u32, (u8, bool)>,
    /// Loaded doors: `ref -> GetOpenState` (`1 = open, 2 = opening, 3 = closed, 4 = closing`).
    pub open_states: HashMap<u32, u8>,
    pub player_pos: [f32; 3],
    pub player_sneaking: bool,
    pub player_in_combat: bool,
    /// A committed load is visible to OnLoad, package selection and the first
    /// GameMode dispatch, even when the new scene hasn't been sampled yet.
    pub player_entering_space: bool,
    /// Speaking references plus their per-frame activity shared with condition contexts.
    pub talking: crate::factions::SceneActivity,
    /// `true` once built from a loaded scene (vs. the empty default).
    pub loaded: bool,
    /// Loaded containers' initial contents (`ref -> [(item, count)]`) for lazy inventory init.
    pub containers: HashMap<u32, Vec<(u32, u32)>>,
    pub is_interior: bool,
    pub worldspace_id: Option<u32>,
}

impl WorldSnapshot {
    /// A loaded scene, including a combat-only snapshot, is a known idle state
    /// unless a transition is pending. A default snapshot has no observation.
    pub fn player_moving_into_new_space(&self) -> Option<bool> {
        (self.loaded || self.player_entering_space).then_some(self.player_entering_space)
    }

    pub fn condition_frame(&self) -> Option<&crate::factions::ConditionFrame> {
        self.talking.frame.as_deref()
    }

    pub fn condition_frame_mut(&mut self) -> &mut crate::factions::ConditionFrame {
        std::sync::Arc::make_mut(self.talking.frame.get_or_insert_with(Default::default))
    }
}

/// Key FNV CTDA function IDs.
pub const CTDA_GET_DISTANCE: u16 = 1;
pub const CTDA_GET_LOCKED: u16 = 5;
pub const CTDA_GET_ACTOR_VALUE: u16 = 14;
pub const CTDA_GET_FACTION_REACTION: u16 = 15;
pub const CTDA_GET_CURRENT_TIME: u16 = 18;
pub const CTDA_GET_DAY_OF_WEEK: u16 = 170;
pub const CTDA_GET_DISABLED: u16 = 35;
pub const CTDA_GET_DEAD: u16 = 46;
pub const CTDA_GET_ITEM_COUNT: u16 = 47;
pub const CTDA_GET_TALKED_TO_PC: u16 = 50;
pub const CTDA_GET_SCRIPT_VARIABLE: u16 = 53;
pub const CTDA_GET_QUEST_RUNNING: u16 = 56;
pub const CTDA_GET_STAGE: u16 = 58;
pub const CTDA_GET_STAGE_DONE: u16 = 59;
pub const CTDA_GET_FACTION_RANK_DIFFERENCE: u16 = 60;
pub const CTDA_GET_IS_CREATURE: u16 = 64;
pub const CTDA_GET_IN_CELL: u16 = 67;
pub const CTDA_GET_IS_CLASS: u16 = 68;
pub const CTDA_GET_IS_RACE: u16 = 69;
pub const CTDA_GET_IS_SEX: u16 = 70;
pub const CTDA_GET_IN_FACTION: u16 = 71;
pub const CTDA_GET_IS_ID: u16 = 72;
pub const CTDA_GET_FACTION_RANK: u16 = 73;
pub const CTDA_GET_GLOBAL_VALUE: u16 = 74;
pub const CTDA_GET_RANDOM_PERCENT: u16 = 77;
pub const CTDA_GET_QUEST_VARIABLE: u16 = 79;
pub const CTDA_GET_LEVEL: u16 = 80;
pub const CTDA_GET_DEAD_COUNT: u16 = 84;
pub const CTDA_IS_WEAPON_OUT: u16 = 101;
pub const CTDA_GET_PC_IS_SEX: u16 = 131;
pub const CTDA_GET_IS_REFERENCE: u16 = 136;
pub const CTDA_IS_TALKING: u16 = 141;
pub const CTDA_GET_SITTING: u16 = 159;
pub const CTDA_GET_EQUIPPED: u16 = 182;
pub const CTDA_GET_UNCONSCIOUS: u16 = 242;
pub const CTDA_GET_BASE_ACTOR_VALUE: u16 = 277;
pub const CTDA_IS_IN_COMBAT: u16 = 289;
/// `0x112C` (`IsInInterior`).
pub const CTDA_IS_IN_INTERIOR: u16 = 300;
/// `0x1135` (`IsXBox`, kept distinct from `IsInInterior`).
pub const CTDA_IS_XBOX: u16 = 309;
pub const CTDA_GET_IN_SAME_CELL: u16 = 32;
pub const CTDA_GET_PC_ENEMY_OF_FACTION: u16 = 197;
pub const CTDA_IS_IN_LIST: u16 = 372;
pub const CTDA_IS_LIMB_GONE: u16 = 398;
pub const CTDA_GET_FACTION_COMBAT_REACTION: u16 = 411;
pub const CTDA_GET_HEALTH_PERCENTAGE: u16 = 431;
pub const CTDA_GET_PLAYER_TEAMMATE: u16 = 454;
pub const CTDA_GET_ACTOR_FACTION_PLAYER_ENEMY: u16 = 460;
pub const CTDA_GET_DESTRUCTION_STAGE: u16 = 471;
pub const CTDA_GET_PERMANENT_ACTOR_VALUE: u16 = 495;
pub const CTDA_GET_IN_WORLDSPACE: u16 = 310;
pub const CTDA_GET_HAS_NOTE: u16 = 382;
pub const CTDA_GET_OBJECTIVE_COMPLETED: u16 = 420;
pub const CTDA_GET_OBJECTIVE_DISPLAYED: u16 = 421;
pub const CTDA_GET_IS_VOICE_TYPE: u16 = 427;
pub const CTDA_HAS_PERK: u16 = 449;
pub const CTDA_IS_PLAYER_TAG_SKILL: u16 = 462;
// FNV function numbers and parameter types from xEdit wbDefinitionsFNV.pas, wbCTDAFunctions.
// In particular the last two do not have the same ordinal as the SCDA opcodes.
pub const CTDA_GET_POS: u16 = 6;
pub const CTDA_IS_MOVING: u16 = 25;
pub const CTDA_MENU_MODE: u16 = 36;
pub const CTDA_IS_WEAPON_SKILL_TYPE: u16 = 109;
pub const CTDA_IS_IDLE_PLAYING: u16 = 112;
pub const CTDA_GET_CURRENT_AI_PROCEDURE: u16 = 143;
pub const CTDA_GET_FURNITURE_MARKER_ID: u16 = 160;
pub const CTDA_IS_CURRENT_FURNITURE_REF: u16 = 162;
pub const CTDA_IS_CURRENT_FURNITURE_OBJ: u16 = 163;
pub const CTDA_GET_DESTROYED: u16 = 203;
pub const CTDA_HAS_MAGIC_EFFECT: u16 = 214;
pub const CTDA_IS_SPELL_TARGET: u16 = 223;
pub const CTDA_GET_IN_CELL_PARAM: u16 = 230;
pub const CTDA_GET_RESTRAINED: u16 = 244;
pub const CTDA_GET_FRIEND_HIT: u16 = 288;
pub const CTDA_IS_ESSENTIAL: u16 = 354;
pub const CTDA_IS_PLAYER_MOVING_INTO_NEW_SPACE: u16 = 358;
pub const CTDA_IS_CHILD: u16 = 365;
pub const CTDA_GET_HIT_LOCATION: u16 = 391;
pub const CTDA_IS_PC_1ST_PERSON: u16 = 392;
pub const CTDA_IS_WEAPON_IN_LIST: u16 = 399;
pub const CTDA_GET_VATS_VALUE: u16 = 408;
pub const CTDA_IS_ACTOR_TALKING_THROUGH_ACTIVATOR: u16 = 430;
pub const CTDA_IS_LAST_IDLE_PLAYED: u16 = 451;
pub const CTDA_GET_MAP_MARKER_VISIBLE: u16 = 492;
// 503 is GetRadiationLevel (ambient exposure), not accumulated RadiationRads (AV 54).
pub const CTDA_GET_RADIATION_LEVEL: u16 = 503;
pub const CTDA_IS_COMBAT_TARGET: u16 = 515;
pub const CTDA_IS_PS3: u16 = 523;
pub const CTDA_IS_WIN32: u16 = 524;
pub const CTDA_GET_CASINO_WINNING_STAGE: u16 = 610;
pub const CTDA_PLAYER_IN_REGION: u16 = 612;
pub const CTDA_GET_QUEST_COMPLETED: u16 = 546;
pub const CTDA_IS_GORE_DISABLED: u16 = 550;
pub const CTDA_GET_REPUTATION: u16 = 573;
pub const CTDA_GET_REPUTATION_THRESHOLD: u16 = 575;
pub const CTDA_IS_HARDCORE: u16 = 586;
pub const CTDA_IS_DLC_INSTALLED: u16 = 623;
// Milestone M12: IDs below were confirmed against `FalloutNV.esm` by correlating `SCTX` source
// names with compiled `SCDA` opcodes (`0x1000 + id`).
pub const CTDA_GET_LOS: u16 = 27;
pub const CTDA_GET_DETECTED: u16 = 45;
pub const CTDA_GET_SLEEPING: u16 = 49;
pub const CTDA_GET_LOCK_LEVEL: u16 = 65;
pub const CTDA_GET_SHOULD_ATTACK: u16 = 66;
pub const CTDA_GET_IS_ALERTED: u16 = 91;
pub const CTDA_GET_KNOCKED_STATE: u16 = 107;
pub const CTDA_GET_CURRENT_AI_PACKAGE: u16 = 110;
/// `GetWeaponAnimType` (confirmed on `FalloutNV.esm`: compiled as opcode `0x106C`).
pub const CTDA_GET_WEAPON_ANIM_TYPE: u16 = 108;
pub const CTDA_GET_OPEN_STATE: u16 = 157;
pub const CTDA_GET_IS_CURRENT_PACKAGE: u16 = 161;
pub const CTDA_IS_SNEAKING: u16 = 286;
pub const CTDA_GET_IS_CREATURE_TYPE: u16 = 438;
pub const CTDA_GET_FACTION_RELATION: u16 = 450;
pub const CTDA_GET_SCALE: u16 = 24;
pub const CTDA_GET_DISPOSITION: u16 = 76;
pub const CTDA_IS_GREETING_PLAYER: u16 = 123;
pub const CTDA_GET_DIALOGUE_EMOTION: u16 = 435;
pub const CTDA_GET_DIALOGUE_EMOTION_VALUE: u16 = 436;
pub const CTDA_GET_IS_ALIGNMENT: u16 = 474;
pub const CTDA_GET_TRESPASS_WARNING_LEVEL: u16 = 144;
pub const CTDA_IS_TRESPASSING: u16 = 145;
pub const CTDA_GET_HEADING_ANGLE: u16 = 99;
pub const CTDA_IS_RAINING: u16 = 62;
pub const CTDA_GET_ATTACKED: u16 = 63;
pub const CTDA_GET_ARMOR_RATING: u16 = 81;
pub const CTDA_GET_IS_USED_ITEM: u16 = 246;
pub const CTDA_GET_IS_USED_ITEM_TYPE: u16 = 247;
pub const CTDA_GET_USED_ITEM_ACTIVATE: u16 = 259;
pub const CTDA_GET_IS_OBJECT_TYPE: u16 = 433;
pub const CTDA_IS_SWIMMING: u16 = 185;
pub const CTDA_IS_RUNNING: u16 = 287;
pub const CTDA_IS_FACING_UP: u16 = 106;
pub const CTDA_IS_LEFT_UP: u16 = 285;
pub const CTDA_IS_OWNER: u16 = 278;
pub const CTDA_EXISTS: u16 = 415;
pub const CTDA_GET_GROUP_MEMBER_COUNT: u16 = 416;
pub const CTDA_GET_GROUP_TARGET_COUNT: u16 = 417;
pub const CTDA_GET_VATS_TARGET_HEIGHT: u16 = 235;
pub const CTDA_GET_VATS_RIGHT_AREA_FREE: u16 = 518;
pub const CTDA_GET_VATS_LEFT_AREA_FREE: u16 = 519;
pub const CTDA_GET_VATS_BACK_AREA_FREE: u16 = 520;
pub const CTDA_GET_VATS_FRONT_AREA_FREE: u16 = 521;
pub const CTDA_GET_VATS_RIGHT_TARGET_VISIBLE: u16 = 525;
pub const CTDA_GET_VATS_LEFT_TARGET_VISIBLE: u16 = 526;
pub const CTDA_GET_VATS_BACK_TARGET_VISIBLE: u16 = 527;
pub const CTDA_GET_VATS_FRONT_TARGET_VISIBLE: u16 = 528;

// One bit per u16 (including extender IDs) and a hard cap on actual stderr output.
static UNIMPLEMENTED_CTDA_LOGGED: [std::sync::atomic::AtomicU64; 1024] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 1024];
static CTDA_LOG_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Returns true on the first observation of this function, even after the log budget runs out.
pub fn note_unimplemented_ctda(func_id: u16) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let idx = usize::from(func_id);
    let bit = 1u64 << (idx % 64);
    let word = &UNIMPLEMENTED_CTDA_LOGGED[idx / 64];
    if word.load(Relaxed) & bit != 0 || word.fetch_or(bit, Relaxed) & bit != 0 {
        return false;
    }
    if CTDA_LOG_COUNT.fetch_add(1, Relaxed) < 32 {
        eprintln!("[ctda] unsupported condition or missing data for function {func_id}, rejecting term");
    }
    true
}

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
/// or `None` for an unsupported query or missing input. Use `eval_conditions` for OR groups.
pub fn eval_condition(cond: &Condition, ctx: &ConditionContext) -> Option<bool> {
    eval_condition_inner(cond, ctx, None)
}

/// Evaluate a single `CTDA` condition with full `EsmIndex` `XESP` enable-parent resolution.
pub fn eval_condition_with_esm(
    cond: &Condition,
    ctx: &ConditionContext,
    esm: &EsmIndex,
) -> Option<bool> {
    eval_condition_inner(cond, ctx, Some(esm))
}

/// Deterministic `script_locals` slot for runtime faction membership (`0xC000..=0xFEFF`),
/// disjoint from the `0xFF00..=0xFFFF` synthetic actor-flag range.
/// Value `>= 1.0` encodes `(rank + 1.0)` for `rank >= 0`; `-1.0` is an explicit removal tombstone.
#[inline]
pub fn faction_local_slot(fac_id: u32) -> u16 {
    0xC000 | ((fac_id as u16) % 0x3F00)
}

/// Synthetic `script_locals` flag set to `1.0` when `RemoveFromAllFactions` was called on a ref.
pub const FACTION_CLEARED_SLOT: u16 = 0xFF05;

/// Effective faction rank for `ref_id` (`-1` when not a member), combining runtime
/// `script_locals` overrides/tombstones with static ESM `base_factions`.
pub fn effective_faction_rank(
    ref_id: u32,
    fac_id: u32,
    script_locals: &HashMap<(u32, u16), f32>,
    base_factions: Option<&[(u32, i8)]>,
) -> i8 {
    if fac_id == 0 {
        return -1;
    }
    if let Some(&v) = script_locals.get(&(ref_id, faction_local_slot(fac_id))) {
        return if v >= 1.0 {
            ((v - 1.0).round().clamp(0.0, 127.0)) as i8
        } else {
            -1
        };
    }
    if script_locals
        .get(&(ref_id, FACTION_CLEARED_SLOT))
        .copied()
        .unwrap_or(0.0)
        > 0.5
    {
        return -1;
    }
    base_factions
        .and_then(|fs| fs.iter().find(|&&(f, _)| f == fac_id).map(|&(_, r)| r))
        .unwrap_or(-1)
}

/// REGN membership needs both the region data and the player's actual exterior position.
pub fn player_in_region(
    esm: &EsmIndex,
    region: u32,
    interior: bool,
    worldspace: Option<u32>,
    pos: [f32; 3],
) -> Option<bool> {
    if region == 0 {
        return None;
    }
    if interior {
        return Some(false);
    }
    let reg = esm.regions.get(&region)?;
    let wid = worldspace?;
    if reg.world_id.is_some_and(|id| id != wid) {
        return Some(false);
    }
    if !pos[0].is_finite() || !pos[1].is_finite() {
        return None;
    }
    if !reg.areas.is_empty() {
        return Some(reg.areas.iter().any(|a| point_in_polygon_2d(pos[0], pos[1], &a.vertices)));
    }
    let world = esm.worlds.iter().find(|w| w.form_id == wid)?;
    let grid = ((pos[0] / 4096.0).floor() as i32, (pos[1] / 4096.0).floor() as i32);
    Some(world.cells.get(*world.grid_index.get(&grid)?)?.region_ids.contains(&region))
}

/// Match an active FNV menu mode ID against a `Begin MenuMode` / `MenuMode` argument.
/// `0` (no arg) matches any active menu; `1` matches any non-console/non-main active menu (`!= 3, 1007`);
/// any other ID matches itself.
#[inline]
pub fn menu_mode_matches(active_menu_id: u32, requested: u32) -> bool {
    if active_menu_id == 0 {
        return false;
    }
    match requested {
        0 => true,
        1 => active_menu_id != 3 && active_menu_id != 1007,
        other => active_menu_id == other,
    }
}

fn flag(v: bool) -> f32 {
    u8::from(v) as f32
}

/// xEdit wbVatsValueFunctionEnum. No inference from normal combat or camera LOS.
fn vats_value(
    shot: &crate::factions::VatsConditionState,
    esm: Option<&EsmIndex>,
    selector: u32,
    arg: u32,
) -> Option<f32> {
    Some(match selector {
        0 => flag(shot.weapon? == arg),
        1 => flag(esm?.form_lists.get(&arg)?.entries.contains(&shot.weapon?)),
        2 => flag(shot.target_base? == arg),
        3 => flag(esm?.form_lists.get(&arg)?.entries.contains(&shot.target_base?)),
        4 => shot.distance?,
        5 => flag(shot.target_part_av? == arg),
        6 => flag(shot.action? == arg),
        7 => flag(shot.success?),
        8 => flag(shot.critical?),
        11 => flag(shot.fatal?),
        12 => flag(shot.exploded?),
        13 => flag(shot.dismembered?),
        14 => flag(shot.crippled?),
        15 => flag(esm?.weapons.get(&shot.weapon?)?.anim_type == arg),
        _ => return None,
    })
}

/// The live AI records individual combat targets. A group is one side of the
/// current engagement. Allied combatants join through a common opponent, so a
/// second fight involving the same faction elsewhere in the scene stays separate.
/// Incoming attacks count too (the player has no AI target). Only run the graph
/// walk on demand, never during ordinary scene sampling or AI ticks.
fn combat_group_counts(ctx: &ConditionContext, esm: Option<&EsmIndex>, subject: u32) -> Option<(usize, usize)> {
    use crate::factions::{REACTION_ALLY, REACTION_FRIEND};
    const PLAYER: u32 = 0x14;
    let world = &ctx.world;
    let active = |id| {
        !ctx.disabled_refs.contains(&id) && !ctx.dead_actors.contains(&id)
            && (id == PLAYER || world.actors.get(&id).is_some_and(|a| !a.dead && !a.unconscious))
    };
    if !world.loaded || !active(subject) {
        return None;
    }
    let mut encounters: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&id, actor) in &world.actors {
        if !actor.in_combat || !active(id) {
            continue;
        }
        let target = actor.combat_target;
        if target == id || target == 0 || !active(target) {
            if id == subject {
                return None;
            }
            continue;
        }
        encounters.entry(id).or_default().push(target);
        encounters.entry(target).or_default().push(id);
    }
    let player_side = |id| id == PLAYER || world.condition_frame().is_some_and(|f| f.player_allies.contains(&id));
    let ally = |id| {
        if player_side(subject) && player_side(id) {
            return true;
        }
        let (Some(a), Some(b)) = (world.actors.get(&subject), world.actors.get(&id)) else {
            return false;
        };
        matches!(ctx.faction_runtime.reaction_between(esm, &a.factions, &b.factions), REACTION_ALLY | REACTION_FRIEND)
    };
    let mut members = HashSet::from([subject]);
    let mut opponents = HashSet::new();
    let mut pending = vec![subject];
    while let Some(member) = pending.pop() {
        for &enemy in encounters.get(&member)? {
            if members.contains(&enemy) {
                return None; // conflicting combat orders within one side
            }
            if opponents.insert(enemy) {
                for &other in encounters.get(&enemy)? {
                    if !members.contains(&other) && ally(other) {
                        if opponents.contains(&other) {
                            return None;
                        }
                        members.insert(other);
                        pending.push(other);
                    }
                }
            }
        }
    }
    Some((members.len(), opponents.len()))
}

/// Runtime object forms supported by the index (xEdit wbFormTypeEnum).
/// Some base records only occur in their typed collections in packed data.
fn object_form_type(esm: &EsmIndex, id: u32) -> Option<u32> {
    Some(match esm.base_objects.get(&id).map(|base| &base.sig) {
        Some(b"ACTI") => 0x15,
        Some(b"TACT") => 0x16,
        Some(b"TERM") => 0x17,
        Some(b"ARMO") => 0x18,
        Some(b"BOOK") => 0x19,
        Some(b"CLOT") => 0x1a,
        Some(b"CONT") => 0x1b,
        Some(b"DOOR") => 0x1c,
        Some(b"LIGH") => 0x1e,
        Some(b"MISC") => 0x1f,
        Some(b"FURN") => 0x27,
        Some(b"WEAP") => 0x28,
        Some(b"AMMO") => 0x29,
        Some(b"NPC_") => 0x2a,
        Some(b"CREA") => 0x2b,
        Some(b"KEYM") => 0x2e,
        Some(b"ALCH") => 0x2f,
        Some(b"NOTE") => 0x31,
        None if esm.talking_activators.contains_key(&id) => 0x16,
        None if esm.terminals.contains_key(&id) => 0x17,
        None if esm.armors.contains_key(&id) => 0x18,
        None if esm.containers.contains_key(&id) => 0x1b,
        None if esm.weapons.contains_key(&id) => 0x28,
        None if esm.ammos.contains_key(&id) => 0x29,
        None if esm.npcs.contains_key(&id) => 0x2a,
        None if esm.creatures.contains_key(&id) => 0x2b,
        None if esm.alchs.contains_key(&id) => 0x2f,
        _ => return None,
    })
}

fn eval_condition_inner(
    cond: &Condition,
    ctx: &ConditionContext,
    esm: Option<&EsmIndex>,
) -> Option<bool> {
    const PLAYER_REF: u32 = 0x0000_0014;
    const PLAYER_BASE: u32 = 0x0000_0007;

    if cond.cmp_op() > 5 {
        return None;
    }
    let target_ref = if ctx.target_ref_id != 0 {
        ctx.target_ref_id
    } else {
        PLAYER_REF
    };
    let resolve_ref = |r| {
        let player = r == PLAYER_REF || r == PLAYER_BASE;
        let base = if player {
            PLAYER_BASE
        } else {
            ctx.world
                .actors
                .get(&r)
                .map(|s| s.base_id)
                .or_else(|| esm?.persistent_actors.get(&r).map(|m| m.base_id))
                .unwrap_or(r)
        };
        (r, base, player)
    };
    let eff_run_on = if (cond.operator & 0x02) != 0 && cond.run_on == 0 {
        1
    } else {
        cond.run_on
    };
    let (subj_ref, subj_base, subj_is_player) = match eff_run_on {
        0 if ctx.speaker_ref_id == 0 && ctx.speaker_base_id == 0 => resolve_ref(PLAYER_REF),
        0 if ctx.speaker_base_id == 0 => resolve_ref(ctx.speaker_ref_id),
        0 => (
            ctx.speaker_ref_id,
            ctx.speaker_base_id,
            ctx.speaker_ref_id == PLAYER_REF || ctx.speaker_base_id == PLAYER_BASE,
        ),
        1 if ctx.target_base_id == 0 => resolve_ref(target_ref),
        1 => (target_ref, ctx.target_base_id, target_ref == PLAYER_REF || ctx.target_base_id == PLAYER_BASE),
        2 if cond.reference != 0 => resolve_ref(cond.reference),
        3 => {
            let target = ctx.world.actors.get(&ctx.speaker_ref_id)?.combat_target;
            if target == 0 {
                return None;
            }
            resolve_ref(target)
        }
        4 => resolve_ref(ctx.linked_ref_id.or_else(|| {
            ctx.world.condition_frame()?.linked_refs.get(&ctx.speaker_ref_id).copied()
        })?),
        // A missing reference or unknown selector is never the speaker.
        _ => return None,
    };

    let resolve_global = |gid: u32| {
        ctx.globals.get(&gid).copied().or_else(|| esm?.globals.get(&gid).map(|g| g.value))
    };

    // Milestone M12: live per-actor snapshot of the subject (when loaded).
    let subj_state = if subj_is_player { None } else { ctx.world.actors.get(&subj_ref) };
    let subj_profile = || {
        if subj_is_player {
            None
        } else {
            esm.and_then(|e| e.actor_base_profile(subj_base))
        }
    };
    let subj_factions = || -> Vec<(u32, i8)> {
        if subj_is_player {
            return ctx.faction_runtime.player_factions(PLAYER_REF);
        }
        if let Some(st) = subj_state {
            return st.factions.clone();
        }
        let base = esm.map(|e| e.actor_base_factions(subj_base)).unwrap_or_default();
        ctx.faction_runtime.effective_factions(subj_ref, &base)
    };
    let ref_factions = |r: u32| -> Vec<(u32, i8)> {
        if r == 0 || r == PLAYER_REF {
            return ctx.faction_runtime.player_factions(PLAYER_REF);
        }
        if let Some(st) = ctx.world.actors.get(&r) {
            return st.factions.clone();
        }
        let b = esm
            .and_then(|e| e.persistent_actors.get(&r).map(|m| m.base_id))
            .unwrap_or(r);
        let base = esm.map(|e| e.actor_base_factions(b)).unwrap_or_default();
        ctx.faction_runtime.effective_factions(r, &base)
    };

    let frame = ctx.world.condition_frame();
    let activity = frame.and_then(|f| f.actors.get(&subj_ref));
    let weapon = || {
        let idx = esm?;
        if let Some(w) = idx.weapons.get(&subj_base) {
            return Some(Some(w));
        }
        let equipped = if subj_is_player {
            ctx.equipped_items.iter().find_map(|id| idx.weapons.get(id))
        } else {
            subj_state?.equipped.iter().find_map(|id| idx.weapons.get(id))
        };
        Some(equipped)
    };
    let val = match cond.func_id {
        CTDA_GET_POS => {
            let pos = if subj_is_player && ctx.world.loaded { ctx.world.player_pos } else { subj_state?.pos };
            match cond.param1 {
                88 => pos[0],
                89 => pos[1],
                90 => pos[2],
                _ => return None,
            }
        }
        CTDA_GET_GROUP_MEMBER_COUNT | CTDA_GET_GROUP_TARGET_COUNT => {
            let (members, targets) = combat_group_counts(ctx, esm, subj_ref)?;
            if cond.func_id == CTDA_GET_GROUP_MEMBER_COUNT { members as f32 } else { targets as f32 }
        }
        CTDA_EXISTS => {
            // A missing operand uses the actual calling reference. A default context
            // has no caller. Unloaded records cannot prove that a reference was deleted.
            if cond.param1 == 0 && eff_run_on == 0 && ctx.speaker_ref_id == 0 {
                return None;
            }
            let id = if cond.param1 == 0 { subj_ref } else { cond.param1 };
            let known = (id == PLAYER_REF && ctx.world.loaded)
                || ctx.world.actors.contains_key(&id)
                || ctx.in_scene_refs.contains(&id)
                || ctx.world.locks.contains_key(&id)
                || frame.is_some_and(|f| f.owners.contains_key(&id) || f.other_refs.contains(&id))
                || esm.is_some_and(|e| {
                    e.persistent_actors.contains_key(&id)
                        || e.door_owners.contains_key(&id)
                        || e.persistent_positions.contains_key(&id)
                });
            if id == 0 || !known {
                return None;
            }
            1.0
        }
        CTDA_IS_OWNER => {
            if cond.param1 == 0 {
                return None;
            }
            let owner = ctx.ref_ownership_overrides.get(&subj_ref)
                .or_else(|| frame?.owners.get(&subj_ref))?;
            // SetOwnership without an argument stores PlayerRef, XOWN uses the base.
            let owner_base = |id| if id == PLAYER_REF { PLAYER_BASE } else { id };
            flag(owner.is_some_and(|id| owner_base(id) == owner_base(cond.param1)))
        }
        CTDA_GET_DIALOGUE_EMOTION | CTDA_GET_DIALOGUE_EMOTION_VALUE => {
            let line = frame?.speech.filter(|s| s.speaker != 0 && s.speaker == subj_ref)?;
            let emotion = esm?.dialogue().emotions.get(&(line.info, line.number))?;
            if cond.func_id == CTDA_GET_DIALOGUE_EMOTION {
                f32::from(emotion.kind)
            } else {
                emotion.value as f32
            }
        }
        CTDA_IS_GREETING_PLAYER => {
            let line = frame?.speech.filter(|s| s.speaker != 0 && s.speaker == subj_ref)?;
            let topic = esm?.dialogue().topics.get(&line.topic)?;
            flag(line.target? == PLAYER_REF && topic.edid.eq_ignore_ascii_case("GREETING"))
        }
        CTDA_GET_IS_ALIGNMENT => {
            // The parameter is the FNV alignment enum. The two extreme bands
            // follow good/neutral/evil in record order, not in karma order.
            let karma = if subj_is_player {
                *ctx.actor_values.get(&23)?
            } else if let Some(&value) = ctx.script_locals.get(&(subj_ref, 0x8000 | 23)) {
                value
            } else {
                let stats = subj_profile()?.stats;
                if !stats.parsed {
                    return None;
                }
                stats.karma
            };
            if !karma.is_finite() || cond.param1 > 4 {
                return None;
            }
            let band = if karma >= 750.0 { 3 } else if karma >= 250.0 { 0 }
                else if karma <= -750.0 { 4 } else if karma <= -250.0 { 2 } else { 1 };
            flag(cond.param1 == band)
        }
        CTDA_GET_TRESPASS_WARNING_LEVEL => *frame?.trespass_warnings.get(&subj_ref)? as f32,
        CTDA_IS_TRESPASSING if subj_is_player => flag(frame?.player_trespassing?),
        CTDA_GET_DISPOSITION => {
            // SetDisposition currently stores one value per actor, toward the player.
            // Do not apply that override to a different pair of actors.
            let other = if cond.param1 == 0 { target_ref } else { cond.param1 };
            if !matches!(other, PLAYER_REF | PLAYER_BASE) || subj_is_player {
                return None;
            }
            if let Some(&value) = ctx.actor_dispositions.get(&subj_ref) {
                value.clamp(0, 100) as f32
            } else {
                let stats = subj_profile()?.stats;
                if !stats.parsed {
                    return None;
                }
                let player = ref_factions(PLAYER_REF);
                let mut modifier = None;
                for (from, _) in subj_factions() {
                    for &(to, _) in &player {
                        let value = ctx.faction_runtime.modifier(esm, from, to);
                        if value != 0 {
                            // Multiple conflicting XNAM modifiers need a stacking rule.
                            if modifier.is_some_and(|old| old != value) {
                                return None;
                            }
                            modifier = Some(value);
                        }
                    }
                }
                i32::from(stats.disposition_base).saturating_add(modifier.unwrap_or(0)).clamp(0, 100) as f32
            }
        }
        CTDA_GET_SCALE => activity?.scale.filter(|s| *s > 0.0)?,
        CTDA_GET_HEADING_ANGLE => {
            let [fx, fy] = activity?.forward_xy?;
            let position = |id| {
                if id == PLAYER_REF && ctx.world.loaded {
                    Some(ctx.world.player_pos)
                } else {
                    ctx.world.actors.get(&id).map(|actor| actor.pos)
                }
            };
            let from = position(subj_ref)?;
            let to = position(cond.param1)?;
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            if (dx == 0.0 && dy == 0.0) || (fx == 0.0 && fy == 0.0) {
                return None;
            }
            // Clockwise from forward. Match the engine's (-180, 180] wrap.
            let angle = (dx * fy - dy * fx).atan2(dx * fx + dy * fy).to_degrees();
            if angle <= -180.0 { 180.0 } else { angle }
        }
        CTDA_GET_ATTACKED => {
            // Only a hit from an identified third party establishes an attack.
            // Neither a flinch nor self-inflicted damage supplies that evidence.
            let source = activity?.attacker?;
            if source == 0 || source == subj_ref {
                return None;
            }
            1.0
        }
        CTDA_GET_IS_USED_ITEM => {
            let event = frame?.item_uses.get(&subj_ref)?;
            let requested = cond.param1;
            if requested == 0 {
                return None;
            }
            if event.base == requested || event.added_lists.contains(&requested) {
                1.0
            } else if let Some(list) = esm?.form_lists.get(&requested) {
                flag(list.entries.contains(&event.base))
            } else {
                object_form_type(esm?, requested)?;
                0.0
            }
        }
        CTDA_GET_USED_ITEM_ACTIVATE => flag(frame?.item_uses.get(&subj_ref)?.activated),
        CTDA_GET_IS_USED_ITEM_TYPE | CTDA_GET_IS_OBJECT_TYPE => {
            if !matches!(cond.param1, 0x15..=0x1c | 0x1e | 0x1f | 0x27..=0x2b | 0x2e | 0x2f | 0x31) {
                return None;
            }
            let base = if cond.func_id == CTDA_GET_IS_USED_ITEM_TYPE {
                frame?.item_uses.get(&subj_ref)?.base
            } else {
                subj_base
            };
            flag(object_form_type(esm?, base)? == cond.param1)
        }
        CTDA_GET_ARMOR_RATING => {
            // AR is distinct from DT. The NPC snapshot can contain only a CNTO
            // weapon, so an absent ARMO here cannot establish an unarmored NPC.
            let idx = esm?;
            let mut total = (subj_is_player && ctx.world.loaded).then_some(0.0);
            let mut add = |id: &u32| {
                if let Some(armor) = idx.armors.get(id) {
                    *total.get_or_insert(0.0) += f32::from(armor.ar);
                } else if !idx.weapons.contains_key(id) {
                    return None;
                }
                Some(())
            };
            if subj_is_player {
                ctx.equipped_items.iter().try_for_each(&mut add)?;
            } else {
                subj_state?.equipped.iter().try_for_each(&mut add)?;
            }
            total?
        }
        CTDA_IS_PLAYER_MOVING_INTO_NEW_SPACE => flag(ctx.world.player_moving_into_new_space()?),
        CTDA_IS_RAINING => flag(frame?.raining?),
        CTDA_IS_SWIMMING => flag(activity?.swimming?),
        CTDA_IS_RUNNING => flag(activity?.running?),
        CTDA_IS_FACING_UP => flag(activity?.facing_up?),
        CTDA_IS_LEFT_UP => flag(activity?.left_up?),
        CTDA_IS_MOVING => flag(activity?.moving?),
        CTDA_IS_PC_1ST_PERSON => flag(frame?.first_person?),
        CTDA_GET_HIT_LOCATION => activity?.hit_location? as f32,
        CTDA_GET_FRIEND_HIT => activity?.friend_hits as f32,
        CTDA_IS_COMBAT_TARGET => flag(cond.param1 != 0 && subj_state?.combat_target == cond.param1),
        CTDA_GET_CURRENT_AI_PROCEDURE => subj_state?.ai_procedure(
            ctx.talking_refs.contains(&subj_ref) || ctx.world.talking.contains(&subj_ref),
            activity,
        )? as f32,
        CTDA_IS_IDLE_PLAYING => flag(activity?.idle_playing),
        CTDA_IS_LAST_IDLE_PLAYED => {
            let a = activity?;
            if a.idle_playing && a.last_idle.is_none() {
                return None;
            }
            flag(a.last_idle == Some(cond.param1))
        }
        CTDA_IS_CURRENT_FURNITURE_REF => flag(activity?.furniture_ref == Some(cond.param1)),
        CTDA_IS_CURRENT_FURNITURE_OBJ => {
            let a = activity?;
            if a.furniture_ref.is_none() {
                0.0
            } else {
                let base = a.furniture_base?;
                flag(
                    base == cond.param1
                        || esm?.form_lists.get(&cond.param1).is_some_and(|list| list.entries.contains(&base)),
                )
            }
        }
        CTDA_GET_FURNITURE_MARKER_ID => {
            let a = activity?;
            if a.furniture_ref.is_none() {
                -1.0
            } else {
                f32::from(a.furniture_marker?)
            }
        }
        CTDA_IS_WEAPON_SKILL_TYPE => match weapon()? {
            // The legacy animation-type fallback cannot distinguish Guns from Energy Weapons.
            Some(w) if w.combat.parsed && (32..=45).contains(&w.combat.skill_av) => {
                flag(w.combat.skill_av as u32 == cond.param1)
            }
            Some(_) => return None,
            None => 0.0,
        },
        CTDA_IS_WEAPON_IN_LIST => {
            let list = esm?.form_lists.get(&cond.param1)?;
            flag(weapon()?.is_some_and(|w| list.entries.contains(&w.form_id)))
        }
        CTDA_GET_VATS_VALUE => vats_value(frame?.vats.as_ref()?, esm, cond.param1, cond.param2)?,
        CTDA_GET_VATS_TARGET_HEIGHT => frame?.vats?.target_height?,
        CTDA_GET_VATS_RIGHT_AREA_FREE
        | CTDA_GET_VATS_LEFT_AREA_FREE
        | CTDA_GET_VATS_BACK_AREA_FREE
        | CTDA_GET_VATS_FRONT_AREA_FREE
        | CTDA_GET_VATS_RIGHT_TARGET_VISIBLE
        | CTDA_GET_VATS_LEFT_TARGET_VISIBLE
        | CTDA_GET_VATS_BACK_TARGET_VISIBLE
        | CTDA_GET_VATS_FRONT_TARGET_VISIBLE => {
            // Only the player-fired camera origin has been measured.
            if cond.param1 != 0 || !subj_is_player || frame?.vats.is_none() {
                return None;
            }
            let space = ctx.vats_camera?;
            let distance = if cond.func_id >= CTDA_GET_VATS_RIGHT_TARGET_VISIBLE {
                space.target_visible[usize::from(cond.func_id - CTDA_GET_VATS_RIGHT_TARGET_VISIBLE)]
            } else {
                space.area_free[usize::from(cond.func_id - CTDA_GET_VATS_RIGHT_AREA_FREE)]
            };
            if distance >= VatsCameraSpace::LIMIT {
                let rhs = if cond.use_global() { resolve_global(cond.comp_val.to_bits())? } else { cond.comp_val };
                if rhs >= VatsCameraSpace::LIMIT - 1e-3 {
                    return None;
                }
            }
            distance
        }
        CTDA_GET_DESTROYED => flag(
            ctx.destroyed_refs.contains(&subj_ref)
                || ctx.script_locals.get(&(subj_ref, 0xFF02)).is_some_and(|v| *v > 0.5),
        ),
        CTDA_HAS_MAGIC_EFFECT | CTDA_IS_SPELL_TARGET => {
            if cond.param1 == 0 {
                return None;
            }
            let by_source = cond.func_id == CTDA_IS_SPELL_TARGET;
            flag(frame?.effects.iter().any(|e| {
                e.target == subj_ref && (if by_source { e.source } else { e.effect }) == cond.param1
            }))
        }
        CTDA_MENU_MODE => flag(frame?.active_menu.is_some_and(|id| menu_mode_matches(id, cond.param1))),
        CTDA_GET_RESTRAINED => flag(ctx.script_locals.get(&(subj_ref, 0xFF16)).is_some_and(|v| *v != 0.0)),
        CTDA_GET_MAP_MARKER_VISIBLE => {
            let value = frame?.map_markers.get(&subj_ref).copied().unwrap_or(0);
            if value == 2 {
                2.0
            } else {
                let marker = esm?.find_map_marker_by_id(subj_ref)?;
                let show_all = ctx.script_locals.get(&(PLAYER_REF, 0xFF29)).is_some_and(|v| *v > 0.5);
                flag(
                    value == 1 || marker.is_initially_visible() || (show_all && !marker.is_show_all_hidden()),
                )
            }
        }
        CTDA_GET_CASINO_WINNING_STAGE => f32::from(*frame?.casino_stages.get(&cond.param1)?),
        CTDA_PLAYER_IN_REGION => {
            if !ctx.world.loaded && !ctx.is_interior {
                return None;
            }
            flag(player_in_region(
                esm?,
                cond.param1,
                ctx.is_interior,
                ctx.world.worldspace_id.or(ctx.current_worldspace_id),
                ctx.world.player_pos,
            )?)
        }
        CTDA_IS_ESSENTIAL => {
            if let Some(v) = ctx
                .script_locals
                .get(&(subj_ref, 0xFF03))
                .or_else(|| ctx.script_locals.get(&(subj_base, 0xFF03)))
            {
                flag(*v != 0.0)
            } else {
                flag(subj_state.map(|s| s.essential).or_else(|| subj_profile().map(|p| p.is_essential()))?)
            }
        }
        CTDA_IS_CHILD => {
            if subj_state.is_some_and(|s| s.is_creature)
                || (ctx.speaker_is_creature && subj_ref == ctx.speaker_ref_id)
                || esm?.creatures.contains_key(&subj_base)
            {
                0.0
            } else {
                let race = (subj_ref == ctx.speaker_ref_id)
                    .then_some(ctx.speaker_race_id)
                    .flatten()
                    .or_else(|| esm?.npcs.get(&subj_base)?.race_id)?;
                flag(*esm?.race_is_child.get(&race)?)
            }
        }
        CTDA_GET_DISTANCE => {
            if cond.param1 == 0 || cond.param1 == PLAYER_REF || eff_run_on == 1 {
                let dist3 = |a: [f32; 3], b: [f32; 3]| {
                    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
                };
                ctx.distance_to_player
                    .or_else(|| {
                        let who = if eff_run_on == 1 && cond.param1 != 0 && cond.param1 != PLAYER_REF {
                            ctx.world.actors.get(&cond.param1)
                        } else {
                            subj_state
                        };
                        who.map(|s| dist3(s.pos, ctx.world.player_pos))
                    })
                    .unwrap_or(1_000_000.0)
            } else {
                let a = if subj_is_player {
                    Some(ctx.world.player_pos)
                } else {
                    subj_state.map(|s| s.pos)
                };
                let b = ctx.world.actors.get(&cond.param1).map(|s| s.pos);
                match (a, b) {
                    (Some(a), Some(b)) => {
                        let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
                        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
                    }
                    // Either reference is not loaded near the player: treat as far away.
                    _ => 1_000_000.0,
                }
            }
        }
        CTDA_GET_LOCKED => {
            let r = if cond.run_on == 2 && cond.reference != 0 {
                cond.reference
            } else if cond.param1 != 0 {
                cond.param1
            } else {
                subj_ref
            };
            if ctx.unlocked_refs.contains(&r) {
                0.0
            } else if ctx
                .script_locals
                .get(&(r, 0xFF04))
                .copied()
                .unwrap_or(0.0)
                >= 1.0
            {
                1.0
            } else if ctx.world.locks.get(&r).map(|&(_, locked)| locked).unwrap_or(false) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_LOCK_LEVEL => {
            let r = if cond.run_on == 2 && cond.reference != 0 { cond.reference } else { subj_ref };
            ctx.world.locks.get(&r).map(|&(lvl, _)| lvl as f32).unwrap_or(0.0)
        }
        CTDA_GET_OPEN_STATE => {
            let r = if cond.run_on == 2 && cond.reference != 0 { cond.reference } else { subj_ref };
            ctx.world.open_states.get(&r).map(|&s| s as f32).unwrap_or(0.0)
        }
        CTDA_GET_FACTION_RELATION => {
            let a = subj_factions();
            let b = ref_factions(cond.param1);
            if cond.param1 == 0 || cond.param1 == PLAYER_REF {
                let mut pc_enemy = false;
                for (f, _) in &a {
                    if ctx.pc_enemy_factions.contains(f) {
                        pc_enemy = true;
                    }
                }
                if pc_enemy {
                    crate::factions::REACTION_ENEMY as f32
                } else {
                    ctx.faction_runtime.reaction_between(esm, &a, &b) as f32
                }
            } else {
                ctx.faction_runtime.reaction_between(esm, &a, &b) as f32
            }
        }
        CTDA_GET_FACTION_COMBAT_REACTION => {
            ctx.faction_runtime.reaction(esm, cond.param1, cond.param2) as f32
        }
        CTDA_GET_FACTION_REACTION => ctx.faction_runtime.modifier(esm, cond.param1, cond.param2) as f32,
        CTDA_GET_FACTION_RANK_DIFFERENCE => {
            let a = subj_factions();
            let other = if cond.param2 != 0 { cond.param2 } else { target_ref };
            let b = ref_factions(other);
            let ra = a.iter().find(|(f, _)| *f == cond.param1).map(|&(_, r)| r as f32).unwrap_or(-1.0);
            let rb = b.iter().find(|(f, _)| *f == cond.param1).map(|&(_, r)| r as f32).unwrap_or(-1.0);
            ra - rb
        }
        CTDA_GET_SHOULD_ATTACK => {
            let a = subj_factions();
            let other = if cond.param1 != 0 { cond.param1 } else { PLAYER_REF };
            let b = ref_factions(other);
            let aggression = subj_state
                .map(|s| s.aggression)
                .or_else(|| subj_profile().map(|p| p.aggression))
                .unwrap_or(0);
            let mut reaction = ctx.faction_runtime.reaction_between(esm, &a, &b);
            if other == PLAYER_REF && a.iter().any(|(f, _)| ctx.pc_enemy_factions.contains(f)) {
                reaction = crate::factions::REACTION_ENEMY;
            }
            let explicit = subj_state.map(|s| s.combat_target == other).unwrap_or(false);
            if explicit || crate::factions::aggression_attacks(aggression, reaction) { 1.0 } else { 0.0 }
        }
        CTDA_GET_DETECTED => {
            let other = if cond.param1 != 0 { cond.param1 } else { PLAYER_REF };
            if subj_is_player {
                // The player detects any loaded actor it has line of sight to.
                if ctx.world.actors.get(&other).map(|s| s.los_to_player).unwrap_or(false) { 1.0 } else { 0.0 }
            } else if let Some(s) = subj_state {
                let det = if other == PLAYER_REF {
                    s.detects_player
                } else {
                    s.los_refs.contains(&other)
                };
                if det { 1.0 } else { 0.0 }
            } else {
                0.0
            }
        }
        CTDA_GET_LOS => {
            let other = if cond.param1 != 0 { cond.param1 } else { PLAYER_REF };
            if subj_is_player {
                if ctx.world.actors.get(&other).map(|s| s.los_to_player).unwrap_or(false) { 1.0 } else { 0.0 }
            } else if let Some(s) = subj_state {
                let los = if other == PLAYER_REF { s.los_to_player } else { s.los_refs.contains(&other) };
                if los { 1.0 } else { 0.0 }
            } else {
                0.0
            }
        }
        CTDA_GET_SLEEPING => {
            if subj_state.map(|s| s.sleeping).unwrap_or(false) { 3.0 } else { 0.0 }
        }
        CTDA_GET_IS_CURRENT_PACKAGE => {
            if subj_state.map(|s| s.current_package == cond.param1 && cond.param1 != 0).unwrap_or(false) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_CURRENT_AI_PACKAGE => match subj_state {
            Some(s) if s.current_package_type >= 0 => s.current_package_type as f32,
            _ => -1.0,
        },
        CTDA_GET_IS_ALERTED => {
            if subj_state.map(|s| s.alerted || s.in_combat).unwrap_or(false) { 1.0 } else { 0.0 }
        }
        CTDA_GET_KNOCKED_STATE => subj_state.map(|s| s.knocked_state as f32).unwrap_or(0.0),
        CTDA_GET_WEAPON_ANIM_TYPE => {
            if subj_is_player {
                weapon()?.map_or(0.0, |w| w.anim_type as f32)
            } else {
                subj_state?.weapon_anim_type.max(0) as f32
            }
        }
        CTDA_IS_SNEAKING => {
            let sn = if subj_is_player {
                ctx.world.player_sneaking
            } else {
                subj_state.map(|s| s.sneaking).unwrap_or(false)
            };
            if sn { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_CREATURE_TYPE => {
            let ct = subj_state
                .filter(|s| s.is_creature)
                .map(|s| s.creature_type as u32)
                .or_else(|| subj_profile().filter(|p| p.is_creature).map(|p| p.stats.creature_type as u32));
            if ct == Some(cond.param1) { 1.0 } else { 0.0 }
        }
        CTDA_GET_DAY_OF_WEEK => {
            // Match the script VM's GetDayOfWeek for day-specific terminal commands.
            let days = esm?.find_global_by_edid("GameDaysPassed").and_then(|g| resolve_global(g.form_id))?;
            (days.max(0.0) as u32 % 7) as f32
        }
        CTDA_GET_CURRENT_TIME => match ctx.current_hour {
            Some(h) => h.rem_euclid(24.0),
            None => return None,
        },
        CTDA_GET_IN_SAME_CELL => {
            let other = if cond.param1 != 0 {
                cond.param1
            } else {
                PLAYER_REF
            };
            let a_in = subj_is_player || ctx.in_scene_refs.contains(&subj_ref);
            let b_in = other == PLAYER_REF || ctx.in_scene_refs.contains(&other);
            if ctx.in_scene_refs.is_empty() && !subj_is_player && other != PLAYER_REF {
                return None;
            }
            if a_in && b_in {
                1.0
            } else if let Some(idx) = esm {
                let oa = idx
                    .persistent_actors
                    .get(&subj_ref)
                    .map(|m| m.home_owner)
                    .or_else(|| idx.door_owners.get(&subj_ref).copied());
                let ob = idx
                    .persistent_actors
                    .get(&other)
                    .map(|m| m.home_owner)
                    .or_else(|| idx.door_owners.get(&other).copied());
                if oa.is_some() && oa == ob { 1.0 } else { 0.0 }
            } else {
                0.0
            }
        }
        CTDA_GET_IS_ID => {
            if subj_base == cond.param1 { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_REFERENCE => {
            if subj_ref == cond.param1 { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_CREATURE => {
            let is_c = if subj_is_player {
                false
            } else if subj_ref == ctx.speaker_ref_id {
                ctx.speaker_is_creature
            } else {
                esm.and_then(|e| {
                    e.persistent_actors
                        .get(&subj_ref)
                        .map(|m| m.is_creature)
                        .or_else(|| Some(e.creatures.contains_key(&subj_base)))
                })
                .unwrap_or(false)
            };
            if is_c { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_CLASS => {
            let cls = esm.and_then(|e| e.npcs.get(&subj_base).and_then(|n| n.class_id));
            if cls == Some(cond.param1) { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_RACE => {
            let race = if subj_ref == ctx.speaker_ref_id {
                ctx.speaker_race_id
            } else {
                esm.and_then(|e| e.npcs.get(&subj_base).and_then(|n| n.race_id))
            };
            if race == Some(cond.param1) { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_SEX => {
            let is_fem = if subj_is_player {
                ctx.player_is_female
            } else if subj_ref == ctx.speaker_ref_id {
                ctx.speaker_is_female
            } else {
                esm.and_then(|e| e.npcs.get(&subj_base).map(|n| n.is_female))
                    .unwrap_or(false)
            };
            if (cond.param1 == 1) == is_fem { 1.0 } else { 0.0 }
        }
        CTDA_GET_PC_IS_SEX => {
            if (cond.param1 == 1) == ctx.player_is_female { 1.0 } else { 0.0 }
        }
        CTDA_GET_IN_FACTION | CTDA_GET_FACTION_RANK => {
            let actor = if subj_is_player { PLAYER_REF } else { subj_ref };
            let mut memberships = subj_factions();
            if !subj_is_player && subj_ref == ctx.speaker_ref_id && subj_state.is_none()
                && !esm.is_some_and(|e| e.npcs.contains_key(&subj_base) || e.creatures.contains_key(&subj_base))
            {
                memberships.extend(ctx.speaker_factions.iter().map(|&f| (f, 0)));
            }
            let rank = ctx.faction_runtime.rank_for_query(actor, cond.param1, &ctx.script_locals, &memberships);
            if cond.func_id == CTDA_GET_FACTION_RANK {
                rank as f32
            } else if rank >= 0 {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_PC_ENEMY_OF_FACTION => {
            if ctx.pc_enemy_factions.contains(&cond.param1) { 1.0 } else { 0.0 }
        }
        CTDA_GET_ACTOR_FACTION_PLAYER_ENEMY => {
            let enemy = if subj_is_player {
                false
            } else if let Some(idx) = esm {
                idx.npcs
                    .get(&subj_base)
                    .map(|n| {
                        n.factions.iter().any(|&(f, _)| {
                            ctx.pc_enemy_factions.contains(&f)
                                && effective_faction_rank(subj_ref, f, &ctx.script_locals, Some(&n.factions)) >= 0
                        })
                    })
                    .unwrap_or(false)
            } else {
                ctx.speaker_factions
                    .iter()
                    .any(|f| ctx.pc_enemy_factions.contains(f))
            };
            if enemy { 1.0 } else { 0.0 }
        }
        CTDA_GET_IS_VOICE_TYPE => {
            if ctx.speaker_voice_type_id == Some(cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_IN_CELL | CTDA_GET_IN_CELL_PARAM => {
            let who = if cond.func_id == CTDA_GET_IN_CELL_PARAM && cond.param2 != 0 {
                cond.param2
            } else {
                subj_ref
            };
            let cell_id = if who == PLAYER_REF
                || who == ctx.speaker_ref_id
                || (ctx.is_interior && ctx.world.actors.contains_key(&who))
            {
                ctx.current_cell_id
            } else {
                esm.and_then(|e| e.persistent_actors.get(&who))
                    .and_then(|m| match m.home_owner {
                        DoorOwner::Interior { cell_idx } => {
                            esm.and_then(|e| e.interior_cells.get(cell_idx).map(|c| c.form_id))
                        }
                        DoorOwner::World { .. } => None,
                    })
            };
            if cond.func_id == CTDA_GET_IN_CELL_PARAM && cell_id.is_none() {
                return None;
            }
            flag(cell_id == Some(cond.param1))
        }
        CTDA_IS_IN_INTERIOR => {
            if ctx.is_interior { 1.0 } else { 0.0 }
        }
        // Use the same game platform as SCDA on desktop and handheld.
        CTDA_IS_XBOX | CTDA_IS_PS3 => 0.0,
        CTDA_IS_WIN32 => 1.0,
        CTDA_GET_IN_WORLDSPACE => {
            let world_id = if subj_is_player || subj_ref == ctx.speaker_ref_id {
                ctx.current_worldspace_id
            } else {
                esm.and_then(|e| e.persistent_actors.get(&subj_ref))
                    .and_then(|m| match m.home_owner {
                        DoorOwner::World { world_idx } => {
                            esm.and_then(|e| e.worlds.get(world_idx).map(|w| w.form_id))
                        }
                        DoorOwner::Interior { .. } => None,
                    })
            };
            if world_id == Some(cond.param1) { 1.0 } else { 0.0 }
        }
        CTDA_GET_DISABLED => {
            let target = if cond.run_on == 2 && cond.reference != 0 {
                cond.reference
            } else if cond.param1 != 0 {
                cond.param1
            } else {
                subj_ref
            };
            let disabled = if let Some(idx) = esm {
                !idx.is_ref_enabled_with_overrides(target, &ctx.enabled_refs, &ctx.disabled_refs)
            } else {
                ctx.disabled_refs.contains(&target) && !ctx.enabled_refs.contains(&target)
            };
            if disabled { 1.0 } else { 0.0 }
        }
        CTDA_GET_DEAD => {
            let target = if cond.run_on == 2 && cond.reference != 0 {
                cond.reference
            } else if cond.param1 != 0 {
                cond.param1
            } else {
                subj_ref
            };
            let is_dead = ctx.dead_actors.contains(&target)
                || (target == ctx.speaker_ref_id
                    && ctx.speaker_base_id != 0
                    && ctx.dead_actors.contains(&ctx.speaker_base_id));
            if is_dead { 1.0 } else { 0.0 }
        }
        CTDA_GET_DEAD_COUNT => *ctx.dead_base_counts.get(&cond.param1).unwrap_or(&0) as f32,
        CTDA_GET_TALKED_TO_PC => {
            let talked = ctx.talked_to_npcs.contains(&subj_ref)
                || (subj_base != 0 && ctx.talked_to_npcs.contains(&subj_base));
            if talked { 1.0 } else { 0.0 }
        }
        CTDA_GET_SCRIPT_VARIABLE => {
            *ctx.script_locals
                .get(&(cond.param1, cond.param2 as u16))
                .unwrap_or(&0.0)
        }
        CTDA_GET_QUEST_VARIABLE => {
            *ctx.script_locals
                .get(&(cond.param1, cond.param2 as u16))
                .unwrap_or(&0.0)
        }
        CTDA_GET_QUEST_RUNNING => {
            if ctx.running_quests.contains(&cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_QUEST_COMPLETED => {
            if ctx.completed_quests.contains(&cond.param1) {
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
        CTDA_GET_OBJECTIVE_DISPLAYED => {
            if ctx
                .displayed_objectives
                .contains(&(cond.param1, cond.param2 as i32))
            {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_OBJECTIVE_COMPLETED => {
            if ctx
                .completed_objectives
                .contains(&(cond.param1, cond.param2 as i32))
            {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_GLOBAL_VALUE => resolve_global(cond.param1)?,
        CTDA_GET_RANDOM_PERCENT => match ctx.random_percent {
            Some(r) => r,
            None => return None,
        },
        CTDA_GET_LEVEL => {
            if subj_is_player {
                ctx.player_level.max(1) as f32
            } else if let Some(s) = subj_state.filter(|s| s.level > 0) {
                s.level as f32
            } else {
                subj_profile()
                    .map(|p| p.effective_level(ctx.player_level.max(1)) as f32)
                    .unwrap_or(1.0)
            }
        }
        CTDA_GET_ACTOR_VALUE | CTDA_GET_BASE_ACTOR_VALUE | CTDA_GET_PERMANENT_ACTOR_VALUE => {
            if subj_is_player {
                match ctx.actor_values.get(&cond.param1) {
                    Some(&value) => value,
                    // Script-backed actor variables start at zero until first written.
                    None if (62..=71).contains(&cond.param1) => 0.0,
                    None => return None,
                }
            } else {
                // `SetActorValue`/`ForceActorValue` overrides first, then live / ESM base stats.
                let slot = 0x8000 | (cond.param1 as u16 & 0x7FFF);
                if let Some(&v) = ctx.script_locals.get(&(subj_ref, slot)) {
                    v
                } else if let Some(s) = subj_state {
                    let v = if cond.func_id == CTDA_GET_ACTOR_VALUE {
                        s.actor_value(cond.param1)
                    } else {
                        s.base_actor_value(cond.param1)
                    };
                    v?
                } else if let Some(p) = subj_profile() {
                    if cond.param1 == 16 {
                        return None;
                    }
                    let st = ActorConditionState {
                        aggression: p.aggression,
                        confidence: p.stats.confidence,
                        energy: p.stats.energy,
                        responsibility: p.stats.responsibility,
                        mood: p.stats.mood,
                        assistance: p.stats.assistance,
                        special: p.stats.special,
                        skills: p.stats.skills,
                        speed_mult: p.stats.speed_mult as f32,
                        karma: p.stats.karma,
                        ..Default::default()
                    };
                    st.base_actor_value(cond.param1)?
                } else {
                    return None;
                }
            }
        }
        CTDA_GET_HEALTH_PERCENTAGE => {
            if subj_is_player {
                ctx.player_hp_pct.clamp(0.0, 1.0)
            } else if ctx.dead_actors.contains(&subj_ref) {
                0.0
            } else {
                subj_state?.health_percentage()?
            }
        }
        CTDA_GET_ITEM_COUNT => {
            if subj_is_player {
                if let Some(&cnt) = ctx.item_counts.get(&cond.param1) {
                    cnt as f32
                } else if let Some(fl) = esm.and_then(|e| e.form_lists.get(&cond.param1)) {
                    fl.entries
                        .iter()
                        .map(|id| *ctx.item_counts.get(id).unwrap_or(&0))
                        .sum::<u32>() as f32
                } else {
                    0.0
                }
            } else if let Some(s) = subj_state {
                let count_of = |id: u32| s.items.iter().filter(|(i, _)| *i == id).map(|(_, c)| *c).sum::<u32>();
                if let Some(fl) = esm.and_then(|e| e.form_lists.get(&cond.param1)) {
                    fl.entries.iter().map(|&id| count_of(id)).sum::<u32>() as f32
                } else {
                    count_of(cond.param1) as f32
                }
            } else {
                return None;
            }
        }
        CTDA_GET_EQUIPPED => {
            if subj_is_player {
                let eq = ctx.equipped_items.contains(&cond.param1)
                    || esm
                        .and_then(|e| e.form_lists.get(&cond.param1))
                        .map(|fl| fl.entries.iter().any(|id| ctx.equipped_items.contains(id)))
                        .unwrap_or(false);
                if eq { 1.0 } else { 0.0 }
            } else if let Some(s) = subj_state {
                let eq = s.equipped.contains(&cond.param1)
                    || esm
                        .and_then(|e| e.form_lists.get(&cond.param1))
                        .map(|fl| fl.entries.iter().any(|id| s.equipped.contains(id)))
                        .unwrap_or(false);
                if eq { 1.0 } else { 0.0 }
            } else {
                return None;
            }
        }
        CTDA_IS_WEAPON_OUT => {
            if subj_is_player {
                if ctx.weapon_out { 1.0 } else { 0.0 }
            } else if let Some(s) = subj_state {
                if s.weapon_out { 1.0 } else { 0.0 }
            } else if ctx.combat_refs.contains(&subj_ref) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_IS_IN_COMBAT => {
            let in_combat = if subj_is_player {
                ctx.world.player_in_combat
            } else {
                ctx.combat_refs.contains(&subj_ref) || subj_state.map(|s| s.in_combat).unwrap_or(false)
            };
            if in_combat { 1.0 } else { 0.0 }
        }
        CTDA_GET_SITTING => {
            if subj_is_player {
                ctx.player_sitting as f32
            } else if let Some(s) = subj_state {
                s.sitting as f32
            } else {
                return None;
            }
        }
        CTDA_GET_PLAYER_TEAMMATE => {
            if ctx
                .script_locals
                .get(&(subj_ref, 0xFF17))
                .copied()
                .unwrap_or(0.0)
                > 0.5
            {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_DESTRUCTION_STAGE => f32::from(*frame?.destruction_stages.get(&subj_ref).unwrap_or(&0)),
        CTDA_IS_IN_LIST => {
            let in_list = esm
                .and_then(|e| e.form_lists.get(&cond.param1))
                .map(|fl| fl.entries.contains(&subj_base) || fl.entries.contains(&subj_ref))
                .unwrap_or(false);
            if in_list { 1.0 } else { 0.0 }
        }
        CTDA_IS_LIMB_GONE => {
            let mask = ctx.dismembered_actors.get(&subj_ref).copied().unwrap_or(0);
            let bit = body_part_type_to_limb_bit(cond.param1);
            if (mask & bit) != 0 { 1.0 } else { 0.0 }
        }
        CTDA_IS_GORE_DISABLED => {
            if ctx.gore_disabled { 1.0 } else { 0.0 }
        }
        CTDA_IS_DLC_INSTALLED => {
            let installed = esm
                .map(|e| e.is_dlc_installed(cond.param1))
                .unwrap_or(false);
            if installed { 1.0 } else { 0.0 }
        }
        CTDA_IS_TALKING => {
            if ctx.talking_refs.contains(&subj_ref) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_UNCONSCIOUS => {
            if ctx
                .script_locals
                .get(&(subj_ref, 0xFF15))
                .copied()
                .unwrap_or(0.0)
                > 0.5
                || subj_state.map(|s| s.unconscious).unwrap_or(false)
            {
                1.0
            } else {
                0.0
            }
        }
        CTDA_IS_ACTOR_TALKING_THROUGH_ACTIVATOR => {
            let idx = esm?;
            // Direct TACT speaker, or a SetTalkingActivatorActor binding for this line.
            let proxy = ctx
                .talking_refs
                .iter()
                .any(|&r| ctx.script_locals.get(&(r, 0xFF2A)).is_some_and(|&v| v as u32 == subj_ref));
            flag(idx.talking_activators.contains_key(&subj_base) || proxy)
        }
        CTDA_GET_HAS_NOTE => {
            if ctx.player_notes.contains(&cond.param1) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_HAS_PERK => {
            if subj_is_player {
                if ctx.player_perks.contains(&cond.param1) {
                    1.0
                } else {
                    0.0
                }
            } else {
                let slot = 0xB000 | (cond.param1 as u16 & 0x0FFF);
                if ctx.script_locals.get(&(subj_ref, slot)).copied().unwrap_or(0.0) > 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
        }
        CTDA_IS_PLAYER_TAG_SKILL => {
            let idx = match cond.param1 {
                32 => Some(0),
                34 => Some(1),
                35 => Some(2),
                41 => Some(3),
                36 => Some(4),
                37 => Some(5),
                38 => Some(6),
                39 => Some(7),
                40 => Some(8),
                42 => Some(9),
                43 => Some(10),
                44 => Some(11),
                45 => Some(12),
                _ => None,
            };
            if idx.map(|i| ctx.player_tag_skills[i]).unwrap_or(false) {
                1.0
            } else {
                0.0
            }
        }
        CTDA_GET_REPUTATION => {
            let (fame, infamy) = ctx.reputations.get(&cond.param1).copied().unwrap_or((0.0, 0.0));
            if cond.param2 != 0 { fame } else { infamy }
        }
        CTDA_GET_REPUTATION_THRESHOLD => {
            let (fame, infamy) = ctx.reputations.get(&cond.param1).copied().unwrap_or((0.0, 0.0));
            let (pos_scale, neg_scale) = esm
                .and_then(|e| e.reputations.get(&cond.param1))
                .map(|r| (r.positive_threshold, r.negative_threshold))
                .unwrap_or((30.0, 30.0));
            reputation_threshold_value(fame, infamy, pos_scale, neg_scale, cond.param2 as i32) as f32
        }
        CTDA_IS_HARDCORE => {
            if ctx.is_hardcore { 1.0 } else { 0.0 }
        }
        _ => return None,
    };
    let rhs = if cond.use_global() {
        resolve_global(cond.comp_val.to_bits())?
    } else {
        cond.comp_val
    };
    (val.is_finite() && rhs.is_finite()).then(|| cond.compare_rhs(val, rhs))
}

/// Evaluate a full `CTDA` condition list respecting Bethesda OR-chaining (`operator & 0x01`).
/// An unavailable term cannot satisfy a comparison, including `== 0`. Other OR terms can pass.
pub fn eval_conditions(conditions: &[Condition], ctx: &ConditionContext) -> bool {
    eval_conditions_inner(conditions, ctx, None)
}

/// Evaluate a full `CTDA` condition list respecting OR-chaining and `EsmIndex` `XESP` chains.
pub fn eval_conditions_with_esm(
    conditions: &[Condition],
    ctx: &ConditionContext,
    esm: &EsmIndex,
) -> bool {
    eval_conditions_inner(conditions, ctx, Some(esm))
}

fn eval_conditions_inner(
    conditions: &[Condition],
    ctx: &ConditionContext,
    esm: Option<&EsmIndex>,
) -> bool {
    let mut i = 0usize;
    while i < conditions.len() {
        let mut group_ok = false;
        loop {
            let c = &conditions[i];
            // Skip the rest of a satisfied disjunction but still consume its OR flags.
            if !group_ok {
                match eval_condition_inner(c, ctx, esm) {
                    Some(ok) => group_ok = ok,
                    None => {
                        note_unimplemented_ctda(c.func_id);
                    }
                }
            }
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
///
/// Handles ASCII `{...}` and full-width `｛...｝` stage tags (including multi-tag headers like
/// `{INTERCOM, NOASSASSIN}` and mid-sentence pronunciation cues like `{KAI-zar}` inside localized
/// Chinese lines). Unmatched opening braces without a subsequent closing brace are preserved so
/// malformed source strings never lose their trailing dialogue text.
pub fn strip_dialogue_stage_tags(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '{' || ch == '｛' {
            let open = ch;
            let close = if ch == '{' { '}' } else { '｝' };
            let mut depth = 1u32;
            let mut j = i + 1;
            while j < chars.len() && depth > 0 {
                if chars[j] == open {
                    depth = depth.saturating_add(1);
                } else if chars[j] == close {
                    depth = depth.saturating_sub(1);
                }
                j += 1;
            }
            if depth == 0 {
                // Balanced tag span [i..j): skip it cleanly; avoid joining two Latin words into one
                // and avoid leaving double ASCII spaces behind.
                let prev_space = out.ends_with(' ');
                let next_is_space = chars.get(j).copied() == Some(' ');
                if prev_space && next_is_space {
                    i = j + 1;
                } else {
                    i = j;
                }
                continue;
            }
        }
        out.push(ch);
        i += 1;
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

/// `INFO::DATA[2]` dialogue flags.
pub const INFO_FLAG_GOODBYE: u8 = 0x01;
pub const INFO_FLAG_RANDOM: u8 = 0x02;
pub const INFO_FLAG_SAY_ONCE: u8 = 0x04;
pub const INFO_FLAG_RANDOM_END: u8 = 0x20;

#[derive(Clone, Debug)]
pub struct DialogueInfo {
    pub form_id: u32,
    pub dial_id: u32,
    pub quest_id: u32,
    /// `DATA[2]` flags (`0x01 = Goodbye`, `0x02 = Random`, `0x04 = SayOnce`, `0x20 = RandomEnd`).
    pub flags: u8,
    /// `PNAM` previous INFO FormID in topic linked-list order.
    pub prev_info_id: Option<u32>,
    pub prompt_override: Option<String>,
    pub responses: Vec<String>,
    /// 1-based response indices from `TRDT[12]` aligned 1:1 with `responses` (maps to `..._<n>.ogg`).
    pub response_numbers: Vec<u8>,
    /// Optional `SOUN` FormID from `TRDT[16..20]` (used by radio song `INFO` entries, e.g. `MUSNV*`).
    pub response_sound_id: Option<u32>,
    pub conditions: Vec<Condition>,
    /// `TCLT` linked player choice topics.
    pub linked_topics: Vec<u32>,
    /// `TCFU` follow-up `INFO` FormIDs chained directly after this `INFO` finishes.
    pub follow_up_infos: Vec<u32>,
    /// `NAME` topics added/unlocked for the player.
    pub add_topics: Vec<u32>,
    pub speaker_id: Option<u32>,
    /// Compiled `Begin` `SCDA` result scripts (before `NEXT`), executed when this INFO begins speaking.
    pub result_scripts: Vec<CompiledScript>,
    /// Compiled `End` `SCDA` result scripts (after `NEXT`), executed when this INFO finishes speaking.
    pub end_scripts: Vec<CompiledScript>,
}

impl DialogueInfo {
    #[inline]
    pub fn is_goodbye(&self) -> bool {
        (self.flags & INFO_FLAG_GOODBYE) != 0
    }

    #[inline]
    pub fn is_say_once(&self) -> bool {
        (self.flags & INFO_FLAG_SAY_ONCE) != 0
    }
}

/// Per-response TRDT metadata, separate from the speaker's default AI mood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogueEmotion {
    pub kind: u8,
    pub value: i32,
    pub use_animation: bool,
}

impl DialogueEmotion {
    fn from_trdt(data: &[u8]) -> Option<Self> {
        let kind = u32_le(data.get(..4)?);
        if kind > 7 || data.get(12) == Some(&0) {
            return None;
        }
        Some(Self {
            kind: kind as u8,
            value: i32::from_le_bytes(data.get(4..8)?.try_into().ok()?),
            use_animation: data.get(20).is_some_and(|flags| flags & 1 != 0),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct DialogueDatabase {
    /// Keyed by remapped INFO ID and authored response number, independent of localized text.
    pub emotions: std::collections::BTreeMap<(u32, u8), DialogueEmotion>,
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
    /// Parallel `LVLO` minimum-level thresholds per entry (empty in legacy packs < v29).
    pub entry_levels: Vec<u16>,
    /// Milestone M12 (Pack v32): parallel `LVLO[8..10]` counts per entry (empty in legacy packs).
    pub entry_counts: Vec<u16>,
    /// `LVLF` flags: `0x01` all levels <= PC, `0x02` calculate for each item, `0x04` use all.
    pub flags: u8,
    /// `LVLD` chance none (percent).
    pub chance_none: u8,
}

pub const LVL_FLAG_ALL_LEVELS: u8 = 0x01;
pub const LVL_FLAG_EACH_ITEM: u8 = 0x02;
pub const LVL_FLAG_USE_ALL: u8 = 0x04;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextureSet {
    pub form_id: u32,
    pub edid: String,
    pub diffuse: Option<String>,
    pub normal_map: Option<String>,
    pub env_mask: Option<String>,
    pub glow_map: Option<String>,
    pub height_map: Option<String>,
    pub env_map: Option<String>,
}

/// `EFSH::DATA` membrane/particle flags (byte 0).
pub const EFSH_FLAG_NO_MEMBRANE: u32 = 0x01;
pub const EFSH_FLAG_NO_PARTICLE: u32 = 0x08;
pub const EFSH_FLAG_EDGE_INVERSE: u32 = 0x10;
pub const EFSH_FLAG_SKIN_ONLY: u32 = 0x20;

/// Bethesda `EFSH` Effect Shader record (`EDID`, `DATA` membrane fill/edge color, alpha ratio, falloff, pulse).
#[derive(Clone, Debug, PartialEq)]
pub struct EfshRecord {
    pub form_id: u32,
    pub edid: String,
    pub flags: u32,
    pub fill_color: [u8; 4],
    pub fill_alpha_ratio: f32,
    pub edge_color: [u8; 4],
    pub edge_alpha_ratio: f32,
    pub edge_falloff: f32,
    pub pulse_freq: f32,
}

/// Bethesda `GRAS` procedural grass record (`EDID`, `MODL`, 32-byte `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct GrasRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub density: u8,
    pub min_slope: u8,
    pub max_slope: u8,
    pub units_from_water: u16,
    pub units_from_water_type: u32,
    pub position_range: f32,
    pub height_range: f32,
    pub color_range: f32,
    pub wave_period: f32,
    pub flags: u8,
}

/// Bethesda `CAMS` cinematic camera shot record (`EDID`, 36/40-byte `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct CamsRecord {
    pub form_id: u32,
    pub edid: String,
    pub action: u32,
    pub location: u32,
    pub target: u32,
    pub flags: u32,
    pub player_time_mult: f32,
    pub target_time_mult: f32,
    pub global_time_mult: f32,
    pub max_time: f32,
    pub min_time: f32,
    pub target_pct_between_actors: f32,
}

/// Bethesda `CPTH` cinematic camera path record (`EDID`, `CTDA` conditions, 1-byte `DATA`, `SNAM` shots).
#[derive(Clone, Debug, PartialEq)]
pub struct CpthRecord {
    pub form_id: u32,
    pub edid: String,
    pub conditions: Vec<Condition>,
    pub camera_zoom: u8,
    pub shot_ids: Vec<u32>,
}

/// Bethesda `ADDN` addon particle/sound node record (`EDID`, `MODL`, `DATA` index, `SNAM` sound, `DNAM`).
#[derive(Clone, Debug, PartialEq)]
pub struct AddnRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub node_index: i32,
    pub sound_id: Option<u32>,
    pub master_particle_cap: u16,
    pub flags: u16,
}

/// Bethesda `LSCT` loading screen type record (`EDID`, `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct LsctRecord {
    pub form_id: u32,
    pub edid: String,
    pub screen_type: u32,
    pub data_len: u32,
}

#[derive(Clone, Debug)]
pub struct LandTexture {
    pub form_id: u32,
    pub edid: String,
    pub txst_id: Option<u32>,
    pub icon_fallback: Option<String>,
    /// `HNAM[0]`: FNV Havok material type code (3-byte `HNAM` = `[material, friction, restitution]`).
    pub havok_material: u8,
    /// `HNAM[1]`: surface friction (default `0`).
    pub friction: u8,
    /// `HNAM[2]`: surface restitution (default `0`).
    pub restitution: u8,
    /// `GNAM`: associated `GRAS` FormIDs scattered on terrain painted with this land texture.
    pub grass_ids: Vec<u32>,
}

impl LandTexture {
    /// Map FNV's `LTEX::HNAM[0]` Havok material code to an `IPDS` material slot (`0..=11`).
    #[inline]
    pub fn impact_material_index(&self) -> usize {
        havok_material_to_impact_index(self.havok_material)
    }
}

/// `IPDS::DATA` 12-slot material indices (Fallout: New Vegas).
pub const IMPACT_MAT_STONE: usize = 0;
pub const IMPACT_MAT_DIRT: usize = 1;
pub const IMPACT_MAT_GRASS: usize = 2;
pub const IMPACT_MAT_GLASS: usize = 3;
pub const IMPACT_MAT_METAL: usize = 4;
pub const IMPACT_MAT_WOOD: usize = 5;
pub const IMPACT_MAT_ORGANIC: usize = 6;
pub const IMPACT_MAT_CLOTH: usize = 7;
pub const IMPACT_MAT_WATER: usize = 8;
pub const IMPACT_MAT_HOLLOW_METAL: usize = 9;
pub const IMPACT_MAT_ORGANIC_BUG: usize = 10;
pub const IMPACT_MAT_ORGANIC_GLOW: usize = 11;

/// Map a Fallout: New Vegas Havok material byte (`LTEX::HNAM[0]` / NIF material) into `IPDS` `0..=11`.
#[inline]
pub fn havok_material_to_impact_index(mat: u8) -> usize {
    match mat {
        0 | 10 | 19 => IMPACT_MAT_STONE, // Stone, HeavyStone, BrokenConcrete
        1 => IMPACT_MAT_CLOTH,
        2 | 14 | 18 => IMPACT_MAT_DIRT, // Dirt, Snow, Sand
        3 => IMPACT_MAT_GLASS,
        4 => IMPACT_MAT_GRASS,
        5 | 11 | 13 => IMPACT_MAT_METAL, // Metal, HeavyMetal, Chain
        6 | 7 => IMPACT_MAT_ORGANIC,     // Organic, Skin
        8 => IMPACT_MAT_WATER,
        9 | 12 => IMPACT_MAT_WOOD,       // Wood, HeavyWood
        15..=17 => IMPACT_MAT_HOLLOW_METAL,
        _ => IMPACT_MAT_STONE,
    }
}

/// `CELL::LNAM` lighting-template (`LGTM`) inheritance bitflags (bit = 1 inherits from `LGTM`).
pub const LNAM_INHERIT_AMBIENT: u32 = 0x0001;
pub const LNAM_INHERIT_DIRECTIONAL: u32 = 0x0002;
pub const LNAM_INHERIT_FOG_COLOR: u32 = 0x0004;
pub const LNAM_INHERIT_FOG_NEAR: u32 = 0x0008;
pub const LNAM_INHERIT_FOG_FAR: u32 = 0x0010;
pub const LNAM_INHERIT_DIR_ROT: u32 = 0x0020;
pub const LNAM_INHERIT_DIR_FADE: u32 = 0x0040;
pub const LNAM_INHERIT_FOG_CLIP_DIST: u32 = 0x0080;
pub const LNAM_INHERIT_FOG_POWER: u32 = 0x0100;

/// 40-byte `CELL::XCLL` / `LGTM::DATA` lighting payload.
#[derive(Clone, Copy, Debug)]
pub struct CellLighting {
    pub ambient: [f32; 3],
    pub directional: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_near: f32,
    pub fog_far: f32,
    pub dir_rot_xy: i32,
    pub dir_rot_z: i32,
    pub dir_fade: f32,
    pub fog_clip_dist: f32,
    pub fog_power: f32,
}

impl Default for CellLighting {
    fn default() -> Self {
        Self {
            ambient: [0.35, 0.33, 0.30],
            directional: [0.75, 0.72, 0.65],
            fog_color: [0.15, 0.14, 0.12],
            fog_near: 200.0,
            fog_far: 8000.0,
            dir_rot_xy: 0,
            dir_rot_z: 0,
            dir_fade: 1.0,
            fog_clip_dist: 0.0,
            fog_power: 1.0,
        }
    }
}

/// 2D polygon area (`RPLI` edge falloff + `RPLD` vertices) inside a `REGN` record.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionArea {
    pub edge_falloff: u32,
    pub vertices: Vec<(f32, f32)>,
}

/// Weather weight entry (`RDWT` 12-byte entry) scoped to a `REGN` `RDAT` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionWeatherEntry {
    pub weather_id: u32,
    pub chance: u32,
    pub global_id: Option<u32>,
    pub priority: u8,
    pub flags: u8,
}

/// Ambient sound entry (`RDSD` 12-byte entry) scoped to a `REGN` `RDAT` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionSoundEntry {
    pub sound_id: u32,
    pub flags: u32,
    pub chance: u32,
    pub priority: u8,
}

/// Bethesda `REGN` Region record (`EDID`, `RCLR`, `WNAM`, `RPLI`/`RPLD`, `RDAT`, `RDMP`, `RDWT`, `RDSD`, `RDOT`, `RDID`, `RDSI`, `RDSB`, `ICON`).
#[derive(Clone, Debug, PartialEq)]
pub struct RegnRecord {
    pub form_id: u32,
    pub edid: String,
    pub map_color: [u8; 4],
    pub world_id: Option<u32>,
    pub icon: String,
    pub areas: Vec<RegionArea>,
    pub map_name: String,
    pub map_name_priority: u8,
    pub weathers: Vec<RegionWeatherEntry>,
    pub weather_priority: u8,
    pub sounds: Vec<RegionSoundEntry>,
    pub sound_priority: u8,
    pub inc_music_id: Option<u32>,
    pub battle_music_id: Option<u32>,
    pub imposter_refs: Vec<u32>,
    pub object_count: u32,
    /// Maximum `RDAT` priority across all data blocks in this region.
    pub priority: u8,
}

/// Compact 28-byte header of one `NAVI::NVMI` entry (island triangle soup is intentionally omitted).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NaviMeshInfo {
    pub flags: u32,
    pub navmesh_id: u32,
    pub location_id: u32,
    pub grid_x: i16,
    pub grid_y: i16,
    pub pos: [f32; 3],
    /// `true` when `NVMI` flag `0x20` (island data present in raw ESM) is set.
    pub has_island: bool,
}

/// Parsed `NAVI::NVCI` navigation-mesh connectivity entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NaviConnInfo {
    pub navmesh_id: u32,
    pub connected: Vec<u32>,
    pub preferred: Vec<u32>,
    pub doors: Vec<u32>,
}

/// Bethesda `NAVI` Navigation Mesh Info Map singleton (`NVER`, `NVMI`, `NVCI`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NaviRecord {
    pub version: u32,
    pub infos: Vec<NaviMeshInfo>,
    pub conns: Vec<NaviConnInfo>,
}

/// Bethesda `LGTM` Lighting Template record (`EDID`, 40-byte `DATA`).
#[derive(Clone, Debug)]
pub struct LgtmRecord {
    pub form_id: u32,
    pub edid: String,
    pub lighting: CellLighting,
}

/// `WATR::FNAM` bitflags.
pub const WATR_FLAG_CAUSES_DAMAGE: u8 = 0x01;
pub const WATR_FLAG_REFLECTIVE: u8 = 0x02;

/// Bethesda `WATR` Water record (`EDID`, `FULL`, `NNAM`, `ANAM`, `FNAM`, `MNAM`, `SNAM`, `XNAM`, `GNAM`, `DATA`, `DNAM`).
#[derive(Clone, Debug, PartialEq)]
pub struct WatrRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub noise_tex: String,
    /// `ANAM`: opacity percentage `0..=100`.
    pub opacity: u8,
    /// `FNAM`: `0x01` causes damage, `0x02` reflective.
    pub flags: u8,
    /// `MNAM`: water material code.
    pub material: u8,
    /// `SNAM`: ambient `SOUN` FormID.
    pub ambient_sound_id: Option<u32>,
    /// `XNAM`: contact/ingestion `SPEL` actor effect FormID.
    pub actor_effect_id: Option<u32>,
    /// `GNAM`: `[daytime, nighttime, underwater]` `WATR` variant FormIDs.
    pub variant_ids: [Option<u32>; 3],
    pub damage_per_sec: u16,
    pub shallow_color: [u8; 4],
    pub deep_color: [u8; 4],
    pub reflection_color: [u8; 4],
    pub fog_near: f32,
    pub fog_far: f32,
}

impl WatrRecord {
    #[inline]
    pub fn causes_damage(&self) -> bool {
        (self.flags & WATR_FLAG_CAUSES_DAMAGE) != 0
    }

    #[inline]
    pub fn is_reflective(&self) -> bool {
        (self.flags & WATR_FLAG_REFLECTIVE) != 0
    }

    #[inline]
    pub fn opacity_f32(&self) -> f32 {
        (self.opacity as f32 / 100.0).clamp(0.0, 1.0)
    }

    #[inline]
    pub fn shallow_rgb(&self) -> [f32; 3] {
        [
            self.shallow_color[0] as f32 / 255.0,
            self.shallow_color[1] as f32 / 255.0,
            self.shallow_color[2] as f32 / 255.0,
        ]
    }

    #[inline]
    pub fn deep_rgb(&self) -> [f32; 3] {
        [
            self.deep_color[0] as f32 / 255.0,
            self.deep_color[1] as f32 / 255.0,
            self.deep_color[2] as f32 / 255.0,
        ]
    }
}

/// Bethesda `PWAT` Placeable Water record (`EDID`, `OBND`, `MODL`, `DNAM`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PwatRecord {
    pub form_id: u32,
    pub edid: String,
    /// `OBND`: `[x1, y1, z1, x2, y2, z2]` object half-extents.
    pub obnd: [i16; 6],
    pub model: Option<String>,
    pub flags: u32,
    /// `DNAM[4..8]`: referenced `WATR` FormID.
    pub water_id: Option<u32>,
}

/// `CHAL::DATA.flags` bitflags.
pub const CHAL_FLAG_START_DISABLED: u32 = 0x01;
pub const CHAL_FLAG_RECURRING: u32 = 0x02;
pub const CHAL_FLAG_SHOW_ZERO_PROGRESS: u32 = 0x04;

/// Bethesda `NOTE` Pip-Boy note / holotape record (`EDID`, `FULL`, `DATA` type, `TNAM` text).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct NoteRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `DATA[0]`: `0` = Sound, `1` = Text, `2` = Image, `3` = Voice.
    pub note_type: u8,
    pub text: String,
    /// Optional `TNAM` FormID for Sound (`0` -> `SOUN`) or Voice (`3` -> `DIAL`) notes.
    pub tnam_form_id: Option<u32>,
}

/// Bethesda `CHAL` Challenge record (`EDID`, `FULL`, `DESC`, `SCRI`, 24-byte `DATA`, `SNAM`, `XNAM`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChalRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub desc: String,
    pub script_id: Option<u32>,
    pub chal_type: u32,
    pub threshold: u32,
    pub flags: u32,
    pub interval: u32,
    pub value1: u16,
    pub value2: u16,
    pub value3: u32,
    /// `SNAM`: primary target/dependency FormID.
    pub dep_form_id: Option<u32>,
    /// `XNAM`: secondary target/dependency FormID.
    pub dep_form2_id: Option<u32>,
}

impl ChalRecord {
    #[inline]
    pub fn is_start_disabled(&self) -> bool {
        (self.flags & CHAL_FLAG_START_DISABLED) != 0
    }

    #[inline]
    pub fn is_recurring(&self) -> bool {
        (self.flags & CHAL_FLAG_RECURRING) != 0
    }

    #[inline]
    pub fn show_zero_progress(&self) -> bool {
        (self.flags & CHAL_FLAG_SHOW_ZERO_PROGRESS) != 0
    }
}

/// Fallout: New Vegas `CHIP` Casino Chip record (`EDID`, `FULL`, `OBND`, `MODL`, `ICON`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChipRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub obnd: [i16; 6],
    pub model: Option<String>,
    pub icon: String,
}

impl ChipRecord {
    #[inline]
    pub fn display_name(&self) -> &str {
        if self.full_name.is_empty() {
            &self.edid
        } else {
            &self.full_name
        }
    }
}

/// Bethesda `CLAS` NPC Class record (`EDID`, `FULL`, `DESC`, 28-byte `DATA`, 7-byte `ATTR`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClasRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub desc: String,
    pub tag_skills: [i32; 4],
    pub flags: u32,
    pub services: u32,
    pub teaches: i8,
    pub max_training_level: u8,
    pub attributes: [u8; 7],
}

/// Bethesda `AVIF` Actor Value Info record (`EDID`, `FULL`, `DESC`, `ANAM`, `ICON`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvifRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub desc: String,
    pub abbreviation: String,
    pub icon: String,
}

/// Bethesda `MICN` Menu Icon record (`EDID`, `ICON`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicnRecord {
    pub form_id: u32,
    pub edid: String,
    pub icon: String,
}

/// 36-byte `IPCT::DODT` decal placement parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpactDecalData {
    pub min_width: f32,
    pub max_width: f32,
    pub min_height: f32,
    pub max_height: f32,
    pub depth: f32,
    pub shininess: f32,
    pub parallax_scale: f32,
    pub parallax_passes: u8,
    pub flags: u8,
    pub color: [u8; 4],
}

/// Bethesda `IPCT` Impact record (`EDID`, `MODL`, `DATA`, `DODT`, `DNAM`, `SNAM`, `NAM1`).
#[derive(Clone, Debug, PartialEq)]
pub struct IpctRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub effect_duration: f32,
    pub effect_orientation: u32,
    pub angle_threshold: f32,
    pub placement_radius: f32,
    pub sound_level: u32,
    pub flags: u32,
    pub decal: Option<ImpactDecalData>,
    /// `DNAM`: `TXST` decal texture set FormID.
    pub texture_set_id: Option<u32>,
    /// `SNAM`: primary `SOUN` FormID.
    pub sound_id: Option<u32>,
    /// `NAM1`: secondary `SOUN` FormID.
    pub sound2_id: Option<u32>,
}

/// Bethesda `IPDS` Impact Data Set record (`EDID`, `DATA` up to 12 `IPCT` FormIDs by material).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpdsRecord {
    pub form_id: u32,
    pub edid: String,
    pub impact_ids: [Option<u32>; 12],
}

/// Limb bitmask constants shared across `BPTD`, `BSDismemberSkinInstance`, `RpgState`, and `IsLimbGone`.
pub const LIMB_MASK_HEAD: u8 = 0x01;
pub const LIMB_MASK_TORSO: u8 = 0x02;
pub const LIMB_MASK_LEFT_ARM: u8 = 0x04;
pub const LIMB_MASK_RIGHT_ARM: u8 = 0x08;
pub const LIMB_MASK_LEFT_LEG: u8 = 0x10;
pub const LIMB_MASK_RIGHT_LEG: u8 = 0x20;

/// Map a Bethesda `BPTD::BPND[5]` body-part enum (`0=Torso, 1/2/13=Head, 3/4=LArm, 5/6=RArm, 7..9=LLeg, 10..12=RLeg`)
/// to our compact 6-bit limb mask (`LIMB_MASK_*`).
#[inline]
pub const fn body_part_type_to_limb_bit(part_type: u32) -> u8 {
    match part_type {
        0 => LIMB_MASK_TORSO,
        1 | 2 | 13 => LIMB_MASK_HEAD,
        3 | 4 => LIMB_MASK_LEFT_ARM,
        5 | 6 => LIMB_MASK_RIGHT_ARM,
        7 | 8 | 9 => LIMB_MASK_LEFT_LEG,
        10 | 11 | 12 => LIMB_MASK_RIGHT_LEG,
        _ => 0,
    }
}

/// Bethesda `HUNG`, `DEHY`, `SLPD`, `RADS` Actor Value stage record (`EDID`, 8-byte `DATA` trigger threshold + `SPEL` FormID).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedStageRecord {
    pub form_id: u32,
    pub edid: String,
    pub trigger_threshold: u32,
    pub effect_spell_id: Option<u32>,
}

/// `ECZN::DATA[6]` encounter-zone bitflags.
pub const ECZN_FLAG_NEVER_RESETS: u8 = 0x01;
pub const ECZN_FLAG_MATCH_PC_BELOW_MIN: u8 = 0x02;
pub const ECZN_FLAG_DISABLE_COMBAT_BOUNDARY: u8 = 0x04;

/// Bethesda `ECZN` Encounter Zone record (`EDID`, 8-byte `DATA`: owner, rank, min_level, flags).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EcznRecord {
    pub form_id: u32,
    pub edid: String,
    pub owner_id: Option<u32>,
    pub rank: i8,
    pub min_level: i8,
    pub flags: u8,
}

impl EcznRecord {
    #[inline]
    pub fn never_resets(&self) -> bool {
        (self.flags & ECZN_FLAG_NEVER_RESETS) != 0
    }

    #[inline]
    pub fn match_pc_below_min(&self) -> bool {
        (self.flags & ECZN_FLAG_MATCH_PC_BELOW_MIN) != 0
    }

    #[inline]
    pub fn disable_combat_boundary(&self) -> bool {
        (self.flags & ECZN_FLAG_DISABLE_COMBAT_BOUNDARY) != 0
    }
}

/// Bethesda `DOBJ` Default Object Manager singleton (`EDID`, 34-slot `DATA` FormID array in FNV).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DefaultObjectsRecord {
    pub form_id: u32,
    pub edid: String,
    /// Raw 32-bit FormID slots (`[0]` Stimpak, `[1]` Food/SuperStimpak, `[2]` RadX, `[3]` RadAway,
    /// `[4]` Med-X, `[6]` PlayerFaction, `[7]` Stranger, `[9..=13]` Default MUSC, `[21]` DoctorBag,
    /// `[22]` MissFortune, `[24]` MinePlasmaExplosion, `[27]` HeadCrippleEffect, `[31..=33]` EFSH).
    pub slots: Vec<u32>,
}

impl DefaultObjectsRecord {
    #[inline]
    pub fn slot(&self, idx: usize) -> Option<u32> {
        self.slots.get(idx).copied().filter(|&id| id != 0)
    }
}

/// Single debris chunk entry inside a `DEBR` record (`DATA`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebrModelEntry {
    pub pct: u8,
    pub model: String,
    pub has_collision: bool,
}

/// Bethesda `DEBR` Debris record (`EDID`, repeating `DATA` gore/shrapnel chunk NIFs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebrRecord {
    pub form_id: u32,
    pub edid: String,
    pub models: Vec<DebrModelEntry>,
}

/// Placed armed mine / satchel / grenade reference (`PGRE`) inside a cell or world persistent child `GRUP`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedGrenadeRef {
    pub form_id: u32,
    pub edid: String,
    /// `NAME` `PROJ` Projectile FormID (e.g. `MineFragProjectile`, `MinePlasmaProjectile`).
    pub base_id: u32,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: f32,
    pub owner_id: Option<u32>,
    pub enable_parent_id: Option<u32>,
    pub enable_parent_flags: u8,
    pub initially_disabled: bool,
}

/// Bethesda `MSET` Media Set record (FNV adaptive Battle/Location/Dungeon/Incidental music tracks).
#[derive(Clone, Debug, PartialEq)]
pub struct MsetRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// `NAM1`: `0` = Battle, `1` = Location, `2` = Dungeon, `3` = Incidental.
    pub set_type: u32,
    /// `NAM2..NAM7`: up to 6 relative track paths (`[0..3]` Day/Battle Low/Mid/High, `[3..6]` Night/Perc).
    pub tracks: [Option<String>; 6],
    /// `NAM8`/`NAM9`/`NAM0`/`ANAM`/`BNAM`/`CNAM` track dB adjustments.
    pub track_db: [f32; 6],
    /// `PNAM` flags bitmask.
    pub flags: u8,
    /// `DNAM`/`ENAM`/`FNAM` min/max/fade timings (seconds).
    pub min_time: f32,
    pub max_time: f32,
    pub fade_time: f32,
    /// Optional `HNAM`/`INAM` intro/outro `SOUN` FormIDs.
    pub intro_sound_id: Option<u32>,
    pub outro_sound_id: Option<u32>,
}

/// Bethesda `ALOC` Media Location Controller record (`EDID`, `FULL`, `MSET` lists, conditional `FACT`s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlocRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub flags: u32,
    /// `HNAM` Neutral `MSET` FormIDs.
    pub neutral_sets: Vec<u32>,
    /// `ZNAM` Ally `MSET` FormIDs.
    pub ally_sets: Vec<u32>,
    /// `XNAM` Friend `MSET` FormIDs.
    pub friend_sets: Vec<u32>,
    /// `YNAM` Enemy `MSET` FormIDs.
    pub enemy_sets: Vec<u32>,
    /// `LNAM` Location/Dungeon `MSET` FormIDs.
    pub location_sets: Vec<u32>,
    /// `GNAM` Battle `MSET` FormIDs.
    pub battle_sets: Vec<u32>,
    /// `RNAM` Conditional `FACT` FormIDs.
    pub conditional_factions: Vec<u32>,
}

/// Bethesda `ASPC` Acoustic Space record (`EDID`, 5 `SNAM` ambience loops, `WNAM`, `RDAT`, `ANAM`, `INAM`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AspcRecord {
    pub form_id: u32,
    pub edid: String,
    pub dawn_sound_id: Option<u32>,
    pub afternoon_sound_id: Option<u32>,
    pub dusk_sound_id: Option<u32>,
    pub night_sound_id: Option<u32>,
    pub walla_sound_id: Option<u32>,
    pub walla_trigger_count: u32,
    pub region_id: Option<u32>,
    pub env_type: u32,
    pub is_interior: bool,
}

impl AspcRecord {
    /// Pick the active room-tone ambience `SOUN` FormID for `game_hour` (`0.0..24.0`), falling back
    /// to Dawn/slot 0 when only a single interior room tone is assigned.
    pub fn sound_for_hour(&self, game_hour: f32) -> Option<u32> {
        let h = game_hour.rem_euclid(24.0);
        let preferred = if (5.0..10.0).contains(&h) {
            self.dawn_sound_id
        } else if (10.0..17.0).contains(&h) {
            self.afternoon_sound_id
        } else if (17.0..21.0).contains(&h) {
            self.dusk_sound_id
        } else {
            self.night_sound_id
        };
        preferred
            .or(self.dawn_sound_id)
            .or(self.afternoon_sound_id)
            .or(self.dusk_sound_id)
            .or(self.night_sound_id)
    }
}

/// Bethesda `ANIO` Animated Object record (`EDID`, `MODL` prop NIF, `DATA` `IDLE` FormID).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnioRecord {
    pub form_id: u32,
    pub edid: String,
    pub model: Option<String>,
    pub idle_id: Option<u32>,
}

/// Bethesda `INGR` Ingredient record (`EDID`, `FULL`, `MODL`, `DATA`, `ENIT`, `EFID`/`EFIT`).
#[derive(Clone, Debug, PartialEq)]
pub struct IngrRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub model: Option<String>,
    pub weight: f32,
    pub value: u32,
    pub flags: u8,
    pub effects: Vec<SpellEffectEntry>,
}

#[derive(Clone, Copy, Debug)]
pub struct ByteSpan {
    pub offset: u64,
    pub len: u64,
}

/// Byte span inside an arbitrary loaded plugin (`plugin_idx` indexes `EsmIndex::plugin_paths` / `plugin_remappers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginSpan {
    pub plugin_idx: u8,
    pub offset: u64,
    pub len: u64,
}

/// Parsed `TES4` plugin header metadata used for topological load-order sorting and dependency checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginHeaderInfo {
    pub is_master: bool,
    pub masters: Vec<String>,
    pub overridden_forms: Vec<u32>,
}

/// Sentinel `CellMeta::ref_count` value for legacy `index.obidx` (v13–v16) lacking ref counts.
pub const CELL_REF_COUNT_UNKNOWN: u32 = u32::MAX;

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
    /// Milestone M11: ordered overlay child `GRUP` spans from `.esm`/`.esp` plugins (slot `>= 1`).
    pub overlay_child_grups: Vec<PluginSpan>,
    /// Cell-level `XOWN` owner (`NPC_` or `FACT` FormID, e.g. Chet in `GSGeneralStore`, Trudy in Prospector Saloon).
    pub owner_id: Option<u32>,
    /// Optional cell-level `XRNK` faction rank threshold.
    pub owner_rank: Option<i32>,
    /// Optional cell-level `XCMO` Music Type (`MUSC` FormID).
    pub music_type_id: Option<u32>,
    /// Optional cell-level `LTMP` Lighting Template (`LGTM` FormID).
    pub lighting_template_id: Option<u32>,
    /// `LNAM` bitmask (`LNAM_INHERIT_*`) selecting which lighting fields inherit from `LGTM`.
    pub inherit_flags: u32,
    /// Optional cell-level `XCWT` Water (`WATR` FormID).
    pub water_id: Option<u32>,
    /// `XCLR` `REGN` Region FormIDs overlapping this cell.
    pub region_ids: Vec<u32>,
    /// Optional cell-level `XCIM` ImageSpace (`IMGS` FormID).
    pub image_space_id: Option<u32>,
    /// Milestone M11: optional cell-level `XEZN` Encounter Zone (`ECZN` FormID).
    pub encounter_zone_id: Option<u32>,
    /// Milestone M11: optional cell-level `XCAS` Acoustic Space (`ASPC` FormID).
    pub acoustic_space_id: Option<u32>,
    /// Non-deleted `REFR`/`ACHR`/`ACRE` count inside this cell's persistent/temporary children
    /// (plus worldspace persistent refs landing in its 4096u grid for exterior cells).
    /// Set to `CELL_REF_COUNT_UNKNOWN` when loaded from legacy `index.obidx` (v13–v16).
    pub ref_count: u32,
}

impl CellMeta {
    /// Returns `Some(count)` when `ref_count` was indexed (or loaded from `index.obidx` v17+),
    /// or `None` for legacy v13–v16 packed indices.
    #[inline]
    pub fn known_ref_count(&self) -> Option<u32> {
        if self.ref_count == CELL_REF_COUNT_UNKNOWN {
            None
        } else {
            Some(self.ref_count)
        }
    }

    /// Returns `true` when this cell is known to contain at least one `REFR`/`ACHR`/`ACRE`.
    #[inline]
    pub fn has_populated_refs(&self) -> bool {
        self.ref_count > 0 && self.ref_count != CELL_REF_COUNT_UNKNOWN
    }

    /// Returns `true` unless this cell is definitively known to contain zero references.
    #[inline]
    pub fn is_populated_or_unknown(&self) -> bool {
        self.ref_count > 0
    }
}

/// `WRLD::PNAM` bitflags controlling which properties a child worldspace inherits from `WNAM`.
pub const WORLD_PNAM_USE_LAND: u16 = 0x01;
pub const WORLD_PNAM_USE_LOD: u16 = 0x02;
pub const WORLD_PNAM_USE_MAP: u16 = 0x04;
pub const WORLD_PNAM_USE_WATER: u16 = 0x08;
pub const WORLD_PNAM_USE_CLIMATE: u16 = 0x10;
pub const WORLD_PNAM_USE_IMAGE_SPACE: u16 = 0x20;
pub const WORLD_PNAM_USE_SKY_CELL: u16 = 0x40;

/// `WRLD::DATA` worldspace behavior flags.
pub const WORLD_DATA_SMALL_WORLD: u8 = 0x01;
pub const WORLD_DATA_CANT_FAST_TRAVEL: u8 = 0x02;
pub const WORLD_DATA_NO_LOD_WATER: u8 = 0x10;
pub const WORLD_DATA_NO_LOD_NOISE: u8 = 0x20;
pub const WORLD_DATA_NO_NPC_FALL_DAMAGE: u8 = 0x40;
pub const WORLD_DATA_NEEDS_WATER_ADJUSTMENT: u8 = 0x80;

#[derive(Clone, Debug)]
pub struct WorldMeta {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    /// Optional worldspace-level `ZNAM` Music Type (`MUSC` FormID).
    pub music_type_id: Option<u32>,
    /// Optional `WNAM` parent worldspace FormID (e.g. `TheStripWorldNew` -> `WastelandNV`).
    pub parent_world_id: Option<u32>,
    /// `PNAM` inheritance bitmask (`WORLD_PNAM_USE_*`).
    pub parent_use_flags: u16,
    /// Optional `CNAM` Climate (`CLMT` FormID).
    pub climate_id: Option<u32>,
    /// Optional `INAM` ImageSpace (`IMGS` FormID).
    pub image_space_id: Option<u32>,
    /// Optional `NAM2` Water (`WATR` FormID).
    pub water_id: Option<u32>,
    /// `DATA` flags byte (`WORLD_DATA_*`).
    pub flags: u8,
    /// Optional `NAM0` playable/object world bounds minimum `[x, y]`.
    pub object_bounds_min: Option<[f32; 2]>,
    /// Optional `NAM9` playable/object world bounds maximum `[x, y]`.
    pub object_bounds_max: Option<[f32; 2]>,
    /// `ONAM` scale factor projecting child world-map coordinates into parent worldspace (default `1.0`).
    pub parent_map_scale: f32,
    /// `ONAM` `[offset_x, offset_y]` world-unit translation into parent worldspace.
    pub parent_map_offset: [f32; 2],
    /// `DNAM[0..4]` default land height (`None` on legacy v13–v20 packs or when omitted).
    pub default_land_height: Option<f32>,
    /// `DNAM[4..8]` default water height (`None` on legacy v13–v20 packs so spurious water is never invented).
    pub default_water_height: Option<f32>,
    /// Optional `NAM3` LOD Water (`WATR` FormID).
    pub lod_water_id: Option<u32>,
    /// Optional `NAM4` LOD Water height.
    pub lod_water_height: Option<f32>,
    pub persistent_grup: Option<ByteSpan>,
    /// Milestone M11: ordered overlay persistent `GRUP` spans from `.esm`/`.esp` plugins (slot `>= 1`).
    pub overlay_persistent_grups: Vec<PluginSpan>,
    pub cells: Vec<CellMeta>,
    pub grid_index: HashMap<(i32, i32), usize>,
}

impl Default for WorldMeta {
    fn default() -> Self {
        Self {
            form_id: 0,
            edid: String::new(),
            full_name: String::new(),
            music_type_id: None,
            parent_world_id: None,
            parent_use_flags: 0,
            climate_id: None,
            image_space_id: None,
            water_id: None,
            flags: 0,
            object_bounds_min: None,
            object_bounds_max: None,
            parent_map_scale: 1.0,
            parent_map_offset: [0.0, 0.0],
            default_land_height: None,
            default_water_height: None,
            lod_water_id: None,
            lod_water_height: None,
            persistent_grup: None,
            overlay_persistent_grups: Vec::new(),
            cells: Vec::new(),
            grid_index: HashMap::new(),
        }
    }
}

impl WorldMeta {
    #[inline]
    pub fn is_small_world(&self) -> bool {
        (self.flags & WORLD_DATA_SMALL_WORLD) != 0
    }

    #[inline]
    pub fn can_fast_travel(&self) -> bool {
        (self.flags & WORLD_DATA_CANT_FAST_TRAVEL) == 0
    }

    #[inline]
    pub fn use_parent_flag(&self, flag: u16) -> bool {
        self.parent_world_id.is_some() && (self.parent_use_flags & flag) != 0
    }

    /// Project a 2D `[x, y]` position in this child worldspace into its `WNAM` parent worldspace
    /// using the `ONAM` map scale & offset (`parent = offset + child * scale`).
    #[inline]
    pub fn project_to_parent_xy(&self, xy: [f32; 2]) -> [f32; 2] {
        let scale = if self.parent_map_scale.is_finite() && self.parent_map_scale.abs() > 1e-4 {
            self.parent_map_scale
        } else {
            1.0
        };
        [
            self.parent_map_offset[0] + xy[0] * scale,
            self.parent_map_offset[1] + xy[1] * scale,
        ]
    }

    /// Count gridded exterior cells containing at least one reference (or unknown ref count on legacy v13–v16 `obidx`).
    pub fn populated_cell_count(&self) -> usize {
        self.cells
            .iter()
            .filter(|c| c.grid.is_some() && c.is_populated_or_unknown())
            .count()
    }

    /// Generic check identifying playable non-test, non-staging, populated worldspaces across
    /// Bethesda Gamebryo ESMs (FNV, FO3, Oblivion) without hardcoding specific worldspace names.
    pub fn is_playable_worldspace(&self) -> bool {
        let edid = self.edid.trim();
        if edid.is_empty() {
            return false;
        }
        let low = edid.to_ascii_lowercase();
        if low.starts_with("test")
            || low.starts_with("fx")
            || low.starts_with("ffencounter")
            || low.ends_with("mini")
        {
            return false;
        }
        if !self
            .cells
            .iter()
            .any(|c| c.grid.is_some() && c.is_populated_or_unknown())
        {
            return false;
        }
        true
    }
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

/// Base FormID for Bethesda `MapMarker` `STAT` references (`XMRK`).
pub const FORM_ID_MAP_MARKER_BASE: u32 = 0x0000_0010;
/// `FNAM` bit 0: marker is initially visible on the Pip-Boy World Map.
pub const MAP_MARKER_FLAG_VISIBLE: u8 = 0x01;
/// `FNAM` bit 1: player can fast travel to this marker when visible.
pub const MAP_MARKER_FLAG_CAN_TRAVEL_TO: u8 = 0x02;
/// `FNAM` bit 2: hidden from `ShowAllMapMarkers` (`tmm 1`).
pub const MAP_MARKER_FLAG_SHOW_ALL_HIDDEN: u8 = 0x04;

/// Persistent Worldspace Map Marker `REFR` (`XMRK` + `FNAM` + `FULL` + `TNAM` + `DATA`).
#[derive(Clone, Debug, PartialEq)]
pub struct MapMarkerRecord {
    pub form_id: u32,
    pub edid: String,
    pub full_name: String,
    pub world_id: u32,
    pub world_edid: String,
    pub pos: [f32; 3],
    pub rot_z: f32,
    /// `FNAM` flags: bit 0 = visible, bit 1 = can travel to, bit 2 = show-all hidden.
    pub flags: u8,
    /// `TNAM` icon type (0=None, 1=City, 2=Settlement, 3=Encampment, 4=NaturalLandmark,
    /// 5=Cave, 6=Factory, 7=Monument, 8=Military, 9=Office, 10=TownRuins, 11=UrbanRuins,
    /// 12=SewerRuins, 13=Metro, 14=Vault).
    pub marker_type: u16,
}

impl MapMarkerRecord {
    #[inline]
    pub fn is_initially_visible(&self) -> bool {
        (self.flags & MAP_MARKER_FLAG_VISIBLE) != 0
    }

    #[inline]
    pub fn can_initially_travel(&self) -> bool {
        (self.flags & MAP_MARKER_FLAG_CAN_TRAVEL_TO) != 0
    }

    #[inline]
    pub fn is_show_all_hidden(&self) -> bool {
        (self.flags & MAP_MARKER_FLAG_SHOW_ALL_HIDDEN) != 0
    }

    #[inline]
    pub fn grid(&self) -> (i32, i32) {
        (
            (self.pos[0] / 4096.0).floor() as i32,
            (self.pos[1] / 4096.0).floor() as i32,
        )
    }
}

/// Persistent `XTEL` teleport door record indexed once during `EsmIndex::open` for generic
/// cross-cell BFS portal pathfinding (`CellPortalGraph`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DoorPortalRecord {
    pub door_ref_id: u32,
    pub source_owner: DoorOwner,
    pub source_pos: [f32; 3],
    pub dest_door_ref_id: u32,
    pub dest_pos: [f32; 3],
    pub dest_rot: [f32; 3],
    pub flags: u32,
}

/// Persistent `ACHR`/`ACRE` actor metadata indexed once during `EsmIndex::open` so cross-cell
/// `WorldActorRegistry` & Radiant AI can identify and spawn persistent NPCs in any cell cleanly.
#[derive(Clone, Debug, PartialEq)]
pub struct PersistentActorMeta {
    pub ref_id: u32,
    pub base_id: u32,
    pub is_creature: bool,
    pub edid: String,
    pub home_owner: DoorOwner,
    pub home_pos: [f32; 3],
    pub home_rot_z: f32,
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
    /// `XESP` Enable parent FormID + flags (`bit 0 = Set Enable State to Opposite of Parent`, `bit 1 = PopIn`).
    pub enable_parent_id: Option<u32>,
    pub enable_parent_flags: u8,
    /// Record header flag `0x0000_0800` (`InitiallyDisabled`).
    pub initially_disabled: bool,
    /// `XPRM` Primitive trigger volume bounds (`1=Box, 2=Sphere, 3=PortalBox`).
    pub primitive: Option<PrimitiveBounds>,
    /// `XRAD` radiation/radio radius float on `REFR` records.
    pub radio_radius: Option<f32>,
    /// `XRDO` radio broadcast data `(range_radius, broadcast_type)` on `TACT` transmitter refs.
    pub radio_range: Option<(f32, u8)>,
    /// Milestone M11: optional `XEZN` Encounter Zone (`ECZN` FormID) override on a placed reference.
    pub encounter_zone_id: Option<u32>,
}

impl PlacedRef {
    #[inline]
    pub fn xesp_opposite(&self) -> bool {
        (self.enable_parent_flags & XESP_FLAG_OPPOSITE) != 0
    }

    #[inline]
    pub fn xesp_pop_in(&self) -> bool {
        (self.enable_parent_flags & XESP_FLAG_POP_IN) != 0
    }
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
    pub enable_parent_flags: u8,
    pub initially_disabled: bool,
    /// True when the `ACHR`/`ACRE` header carries `StartsDead` (`0x0008_0000`) or contains `XRGD` ragdoll pose data.
    pub starts_dead: bool,
}

impl PlacedActor {
    #[inline]
    pub fn xesp_opposite(&self) -> bool {
        (self.enable_parent_flags & XESP_FLAG_OPPOSITE) != 0
    }

    #[inline]
    pub fn xesp_pop_in(&self) -> bool {
        (self.enable_parent_flags & XESP_FLAG_POP_IN) != 0
    }
}

/// Summary statistics for `XESP` enable-parent graph analysis (`EsmIndex::analyze_xesp_chains`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XespAuditStats {
    pub total_links: usize,
    pub opposite_links: usize,
    pub initially_disabled_count: usize,
    pub max_depth: usize,
    pub cycle_count: usize,
    pub sample_cycles: Vec<u32>,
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
    /// Milestone M11: placed armed mines / satchel charges (`PGRE`).
    pub placed_grenades: Vec<PlacedGrenadeRef>,
    pub land: Option<LandData>,
    pub navmeshes: Vec<NavMeshRecord>,
}

/// Indexed ESM file supporting fast on-demand loading of individual cells and persistent world refs
/// across one base master `.esm` plus any number of overlaid DLC / mod `.esm` / `.esp` plugins.
pub struct EsmIndex {
    plugin_paths: Vec<PathBuf>,
    plugin_memory_blobs: Vec<Option<Vec<u8>>>,
    plugin_remappers: Vec<FormIdRemapper>,
    pub base_objects: HashMap<u32, BaseObject>,
    pub sounds: HashMap<u32, SoundRecord>,
    pub lights: HashMap<u32, LightRecord>,
    pub npcs: HashMap<u32, NpcRecord>,
    pub creatures: HashMap<u32, CreaRecord>,
    pub races: HashMap<u32, RaceRecord>,
    /// IsChild condition metadata. Pack v31 contains meshes but omits RACE::DATA.
    pub race_is_child: HashMap<u32, bool>,
    /// Direct `NPC_`/`CREA` INAM -> LVLI links. Traits inheritance is resolved
    /// after overlays, independently of carried inventory (CNTO).
    pub actor_death_items: HashMap<u32, u32>,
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
    pub imads: HashMap<u32, ImadRecord>,
    pub imgs: HashMap<u32, ImgsRecord>,
    pub idles: HashMap<u32, IdleRecord>,
    pub musics: HashMap<u32, MuscRecord>,
    pub magic_effects: HashMap<u32, MagicEffectRecord>,
    pub spells: HashMap<u32, SpellRecord>,
    pub alch_effects: HashMap<u32, Vec<SpellEffectEntry>>,
    /// Route A Phase 3 Layer-3 ESM subsystems (`GMST`, `PERK`, `ENCH`, `PROJ`, `EXPL`, `BPTD`, `CSTY`, `RCCT`, `RCPE`, `IMOD`, `WTHR`, `CLMT`, `LVLN`).
    pub gmsts: HashMap<u32, GmstRecord>,
    pub gmst_by_name: HashMap<String, GmstValue>,
    pub perks: HashMap<u32, PerkRecord>,
    pub enchantments: HashMap<u32, EnchRecord>,
    pub projectiles: HashMap<u32, ProjRecord>,
    pub explosions: HashMap<u32, ExplRecord>,
    pub body_part_datas: HashMap<u32, BptdRecord>,
    pub combat_styles: HashMap<u32, CstyRecord>,
    pub recipe_categories: HashMap<u32, RcctRecord>,
    pub recipes: HashMap<u32, RcpeRecord>,
    pub item_mods: HashMap<u32, ImodRecord>,
    /// Engine Stage 2: `AMEF` Ammo Effect records & full `FACT` records (`FULL` + `XNAM` reactions).
    pub ammo_effects: HashMap<u32, AmmoEffectRecord>,
    pub faction_records: HashMap<u32, FactionRecord>,
    /// Engine Stage 4: `CSNO` Casino Data, `CCRD` Caravan Cards, `CDCK` Caravan Decks, `CMNY` Currencies.
    pub casinos: HashMap<u32, CsnoRecord>,
    pub caravan_cards: HashMap<u32, CcrdRecord>,
    pub caravan_decks: HashMap<u32, CdckRecord>,
    pub currencies: HashMap<u32, CmnyRecord>,
    pub weathers: HashMap<u32, WthrRecord>,
    pub climates: HashMap<u32, ClmtRecord>,
    pub leveled_npcs: HashMap<u32, LeveledNpcRecord>,
    pub texture_sets: HashMap<u32, TextureSet>,
    pub land_textures: HashMap<u32, LandTexture>,
    pub interior_cells: Vec<CellMeta>,
    pub worlds: Vec<WorldMeta>,
    /// O(1) persistent `REFR`/`ACHR`/`ACRE` -> owning cell/worldspace index built once at open time.
    pub door_owners: HashMap<u32, DoorOwner>,
    /// Complete Mojave-wide `XTEL` teleport door edges (`source -> dest`) for generic BFS routing.
    pub door_portals: Vec<DoorPortalRecord>,
    /// Persistent `ACHR`/`ACRE` actor metadata (`ref_id -> base_id, home_owner, home_pos`).
    pub persistent_actors: HashMap<u32, PersistentActorMeta>,
    /// Milestone M12 (Pack v32): `ACHR::XMRC` merchant chests (`actor_ref -> (chest_ref, chest CONT base)`).
    pub merchant_containers: HashMap<u32, (u32, u32)>,
    /// O(1) world positions for quest-objective (`QSTA`), `PACK`, & script-referenced persistent refs.
    pub persistent_positions: HashMap<u32, [f32; 3]>,
    /// Route A Phase 4: All persistent Worldspace Map Marker `REFR`s (`XMRK` + `FULL`/`FNAM`/`TNAM`).
    pub map_markers: Vec<MapMarkerRecord>,
    /// Engine Phase B3: `REFR`/`ACHR`/`ACRE` `XESP` enable-parent links (`child -> (parent, opposite)`).
    pub enable_parents: HashMap<u32, (u32, bool)>,
    /// Engine Phase B3: `REFR`/`ACHR`/`ACRE` FormIDs flagged `0x0000_0800` (`InitiallyDisabled`).
    pub initially_disabled_refs: HashSet<u32>,
    /// Milestone M7a (Pack v21): remaining 12 core ESM record tables.
    pub regions: HashMap<u32, RegnRecord>,
    pub navmesh_info: Option<NaviRecord>,
    pub lighting_templates: HashMap<u32, LgtmRecord>,
    pub waters: HashMap<u32, WatrRecord>,
    pub placeable_waters: HashMap<u32, PwatRecord>,
    pub challenges: HashMap<u32, ChalRecord>,
    pub chips: HashMap<u32, ChipRecord>,
    pub classes: HashMap<u32, ClasRecord>,
    pub actor_value_infos: HashMap<u32, AvifRecord>,
    pub menu_icons: HashMap<u32, MicnRecord>,
    pub impacts: HashMap<u32, IpctRecord>,
    pub impact_data_sets: HashMap<u32, IpdsRecord>,
    /// Milestone M9b (Pack v23): `RGDL` Ragdoll & `IDLM` Idle Marker tables.
    pub ragdolls: HashMap<u32, RgdlRecord>,
    pub idle_markers: HashMap<u32, IdleMarkerRecord>,
    /// Milestone M8a (Pack v24): `TACT` Talking Activators & persistent `XRDO` radio transmitters.
    pub talking_activators: HashMap<u32, TactRecord>,
    pub radio_transmitters: Vec<RadioTransmitter>,
    /// Parsed `NOTE` Pip-Boy note records (populated from raw ESM/plugins; empty in Pack v24).
    pub notes: HashMap<u32, NoteRecord>,
    /// Milestone M10a (Pack v27): `EFSH` Effect Shader records for actor/object membrane & rim glow.
    pub effect_shaders: HashMap<u32, EfshRecord>,
    /// Milestone M10b (Pack v28): `GRAS`, `CAMS`, `CPTH`, `ADDN`, and `LSCT` records.
    pub grasses: HashMap<u32, GrasRecord>,
    pub camera_shots: HashMap<u32, CamsRecord>,
    pub camera_paths: HashMap<u32, CpthRecord>,
    pub addon_nodes: HashMap<u32, AddnRecord>,
    pub loading_screen_types: HashMap<u32, LsctRecord>,
    /// Milestone M11 (Pack v29): remaining 13 ESM record signatures (`108/108` = 100%).
    pub hunger_stages: HashMap<u32, NeedStageRecord>,
    pub dehydration_stages: HashMap<u32, NeedStageRecord>,
    pub sleep_stages: HashMap<u32, NeedStageRecord>,
    pub radiation_stages: HashMap<u32, NeedStageRecord>,
    pub encounter_zones: HashMap<u32, EcznRecord>,
    pub default_objects: Option<DefaultObjectsRecord>,
    pub debris: HashMap<u32, DebrRecord>,
    pub media_sets: HashMap<u32, MsetRecord>,
    pub media_location_controllers: HashMap<u32, AlocRecord>,
    pub acoustic_spaces: HashMap<u32, AspcRecord>,
    pub anim_objects: HashMap<u32, AnioRecord>,
    pub ingredients: HashMap<u32, IngrRecord>,
    /// Ordered load-order list of loaded plugin filenames (`[0]` = master `.esm`, `[1..]` = `.esm`/`.esp` overlays).
    pub loaded_plugins: Vec<String>,
    dial_grup: Option<ByteSpan>,
    dialogue_cache: OnceLock<DialogueDatabase>,
}

/// Summary returned by [`EsmIndex::apply_plugin`] when overlaying a Bethesda `.esp` / `.esm` plugin.
#[derive(Clone, Debug, Default)]
pub struct PluginApplyReport {
    pub plugin_name: String,
    pub plugin_slot: u8,
    pub is_master: bool,
    pub masters: Vec<String>,
    pub missing_masters: Vec<String>,
    pub overridden_forms: Vec<u32>,
    pub records_applied: usize,
    pub records_deleted: usize,
    pub dialogue_topics_applied: usize,
    pub dialogue_infos_applied: usize,
    pub cells_updated: usize,
    pub cells_added: usize,
    pub worlds_added: usize,
}

/// Parse just the leading `TES4` record header (`REC_FLAG_MASTER`, `MAST` masters, `ONAM` overrides)
/// of a Bethesda `.esm`/`.esp` file on disk.
pub fn read_plugin_header(path: &Path) -> Result<PluginHeaderInfo> {
    let mut file = File::open(path)?;
    let mut hdr = [0u8; 24];
    file.read_exact(&mut hdr)?;
    if &hdr[0..4] != b"TES4" {
        return Ok(PluginHeaderInfo::default());
    }
    let data_size = u32_le(&hdr[4..8]) as usize;
    let flags = u32_le(&hdr[8..12]);
    let mut raw = vec![0u8; data_size];
    file.read_exact(&mut raw)?;
    parse_tes4_header_body(flags, &raw)
}

fn parse_tes4_header_body(flags: u32, raw_body: &[u8]) -> Result<PluginHeaderInfo> {
    let body = maybe_decompress(flags, raw_body)?;
    let mut info = PluginHeaderInfo {
        is_master: (flags & REC_FLAG_MASTER) != 0,
        masters: Vec::new(),
        overridden_forms: Vec::new(),
    };
    for (sub_sig, sub_data) in SubrecordIter::new(&body) {
        match &sub_sig {
            b"MAST" => {
                let m = read_cstr(sub_data);
                if !m.is_empty() {
                    info.masters.push(m);
                }
            }
            b"ONAM" => {
                for chunk in sub_data.chunks_exact(4) {
                    let id = u32_le(chunk);
                    if id != 0 {
                        info.overridden_forms.push(id);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(info)
}

/// Topologically sort `.esm`/`.esp` plugin paths in Bethesda load order:
/// 1. Masters (`TES4` flag `0x01` or `.esm` extension) before regular `.esp` plugins.
/// 2. Every plugin appears after all of its `MAST` dependencies that are present in `plugin_paths`.
/// 3. Ties preserve the caller's original order (e.g. `plugins.txt` + CLI `--plugin`).
pub fn sort_plugins_load_order(plugin_paths: &[PathBuf]) -> Vec<PathBuf> {
    if plugin_paths.len() <= 1 {
        return plugin_paths.to_vec();
    }
    struct Entry {
        orig_idx: usize,
        path: PathBuf,
        name_lower: String,
        is_master: bool,
        masters_lower: Vec<String>,
    }
    let mut entries: Vec<Entry> = Vec::with_capacity(plugin_paths.len());
    for (orig_idx, p) in plugin_paths.iter().enumerate() {
        let name_lower = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let ext_is_esm = name_lower.ends_with(".esm");
        let hdr = read_plugin_header(p).unwrap_or_default();
        entries.push(Entry {
            orig_idx,
            path: p.clone(),
            name_lower,
            is_master: hdr.is_master || ext_is_esm,
            masters_lower: hdr
                .masters
                .into_iter()
                .map(|m| m.to_ascii_lowercase())
                .collect(),
        });
    }
    let name_to_idx: HashMap<String, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.name_lower.clone(), i))
        .collect();

    let n = entries.len();
    let mut in_deg = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        for m in &entries[i].masters_lower {
            if let Some(&dep_idx) = name_to_idx.get(m) {
                if dep_idx != i {
                    dependents[dep_idx].push(i);
                    in_deg[i] += 1;
                }
            }
        }
    }

    let mut emitted = vec![false; n];
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        // Pick the ready plugin with lowest `(is_esp, orig_idx)`.
        let next = (0..n)
            .filter(|&i| !emitted[i] && in_deg[i] == 0)
            .min_by_key(|&i| (!entries[i].is_master, entries[i].orig_idx));
        let chosen = match next {
            Some(i) => i,
            None => {
                // Break any dependency cycle cleanly by remaining `(is_esp, orig_idx)`.
                let Some(fallback) = (0..n)
                    .filter(|&i| !emitted[i])
                    .min_by_key(|&i| (!entries[i].is_master, entries[i].orig_idx))
                else {
                    break;
                };
                fallback
            }
        };
        emitted[chosen] = true;
        out.push(entries[chosen].path.clone());
        for &dep in &dependents[chosen] {
            in_deg[dep] = in_deg[dep].saturating_sub(1);
        }
    }
    out
}

/// Auto-discover Bethesda `plugins.txt` load order inside `data_dir` if present.
/// Skips `#` comments, empty lines, leading `*` MO2/load-order markers, and `FalloutNV.esm`;
/// ignores missing optional files cleanly.
pub fn discover_plugins_txt(data_dir: &Path) -> Vec<PathBuf> {
    let txt_path = find_file_case_insensitive(data_dir, "plugins.txt");
    let Some(txt_path) = txt_path else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read(&txt_path) else {
        return Vec::new();
    };
    let text = decode_esm_text(&raw);
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let name = trimmed.trim_start_matches('*').trim();
        if name.is_empty() || name.eq_ignore_ascii_case("FalloutNV.esm") {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        if let Some(found) = find_file_case_insensitive(data_dir, name) {
            out.push(found);
        }
    }
    out
}

fn find_file_case_insensitive(dir: &Path, filename: &str) -> Option<PathBuf> {
    let direct = dir.join(filename);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(filename))
                    .unwrap_or(false)
        })
}

impl EsmIndex {
    /// Open and index a master `.esm` file from an explicit filesystem path (used by both default
    /// `<data_dir>/FalloutNV.esm` loading and `--esm <FILE.esm>` overrides).
    pub fn open_at_path<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open(path)
    }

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
        let mut race_is_child = HashMap::new();
        let mut actor_death_items = HashMap::new();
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
        let mut imads = HashMap::new();
        let mut imgs = HashMap::new();
        let mut idles = HashMap::new();
        let mut musics = HashMap::new();
        let mut magic_effects = HashMap::new();
        let mut spells = HashMap::new();
        let mut alch_effects = HashMap::new();
        let mut gmsts = HashMap::new();
        let mut perks = HashMap::new();
        let mut enchantments = HashMap::new();
        let mut projectiles = HashMap::new();
        let mut explosions = HashMap::new();
        let mut body_part_datas = HashMap::new();
        let mut combat_styles = HashMap::new();
        let mut recipe_categories = HashMap::new();
        let mut recipes = HashMap::new();
        let mut item_mods = HashMap::new();
        let mut ammo_effects = HashMap::new();
        let mut faction_records = HashMap::new();
        let mut casinos = HashMap::new();
        let mut caravan_cards = HashMap::new();
        let mut caravan_decks = HashMap::new();
        let mut currencies = HashMap::new();
        let mut weathers = HashMap::new();
        let mut climates = HashMap::new();
        let mut leveled_npcs = HashMap::new();
        let mut texture_sets = HashMap::new();
        let mut land_textures = HashMap::new();
        let mut interior_cells = Vec::new();
        let mut worlds = Vec::new();
        let mut door_owners = HashMap::new();
        let mut door_portals = Vec::new();
        let mut persistent_actors = HashMap::new();
        let mut persistent_positions = HashMap::new();
        let mut map_markers = Vec::new();
        let mut enable_idx = RefEnableIndex::default();
        let mut regions = HashMap::new();
        let mut navmesh_info: Option<NaviRecord> = None;
        let mut lighting_templates = HashMap::new();
        let mut waters = HashMap::new();
        let mut placeable_waters = HashMap::new();
        let mut challenges = HashMap::new();
        let mut chips = HashMap::new();
        let mut classes = HashMap::new();
        let mut actor_value_infos = HashMap::new();
        let mut menu_icons = HashMap::new();
        let mut impacts = HashMap::new();
        let mut impact_data_sets = HashMap::new();
        let mut ragdolls = HashMap::new();
        let mut idle_markers = HashMap::new();
        let mut talking_activators = HashMap::new();
        let mut notes = HashMap::new();
        let mut effect_shaders = HashMap::new();
        let mut grasses = HashMap::new();
        let mut camera_shots = HashMap::new();
        let mut camera_paths = HashMap::new();
        let mut addon_nodes = HashMap::new();
        let mut loading_screen_types = HashMap::new();
        let mut hunger_stages = HashMap::new();
        let mut dehydration_stages = HashMap::new();
        let mut sleep_stages = HashMap::new();
        let mut radiation_stages = HashMap::new();
        let mut encounter_zones = HashMap::new();
        let mut default_objects = None;
        let mut debris = HashMap::new();
        let mut media_sets = HashMap::new();
        let mut media_location_controllers = HashMap::new();
        let mut acoustic_spaces = HashMap::new();
        let mut anim_objects = HashMap::new();
        let mut ingredients = HashMap::new();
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
                        b"ALCH" => parse_alchs_buf(&data, &mut alchs, &mut alch_effects)?,
                        b"AMMO" => parse_ammos_buf(&data, &mut ammos)?,
                        b"MISC" => parse_miscs_buf(&data, &mut miscs)?,
                        b"CONT" => parse_containers_buf(&data, &mut containers)?,
                        b"TERM" => parse_terminals_buf(&data, &mut terminals)?,
                        b"NOTE" => parse_notes_buf(&data, None, &mut notes)?,
                        b"PWAT" => parse_pwats_buf(&data, None, &mut placeable_waters)?,
                        b"IDLM" => parse_idlms_buf(&data, None, &mut idle_markers)?,
                        b"TACT" => parse_tacts_buf(&data, None, &mut talking_activators)?,
                        b"INGR" => parse_ingrs_buf(&data, None, &mut ingredients)?,
                        _ => {}
                    }
                } else if &label == b"FACT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_factions_buf(&data, &mut factions, &mut faction_records)?;
                } else if &label == b"AMEF" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_amefs_buf(&data, &mut ammo_effects)?;
                } else if &label == b"CSNO" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_csnos_buf(&data, &mut casinos)?;
                } else if &label == b"CCRD" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_ccrds_buf(&data, &mut caravan_cards)?;
                } else if &label == b"CDCK" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_cdcks_buf(&data, &mut caravan_decks)?;
                } else if &label == b"CMNY" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_cmnys_buf(&data, &mut currencies)?;
                } else if &label == b"ARMA" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_armors_buf(&data, &mut armors)?;
                } else if &label == b"SOUN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_sounds_buf(&data, &mut sounds)?;
                } else if &label == b"NPC_" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_npcs_buf(&data, &mut npcs, &mut actor_death_items)?;
                } else if &label == b"CREA" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_creatures_buf(&data, &mut creatures, &mut actor_death_items)?;
                } else if &label == b"RACE" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_races_buf(&data, &mut races)?;
                    read_child_flags(&data, None, &mut race_is_child)?;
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
                } else if &label == b"IMAD" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_imads_buf(&data, &mut imads)?;
                } else if &label == b"IMGS" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_imgs_buf(&data, &mut imgs)?;
                } else if &label == b"IDLE" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_idles_buf(&data, &mut idles)?;
                } else if &label == b"MUSC" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_muscs_buf(&data, &mut musics)?;
                } else if &label == b"MGEF" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_magic_effects_buf(&data, &mut magic_effects)?;
                } else if &label == b"SPEL" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_spells_buf(&data, &mut spells)?;
                } else if &label == b"GMST" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_gmsts_buf(&data, &mut gmsts)?;
                } else if &label == b"PERK" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_perks_buf(&data, &mut perks)?;
                } else if &label == b"ENCH" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_enchs_buf(&data, &mut enchantments)?;
                } else if &label == b"PROJ" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_projs_buf(&data, &mut projectiles)?;
                } else if &label == b"EXPL" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_expls_buf(&data, &mut explosions)?;
                } else if &label == b"BPTD" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_bptds_buf(&data, &mut body_part_datas)?;
                } else if &label == b"CSTY" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_cstys_buf(&data, &mut combat_styles)?;
                } else if &label == b"RCCT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_rccts_buf(&data, &mut recipe_categories)?;
                } else if &label == b"RCPE" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_rcpes_buf(&data, &mut recipes)?;
                } else if &label == b"IMOD" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_imods_buf(&data, &mut item_mods)?;
                } else if &label == b"WTHR" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_wthrs_buf(&data, &mut weathers)?;
                } else if &label == b"CLMT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_clmts_buf(&data, &mut climates)?;
                } else if &label == b"LVLN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_leveled_npcs_buf(&data, &mut leveled_npcs)?;
                } else if &label == b"REGN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_regns_buf(&data, None, &mut regions)?;
                } else if &label == b"NAVI" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_navi_buf(&data, None, &mut navmesh_info)?;
                } else if &label == b"LGTM" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_lgtms_buf(&data, None, &mut lighting_templates)?;
                } else if &label == b"WATR" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_watrs_buf(&data, None, &mut waters)?;
                } else if &label == b"CHAL" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_chals_buf(&data, None, &mut challenges)?;
                } else if &label == b"CHIP" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_chips_buf(&data, None, &mut chips)?;
                } else if &label == b"CLAS" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_class_buf(&data, None, &mut classes)?;
                } else if &label == b"AVIF" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_avifs_buf(&data, None, &mut actor_value_infos)?;
                } else if &label == b"MICN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_micns_buf(&data, None, &mut menu_icons)?;
                } else if &label == b"IPCT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_ipcts_buf(&data, None, &mut impacts)?;
                } else if &label == b"IPDS" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_ipds_buf(&data, None, &mut impact_data_sets)?;
                } else if &label == b"RGDL" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_rgdls_buf(&data, None, &mut ragdolls)?;
                } else if &label == b"EFSH" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_efsh_buf(&data, None, &mut effect_shaders)?;
                } else if &label == b"GRAS" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_gras_buf(&data, None, &mut grasses)?;
                } else if &label == b"CAMS" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_cams_buf(&data, None, &mut camera_shots)?;
                } else if &label == b"CPTH" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_cpth_buf(&data, None, &mut camera_paths)?;
                } else if &label == b"ADDN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_addn_buf(&data, None, &mut addon_nodes)?;
                } else if &label == b"LSCT" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_lsct_buf(&data, None, &mut loading_screen_types)?;
                } else if &label == b"HUNG" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_need_stages_buf(&data, *b"HUNG", None, &mut hunger_stages)?;
                } else if &label == b"DEHY" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_need_stages_buf(&data, *b"DEHY", None, &mut dehydration_stages)?;
                } else if &label == b"SLPD" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_need_stages_buf(&data, *b"SLPD", None, &mut sleep_stages)?;
                } else if &label == b"RADS" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_need_stages_buf(&data, *b"RADS", None, &mut radiation_stages)?;
                } else if &label == b"ECZN" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_eczns_buf(&data, None, &mut encounter_zones)?;
                } else if &label == b"DOBJ" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_dobj_buf(&data, None, &mut default_objects)?;
                } else if &label == b"DEBR" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_debrs_buf(&data, None, &mut debris)?;
                } else if &label == b"MSET" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_msets_buf(&data, None, &mut media_sets)?;
                } else if &label == b"ALOC" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_alocs_buf(&data, None, &mut media_location_controllers)?;
                } else if &label == b"ASPC" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_aspcs_buf(&data, None, &mut acoustic_spaces)?;
                } else if &label == b"ANIO" {
                    let data = reader.read_span(pos + 24, group_size - 24)?;
                    parse_anios_buf(&data, None, &mut anim_objects)?;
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
                        None,
                        false,
                        &mut interior_cells,
                        None,
                        None,
                        &mut door_owners,
                        &mut door_portals,
                        &mut persistent_actors,
                        &mut persistent_positions,
                        &mut map_markers,
                        &mut enable_idx,
                    )?;
                } else if &label == b"WRLD" {
                    index_wrld_group(
                        &mut reader,
                        pos + 24,
                        group_end,
                        &mut worlds,
                        &mut door_owners,
                        &mut door_portals,
                        &mut persistent_actors,
                        &mut persistent_positions,
                        &mut map_markers,
                        &mut enable_idx,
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

        // Keep persistent positions ONLY for refs referenced by QUST objectives/stages or SCPT refs
        // so `index.obidx` stays compact while every QSTA / MoveTo target resolves in O(1).
        let mut needed_refs: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for q in quests.values() {
            for obj in &q.objectives {
                for &r in &obj.target_refs {
                    needed_refs.insert(r);
                }
            }
            for st in &q.stages {
                for rs in &st.result_scripts {
                    for &r in &rs.refs {
                        needed_refs.insert(r);
                    }
                }
            }
        }
        for sc in scripts.values() {
            for &r in &sc.refs {
                needed_refs.insert(r);
            }
        }
        for pk in packages.values() {
            if let Some(loc) = pk.location {
                if loc.loc_id != 0 {
                    needed_refs.insert(loc.loc_id);
                }
            }
            if let Some(tgt) = pk.target {
                if tgt.target_id != 0 {
                    needed_refs.insert(tgt.target_id);
                }
            }
        }
        for dp in &door_portals {
            needed_refs.insert(dp.door_ref_id);
            needed_refs.insert(dp.dest_door_ref_id);
        }
        for &aid in persistent_actors.keys() {
            needed_refs.insert(aid);
        }
        for mm in &map_markers {
            needed_refs.insert(mm.form_id);
        }
        persistent_positions.retain(|id, _| needed_refs.contains(id));
        let merchant_containers: HashMap<u32, (u32, u32)> = enable_idx
            .merchant_links
            .iter()
            .filter_map(|(&actor, &chest)| {
                enable_idx
                    .persistent_ref_bases
                    .get(&chest)
                    .map(|&base| (actor, (chest, base)))
            })
            .collect();

        let mut gmst_by_name = HashMap::with_capacity(gmsts.len());
        for rec in gmsts.values() {
            if !rec.edid.is_empty() {
                gmst_by_name.insert(rec.edid.to_ascii_lowercase(), rec.value.clone());
            }
        }
        let mut radio_transmitters = Vec::with_capacity(enable_idx.raw_radios.len());
        for (refr_id, base_id, owner, pos, radius, broadcast_type, static_pct, initially_disabled) in
            enable_idx.raw_radios
        {
            let world_or_cell_id = match owner {
                DoorOwner::Interior { cell_idx } => {
                    interior_cells.get(cell_idx).map(|c| c.form_id).unwrap_or(0)
                }
                DoorOwner::World { world_idx } => {
                    worlds.get(world_idx).map(|w| w.form_id).unwrap_or(0)
                }
            };
            let tact = talking_activators.get(&base_id);
            let name = tact
                .map(|t| {
                    if !t.name.is_empty() {
                        t.name.clone()
                    } else {
                        t.edid.clone()
                    }
                })
                .or_else(|| {
                    base_objects.get(&base_id).map(|b| {
                        if !b.full_name.is_empty() {
                            b.full_name.clone()
                        } else {
                            b.edid.clone()
                        }
                    })
                })
                .unwrap_or_default();
            let voice_type_id = tact.and_then(|t| t.voice_type_id);
            radio_transmitters.push(RadioTransmitter {
                refr_id,
                base_id,
                world_or_cell_id,
                pos,
                radius,
                broadcast_type,
                static_pct,
                name,
                voice_type_id,
                initially_disabled,
            });
        }
        radio_transmitters.sort_by_key(|r| r.refr_id);

        let master_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("FalloutNV.esm")
            .to_string();
        Ok(Self {
            plugin_paths: vec![path],
            plugin_memory_blobs: vec![None],
            plugin_remappers: vec![FormIdRemapper::identity()],
            base_objects,
            sounds,
            lights,
            npcs,
            creatures,
            races,
            race_is_child,
            actor_death_items,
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
            imads,
            imgs,
            idles,
            musics,
            magic_effects,
            spells,
            alch_effects,
            gmsts,
            gmst_by_name,
            perks,
            enchantments,
            projectiles,
            explosions,
            body_part_datas,
            combat_styles,
            recipe_categories,
            recipes,
            item_mods,
            ammo_effects,
            faction_records,
            casinos,
            caravan_cards,
            caravan_decks,
            currencies,
            weathers,
            climates,
            leveled_npcs,
            texture_sets,
            land_textures,
            interior_cells,
            worlds,
            door_owners,
            door_portals,
            persistent_actors,
            merchant_containers,
            persistent_positions,
            map_markers,
            enable_parents: enable_idx.enable_parents,
            initially_disabled_refs: enable_idx.initially_disabled,
            regions,
            navmesh_info,
            lighting_templates,
            waters,
            placeable_waters,
            challenges,
            chips,
            classes,
            actor_value_infos,
            menu_icons,
            impacts,
            impact_data_sets,
            ragdolls,
            idle_markers,
            talking_activators,
            radio_transmitters,
            notes,
            effect_shaders,
            grasses,
            camera_shots,
            camera_paths,
            addon_nodes,
            loading_screen_types,
            hunger_stages,
            dehydration_stages,
            sleep_stages,
            radiation_stages,
            encounter_zones,
            default_objects,
            debris,
            media_sets,
            media_location_controllers,
            acoustic_spaces,
            anim_objects,
            ingredients,
            loaded_plugins: vec![master_name],
            dial_grup,
            dialogue_cache: OnceLock::new(),
        })
    }

    pub fn path(&self) -> &Path {
        self.plugin_paths
            .first()
            .map(PathBuf::as_path)
            .unwrap_or_else(|| Path::new(""))
    }

    pub fn plugin_paths(&self) -> &[PathBuf] {
        &self.plugin_paths
    }

    /// Check whether a DLC or overlay plugin is loaded in this `EsmIndex` (backing `IsDLCInstalled` `0x126F`).
    /// - `dlc_id == 0`: true if any plugin beyond slot 0 is loaded.
    /// - `dlc_id` `1..=9`: matches official FNV DLC filenames (`DeadMoney.esm`, `HonestHearts.esm`,
    ///   `OldWorldBlues.esm`, `LonesomeRoad.esm`, `GunRunnersArsenal.esm`, `CaravanPack.esm`,
    ///   `ClassicPack.esm`, `MercenaryPack.esm`, `TribalPack.esm`), or a non-official `.esm` plugin
    ///   at slot `dlc_id`.
    /// - `dlc_id > 9`: true if slot `dlc_id` is present in `loaded_plugins`.
    pub fn is_dlc_installed(&self, dlc_id: u32) -> bool {
        const OFFICIAL_DLCS: &[(u32, &str)] = &[
            (1, "deadmoney.esm"),
            (2, "honesthearts.esm"),
            (3, "oldworldblues.esm"),
            (4, "lonesomeroad.esm"),
            (5, "gunrunnersarsenal.esm"),
            (6, "caravanpack.esm"),
            (7, "classicpack.esm"),
            (8, "mercenarypack.esm"),
            (9, "tribalpack.esm"),
        ];
        if dlc_id == 0 {
            return self.loaded_plugins.len() > 1;
        }
        if let Some(&(_, expected)) = OFFICIAL_DLCS.iter().find(|&&(id, _)| id == dlc_id) {
            if self
                .loaded_plugins
                .iter()
                .skip(1)
                .any(|p| p.eq_ignore_ascii_case(expected))
            {
                return true;
            }
            if let Some(slot_name) = self.loaded_plugins.get(dlc_id as usize) {
                let low = slot_name.to_ascii_lowercase();
                let is_other_official = OFFICIAL_DLCS
                    .iter()
                    .any(|&(id, name)| id != dlc_id && low == name);
                if !is_other_official && low.ends_with(".esm") {
                    return true;
                }
            }
            return false;
        }
        (dlc_id as usize) < self.loaded_plugins.len()
    }

    /// Typed `DOBJ` Default Object Manager getters (FNV 34-slot `DATA` table).
    #[inline]
    pub fn default_object_slot(&self, slot: usize) -> Option<u32> {
        self.default_objects.as_ref().and_then(|d| d.slot(slot))
    }
    #[inline]
    pub fn default_stimpak_id(&self) -> Option<u32> {
        self.default_object_slot(0)
    }
    #[inline]
    pub fn default_super_stimpak_id(&self) -> Option<u32> {
        self.default_object_slot(1)
    }
    #[inline]
    pub fn default_radx_id(&self) -> Option<u32> {
        self.default_object_slot(2)
    }
    #[inline]
    pub fn default_radaway_id(&self) -> Option<u32> {
        self.default_object_slot(3)
    }
    #[inline]
    pub fn default_medx_id(&self) -> Option<u32> {
        self.default_object_slot(4)
    }
    #[inline]
    pub fn default_player_faction_id(&self) -> Option<u32> {
        self.default_object_slot(6)
    }
    #[inline]
    pub fn default_explore_music_id(&self) -> Option<u32> {
        self.default_object_slot(9)
    }
    #[inline]
    pub fn default_battle_music_id(&self) -> Option<u32> {
        self.default_object_slot(10)
    }
    #[inline]
    pub fn default_death_music_id(&self) -> Option<u32> {
        self.default_object_slot(11)
    }
    #[inline]
    pub fn default_success_music_id(&self) -> Option<u32> {
        self.default_object_slot(12)
    }
    #[inline]
    pub fn default_levelup_music_id(&self) -> Option<u32> {
        self.default_object_slot(13)
    }
    #[inline]
    pub fn default_doctor_bag_id(&self) -> Option<u32> {
        self.default_object_slot(21)
    }
    #[inline]
    pub fn default_mine_explosion_id(&self) -> Option<u32> {
        self.default_object_slot(24)
    }
    #[inline]
    pub fn default_head_cripple_spell_id(&self) -> Option<u32> {
        self.default_object_slot(27)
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

        let master_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("FalloutNV.esm")
            .to_string();
        Self {
            plugin_paths: vec![path],
            plugin_memory_blobs: vec![None],
            plugin_remappers: vec![FormIdRemapper::identity()],
            base_objects,
            sounds,
            lights,
            npcs,
            creatures,
            races,
            race_is_child: HashMap::new(),
            actor_death_items: HashMap::new(),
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
            imads: HashMap::new(),
            imgs: HashMap::new(),
            idles: HashMap::new(),
            musics: HashMap::new(),
            magic_effects: HashMap::new(),
            spells: HashMap::new(),
            alch_effects: HashMap::new(),
            gmsts: HashMap::new(),
            gmst_by_name: HashMap::new(),
            perks: HashMap::new(),
            enchantments: HashMap::new(),
            projectiles: HashMap::new(),
            explosions: HashMap::new(),
            body_part_datas: HashMap::new(),
            combat_styles: HashMap::new(),
            recipe_categories: HashMap::new(),
            recipes: HashMap::new(),
            item_mods: HashMap::new(),
            ammo_effects: HashMap::new(),
            faction_records: HashMap::new(),
            casinos: HashMap::new(),
            caravan_cards: HashMap::new(),
            caravan_decks: HashMap::new(),
            currencies: HashMap::new(),
            weathers: HashMap::new(),
            climates: HashMap::new(),
            leveled_npcs: HashMap::new(),
            texture_sets,
            land_textures,
            interior_cells,
            worlds,
            door_owners,
            door_portals: Vec::new(),
            persistent_actors: HashMap::new(),
            merchant_containers: HashMap::new(),
            persistent_positions: HashMap::new(),
            map_markers: Vec::new(),
            enable_parents: HashMap::new(),
            initially_disabled_refs: HashSet::new(),
            regions: HashMap::new(),
            navmesh_info: None,
            lighting_templates: HashMap::new(),
            waters: HashMap::new(),
            placeable_waters: HashMap::new(),
            challenges: HashMap::new(),
            chips: HashMap::new(),
            classes: HashMap::new(),
            actor_value_infos: HashMap::new(),
            menu_icons: HashMap::new(),
            impacts: HashMap::new(),
            impact_data_sets: HashMap::new(),
            ragdolls: HashMap::new(),
            idle_markers: HashMap::new(),
            talking_activators: HashMap::new(),
            radio_transmitters: Vec::new(),
            notes: HashMap::new(),
            effect_shaders: HashMap::new(),
            grasses: HashMap::new(),
            camera_shots: HashMap::new(),
            camera_paths: HashMap::new(),
            addon_nodes: HashMap::new(),
            loading_screen_types: HashMap::new(),
            hunger_stages: HashMap::new(),
            dehydration_stages: HashMap::new(),
            sleep_stages: HashMap::new(),
            radiation_stages: HashMap::new(),
            encounter_zones: HashMap::new(),
            default_objects: None,
            debris: HashMap::new(),
            media_sets: HashMap::new(),
            media_location_controllers: HashMap::new(),
            acoustic_spaces: HashMap::new(),
            anim_objects: HashMap::new(),
            ingredients: HashMap::new(),
            loaded_plugins: vec![master_name],
            dial_grup,
            dialogue_cache,
        }
    }

    pub fn with_imads(mut self, imads: HashMap<u32, ImadRecord>) -> Self {
        self.imads = imads;
        self
    }

    pub fn with_effect_shaders(mut self, effect_shaders: HashMap<u32, EfshRecord>) -> Self {
        self.effect_shaders = effect_shaders;
        self
    }

    pub fn with_grasses(mut self, grasses: HashMap<u32, GrasRecord>) -> Self {
        self.grasses = grasses;
        self
    }

    pub fn with_camera_shots(mut self, camera_shots: HashMap<u32, CamsRecord>) -> Self {
        self.camera_shots = camera_shots;
        self
    }

    pub fn with_camera_paths(mut self, camera_paths: HashMap<u32, CpthRecord>) -> Self {
        self.camera_paths = camera_paths;
        self
    }

    pub fn with_addon_nodes(mut self, addon_nodes: HashMap<u32, AddnRecord>) -> Self {
        self.addon_nodes = addon_nodes;
        self
    }

    pub fn with_loading_screen_types(
        mut self,
        loading_screen_types: HashMap<u32, LsctRecord>,
    ) -> Self {
        self.loading_screen_types = loading_screen_types;
        self
    }

    pub fn with_loaded_plugins(mut self, loaded_plugins: Vec<String>) -> Self {
        if !loaded_plugins.is_empty() {
            self.loaded_plugins = loaded_plugins;
        }
        self
    }

    pub fn with_hunger_stages(mut self, hunger_stages: HashMap<u32, NeedStageRecord>) -> Self {
        self.hunger_stages = hunger_stages;
        self
    }

    pub fn with_dehydration_stages(
        mut self,
        dehydration_stages: HashMap<u32, NeedStageRecord>,
    ) -> Self {
        self.dehydration_stages = dehydration_stages;
        self
    }

    pub fn with_sleep_stages(mut self, sleep_stages: HashMap<u32, NeedStageRecord>) -> Self {
        self.sleep_stages = sleep_stages;
        self
    }

    pub fn with_radiation_stages(
        mut self,
        radiation_stages: HashMap<u32, NeedStageRecord>,
    ) -> Self {
        self.radiation_stages = radiation_stages;
        self
    }

    pub fn with_encounter_zones(mut self, encounter_zones: HashMap<u32, EcznRecord>) -> Self {
        self.encounter_zones = encounter_zones;
        self
    }

    pub fn with_default_objects(mut self, default_objects: Option<DefaultObjectsRecord>) -> Self {
        self.default_objects = default_objects;
        self
    }

    pub fn with_debris(mut self, debris: HashMap<u32, DebrRecord>) -> Self {
        self.debris = debris;
        self
    }

    pub fn with_media_sets(mut self, media_sets: HashMap<u32, MsetRecord>) -> Self {
        self.media_sets = media_sets;
        self
    }

    pub fn with_media_location_controllers(
        mut self,
        media_location_controllers: HashMap<u32, AlocRecord>,
    ) -> Self {
        self.media_location_controllers = media_location_controllers;
        self
    }

    pub fn with_acoustic_spaces(mut self, acoustic_spaces: HashMap<u32, AspcRecord>) -> Self {
        self.acoustic_spaces = acoustic_spaces;
        self
    }

    pub fn with_anim_objects(mut self, anim_objects: HashMap<u32, AnioRecord>) -> Self {
        self.anim_objects = anim_objects;
        self
    }

    pub fn with_ingredients(mut self, ingredients: HashMap<u32, IngrRecord>) -> Self {
        self.ingredients = ingredients;
        self
    }

    /// Look up an `ADDN` record by its `BSValueNode` `node_index`.
    pub fn addon_node_by_index(&self, node_index: i32) -> Option<&AddnRecord> {
        self.addon_nodes
            .values()
            .find(|a| a.node_index == node_index)
    }

    pub fn with_imgs(mut self, imgs: HashMap<u32, ImgsRecord>) -> Self {
        self.imgs = imgs;
        self
    }

    pub fn with_idles(mut self, idles: HashMap<u32, IdleRecord>) -> Self {
        self.idles = idles;
        self
    }

    pub fn with_musics(mut self, musics: HashMap<u32, MuscRecord>) -> Self {
        self.musics = musics;
        self
    }

    pub fn with_magic_effects(mut self, magic_effects: HashMap<u32, MagicEffectRecord>) -> Self {
        self.magic_effects = magic_effects;
        self
    }

    pub fn with_spells(mut self, spells: HashMap<u32, SpellRecord>) -> Self {
        self.spells = spells;
        self
    }

    pub fn with_alch_effects(mut self, alch_effects: HashMap<u32, Vec<SpellEffectEntry>>) -> Self {
        self.alch_effects = alch_effects;
        self
    }

    pub fn with_gmsts(mut self, gmsts: HashMap<u32, GmstRecord>) -> Self {
        self.gmst_by_name.clear();
        for rec in gmsts.values() {
            if !rec.edid.is_empty() {
                self.gmst_by_name
                    .insert(rec.edid.to_ascii_lowercase(), rec.value.clone());
            }
        }
        self.gmsts = gmsts;
        self
    }

    pub fn with_perks(mut self, perks: HashMap<u32, PerkRecord>) -> Self {
        self.perks = perks;
        self
    }

    pub fn with_enchantments(mut self, enchantments: HashMap<u32, EnchRecord>) -> Self {
        self.enchantments = enchantments;
        self
    }

    pub fn with_projectiles(mut self, projectiles: HashMap<u32, ProjRecord>) -> Self {
        self.projectiles = projectiles;
        self
    }

    pub fn with_explosions(mut self, explosions: HashMap<u32, ExplRecord>) -> Self {
        self.explosions = explosions;
        self
    }

    pub fn with_body_part_datas(mut self, body_part_datas: HashMap<u32, BptdRecord>) -> Self {
        self.body_part_datas = body_part_datas;
        self
    }

    pub fn with_combat_styles(mut self, combat_styles: HashMap<u32, CstyRecord>) -> Self {
        self.combat_styles = combat_styles;
        self
    }

    pub fn with_recipe_categories(mut self, recipe_categories: HashMap<u32, RcctRecord>) -> Self {
        self.recipe_categories = recipe_categories;
        self
    }

    pub fn with_recipes(mut self, recipes: HashMap<u32, RcpeRecord>) -> Self {
        self.recipes = recipes;
        self
    }

    pub fn with_item_mods(mut self, item_mods: HashMap<u32, ImodRecord>) -> Self {
        self.item_mods = item_mods;
        self
    }

    pub fn with_ammo_effects(mut self, ammo_effects: HashMap<u32, AmmoEffectRecord>) -> Self {
        self.ammo_effects = ammo_effects;
        self
    }

    pub fn with_faction_records(mut self, faction_records: HashMap<u32, FactionRecord>) -> Self {
        self.faction_records = faction_records;
        self
    }

    pub fn with_casinos(mut self, casinos: HashMap<u32, CsnoRecord>) -> Self {
        self.casinos = casinos;
        self
    }

    pub fn with_caravan_cards(mut self, caravan_cards: HashMap<u32, CcrdRecord>) -> Self {
        self.caravan_cards = caravan_cards;
        self
    }

    pub fn with_caravan_decks(mut self, caravan_decks: HashMap<u32, CdckRecord>) -> Self {
        self.caravan_decks = caravan_decks;
        self
    }

    pub fn with_currencies(mut self, currencies: HashMap<u32, CmnyRecord>) -> Self {
        self.currencies = currencies;
        self
    }

    pub fn find_casino_by_edid(&self, edid: &str) -> Option<&CsnoRecord> {
        self.casinos
            .values()
            .find(|c| c.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_caravan_deck_by_edid(&self, edid: &str) -> Option<&CdckRecord> {
        self.caravan_decks
            .values()
            .find(|d| d.edid.eq_ignore_ascii_case(edid))
    }

    pub fn casinos_sorted(&self) -> Vec<&CsnoRecord> {
        let mut out: Vec<&CsnoRecord> = self.casinos.values().collect();
        out.sort_unstable_by_key(|c| (c.max_winnings, c.form_id));
        out
    }

    pub fn with_weathers(mut self, weathers: HashMap<u32, WthrRecord>) -> Self {
        self.weathers = weathers;
        self
    }

    pub fn with_climates(mut self, climates: HashMap<u32, ClmtRecord>) -> Self {
        self.climates = climates;
        self
    }

    pub fn with_leveled_npcs(mut self, leveled_npcs: HashMap<u32, LeveledNpcRecord>) -> Self {
        self.leveled_npcs = leveled_npcs;
        self
    }

    /// Look up a `GMST` float value by case-insensitive EDID, falling back to `default`.
    pub fn gmst_float(&self, edid: &str, default: f32) -> f32 {
        match self.gmst_by_name.get(&edid.to_ascii_lowercase()) {
            Some(GmstValue::Float(v)) if v.is_finite() => *v,
            Some(GmstValue::Int(i)) => *i as f32,
            _ => default,
        }
    }

    /// Look up a `GMST` integer value by case-insensitive EDID, falling back to `default`.
    pub fn gmst_int(&self, edid: &str, default: i32) -> i32 {
        match self.gmst_by_name.get(&edid.to_ascii_lowercase()) {
            Some(GmstValue::Int(v)) => *v,
            Some(GmstValue::Float(f)) if f.is_finite() => f.round() as i32,
            _ => default,
        }
    }

    /// Look up a `GMST` localized string by case-insensitive EDID.
    pub fn gmst_str(&self, edid: &str) -> Option<&str> {
        match self.gmst_by_name.get(&edid.to_ascii_lowercase()) {
            Some(GmstValue::Str(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn find_perk_by_edid(&self, edid: &str) -> Option<&PerkRecord> {
        self.perks
            .values()
            .find(|p| p.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_weather_by_edid(&self, edid: &str) -> Option<&WthrRecord> {
        self.weathers
            .values()
            .find(|w| w.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_climate_by_edid(&self, edid: &str) -> Option<&ClmtRecord> {
        self.climates
            .values()
            .find(|c| c.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_bptd_by_edid(&self, edid: &str) -> Option<&BptdRecord> {
        self.body_part_datas
            .values()
            .find(|b| b.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_recipe_category_by_edid(&self, edid: &str) -> Option<&RcctRecord> {
        self.recipe_categories
            .values()
            .find(|r| r.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_recipe_by_edid(&self, edid: &str) -> Option<&RcpeRecord> {
        self.recipes
            .values()
            .find(|r| r.edid.eq_ignore_ascii_case(edid))
    }

    /// Resolve a possibly leveled NPC (`LVLN`) FormID dynamically against `player_level`!
    /// Honors `LVLF` bit `0x01` (calculate from all levels `<= player_level`) vs highest eligible tier,
    /// using deterministic `seed` selection and following nested `LVLN` lists up to `depth` hops.
    pub fn resolve_leveled_npc(
        &self,
        id: u32,
        player_level: u32,
        seed: u32,
        depth: u8,
    ) -> Option<u32> {
        if self.npcs.contains_key(&id) {
            return Some(id);
        }
        if depth == 0 {
            return None;
        }
        let lvln = self.leveled_npcs.get(&id)?;
        if lvln.entries.is_empty() {
            return None;
        }
        let plvl = player_level.clamp(1, u16::MAX as u32) as u16;
        let all_le = (lvln.flags & 0x01) != 0;
        let mut eligible: Vec<u32> = Vec::new();
        if all_le {
            for e in &lvln.entries {
                if e.level <= plvl {
                    eligible.push(e.npc_id);
                }
            }
        } else {
            let best_lvl = lvln
                .entries
                .iter()
                .filter(|e| e.level <= plvl)
                .map(|e| e.level)
                .max();
            if let Some(bl) = best_lvl {
                for e in &lvln.entries {
                    if e.level == bl {
                        eligible.push(e.npc_id);
                    }
                }
            }
        }
        if eligible.is_empty() {
            // Fall back to lowest-level entry when player is below all listed thresholds
            let min_lvl = lvln.entries.iter().map(|e| e.level).min().unwrap_or(1);
            for e in &lvln.entries {
                if e.level == min_lvl {
                    eligible.push(e.npc_id);
                }
            }
        }
        if eligible.is_empty() {
            return None;
        }
        let start = (seed as usize) % eligible.len();
        for off in 0..eligible.len() {
            let cand = eligible[(start + off) % eligible.len()];
            if let Some(resolved) =
                self.resolve_leveled_npc(cand, player_level, seed.wrapping_mul(31).wrapping_add(7), depth - 1)
            {
                return Some(resolved);
            }
        }
        None
    }

    /// INAM is controlled by ACBS Use Traits, not Use Inventory. Select leveled
    /// templates using the same reference seed as actor construction. Missing
    /// links, cycles and invalid non-list INAMs cannot generate items.
    pub fn actor_death_item(&self, base: u32, level: u32, reference: u32) -> Option<u32> {
        let mut current = base;
        for step in 0u32..8 {
            // NPC assembly seeds its first TPLT lookup at step zero as well.
            let seed = reference ^ step.saturating_sub(1);
            let (id, flags, template) = if let Some(id) = self.resolve_leveled_npc(current, level, seed, 4) {
                let npc = self.npcs.get(&id)?;
                (id, npc.stats.template_flags, npc.template_id)
            } else {
                // An unresolved placed LVLC uses its level. A CREA's TPLT
                // follows the same nested list order as resolve_creature.
                let id = if step == 0 {
                    self.resolve_leveled_creature_for_level(current, level, reference, 4)?
                } else {
                    self.resolve_leveled_creature(current, 4)?
                };
                let creature = self.creatures.get(&id)?;
                (id, creature.stats.template_flags, creature.template_id)
            };
            if let Some(parent) = template.filter(|_| flags & TPLT_USE_TRAITS != 0) {
                current = parent;
                continue;
            }
            return self.actor_death_items.get(&id).copied().filter(|list| self.leveled_items.contains_key(list));
        }
        None
    }

    /// Resolve an actor's `CSTY` Combat Style record, following up to 3 `TPLT` hops.
    pub fn resolve_actor_combat_style(&self, base_id: u32, is_creature: bool) -> Option<&CstyRecord> {
        let mut cur = base_id;
        for _ in 0..4 {
            if is_creature {
                let c = self.creatures.get(&cur)?;
                if let Some(cid) = c.combat_style_id {
                    if let Some(cs) = self.combat_styles.get(&cid) {
                        return Some(cs);
                    }
                }
                cur = c.template_id?;
            } else {
                let n = self.npcs.get(&cur)?;
                if let Some(cid) = n.combat_style_id {
                    if let Some(cs) = self.combat_styles.get(&cid) {
                        return Some(cs);
                    }
                }
                cur = n.template_id?;
            }
        }
        None
    }

    /// Resolve an actor's `BPTD` Body Part Data record (creatures via `CREA::PNAM`, humanoids via `DefaultBodyPartData`).
    pub fn resolve_actor_bptd(&self, base_id: u32, is_creature: bool) -> Option<&BptdRecord> {
        if is_creature {
            let mut cur = base_id;
            for _ in 0..4 {
                if let Some(c) = self.creatures.get(&cur) {
                    if let Some(bid) = c.body_part_data_id {
                        if let Some(bp) = self.body_part_datas.get(&bid) {
                            return Some(bp);
                        }
                    }
                    match c.template_id {
                        Some(t) => cur = t,
                        None => break,
                    }
                } else {
                    break;
                }
            }
        }
        self.body_part_datas
            .get(&0x0000_001d)
            .or_else(|| self.find_bptd_by_edid("DefaultBodyPartData"))
    }

    pub fn with_door_portals(mut self, door_portals: Vec<DoorPortalRecord>) -> Self {
        self.door_portals = door_portals;
        self
    }

    pub fn with_persistent_actors(
        mut self,
        persistent_actors: HashMap<u32, PersistentActorMeta>,
    ) -> Self {
        self.persistent_actors = persistent_actors;
        self
    }

    pub fn with_persistent_positions(mut self, persistent_positions: HashMap<u32, [f32; 3]>) -> Self {
        self.persistent_positions = persistent_positions;
        self
    }

    pub fn with_map_markers(mut self, map_markers: Vec<MapMarkerRecord>) -> Self {
        self.map_markers = map_markers;
        self
    }

    pub fn with_merchant_containers(mut self, merchant_containers: HashMap<u32, (u32, u32)>) -> Self {
        self.merchant_containers = merchant_containers;
        self
    }

    pub fn with_enable_parents(mut self, enable_parents: HashMap<u32, (u32, bool)>) -> Self {
        self.enable_parents = enable_parents;
        self
    }

    pub fn with_initially_disabled_refs(mut self, initially_disabled_refs: HashSet<u32>) -> Self {
        self.initially_disabled_refs = initially_disabled_refs;
        self
    }

    pub fn with_regions(mut self, regions: HashMap<u32, RegnRecord>) -> Self {
        self.regions = regions;
        self
    }

    pub fn with_navmesh_info(mut self, navmesh_info: Option<NaviRecord>) -> Self {
        self.navmesh_info = navmesh_info;
        self
    }

    pub fn with_lighting_templates(mut self, lighting_templates: HashMap<u32, LgtmRecord>) -> Self {
        self.lighting_templates = lighting_templates;
        self
    }

    pub fn with_waters(mut self, waters: HashMap<u32, WatrRecord>) -> Self {
        self.waters = waters;
        self
    }

    pub fn with_placeable_waters(mut self, placeable_waters: HashMap<u32, PwatRecord>) -> Self {
        self.placeable_waters = placeable_waters;
        self
    }

    pub fn with_challenges(mut self, challenges: HashMap<u32, ChalRecord>) -> Self {
        self.challenges = challenges;
        self
    }

    pub fn with_notes(mut self, notes: HashMap<u32, NoteRecord>) -> Self {
        self.notes = notes;
        self
    }

    pub fn with_chips(mut self, chips: HashMap<u32, ChipRecord>) -> Self {
        self.chips = chips;
        self
    }

    pub fn with_classes(mut self, classes: HashMap<u32, ClasRecord>) -> Self {
        self.classes = classes;
        self
    }

    pub fn with_actor_value_infos(mut self, actor_value_infos: HashMap<u32, AvifRecord>) -> Self {
        self.actor_value_infos = actor_value_infos;
        self
    }

    pub fn with_menu_icons(mut self, menu_icons: HashMap<u32, MicnRecord>) -> Self {
        self.menu_icons = menu_icons;
        self
    }

    pub fn with_impacts(mut self, impacts: HashMap<u32, IpctRecord>) -> Self {
        self.impacts = impacts;
        self
    }

    pub fn with_impact_data_sets(mut self, impact_data_sets: HashMap<u32, IpdsRecord>) -> Self {
        self.impact_data_sets = impact_data_sets;
        self
    }

    pub fn with_ragdolls(mut self, ragdolls: HashMap<u32, RgdlRecord>) -> Self {
        self.ragdolls = ragdolls;
        self
    }

    pub fn with_idle_markers(mut self, idle_markers: HashMap<u32, IdleMarkerRecord>) -> Self {
        self.idle_markers = idle_markers;
        self
    }

    pub fn with_talking_activators(mut self, talking_activators: HashMap<u32, TactRecord>) -> Self {
        self.talking_activators = talking_activators;
        self
    }

    pub fn with_radio_transmitters(mut self, radio_transmitters: Vec<RadioTransmitter>) -> Self {
        self.radio_transmitters = radio_transmitters;
        self
    }

    /// Resolve whether `ref_id` is enabled by walking up its `XESP` enable-parent chain
    /// (cycle-safe, max depth 16). Children with an `XESP` parent are strictly governed by their
    /// root parent (`parent_enabled ^ opposite`); explicit overrides apply to the root reference.
    pub fn is_ref_enabled_with_overrides(
        &self,
        ref_id: u32,
        enabled_refs: &HashSet<u32>,
        disabled_refs: &HashSet<u32>,
    ) -> bool {
        if ref_id == 0 {
            return true;
        }
        const MAX_DEPTH: usize = 16;
        let mut visited = [0u32; MAX_DEPTH + 1];
        let mut visited_len = 0usize;
        let mut cur = ref_id;
        let mut flip = false;
        for _ in 0..MAX_DEPTH {
            if visited[..visited_len].contains(&cur) {
                return !flip;
            }
            visited[visited_len] = cur;
            visited_len += 1;
            if let Some(&(parent_id, opposite)) = self.enable_parents.get(&cur) {
                if parent_id == 0 || parent_id == cur {
                    break;
                }
                flip ^= opposite;
                cur = parent_id;
            } else {
                break;
            }
        }
        let root_enabled = if enabled_refs.contains(&cur) {
            true
        } else if disabled_refs.contains(&cur) {
            false
        } else {
            !self.initially_disabled_refs.contains(&cur)
        };
        root_enabled ^ flip
    }

    /// Resolve whether `ref_id` is enabled at fresh-game startup (no runtime overrides).
    pub fn is_ref_initially_enabled(&self, ref_id: u32) -> bool {
        if ref_id == 0 {
            return true;
        }
        const MAX_DEPTH: usize = 16;
        let mut visited = [0u32; MAX_DEPTH + 1];
        let mut visited_len = 0usize;
        let mut cur = ref_id;
        let mut flip = false;
        for _ in 0..MAX_DEPTH {
            if visited[..visited_len].contains(&cur) {
                return !flip;
            }
            visited[visited_len] = cur;
            visited_len += 1;
            if let Some(&(parent_id, opposite)) = self.enable_parents.get(&cur) {
                if parent_id == 0 || parent_id == cur {
                    break;
                }
                flip ^= opposite;
                cur = parent_id;
            } else {
                break;
            }
        }
        (!self.initially_disabled_refs.contains(&cur)) ^ flip
    }

    /// Analyze the full `XESP` enable-parent graph (counts, max chain depth, and cycle detection).
    pub fn analyze_xesp_chains(&self) -> XespAuditStats {
        let mut stats = XespAuditStats {
            total_links: self.enable_parents.len(),
            opposite_links: self.enable_parents.values().filter(|&&(_, opp)| opp).count(),
            initially_disabled_count: self.initially_disabled_refs.len(),
            ..XespAuditStats::default()
        };
        let mut reported_cycle_nodes: HashSet<u32> = HashSet::new();
        let mut path: Vec<u32> = Vec::with_capacity(16);
        let mut keys: Vec<u32> = self.enable_parents.keys().copied().collect();
        keys.sort_unstable();
        for start in keys {
            path.clear();
            let mut cur = start;
            let mut depth = 0usize;
            while let Some(&(parent, _)) = self.enable_parents.get(&cur) {
                if parent == 0 {
                    break;
                }
                if parent == cur {
                    if reported_cycle_nodes.insert(cur) {
                        stats.cycle_count += 1;
                        if stats.sample_cycles.len() < 16 {
                            stats.sample_cycles.push(cur);
                        }
                    }
                    break;
                }
                if let Some(cycle_start) = path.iter().position(|&x| x == cur) {
                    if let Some(&min_id) = path[cycle_start..].iter().min() {
                        if reported_cycle_nodes.insert(min_id) {
                            stats.cycle_count += 1;
                            if stats.sample_cycles.len() < 16 {
                                stats.sample_cycles.push(min_id);
                            }
                        }
                    }
                    break;
                }
                path.push(cur);
                depth += 1;
                if depth > 64 {
                    break;
                }
                cur = parent;
            }
            if depth > stats.max_depth {
                stats.max_depth = depth;
            }
        }
        stats
    }

    /// Return all parsed `MapMarkerRecord`s belonging to `world_edid` (case-insensitive).
    pub fn map_markers_in_world<'a>(
        &'a self,
        world_edid: &'a str,
    ) -> impl Iterator<Item = &'a MapMarkerRecord> {
        self.map_markers
            .iter()
            .filter(move |m| m.world_edid.eq_ignore_ascii_case(world_edid))
    }

    /// Return all parsed `MapMarkerRecord`s across every worldspace in this ESM.
    #[inline]
    pub fn all_map_markers(&self) -> &[MapMarkerRecord] {
        &self.map_markers
    }

    /// Look up a `MapMarkerRecord` by its reference FormID.
    pub fn find_map_marker_by_id(&self, form_id: u32) -> Option<&MapMarkerRecord> {
        self.map_markers.iter().find(|m| m.form_id == form_id)
    }

    /// Look up a `MapMarkerRecord` by exact EDID or localized `FULL` name (case-insensitive).
    pub fn find_map_marker_by_edid_or_name(&self, query: &str) -> Option<&MapMarkerRecord> {
        self.map_markers.iter().find(|m| {
            (!m.edid.is_empty() && m.edid.eq_ignore_ascii_case(query))
                || (!m.full_name.is_empty() && m.full_name.eq_ignore_ascii_case(query))
        })
    }

    pub fn find_imad_by_edid(&self, edid: &str) -> Option<&ImadRecord> {
        self.imads
            .values()
            .find(|r| r.edid.eq_ignore_ascii_case(edid))
    }

    /// Look up a `CELL`'s `XCMO` Music Type FormID by cell FormID (searching interiors & worlds).
    pub fn cell_music_type_id(&self, cell_form_id: u32) -> Option<u32> {
        if let Some(c) = self.interior_cells.iter().find(|c| c.form_id == cell_form_id) {
            return c.music_type_id;
        }
        for w in &self.worlds {
            if let Some(c) = w.cells.iter().find(|c| c.form_id == cell_form_id) {
                return c.music_type_id;
            }
        }
        None
    }

    /// Look up a `CELL`'s `XCMO` Music Type FormID by EDID (case-insensitive).
    pub fn cell_music_type_by_edid(&self, edid: &str) -> Option<u32> {
        if let Some(c) = self
            .interior_cells
            .iter()
            .find(|c| !c.edid.is_empty() && c.edid.eq_ignore_ascii_case(edid))
        {
            return c.music_type_id;
        }
        for w in &self.worlds {
            if let Some(c) = w
                .cells
                .iter()
                .find(|c| !c.edid.is_empty() && c.edid.eq_ignore_ascii_case(edid))
            {
                return c.music_type_id;
            }
        }
        None
    }

    /// Look up a worldspace's resolved `ZNAM` Music Type FormID by world EDID (case-insensitive),
    /// inheriting from `WNAM` parent worldspaces when unset.
    pub fn world_music_type_id(&self, world_edid: &str) -> Option<u32> {
        let world = self.find_world(world_edid)?;
        self.resolve_world_music(world)
    }

    pub fn find_idle_by_edid(&self, edid: &str) -> Option<&IdleRecord> {
        self.idles
            .values()
            .find(|r| r.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_musc_by_edid(&self, edid: &str) -> Option<&MuscRecord> {
        self.musics
            .values()
            .find(|r| r.edid.eq_ignore_ascii_case(edid))
    }

    /// Return all `QUST` records marked **Start Game Enabled** (`DATA[0] & 0x01`), sorted deterministically by FormID.
    pub fn start_game_enabled_quests(&self) -> Vec<&QuestRecord> {
        let mut out: Vec<&QuestRecord> = self
            .quests
            .values()
            .filter(|q| q.is_start_game_enabled())
            .collect();
        out.sort_by_key(|q| q.form_id);
        out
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
    /// `MISC`/`ALCH`/`TERM`/`FURN`/`NPC_`/`CREA`), following up to 3 `TPLT` template hops for actors.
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
            let Ok(mut file) = File::open(self.path()) else {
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

    /// Resolve ALL compatible concrete `AMMO` variant FormIDs accepted by `weap`'s `NAM0` (`AMMO` or `FLST`).
    pub fn resolve_weapon_ammo_variants(&self, weap: &WeaponRecord) -> Vec<u32> {
        let Some(id) = weap.ammo_id else {
            return Vec::new();
        };
        if self.ammos.contains_key(&id) {
            return vec![id];
        }
        let mut out = Vec::new();
        if let Some(flst) = self.form_lists.get(&id) {
            for &entry in &flst.entries {
                if self.ammos.contains_key(&entry) && !out.contains(&entry) {
                    out.push(entry);
                }
            }
        }
        out
    }

    pub fn find_imod_by_edid(&self, edid: &str) -> Option<&ImodRecord> {
        self.item_mods
            .values()
            .find(|m| m.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_amef_by_edid(&self, edid: &str) -> Option<&AmmoEffectRecord> {
        self.ammo_effects
            .values()
            .find(|a| a.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_faction_by_edid(&self, edid: &str) -> Option<u32> {
        self.factions
            .iter()
            .find(|(_, e)| e.eq_ignore_ascii_case(edid))
            .map(|(&fid, _)| fid)
    }

    /// Resolve a possibly leveled item (`LVLI`) FormID to a concrete inventory item FormID.
    pub fn resolve_leveled_item(&self, item_id: u32, depth: u8) -> Option<u32> {
        if self.weapons.contains_key(&item_id)
            || self.armors.contains_key(&item_id)
            || self.alchs.contains_key(&item_id)
            || self.ammos.contains_key(&item_id)
            || self.miscs.contains_key(&item_id)
            || self.ingredients.contains_key(&item_id)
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

    /// Resolve a possibly leveled item (`LVLI`) respecting an encounter-zone-clamped `level`!
    /// Selects the highest eligible tier `<= level` (or lowest available when below all thresholds).
    /// Milestone M12: roll `count` of `item_id` (concrete item or `LVLI`) into concrete stacks,
    /// honoring `LVLO` levels/counts, `LVLD` chance none and `LVLF` flags (`all levels <= PC`,
    /// `calculate for each item`, `use all`). `rng` is a caller-owned xorshift state.
    pub fn roll_leveled_items(
        &self,
        item_id: u32,
        count: u32,
        level: u32,
        rng: &mut u32,
        out: &mut Vec<(u32, u32)>,
    ) {
        self.roll_leveled_items_depth(item_id, count, level, rng, out, 6);
    }

    fn roll_leveled_items_depth(
        &self,
        item_id: u32,
        count: u32,
        level: u32,
        rng: &mut u32,
        out: &mut Vec<(u32, u32)>,
        depth: u8,
    ) {
        if count == 0 {
            return;
        }
        if self.weapons.contains_key(&item_id)
            || self.armors.contains_key(&item_id)
            || self.alchs.contains_key(&item_id)
            || self.ammos.contains_key(&item_id)
            || self.miscs.contains_key(&item_id)
            || self.ingredients.contains_key(&item_id)
            || self.base_objects.get(&item_id).is_some_and(|b| &b.sig == b"KEYM" || &b.sig == b"NOTE" || &b.sig == b"BOOK")
        {
            if let Some(e) = out.iter_mut().find(|(id, _)| *id == item_id) {
                e.1 = e.1.saturating_add(count);
            } else {
                out.push((item_id, count));
            }
            return;
        }
        if depth == 0 {
            return;
        }
        let Some(lvli) = self.leveled_items.get(&item_id) else {
            return;
        };
        if lvli.entries.is_empty() {
            return;
        }
        let next = |rng: &mut u32| -> u32 {
            let mut x = (*rng).max(1);
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *rng = x;
            x
        };
        let each = (lvli.flags & LVL_FLAG_EACH_ITEM) != 0;
        let (rolls, mult) = if each { (count, 1) } else { (1, count) };
        let plvl = level.clamp(1, u16::MAX as u32) as u16;
        let lvl_of = |i: usize| lvli.entry_levels.get(i).copied().unwrap_or(1);
        let cnt_of = |i: usize| lvli.entry_counts.get(i).copied().unwrap_or(1).max(1) as u32;
        let eligible: Vec<usize> = (0..lvli.entries.len()).filter(|&i| lvl_of(i) <= plvl).collect();
        let pool: Vec<usize> = if eligible.is_empty() {
            Vec::new()
        } else if (lvli.flags & (LVL_FLAG_ALL_LEVELS | LVL_FLAG_USE_ALL)) != 0 {
            eligible
        } else {
            let top = eligible.iter().map(|&i| lvl_of(i)).max().unwrap_or(1);
            eligible.into_iter().filter(|&i| lvl_of(i) == top).collect()
        };
        if pool.is_empty() {
            return;
        }
        for _ in 0..rolls.min(512) {
            if lvli.chance_none > 0 && (next(rng) % 100) < lvli.chance_none as u32 {
                continue;
            }
            if (lvli.flags & LVL_FLAG_USE_ALL) != 0 {
                for &i in &pool {
                    self.roll_leveled_items_depth(lvli.entries[i], cnt_of(i) * mult, level, rng, out, depth - 1);
                }
            } else {
                let i = pool[(next(rng) as usize) % pool.len()];
                self.roll_leveled_items_depth(lvli.entries[i], cnt_of(i) * mult, level, rng, out, depth - 1);
            }
        }
    }

    pub fn resolve_leveled_item_for_level(
        &self,
        item_id: u32,
        level: u32,
        seed: u32,
        depth: u8,
    ) -> Option<u32> {
        if self.weapons.contains_key(&item_id)
            || self.armors.contains_key(&item_id)
            || self.alchs.contains_key(&item_id)
            || self.ammos.contains_key(&item_id)
            || self.miscs.contains_key(&item_id)
            || self.ingredients.contains_key(&item_id)
        {
            return Some(item_id);
        }
        if depth == 0 {
            return None;
        }
        let lvli = self.leveled_items.get(&item_id)?;
        if lvli.entries.is_empty() {
            return None;
        }
        if lvli.entry_levels.len() != lvli.entries.len() {
            return self.resolve_leveled_item(item_id, depth);
        }
        let plvl = level.clamp(1, u16::MAX as u32) as u16;
        let best_lvl = lvli
            .entry_levels
            .iter()
            .copied()
            .filter(|&l| l <= plvl)
            .max()
            .unwrap_or_else(|| lvli.entry_levels.iter().copied().min().unwrap_or(1));
        let eligible: Vec<u32> = lvli
            .entries
            .iter()
            .zip(lvli.entry_levels.iter())
            .filter(|(_, &l)| l == best_lvl)
            .map(|(&id, _)| id)
            .collect();
        if eligible.is_empty() {
            return self.resolve_leveled_item(item_id, depth);
        }
        let start = (seed as usize) % eligible.len();
        for off in 0..eligible.len() {
            let cand = eligible[(start + off) % eligible.len()];
            if let Some(resolved) = self.resolve_leveled_item_for_level(
                cand,
                level,
                seed.wrapping_mul(31).wrapping_add(7),
                depth - 1,
            ) {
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

    /// Resolve a possibly leveled creature (`LVLC`) respecting an encounter-zone-clamped `level`!
    pub fn resolve_leveled_creature_for_level(
        &self,
        id: u32,
        level: u32,
        seed: u32,
        depth: u8,
    ) -> Option<u32> {
        if self.creatures.contains_key(&id) {
            return Some(id);
        }
        if depth == 0 {
            return None;
        }
        let lvlc = self.leveled_creatures.get(&id)?;
        if lvlc.entries.is_empty() {
            return None;
        }
        if lvlc.entry_levels.len() != lvlc.entries.len() {
            return self.resolve_leveled_creature(id, depth);
        }
        let plvl = level.clamp(1, u16::MAX as u32) as u16;
        let best_lvl = lvlc
            .entry_levels
            .iter()
            .copied()
            .filter(|&l| l <= plvl)
            .max()
            .unwrap_or_else(|| lvlc.entry_levels.iter().copied().min().unwrap_or(1));
        let eligible: Vec<u32> = lvlc
            .entries
            .iter()
            .zip(lvlc.entry_levels.iter())
            .filter(|(_, &l)| l == best_lvl)
            .map(|(&eid, _)| eid)
            .collect();
        if eligible.is_empty() {
            return self.resolve_leveled_creature(id, depth);
        }
        let start = (seed as usize) % eligible.len();
        for off in 0..eligible.len() {
            let cand = eligible[(start + off) % eligible.len()];
            if let Some(resolved) = self.resolve_leveled_creature_for_level(
                cand,
                level,
                seed.wrapping_mul(31).wrapping_add(7),
                depth - 1,
            ) {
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
        if let Some(im) = self.item_mods.get(&form_id) {
            return if !im.full_name.is_empty() {
                im.full_name.clone()
            } else {
                im.edid.clone()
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
        self.item_weight_for_mode(form_id, false)
    }

    /// Item carry weight in pounds; in Hardcore Mode (`is_hardcore == true`), `AMMO` carries its real `DAT2.weight`.
    pub fn item_weight_for_mode(&self, form_id: u32, is_hardcore: bool) -> f32 {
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
        if let Some(im) = self.item_mods.get(&form_id) {
            return im.weight;
        }
        if is_hardcore {
            if let Some(am) = self.ammos.get(&form_id) {
                return am.weight.max(0.0);
            }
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
        if let Some(im) = self.item_mods.get(&form_id) {
            return im.value;
        }
        0
    }

    /// Resolve a `TXST` FormID into its normalized VFS texture path (`textures\...`).
    pub fn resolve_txst_diffuse(&self, txst_id: u32) -> Option<String> {
        let txst = self.texture_sets.get(&txst_id)?;
        let raw = txst.diffuse.as_deref()?;
        Some(ensure_textures_prefix(raw))
    }

    /// Resolve a `TXST` FormID into normalized VFS paths `(diffuse, normal, glow, env_mask)`.
    pub fn resolve_txst_maps(
        &self,
        txst_id: u32,
    ) -> Option<(Option<String>, Option<String>, Option<String>, Option<String>)> {
        let txst = self.texture_sets.get(&txst_id)?;
        Some((
            txst.diffuse.as_deref().map(ensure_textures_prefix),
            txst.normal_map.as_deref().map(ensure_textures_prefix),
            txst.glow_map.as_deref().map(ensure_textures_prefix),
            txst.env_mask.as_deref().map(ensure_textures_prefix),
        ))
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

    /// Resolve a `LTEX` FormID into its normalized VFS normal-map path (`textures\..._n.dds`).
    pub fn resolve_ltex_normal(&self, ltex_id: u32) -> Option<String> {
        let ltex = self.land_textures.get(&ltex_id)?;
        let txst_id = ltex.txst_id?;
        let txst = self.texture_sets.get(&txst_id)?;
        txst.normal_map.as_deref().map(ensure_textures_prefix)
    }

    pub fn find_world(&self, edid: &str) -> Option<&WorldMeta> {
        self.worlds
            .iter()
            .find(|w| w.edid.eq_ignore_ascii_case(edid))
    }

    pub fn find_world_by_id(&self, form_id: u32) -> Option<&WorldMeta> {
        if form_id == 0 {
            return None;
        }
        self.worlds.iter().find(|w| w.form_id == form_id)
    }

    /// Return the direct `WNAM` parent worldspace of `world`, if any (guarding against self-parenting).
    pub fn parent_world(&self, world: &WorldMeta) -> Option<&WorldMeta> {
        let pid = world.parent_world_id?;
        if pid == 0 || pid == world.form_id {
            return None;
        }
        self.find_world_by_id(pid)
    }

    /// Generically resolve the primary/default worldspace in this ESM: the largest populated
    /// playable root worldspace (e.g. `WastelandNV` in FNV, `Tamriel` in Oblivion, `Wasteland` in FO3),
    /// with zero hardcoded worldspace names.
    pub fn default_world(&self) -> Option<&WorldMeta> {
        let rank = |w: &WorldMeta| -> (bool, bool, usize, usize, std::cmp::Reverse<u32>) {
            (
                w.is_playable_worldspace(),
                w.parent_world_id.is_none(),
                w.populated_cell_count(),
                w.cells.len(),
                std::cmp::Reverse(w.form_id),
            )
        };
        self.worlds.iter().max_by_key(|w| rank(w))
    }

    /// Return the canonical EDID of [`Self::default_world`], or `""` when the ESM has no worldspaces.
    #[inline]
    pub fn default_world_edid(&self) -> &str {
        self.default_world().map(|w| w.edid.as_str()).unwrap_or("")
    }

    /// Return all playable non-test worldspaces sorted deterministically (primary root world first,
    /// then descending populated cell count, then FormID).
    pub fn playable_worlds(&self) -> Vec<&WorldMeta> {
        let mut out: Vec<&WorldMeta> = self
            .worlds
            .iter()
            .filter(|w| w.is_playable_worldspace())
            .collect();
        out.sort_by(|a, b| {
            let ka = (
                b.parent_world_id.is_none(),
                b.populated_cell_count(),
                b.cells.len(),
                a.form_id,
            );
            let kb = (
                a.parent_world_id.is_none(),
                a.populated_cell_count(),
                a.cells.len(),
                b.form_id,
            );
            ka.cmp(&kb)
        });
        out
    }

    /// Resolve the owning `WorldMeta` for any exterior `CELL` FormID or `WRLD` FormID.
    pub fn world_for_cell_id(&self, cell_or_world_id: u32) -> Option<&WorldMeta> {
        if cell_or_world_id == 0 {
            return None;
        }
        self.worlds.iter().find(|w| {
            w.form_id == cell_or_world_id
                || w.cells.iter().any(|c| c.form_id == cell_or_world_id)
        })
    }

    /// Resolve effective `CLMT` climate FormID for `world`, following `WNAM` when `PNAM & USE_CLIMATE`
    /// is set or when `climate_id` is absent.
    pub fn resolve_world_climate(&self, world: &WorldMeta) -> Option<u32> {
        let mut cur = world;
        for _ in 0..8 {
            if !cur.use_parent_flag(WORLD_PNAM_USE_CLIMATE) {
                if let Some(cid) = cur.climate_id {
                    return Some(cid);
                }
            }
            match self.parent_world(cur) {
                Some(p) => cur = p,
                None => return cur.climate_id,
            }
        }
        cur.climate_id
    }

    /// Resolve effective `MUSC` music type FormID for `world`, falling back up `WNAM` when unset.
    pub fn resolve_world_music(&self, world: &WorldMeta) -> Option<u32> {
        let mut cur = world;
        for _ in 0..8 {
            if let Some(mid) = cur.music_type_id {
                return Some(mid);
            }
            match self.parent_world(cur) {
                Some(p) => cur = p,
                None => return None,
            }
        }
        cur.music_type_id
    }

    /// Resolve effective `IMGS` image space FormID for `world`, following `WNAM` when
    /// `PNAM & USE_IMAGE_SPACE` is set or when `image_space_id` is absent.
    pub fn resolve_world_image_space(&self, world: &WorldMeta) -> Option<u32> {
        let mut cur = world;
        for _ in 0..8 {
            if !cur.use_parent_flag(WORLD_PNAM_USE_IMAGE_SPACE) {
                if let Some(iid) = cur.image_space_id {
                    return Some(iid);
                }
            }
            match self.parent_world(cur) {
                Some(p) => cur = p,
                None => return cur.image_space_id,
            }
        }
        cur.image_space_id
    }

    /// Resolve effective `WATR` water FormID for `world`, following `WNAM` when
    /// `PNAM & USE_WATER` is set or when `water_id` is absent.
    pub fn resolve_world_water(&self, world: &WorldMeta) -> Option<u32> {
        let mut cur = world;
        for _ in 0..8 {
            if !cur.use_parent_flag(WORLD_PNAM_USE_WATER) {
                if let Some(wid) = cur.water_id {
                    return Some(wid);
                }
            }
            match self.parent_world(cur) {
                Some(p) => cur = p,
                None => return cur.water_id,
            }
        }
        cur.water_id
    }

    /// Resolve effective default water height (`WRLD::DNAM[4..8]`) for `world`, following `WNAM`
    /// when `PNAM & WORLD_PNAM_USE_WATER` is set or when `default_water_height` is absent.
    pub fn resolve_world_default_water_height(&self, world: &WorldMeta) -> Option<f32> {
        let mut cur = world;
        for _ in 0..8 {
            if !cur.use_parent_flag(WORLD_PNAM_USE_WATER) {
                if let Some(h) = cur.default_water_height {
                    return Some(h);
                }
            }
            match self.parent_world(cur) {
                Some(p) => cur = p,
                None => return cur.default_water_height,
            }
        }
        cur.default_water_height
    }

    /// Resolve effective water height for `cell`: explicit finite `XCLW` when `HasWater` (`0x02`)
    /// is set, else for exterior cells with `HasWater` and sentinel `XCLW`, falls back to
    /// `WRLD::DNAM` default water height (returns `None` on legacy v13–v20 packs without `DNAM`).
    pub fn resolve_cell_water_height(
        &self,
        cell: &CellMeta,
        world: Option<&WorldMeta>,
    ) -> Option<f32> {
        if let Some(h) = cell.water_height {
            return Some(h);
        }
        if (cell.flags & 0x02) != 0 && !cell.is_interior {
            let w = world.or_else(|| {
                cell.world_form_id
                    .and_then(|wid| self.worlds.iter().find(|wm| wm.form_id == wid))
            })?;
            return self.resolve_world_default_water_height(w);
        }
        None
    }

    /// Resolve effective `WATR` FormID for `cell` (`CELL::XCWT` -> `WRLD::resolve_world_water`).
    pub fn resolve_cell_water_id(
        &self,
        cell: &CellMeta,
        world: Option<&WorldMeta>,
    ) -> Option<u32> {
        if let Some(wid) = cell.water_id {
            return Some(wid);
        }
        let w = world.or_else(|| {
            cell.world_form_id
                .and_then(|id| self.worlds.iter().find(|wm| wm.form_id == id))
        })?;
        self.resolve_world_water(w)
    }

    /// Resolve effective `CellLighting` for `cell` by merging `LTMP` (`LGTM`) template fields
    /// selected by `LNAM` (`LNAM_INHERIT_*`) onto `cell.lighting`.
    pub fn resolve_cell_lighting(&self, cell: &CellMeta) -> CellLighting {
        let mut out = cell.lighting.unwrap_or_default();
        let flags = cell.inherit_flags;
        if flags == 0 {
            return out;
        }
        let Some(tmpl) = cell
            .lighting_template_id
            .and_then(|id| self.lighting_templates.get(&id))
        else {
            return out;
        };
        let t = tmpl.lighting;
        if (flags & LNAM_INHERIT_AMBIENT) != 0 {
            out.ambient = t.ambient;
        }
        if (flags & LNAM_INHERIT_DIRECTIONAL) != 0 {
            out.directional = t.directional;
        }
        if (flags & LNAM_INHERIT_FOG_COLOR) != 0 {
            out.fog_color = t.fog_color;
        }
        if (flags & LNAM_INHERIT_FOG_NEAR) != 0 {
            out.fog_near = t.fog_near;
        }
        if (flags & LNAM_INHERIT_FOG_FAR) != 0 {
            out.fog_far = t.fog_far;
        }
        if (flags & LNAM_INHERIT_DIR_ROT) != 0 {
            out.dir_rot_xy = t.dir_rot_xy;
            out.dir_rot_z = t.dir_rot_z;
        }
        if (flags & LNAM_INHERIT_DIR_FADE) != 0 {
            out.dir_fade = t.dir_fade;
        }
        if (flags & LNAM_INHERIT_FOG_CLIP_DIST) != 0 {
            out.fog_clip_dist = t.fog_clip_dist;
        }
        if (flags & LNAM_INHERIT_FOG_POWER) != 0 {
            out.fog_power = t.fog_power;
        }
        out
    }

    /// Return all `REGN` regions from `cell_regions` (`CELL::XCLR`) covering `(x, y)` in `world_id`
    /// (tested via 2D ray-casting against `RPLD` polygons when present), sorted descending by priority.
    pub fn regions_at(
        &self,
        world_id: u32,
        cell_regions: &[u32],
        x: f32,
        y: f32,
    ) -> Vec<&RegnRecord> {
        let mut out: Vec<&RegnRecord> = Vec::new();
        for &rid in cell_regions {
            if out.iter().any(|r| r.form_id == rid) {
                continue;
            }
            let Some(regn) = self.regions.get(&rid) else {
                continue;
            };
            if world_id != 0 {
                if let Some(rw) = regn.world_id {
                    if rw != world_id {
                        continue;
                    }
                }
            }
            let hits = if regn.areas.is_empty() {
                true
            } else {
                regn.areas
                    .iter()
                    .any(|a| point_in_polygon_2d(x, y, &a.vertices))
            };
            if hits {
                out.push(regn);
            }
        }
        out.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.form_id.cmp(&b.form_id)));
        out
    }

    /// Convenience helper resolving `REGN` regions at exterior worldspace coordinate `(x, y)`.
    pub fn regions_at_world_pos(&self, world_id: u32, x: f32, y: f32) -> Vec<&RegnRecord> {
        let Some(world) = self.worlds.iter().find(|w| w.form_id == world_id) else {
            return Vec::new();
        };
        let gx = (x / 4096.0).floor() as i32;
        let gy = (y / 4096.0).floor() as i32;
        let Some(&idx) = world.grid_index.get(&(gx, gy)) else {
            return Vec::new();
        };
        self.regions_at(world_id, &world.cells[idx].region_ids, x, y)
    }

    /// Look up the `CLAS` record attached to an `NPC_` (`CNAM`).
    pub fn npc_class(&self, npc_form_id: u32) -> Option<&ClasRecord> {
        let cid = self.npcs.get(&npc_form_id)?.class_id?;
        self.classes.get(&cid)
    }

    /// Look up an `AVIF` Actor Value Info record by FormID.
    pub fn actor_value_info(&self, form_id: u32) -> Option<&AvifRecord> {
        self.actor_value_infos.get(&form_id)
    }

    /// Look up an `AVIF` Actor Value Info record by case-insensitive `EDID`.
    pub fn actor_value_info_by_edid(&self, edid: &str) -> Option<&AvifRecord> {
        self.actor_value_infos
            .values()
            .find(|a| a.edid.eq_ignore_ascii_case(edid))
    }

    /// Resolve a `MESG` record's `INAM` (`MICN`) icon texture path (`textures\...`).
    pub fn resolve_message_icon(&self, mesg: &MessageRecord) -> Option<&str> {
        let micn_id = mesg.icon_id?;
        let icon = self.menu_icons.get(&micn_id)?.icon.as_str();
        if icon.is_empty() { None } else { Some(icon) }
    }

    /// Resolve the `IPCT` Impact record for an `IPDS` Impact Data Set and `IMPACT_MAT_*` index (`0..=11`).
    pub fn resolve_impact(&self, ipds_id: u32, material_idx: usize) -> Option<&IpctRecord> {
        let ipds = self.impact_data_sets.get(&ipds_id)?;
        let ipct_id = ipds.impact_ids.get(material_idx).copied().flatten()?;
        self.impacts.get(&ipct_id)
    }

    /// Resolve a weapon's impact `SOUN` filename/prefix for `IMPACT_MAT_*` (`WEAP::INAM` -> `IPDS` -> `IPCT::SNAM`/`NAM1`).
    pub fn resolve_weapon_impact_sound(
        &self,
        weapon_id: u32,
        material_idx: usize,
    ) -> Option<&str> {
        let ipds_id = self.weapons.get(&weapon_id)?.impact_data_set_id?;
        let ipct = self.resolve_impact(ipds_id, material_idx)?;
        let sid = ipct.sound_id.or(ipct.sound2_id)?;
        let fname = self.sounds.get(&sid)?.filename.as_str();
        if fname.is_empty() { None } else { Some(fname) }
    }

    /// Look up the matching `RGDL` ragdoll record for an actor (`base_id` = `NPC_`/`CREA` FormID,
    /// `race_id` = optional `RACE` FormID). Checks direct `XNAM`, `TNAM` against `BPTD` (walking
    /// creature `TPLT`/`CSCR` for `PNAM`), direct `TNAM` match against `base_id`/`race_id`, and
    /// defaults humanoids to `DefaultBodyPartData` (`0x0000_001D`).
    pub fn ragdoll_for_actor(&self, base_id: u32, race_id: Option<u32>) -> Option<&RgdlRecord> {
        if let Some(r) = self.ragdolls.values().find(|r| r.actor_base_id == Some(base_id)) {
            return Some(r);
        }
        if let Some(r) = self
            .ragdolls
            .values()
            .find(|r| r.body_part_data_id == Some(base_id) || (race_id.is_some() && r.body_part_data_id == race_id))
        {
            return Some(r);
        }
        // Check creature BPTD (`PNAM`) across TPLT / CSCR chains.
        if let Some(start) = self.creatures.get(&base_id) {
            let mut cur_id = Some(start.form_id);
            let mut visited = [0u32; 8];
            let mut vlen = 0usize;
            while let Some(cid) = cur_id {
                if vlen >= visited.len() || visited[..vlen].contains(&cid) {
                    break;
                }
                visited[vlen] = cid;
                vlen += 1;
                let Some(c) = self.creatures.get(&cid) else { break };
                if let Some(r) = self.ragdolls.values().find(|r| r.actor_base_id == Some(cid)) {
                    return Some(r);
                }
                if let Some(bptd) = c.body_part_data_id {
                    if let Some(r) = self.ragdolls.values().find(|r| r.body_part_data_id == Some(bptd)) {
                        return Some(r);
                    }
                }
                cur_id = c.template_id.or(c.cscr);
            }
            // Fallback: match creature skeleton directory folder name against RGDL ANAM path.
            if let Some(skel) = start.skeleton_model.as_deref() {
                let norm = skel.to_ascii_lowercase().replace('/', "\\");
                if let Some(pos) = norm.rfind('\\') {
                    let dir = &norm[..pos];
                    if let Some(r) = self.ragdolls.values().find(|r| {
                        r.death_pose_path
                            .as_deref()
                            .is_some_and(|p| p.to_ascii_lowercase().replace('/', "\\").starts_with(dir))
                    }) {
                        return Some(r);
                    }
                }
            }
            return None;
        }
        // Humanoid NPC / RACE fallback: DefaultBodyPartData (0x1D) or NPCRagdoll.
        if self.npcs.contains_key(&base_id) || race_id.is_some() {
            const DEFAULT_BPTD: u32 = 0x0000_001D;
            return self
                .ragdolls
                .values()
                .find(|r| r.body_part_data_id == Some(DEFAULT_BPTD))
                .or_else(|| {
                    self.ragdolls
                        .values()
                        .find(|r| r.edid.eq_ignore_ascii_case("NPCRagdoll"))
                });
        }
        None
    }

    /// Walk a creature's `CSCR` (inherited animation template) chain (depth cap 8) to find the
    /// template supplying explicit `KFFZ` animations or skeleton directory fallback.
    pub fn resolve_creature_anim_template(&self, crea_id: u32) -> Option<&CreaRecord> {
        let mut cur_id = Some(crea_id);
        let mut visited = [0u32; 8];
        let mut vlen = 0usize;
        let mut last_with_skel: Option<&CreaRecord> = None;
        let mut first: Option<&CreaRecord> = None;
        while let Some(cid) = cur_id {
            if vlen >= visited.len() || visited[..vlen].contains(&cid) {
                break;
            }
            visited[vlen] = cid;
            vlen += 1;
            let Some(c) = self.creatures.get(&cid) else { break };
            if first.is_none() {
                first = Some(c);
            }
            if !c.kffz.is_empty() {
                return Some(c);
            }
            if c.skeleton_model.as_deref().is_some_and(|s| !s.is_empty()) {
                last_with_skel = Some(c);
            }
            cur_id = c.cscr.or(c.template_id);
        }
        last_with_skel.or(first)
    }

    /// Collect merged `KFFZ` `.kf` filenames for a creature across its `CSCR` / `TPLT` chain.
    pub fn resolve_creature_kffz(&self, crea_id: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut cur_id = Some(crea_id);
        let mut visited = [0u32; 8];
        let mut vlen = 0usize;
        while let Some(cid) = cur_id {
            if vlen >= visited.len() || visited[..vlen].contains(&cid) {
                break;
            }
            visited[vlen] = cid;
            vlen += 1;
            let Some(c) = self.creatures.get(&cid) else { break };
            for f in &c.kffz {
                let low = f.to_ascii_lowercase();
                if seen.insert(low) {
                    out.push(f.clone());
                }
            }
            cur_id = c.cscr.or(c.template_id);
        }
        out
    }

    /// Resolve a weapon's animation class prefix (`"h2h"`, `"1hm"`, `"2hm"`, `"1hp"`, `"2hr"`,
    /// `"2ha"`, `"2hh"`, `"2hl"`, `"1gt"`, `"1gm"`).
    pub fn weapon_anim_prefix(&self, weapon_id: u32) -> &'static str {
        self.weapons
            .get(&weapon_id)
            .map(WeaponRecord::anim_prefix)
            .unwrap_or("h2h")
    }

    /// Resolve a weapon's 1st-person viewmodel mesh path (`WEAP::WNAM` -> `STAT::MODL`),
    /// falling back to `WEAP::MODL`.
    pub fn resolve_weapon_first_person_model(&self, weapon_id: u32) -> Option<&str> {
        let weap = self.weapons.get(&weapon_id)?;
        if let Some(stat_id) = weap.first_person_model_id {
            if let Some(m) = self.base_objects.get(&stat_id).and_then(|b| b.model.as_deref()) {
                if !m.is_empty() {
                    return Some(m);
                }
            }
        }
        weap.model.as_deref()
    }

    /// Resolve the designated LOD source worldspace for `world` by walking `WNAM` while
    /// `PNAM & WORLD_PNAM_USE_LOD` (`0x02`) is set.
    pub fn resolve_world_lod_source<'a>(&'a self, world: &'a WorldMeta) -> &'a WorldMeta {
        let mut cur = world;
        for _ in 0..8 {
            if cur.use_parent_flag(WORLD_PNAM_USE_LOD) {
                if let Some(p) = self.parent_world(cur) {
                    cur = p;
                    continue;
                }
            }
            break;
        }
        cur
    }

    /// Resolve the nearest worldspace along the `WNAM` chain (starting from
    /// [`Self::resolve_world_lod_source`]) for which `has_lod` reports LOD data is present.
    pub fn resolve_world_lod_source_with<'a, F>(
        &'a self,
        world: &'a WorldMeta,
        mut has_lod: F,
    ) -> Option<&'a WorldMeta>
    where
        F: FnMut(&WorldMeta) -> bool,
    {
        let mut cur = self.resolve_world_lod_source(world);
        for _ in 0..8 {
            if has_lod(cur) {
                return Some(cur);
            }
            match self.parent_world(cur) {
                Some(p) => cur = p,
                None => return None,
            }
        }
        None
    }

    /// Walk `WNAM` parents while `PNAM & WORLD_PNAM_USE_MAP` (`0x04`) is set, applying each link's
    /// `ONAM` projection to `xy`, returning `(target_map_world, projected_xy)`.
    pub fn project_world_pos_to_map_parent<'a>(
        &'a self,
        world: &'a WorldMeta,
        mut xy: [f32; 2],
    ) -> (&'a WorldMeta, [f32; 2]) {
        let mut cur = world;
        for _ in 0..8 {
            if cur.use_parent_flag(WORLD_PNAM_USE_MAP) {
                if let Some(p) = self.parent_world(cur) {
                    xy = cur.project_to_parent_xy(xy);
                    cur = p;
                    continue;
                }
            }
            break;
        }
        (cur, xy)
    }

    /// Project `xy` from `world` up the `WNAM` chain until reaching `target_world_id` (inclusive).
    pub fn project_world_pos_to_ancestor(
        &self,
        world: &WorldMeta,
        target_world_id: u32,
        mut xy: [f32; 2],
    ) -> Option<[f32; 2]> {
        let mut cur = world;
        for _ in 0..8 {
            if cur.form_id == target_world_id {
                return Some(xy);
            }
            let p = self.parent_world(cur)?;
            xy = cur.project_to_parent_xy(xy);
            cur = p;
        }
        None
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

    /// Read a byte span from a specific plugin slot (`0` = base master `.esm`, `1..` = overlaid `.esm`/`.esp`).
    fn read_plugin_span(&self, plugin_idx: u8, offset: u64, len: u64) -> Result<Vec<u8>> {
        let idx = plugin_idx as usize;
        if let Some(Some(blob)) = self.plugin_memory_blobs.get(idx) {
            let start = offset as usize;
            let end = start
                .checked_add(len as usize)
                .ok_or_else(|| FormatError::InvalidData("plugin span offset overflow".into()))?;
            if end > blob.len() {
                return Err(FormatError::InvalidData(format!(
                    "plugin span 0x{offset:x}+0x{len:x} exceeds in-memory plugin slot {plugin_idx} ({} bytes)",
                    blob.len()
                )));
            }
            return Ok(blob[start..end].to_vec());
        }
        let path = self.plugin_paths.get(idx).ok_or_else(|| {
            FormatError::InvalidData(format!("missing backing path for plugin slot {plugin_idx}"))
        })?;
        let mut file = File::open(path)?;
        read_span(&mut file, offset, len)
    }

    /// Load `REFR`, `ACHR`/`ACRE`, `PGRE`, `LAND`, and `NAVM` records from a base-master cell child `GRUP` byte span.
    pub fn load_cell_contents(&self, span: ByteSpan) -> Result<CellContents> {
        let buf = self.read_plugin_span(0, span.offset, span.len)?;
        let mut out = CellContents::default();
        parse_cell_children_buf(&buf, &mut out, None, None)?;
        Ok(out)
    }

    /// Load merged cell contents across the base master (`cell.child_grup`) and ALL overlaid
    /// `.esm`/`.esp` plugin spans (`cell.overlay_child_grups`) in load order, applying FormID
    /// remapping, record upserts, and `REC_FLAG_DELETED` removals.
    pub fn load_cell_meta_contents(&self, cell: &CellMeta) -> Result<CellContents> {
        let mut out = CellContents::default();
        if let Some(span) = cell.child_grup {
            let buf = self.read_plugin_span(0, span.offset, span.len)?;
            parse_cell_children_buf(&buf, &mut out, None, None)?;
        }
        for ospan in &cell.overlay_child_grups {
            let buf = self.read_plugin_span(ospan.plugin_idx, ospan.offset, ospan.len)?;
            let remapper = self.plugin_remappers.get(ospan.plugin_idx as usize);
            parse_cell_children_buf(&buf, &mut out, None, remapper)?;
        }
        Ok(out)
    }

    /// Load persistent `REFR`s, `ACHR`/`ACRE` actors, and `PGRE` mines for a worldspace within XY bounds
    /// across both the base master (`world.persistent_grup`) and all plugin overlays (`world.overlay_persistent_grups`).
    pub fn load_persistent_in_bounds(
        &self,
        world: &WorldMeta,
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
    ) -> Result<CellContents> {
        let mut out = CellContents::default();
        let bounds = Some((min_x, max_x, min_y, max_y));
        if let Some(span) = world.persistent_grup {
            let buf = self.read_plugin_span(0, span.offset, span.len)?;
            parse_cell_children_buf(&buf, &mut out, bounds, None)?;
        }
        for ospan in &world.overlay_persistent_grups {
            let buf = self.read_plugin_span(ospan.plugin_idx, ospan.offset, ospan.len)?;
            let remapper = self.plugin_remappers.get(ospan.plugin_idx as usize);
            parse_cell_children_buf(&buf, &mut out, bounds, remapper)?;
        }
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

    /// Overlay a Bethesda `.esp` / `.esm` plugin onto this `EsmIndex` in load order.
    ///
    /// - Parses `TES4` flags (`REC_FLAG_MASTER`), `MAST` master dependencies, and `ONAM` override lists
    ///   to remap FormIDs across multi-master DLC chains (`0x00` -> master, new plugin records ->
    ///   assigned load-order slot `1..=254`).
    /// - Decodes UTF-8, GB18030/GBK (community Chinese `.esp` patches), and Windows-1252 text.
    /// - Merges all 108 Bethesda record types including new DLC `WRLD`s, `CELL`s, `PluginSpan` child
    ///   overlays, `FLST` union-append injections, `DIAL`/`INFO` `PNAM` ordering, and `REC_FLAG_DELETED`.
    pub fn apply_plugin<P: AsRef<Path>>(&mut self, plugin_path: P) -> Result<PluginApplyReport> {
        let path = plugin_path.as_ref();
        let bytes = std::fs::read(path)?;
        let plugin_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plugin.esp")
            .to_string();
        self.merge_plugin_bytes_inner(&plugin_name, Some(path.to_path_buf()), &bytes)
    }

    /// Merge raw `.esp` / `.esm` plugin bytes onto this `EsmIndex` in load order.
    pub fn merge_plugin_bytes(
        &mut self,
        plugin_name: &str,
        bytes: &[u8],
    ) -> Result<PluginApplyReport> {
        self.merge_plugin_bytes_inner(plugin_name, None, bytes)
    }

    fn merge_plugin_bytes_inner(
        &mut self,
        plugin_name: &str,
        disk_path: Option<PathBuf>,
        bytes: &[u8],
    ) -> Result<PluginApplyReport> {
        let plugin_slot = self.loaded_plugins.len().min(254) as u8;
        let plugin_idx = self.plugin_paths.len().min(254) as u8;
        let mut header_info = PluginHeaderInfo::default();
        let mut pos = 0usize;

        // 1. Parse leading TES4 header to extract flags, MAST master list, and ONAM overrides.
        if bytes.len() >= 24 && &bytes[0..4] == b"TES4" {
            let data_size = u32_le(&bytes[4..8]) as usize;
            let flags = u32_le(&bytes[8..12]);
            if 24 + data_size > bytes.len() {
                return Err(FormatError::InvalidData(format!(
                    "truncated TES4 header in plugin '{plugin_name}'"
                )));
            }
            header_info = parse_tes4_header_body(flags, &bytes[24..24 + data_size])?;
            pos = 24 + data_size;
        }

        let mut master_map = Vec::with_capacity(header_info.masters.len());
        let mut missing_masters = Vec::new();
        for m in &header_info.masters {
            if let Some(idx) = self
                .loaded_plugins
                .iter()
                .position(|loaded| loaded.eq_ignore_ascii_case(m))
            {
                master_map.push(idx.min(254) as u8);
            } else {
                eprintln!(
                    "WARNING: plugin '{plugin_name}' declares missing master '{m}' (loaded: {:?})",
                    self.loaded_plugins
                );
                missing_masters.push(m.clone());
                // Map unresolved master to sentinel 0xFF so it never silently aliases slot 0 records.
                master_map.push(0xFF);
            }
        }

        let remapper = FormIdRemapper {
            master_map,
            plugin_slot,
        };
        let remapped_onam: Vec<u32> = header_info
            .overridden_forms
            .iter()
            .map(|&raw| remapper.remap(raw))
            .collect();

        // Register backing storage + remapper for this plugin slot so lazy cell/world spans resolve.
        match disk_path {
            Some(p) => {
                self.plugin_paths.push(p);
                self.plugin_memory_blobs.push(None);
            }
            None => {
                self.plugin_paths.push(PathBuf::new());
                self.plugin_memory_blobs.push(Some(bytes.to_vec()));
            }
        }
        self.plugin_remappers.push(remapper.clone());

        let mut report = PluginApplyReport {
            plugin_name: plugin_name.to_string(),
            plugin_slot,
            is_master: header_info.is_master,
            masters: header_info.masters,
            missing_masters,
            overridden_forms: remapped_onam,
            ..Default::default()
        };

        // 2. Walk every top-level GRUP in the plugin.
        while pos + 24 <= bytes.len() {
            let sig: [u8; 4] = bytes[pos..pos + 4].try_into().unwrap();
            if &sig == b"GRUP" {
                let group_size = u32_le(&bytes[pos + 4..pos + 8]) as usize;
                if group_size < 24 || pos + group_size > bytes.len() {
                    return Err(FormatError::InvalidData(format!(
                        "invalid GRUP size {group_size} in plugin '{plugin_name}' at 0x{pos:x}"
                    )));
                }
                let label: [u8; 4] = bytes[pos + 8..pos + 12].try_into().unwrap();
                let data_file_offset = (pos + 24) as u64;
                let data = &bytes[pos + 24..pos + group_size];

                if BASE_OBJECT_TYPES.contains(&label) {
                    apply_base_objects_plugin(data, &remapper, self, &mut report)?;
                } else if &label == b"ARMA" {
                    apply_armors_plugin(data, &remapper, &mut self.armors, &mut report)?;
                } else if &label == b"NPC_" {
                    apply_npcs_plugin(data, &remapper, &mut self.npcs, &mut self.actor_death_items, &mut report)?;
                } else if &label == b"CREA" {
                    apply_creatures_plugin(data, &remapper, &mut self.creatures, &mut self.actor_death_items, &mut report)?;
                } else if &label == b"RACE" {
                    apply_races_plugin(data, &remapper, &mut self.races, &mut report)?;
                    read_child_flags(data, Some(&remapper), &mut self.race_is_child)?;
                } else if &label == b"HAIR" {
                    apply_hairs_plugin(data, &remapper, &mut self.hairs, &mut report)?;
                } else if &label == b"HDPT" {
                    apply_head_parts_plugin(data, &remapper, &mut self.head_parts, &mut report)?;
                } else if &label == b"EYES" {
                    apply_eyes_plugin(data, &remapper, &mut self.eyes, &mut report)?;
                } else if &label == b"FLST" {
                    apply_form_lists_plugin(data, &remapper, &mut self.form_lists, &mut report)?;
                } else if &label == b"LVLI" {
                    apply_leveled_items_plugin(data, &remapper, &mut self.leveled_items, &mut report)?;
                } else if &label == b"LVLC" {
                    apply_leveled_creatures_plugin(
                        data,
                        &remapper,
                        &mut self.leveled_creatures,
                        &mut report,
                    )?;
                } else if &label == b"QUST" {
                    apply_quests_plugin(data, &remapper, &mut self.quests, &mut report)?;
                } else if &label == b"DIAL" {
                    let _ = self.dialogue();
                    if let Some(db) = self.dialogue_cache.get_mut() {
                        apply_dialogue_plugin(data, &remapper, db, &mut report)?;
                    }
                } else if &label == b"MESG" {
                    apply_messages_plugin(data, &remapper, &mut self.messages, &mut report)?;
                } else if &label == b"LSCR" {
                    apply_loading_screens_plugin(
                        data,
                        &remapper,
                        &mut self.loading_screens,
                        &mut report,
                    )?;
                } else if &label == b"FACT" {
                    apply_factions_plugin(
                        data,
                        &remapper,
                        &mut self.factions,
                        &mut self.faction_records,
                        &mut report,
                    )?;
                } else if &label == b"AMEF" {
                    apply_amefs_plugin(data, &remapper, &mut self.ammo_effects, &mut report)?;
                } else if &label == b"CSNO" {
                    apply_csnos_plugin(data, &remapper, &mut self.casinos, &mut report)?;
                } else if &label == b"CCRD" {
                    apply_ccrds_plugin(data, &remapper, &mut self.caravan_cards, &mut report)?;
                } else if &label == b"CDCK" {
                    apply_cdcks_plugin(data, &remapper, &mut self.caravan_decks, &mut report)?;
                } else if &label == b"CMNY" {
                    apply_cmnys_plugin(data, &remapper, &mut self.currencies, &mut report)?;
                } else if &label == b"REPU" {
                    apply_reputations_plugin(data, &remapper, &mut self.reputations, &mut report)?;
                } else if &label == b"GLOB" {
                    apply_globals_plugin(data, &remapper, &mut self.globals, &mut report)?;
                } else if &label == b"PACK" {
                    apply_packages_plugin(data, &remapper, &mut self.packages, &mut report)?;
                } else if &label == b"SCPT" {
                    apply_scripts_plugin(data, &remapper, &mut self.scripts, &mut report)?;
                } else if &label == b"VTYP" {
                    apply_voice_types_plugin(data, &remapper, &mut self.voice_types, &mut report)?;
                } else if &label == b"SOUN" {
                    apply_sounds_plugin(data, &remapper, &mut self.sounds, &mut report)?;
                } else if &label == b"MGEF" {
                    apply_magic_effects_plugin(
                        data,
                        &remapper,
                        &mut self.magic_effects,
                        &mut report,
                    )?;
                } else if &label == b"SPEL" {
                    apply_spells_plugin(data, &remapper, &mut self.spells, &mut report)?;
                } else if &label == b"IMAD" {
                    apply_imads_plugin(data, &remapper, &mut self.imads, &mut report)?;
                } else if &label == b"IMGS" {
                    apply_imgs_plugin(data, &remapper, &mut self.imgs, &mut report)?;
                } else if &label == b"IDLE" {
                    apply_idles_plugin(data, &remapper, &mut self.idles, &mut report)?;
                } else if &label == b"MUSC" {
                    apply_muscs_plugin(data, &remapper, &mut self.musics, &mut report)?;
                } else if &label == b"GMST" {
                    apply_gmsts_plugin(
                        data,
                        &remapper,
                        &mut self.gmsts,
                        &mut self.gmst_by_name,
                        &mut report,
                    )?;
                } else if &label == b"PERK" {
                    apply_perks_plugin(data, &remapper, &mut self.perks, &mut report)?;
                } else if &label == b"ENCH" {
                    apply_enchs_plugin(data, &remapper, &mut self.enchantments, &mut report)?;
                } else if &label == b"PROJ" {
                    apply_projs_plugin(data, &remapper, &mut self.projectiles, &mut report)?;
                } else if &label == b"EXPL" {
                    apply_expls_plugin(data, &remapper, &mut self.explosions, &mut report)?;
                } else if &label == b"BPTD" {
                    apply_bptds_plugin(data, &remapper, &mut self.body_part_datas, &mut report)?;
                } else if &label == b"CSTY" {
                    apply_cstys_plugin(data, &remapper, &mut self.combat_styles, &mut report)?;
                } else if &label == b"RCCT" {
                    apply_rccts_plugin(data, &remapper, &mut self.recipe_categories, &mut report)?;
                } else if &label == b"RCPE" {
                    apply_rcpes_plugin(data, &remapper, &mut self.recipes, &mut report)?;
                } else if &label == b"IMOD" {
                    apply_imods_plugin(data, &remapper, &mut self.item_mods, &mut report)?;
                } else if &label == b"WTHR" {
                    apply_wthrs_plugin(data, &remapper, &mut self.weathers, &mut report)?;
                } else if &label == b"CLMT" {
                    apply_clmts_plugin(data, &remapper, &mut self.climates, &mut report)?;
                } else if &label == b"LVLN" {
                    apply_leveled_npcs_plugin(data, &remapper, &mut self.leveled_npcs, &mut report)?;
                } else if &label == b"REGN" {
                    apply_regns_plugin(data, &remapper, &mut self.regions, &mut report)?;
                } else if &label == b"NAVI" {
                    parse_navi_buf(data, Some(&remapper), &mut self.navmesh_info)?;
                    report.records_applied += 1;
                } else if &label == b"LGTM" {
                    apply_lgtms_plugin(data, &remapper, &mut self.lighting_templates, &mut report)?;
                } else if &label == b"WATR" {
                    apply_watrs_plugin(data, &remapper, &mut self.waters, &mut report)?;
                } else if &label == b"CHAL" {
                    apply_chals_plugin(data, &remapper, &mut self.challenges, &mut report)?;
                } else if &label == b"CHIP" {
                    apply_chips_plugin(data, &remapper, &mut self.chips, &mut report)?;
                } else if &label == b"CLAS" {
                    apply_class_plugin(data, &remapper, &mut self.classes, &mut report)?;
                } else if &label == b"AVIF" {
                    apply_avifs_plugin(data, &remapper, &mut self.actor_value_infos, &mut report)?;
                } else if &label == b"MICN" {
                    apply_micns_plugin(data, &remapper, &mut self.menu_icons, &mut report)?;
                } else if &label == b"IPCT" {
                    apply_ipcts_plugin(data, &remapper, &mut self.impacts, &mut report)?;
                } else if &label == b"IPDS" {
                    apply_ipds_plugin(data, &remapper, &mut self.impact_data_sets, &mut report)?;
                } else if &label == b"RGDL" {
                    apply_rgdls_plugin(data, &remapper, &mut self.ragdolls, &mut report)?;
                } else if &label == b"EFSH" {
                    parse_efsh_buf(data, Some(&remapper), &mut self.effect_shaders)?;
                    report.records_applied += 1;
                } else if &label == b"GRAS" {
                    parse_gras_buf(data, Some(&remapper), &mut self.grasses)?;
                    report.records_applied += 1;
                } else if &label == b"CAMS" {
                    parse_cams_buf(data, Some(&remapper), &mut self.camera_shots)?;
                    report.records_applied += 1;
                } else if &label == b"CPTH" {
                    parse_cpth_buf(data, Some(&remapper), &mut self.camera_paths)?;
                    report.records_applied += 1;
                } else if &label == b"ADDN" {
                    parse_addn_buf(data, Some(&remapper), &mut self.addon_nodes)?;
                    report.records_applied += 1;
                } else if &label == b"LSCT" {
                    parse_lsct_buf(data, Some(&remapper), &mut self.loading_screen_types)?;
                    report.records_applied += 1;
                } else if &label == b"HUNG" {
                    apply_need_stages_plugin(
                        data,
                        *b"HUNG",
                        &remapper,
                        &mut self.hunger_stages,
                        &mut report,
                    )?;
                } else if &label == b"DEHY" {
                    apply_need_stages_plugin(
                        data,
                        *b"DEHY",
                        &remapper,
                        &mut self.dehydration_stages,
                        &mut report,
                    )?;
                } else if &label == b"SLPD" {
                    apply_need_stages_plugin(
                        data,
                        *b"SLPD",
                        &remapper,
                        &mut self.sleep_stages,
                        &mut report,
                    )?;
                } else if &label == b"RADS" {
                    apply_need_stages_plugin(
                        data,
                        *b"RADS",
                        &remapper,
                        &mut self.radiation_stages,
                        &mut report,
                    )?;
                } else if &label == b"ECZN" {
                    apply_eczns_plugin(data, &remapper, &mut self.encounter_zones, &mut report)?;
                } else if &label == b"DOBJ" {
                    parse_dobj_buf(data, Some(&remapper), &mut self.default_objects)?;
                    report.records_applied += 1;
                } else if &label == b"DEBR" {
                    apply_debrs_plugin(data, &remapper, &mut self.debris, &mut report)?;
                } else if &label == b"MSET" {
                    apply_msets_plugin(data, &remapper, &mut self.media_sets, &mut report)?;
                } else if &label == b"ALOC" {
                    apply_alocs_plugin(
                        data,
                        &remapper,
                        &mut self.media_location_controllers,
                        &mut report,
                    )?;
                } else if &label == b"ASPC" {
                    apply_aspcs_plugin(data, &remapper, &mut self.acoustic_spaces, &mut report)?;
                } else if &label == b"ANIO" {
                    apply_anios_plugin(data, &remapper, &mut self.anim_objects, &mut report)?;
                } else if &label == b"TXST" {
                    apply_txsts_plugin(data, &remapper, &mut self.texture_sets, &mut report)?;
                } else if &label == b"LTEX" {
                    apply_ltex_plugin(data, &remapper, &mut self.land_textures, &mut report)?;
                } else if &label == b"CELL" {
                    apply_cells_plugin(
                        data,
                        data_file_offset,
                        plugin_idx,
                        &remapper,
                        self,
                        &mut report,
                    )?;
                } else if &label == b"WRLD" {
                    apply_worlds_plugin(
                        data,
                        data_file_offset,
                        plugin_idx,
                        &remapper,
                        self,
                        &mut report,
                    )?;
                }
                pos += group_size;
            } else {
                let data_size = u32_le(&bytes[pos + 4..pos + 8]) as usize;
                let Some(next) = pos.checked_add(24 + data_size) else {
                    break;
                };
                if next > bytes.len() {
                    break;
                }
                pos = next;
            }
        }

        if !self
            .loaded_plugins
            .iter()
            .any(|p| p.eq_ignore_ascii_case(plugin_name))
        {
            self.loaded_plugins.push(plugin_name.to_string());
        }
        Ok(report)
    }
}

#[derive(Clone, Debug)]
struct FormIdRemapper {
    master_map: Vec<u8>,
    plugin_slot: u8,
}

impl FormIdRemapper {
    fn identity() -> Self {
        Self {
            master_map: vec![0],
            plugin_slot: 0,
        }
    }

    #[inline]
    fn remap(&self, raw_id: u32) -> u32 {
        if raw_id < 0x0000_0800 {
            return raw_id;
        }
        let hi = (raw_id >> 24) as usize;
        let low = raw_id & 0x00FF_FFFF;
        let mapped_hi = if hi < self.master_map.len() {
            self.master_map[hi]
        } else {
            self.plugin_slot
        };
        ((mapped_hi as u32) << 24) | low
    }

    #[inline]
    fn remap_nz(&self, raw_id: u32) -> Option<u32> {
        if raw_id == 0 {
            None
        } else {
            Some(self.remap(raw_id))
        }
    }

    fn remap_condition(&self, mut c: Condition) -> Condition {
        match c.func_id {
            CTDA_GET_DISTANCE
            | CTDA_GET_DISPOSITION
            | CTDA_GET_IS_USED_ITEM
            | CTDA_GET_HEADING_ANGLE
            | CTDA_IS_OWNER
            | CTDA_EXISTS
            | CTDA_GET_VATS_RIGHT_AREA_FREE
            | CTDA_GET_VATS_LEFT_AREA_FREE
            | CTDA_GET_VATS_BACK_AREA_FREE
            | CTDA_GET_VATS_FRONT_AREA_FREE
            | CTDA_GET_VATS_RIGHT_TARGET_VISIBLE
            | CTDA_GET_VATS_LEFT_TARGET_VISIBLE
            | CTDA_GET_VATS_BACK_TARGET_VISIBLE
            | CTDA_GET_VATS_FRONT_TARGET_VISIBLE
            | CTDA_GET_IN_CELL_PARAM
            | CTDA_IS_CURRENT_FURNITURE_REF
            | CTDA_IS_CURRENT_FURNITURE_OBJ
            | CTDA_IS_WEAPON_IN_LIST
            | CTDA_IS_LAST_IDLE_PLAYED
            | CTDA_HAS_MAGIC_EFFECT
            | CTDA_IS_SPELL_TARGET
            | CTDA_IS_COMBAT_TARGET
            | CTDA_GET_CASINO_WINNING_STAGE
            | CTDA_PLAYER_IN_REGION
            | CTDA_GET_FACTION_REACTION
            | CTDA_GET_IN_SAME_CELL
            | CTDA_GET_DISABLED
            | CTDA_GET_DEAD
            | CTDA_GET_ITEM_COUNT
            | CTDA_GET_SCRIPT_VARIABLE
            | CTDA_GET_QUEST_RUNNING
            | CTDA_GET_STAGE
            | CTDA_GET_STAGE_DONE
            | CTDA_GET_FACTION_RANK_DIFFERENCE
            | CTDA_GET_IN_CELL
            | CTDA_GET_IS_CLASS
            | CTDA_GET_IS_RACE
            | CTDA_GET_IN_FACTION
            | CTDA_GET_IS_ID
            | CTDA_GET_FACTION_RANK
            | CTDA_GET_GLOBAL_VALUE
            | CTDA_GET_QUEST_VARIABLE
            | CTDA_GET_DEAD_COUNT
            | CTDA_GET_IS_REFERENCE
            | CTDA_GET_EQUIPPED
            | CTDA_GET_PC_ENEMY_OF_FACTION
            | CTDA_GET_IN_WORLDSPACE
            | CTDA_IS_IN_LIST
            | CTDA_GET_HAS_NOTE
            | CTDA_GET_FACTION_COMBAT_REACTION
            | CTDA_GET_OBJECTIVE_COMPLETED
            | CTDA_GET_OBJECTIVE_DISPLAYED
            | CTDA_GET_IS_VOICE_TYPE
            | CTDA_HAS_PERK
            | CTDA_GET_QUEST_COMPLETED
            | CTDA_GET_REPUTATION
            | CTDA_GET_REPUTATION_THRESHOLD => {
                if c.param1 != 0 {
                    c.param1 = self.remap(c.param1);
                }
            }
            _ => {}
        }
        match c.func_id {
            CTDA_GET_VATS_VALUE if matches!(c.param1, 0..=3 | 9 | 10) && c.param2 != 0 => {
                c.param2 = self.remap(c.param2);
            }
            CTDA_GET_IN_CELL_PARAM
            | CTDA_GET_FACTION_REACTION
            | CTDA_GET_FACTION_RANK_DIFFERENCE
            | CTDA_GET_FACTION_COMBAT_REACTION => {
                if c.param2 != 0 {
                    c.param2 = self.remap(c.param2);
                }
            }
            _ => {}
        }
        if c.reference != 0 {
            c.reference = self.remap(c.reference);
        }
        if c.use_global() {
            let gid = c.comp_val.to_bits();
            if gid != 0 {
                c.comp_val = f32::from_bits(self.remap(gid));
            }
        }
        c
    }
}

fn apply_base_objects_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    esm: &mut EsmIndex,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            esm.base_objects.remove(&form_id);
            esm.lights.remove(&form_id);
            esm.armors.remove(&form_id);
            esm.weapons.remove(&form_id);
            esm.alchs.remove(&form_id);
            esm.ammos.remove(&form_id);
            esm.miscs.remove(&form_id);
            esm.containers.remove(&form_id);
            esm.terminals.remove(&form_id);
            esm.placeable_waters.remove(&form_id);
            esm.talking_activators.remove(&form_id);
            esm.idle_markers.remove(&form_id);
            esm.notes.remove(&form_id);
            esm.ingredients.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;

        let mut edid = String::new();
        let mut full_name = String::new();
        let mut desc = String::new();
        let mut model = None;
        let mut ground_model = None;
        let mut alt_textures = Vec::new();
        let mut open_sound_id = None;
        let mut close_sound_id = None;
        let mut script_id = None;
        let mut furn_marker_flags = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DESC" if desc.is_empty() => desc = read_cstr(sub_data),
                b"SCRI" if sub_data.len() >= 4 => {
                    script_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"MNAM" if &sig == b"FURN" && sub_data.len() >= 4 => {
                    furn_marker_flags = Some(u32_le(&sub_data[0..4]));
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
                    for at in &mut alt_textures {
                        at.txst_id = remapper.remap(at.txst_id);
                    }
                }
                b"SNAM" if (&sig == b"DOOR" || &sig == b"CONT") && sub_data.len() >= 4 => {
                    open_sound_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"ANAM" if &sig == b"DOOR" && sub_data.len() >= 4 => {
                    close_sound_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                _ => {}
            }
        }
        if let Some(gm) = ground_model {
            model = Some(gm);
        }

        if let Some(existing) = esm.base_objects.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid.clone();
            }
            if !full_name.is_empty() {
                existing.full_name = full_name.clone();
            }
            if !desc.is_empty() {
                existing.desc = desc.clone();
            }
            if let Some(m) = model {
                existing.model = Some(m);
            }
            if !alt_textures.is_empty() {
                existing.alt_textures = alt_textures;
            }
            if let Some(s) = open_sound_id {
                existing.open_sound_id = Some(s);
            }
            if let Some(s) = close_sound_id {
                existing.close_sound_id = Some(s);
            }
            if let Some(s) = script_id {
                existing.script_id = Some(s);
            }
            if let Some(f) = furn_marker_flags {
                existing.furn_marker_flags = f;
            }
        } else {
            esm.base_objects.insert(
                form_id,
                BaseObject {
                    form_id,
                    sig,
                    edid,
                    full_name,
                    desc,
                    model,
                    alt_textures,
                    open_sound_id,
                    close_sound_id,
                    script_id,
                    furn_marker_flags: furn_marker_flags.unwrap_or(0),
                },
            );
        }

        match &sig {
            b"LIGH" => merge_light_record(form_id, &body, &mut esm.lights),
            b"ARMO" => merge_armor_record(form_id, &body, remapper, &mut esm.armors),
            b"WEAP" => merge_weapon_record(form_id, &body, remapper, &mut esm.weapons),
            b"ALCH" => merge_alch_record(form_id, &body, remapper, &mut esm.alchs),
            b"AMMO" => merge_ammo_record(form_id, &body, remapper, &mut esm.ammos),
            b"MISC" => merge_misc_record(form_id, &body, &mut esm.miscs),
            b"CONT" => merge_container_record(form_id, &body, remapper, &mut esm.containers),
            b"TERM" => merge_terminal_record(form_id, &body, Some(remapper), &mut esm.terminals),
            b"NOTE" => {
                let rec = parse_note_single(form_id, &body, Some(remapper));
                esm.notes.insert(form_id, rec);
            }
            b"PWAT" => {
                let rec = parse_pwat_single(form_id, &body, Some(remapper));
                esm.placeable_waters.insert(form_id, rec);
            }
            b"IDLM" => {
                let rec = parse_idlm_single(form_id, &body, Some(remapper));
                esm.idle_markers.insert(form_id, rec);
            }
            b"TACT" => {
                let rec = parse_tact_single(form_id, &body, Some(remapper));
                esm.talking_activators.insert(form_id, rec);
            }
            b"INGR" => {
                let rec = parse_ingr_single(form_id, &body, Some(remapper));
                esm.ingredients.insert(form_id, rec);
            }
            _ => {}
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_armors_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ArmorRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"ARMO" && &sig != b"ARMA" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        merge_armor_record(form_id, &body, remapper, out);
        report.records_applied += 1;
        Ok(())
    })
}


fn merge_light_record(form_id: u32, body: &[u8], out: &mut HashMap<u32, LightRecord>) {
    let mut edid = String::new();
    let mut has_data = false;
    let mut radius = 256.0f32;
    let mut color = [1.0f32, 0.9, 0.75];
    let mut lflags = 0u32;
    let mut falloff = 1.0f32;
    let mut fade = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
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
                    fade = Some(f);
                }
            }
            _ => {}
        }
    }
    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if has_data {
            existing.radius = radius;
            existing.color = color;
            existing.flags = lflags;
            existing.falloff = falloff;
        }
        if let Some(f) = fade {
            existing.fade = f;
        }
    } else {
        out.insert(
            form_id,
            LightRecord {
                form_id,
                edid,
                radius,
                color,
                flags: lflags,
                falloff,
                fade: fade.unwrap_or(1.0),
            },
        );
    }
}

fn merge_armor_record(
    form_id: u32,
    body: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ArmorRecord>,
) {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut biped_flags = None;
    let mut male_model = None;
    let mut female_model = None;
    let mut world_model = None;
    let mut male_alt_textures = Vec::new();
    let mut female_alt_textures = Vec::new();
    let mut data_stats: Option<(i32, i32, f32)> = None;
    let mut dnam_stats: Option<(i16, Option<f32>)> = None;
    let mut enchantment_id = None;
    let mut repair_list_id = None;
    let mut script_id = None;
    let mut biped_model_list_id = None;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
            b"SCRI" if sub_data.len() >= 4 => {
                script_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"EITM" if sub_data.len() >= 4 => {
                enchantment_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"REPL" if sub_data.len() >= 4 => {
                repair_list_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"BIPL" if sub_data.len() >= 4 => {
                biped_model_list_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"BMDT" if sub_data.len() >= 4 => biped_flags = Some(u32_le(&sub_data[0..4])),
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
            b"MODS" => {
                parse_mods_subrecord(sub_data, &mut male_alt_textures);
                for at in &mut male_alt_textures {
                    at.txst_id = remapper.remap(at.txst_id);
                }
            }
            b"MO3S" => {
                parse_mods_subrecord(sub_data, &mut female_alt_textures);
                for at in &mut female_alt_textures {
                    at.txst_id = remapper.remap(at.txst_id);
                }
            }
            b"DATA" if sub_data.len() >= 12 => {
                let value = i32_le(&sub_data[0..4]);
                let health = i32_le(&sub_data[4..8]);
                let w = f32_le(&sub_data[8..12]);
                let weight = if w.is_finite() && w >= 0.0 { w } else { 0.0 };
                data_stats = Some((value, health, weight));
            }
            b"DNAM" if sub_data.len() >= 2 => {
                let ar = i16::from_le_bytes([sub_data[0], sub_data[1]]);
                let dt = if sub_data.len() >= 8 {
                    let d = f32_le(&sub_data[4..8]);
                    if d.is_finite() && d >= 0.0 {
                        Some(d)
                    } else {
                        None
                    }
                } else {
                    None
                };
                dnam_stats = Some((ar, dt));
            }
            _ => {}
        }
    }

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if let Some(bf) = biped_flags {
            existing.biped_flags = bf;
        }
        if let Some(m) = male_model {
            existing.male_model = Some(m);
        }
        if let Some(m) = female_model {
            existing.female_model = Some(m);
        }
        if let Some(m) = world_model {
            existing.world_model = Some(m);
        }
        if !male_alt_textures.is_empty() {
            existing.male_alt_textures = male_alt_textures;
        }
        if !female_alt_textures.is_empty() {
            existing.female_alt_textures = female_alt_textures;
        }
        if let Some((v, h, w)) = data_stats {
            existing.value = v;
            existing.health = h;
            existing.weight = w;
        }
        if let Some((ar, dt)) = dnam_stats {
            existing.ar = ar;
            if let Some(d) = dt {
                existing.dt = d;
            }
        }
        if let Some(e) = enchantment_id {
            existing.enchantment_id = Some(e);
        }
        if let Some(r) = repair_list_id {
            existing.repair_list_id = Some(r);
        }
        if let Some(sc) = script_id {
            existing.script_id = Some(sc);
        }
        if let Some(bipl) = biped_model_list_id {
            existing.biped_model_list_id = Some(bipl);
        }
    } else {
        let (value, health, weight) = data_stats.unwrap_or((0, 100, 0.0));
        let (ar, dt_opt) = dnam_stats.unwrap_or((0, None));
        out.insert(
            form_id,
            ArmorRecord {
                form_id,
                edid,
                full_name,
                biped_flags: biped_flags.unwrap_or(0),
                male_model,
                female_model,
                world_model,
                male_alt_textures,
                female_alt_textures,
                value,
                health,
                weight,
                ar,
                dt: dt_opt.unwrap_or(0.0),
                enchantment_id,
                repair_list_id,
                script_id,
                biped_model_list_id,
            },
        );
    }
}

fn merge_weapon_record(
    form_id: u32,
    body: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, WeaponRecord>,
) {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut model = None;
    let mut ammo_id = None;
    let mut data_stats: Option<(i32, i32, f32, u16, u8)> = None;
    let mut dnam_stats: Option<(u32, f32, f32, f32, f32)> = None;
    let mut snam_sound = None;
    let mut xnam_sound = None;
    let mut dry_fire_sound_id = None;
    let mut equip_sound_id = None;
    let mut projectile_id = None;
    let mut enchantment_id = None;
    let mut repair_list_id = None;
    let mut crit_stats: Option<(i16, f32)> = None;
    let mut mod_ids: [Option<u32>; 3] = [None; 3];
    let mut mod_effects: Option<[(u32, f32); 3]> = None;
    let mut impact_data_set_id = None;
    let mut first_person_model_id = None;
    let mut reload_anim: Option<u8> = None;
    let mut attack_anim: Option<u8> = None;
    let mut fire_rate: Option<f32> = None;
    let mut embedded_ammo: Option<u16> = None;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
            b"WMI1" if sub_data.len() >= 4 => {
                mod_ids[0] = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"WMI2" if sub_data.len() >= 4 => {
                mod_ids[1] = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"WMI3" if sub_data.len() >= 4 => {
                mod_ids[2] = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"EITM" if sub_data.len() >= 4 => {
                enchantment_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"REPL" if sub_data.len() >= 4 => {
                repair_list_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"CRDT" if sub_data.len() >= 8 => {
                let cd = i16::from_le_bytes([sub_data[0], sub_data[1]]);
                let cm = f32_le(&sub_data[4..8]);
                crit_stats = Some((cd, if cm.is_finite() { cm } else { 1.0 }));
            }
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"NAM0" if sub_data.len() >= 4 => {
                ammo_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"DATA" if sub_data.len() >= 15 => {
                let value = i32_le(&sub_data[0..4]);
                let health = i32_le(&sub_data[4..8]);
                let w = f32_le(&sub_data[8..12]);
                let weight = if w.is_finite() && w >= 0.0 { w } else { 0.0 };
                let base_damage = u16::from_le_bytes([sub_data[12], sub_data[13]]);
                let clip_size = sub_data[14];
                data_stats = Some((value, health, weight, base_damage, clip_size));
            }
            b"DNAM" if sub_data.len() >= 24 => {
                let anim_type = u32_le(&sub_data[0..4]);
                let am = f32_le(&sub_data[4..8]);
                let anim_mult = if am.is_finite() && am > 0.05 { am } else { 1.0 };
                let rc = f32_le(&sub_data[8..12]);
                let reach = if rc.is_finite() && rc >= 0.0 { rc } else { 1.0 };
                let ms = f32_le(&sub_data[16..20]);
                let min_spread = if ms.is_finite() { ms } else { 0.5 };
                let sp = f32_le(&sub_data[20..24]);
                let spread = if sp.is_finite() { sp } else { 1.0 };
                dnam_stats = Some((anim_type, anim_mult, reach, min_spread, spread));
                reload_anim = Some(sub_data[15]);
                if sub_data.len() >= 42 {
                    attack_anim = Some(sub_data[41]);
                }
                if sub_data.len() >= 92 {
                    let fr = f32_le(&sub_data[88..92]);
                    if fr.is_finite() && fr >= 0.0 {
                        fire_rate = Some(fr);
                    }
                }
                if sub_data.len() >= 40 {
                    projectile_id = remapper.remap_nz(u32_le(&sub_data[36..40]));
                }
                if sub_data.len() >= 164 {
                    let mut effs = [(0u32, 0.0f32); 3];
                    for i in 0..3 {
                        let code = u32_le(&sub_data[140 + i * 4..144 + i * 4]);
                        let val = f32_le(&sub_data[152 + i * 4..156 + i * 4]);
                        effs[i] = (code, if val.is_finite() { val } else { 0.0 });
                    }
                    mod_effects = Some(effs);
                }
            }
            b"XNAM" if sub_data.len() >= 4 && xnam_sound.is_none() => {
                xnam_sound = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"SNAM" if sub_data.len() >= 4 && snam_sound.is_none() => {
                snam_sound = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"TNAM" if sub_data.len() >= 4 && dry_fire_sound_id.is_none() => {
                dry_fire_sound_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"NAM9" if sub_data.len() >= 4 && equip_sound_id.is_none() => {
                equip_sound_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"INAM" if sub_data.len() >= 4 => {
                impact_data_set_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"WNAM" if sub_data.len() >= 4 => {
                first_person_model_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"EAMT" if sub_data.len() >= 2 => {
                embedded_ammo = Some(u16::from_le_bytes([sub_data[0], sub_data[1]]));
            }
            _ => {}
        }
    }
    let fire_sound_id = xnam_sound.or(snam_sound);

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if let Some(m) = model {
            existing.model = Some(m);
        }
        if let Some(a) = ammo_id {
            existing.ammo_id = Some(a);
        }
        if let Some((v, h, w, dmg, clip)) = data_stats {
            existing.value = v;
            existing.health = h;
            existing.weight = w;
            existing.base_damage = dmg;
            existing.clip_size = clip;
        }
        if let Some((at, am, rc, ms, sp)) = dnam_stats {
            existing.anim_type = at;
            existing.anim_mult = am;
            existing.reach = rc;
            existing.min_spread = ms;
            existing.spread = sp;
        }
        if let Some(s) = fire_sound_id {
            existing.fire_sound_id = Some(s);
        }
        if let Some(s) = dry_fire_sound_id {
            existing.dry_fire_sound_id = Some(s);
        }
        if let Some(s) = equip_sound_id {
            existing.equip_sound_id = Some(s);
        }
        if let Some(p) = projectile_id {
            existing.projectile_id = Some(p);
        }
        if let Some(e) = enchantment_id {
            existing.enchantment_id = Some(e);
        }
        if let Some(r) = repair_list_id {
            existing.repair_list_id = Some(r);
        }
        if let Some((cd, cm)) = crit_stats {
            existing.crit_damage = cd;
            existing.crit_mult = cm;
        }
        for i in 0..3 {
            if mod_ids[i].is_some() {
                existing.mod_ids[i] = mod_ids[i];
            }
        }
        if let Some(me) = mod_effects {
            existing.mod_effects = me;
        }
        if let Some(ipds) = impact_data_set_id {
            existing.impact_data_set_id = Some(ipds);
        }
        if let Some(fp) = first_person_model_id {
            existing.first_person_model_id = Some(fp);
        }
        if let Some(ra) = reload_anim {
            existing.reload_anim = ra;
        }
        if let Some(aa) = attack_anim {
            existing.attack_anim = aa;
        }
        if let Some(fr) = fire_rate {
            existing.fire_rate = fr;
        }
        if let Some(ea) = embedded_ammo {
            existing.embedded_ammo = Some(ea);
        }
        let combat = weapon_combat_from_body(body);
        if combat.parsed {
            existing.combat = combat;
        }
    } else {
        let (value, health, weight, base_damage, clip_size) =
            data_stats.unwrap_or((0, 100, 0.0, 10, 0));
        let (anim_type, anim_mult, reach, min_spread, spread) =
            dnam_stats.unwrap_or((3, 1.0, 1.0, 0.5, 1.0));
        let (crit_damage, crit_mult) = crit_stats.unwrap_or((0, 1.0));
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
                fire_sound_id,
                dry_fire_sound_id,
                equip_sound_id,
                projectile_id,
                enchantment_id,
                repair_list_id,
                crit_damage,
                crit_mult,
                mod_ids,
                mod_effects: mod_effects.unwrap_or([(0, 0.0); 3]),
                impact_data_set_id,
                first_person_model_id,
                reload_anim: reload_anim.unwrap_or(0),
                attack_anim: attack_anim.unwrap_or(255),
                fire_rate: fire_rate.unwrap_or(0.0),
                embedded_ammo,
                combat: weapon_combat_from_body(body),
            },
        );
    }
}

fn merge_alch_record(
    form_id: u32,
    body: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AlchRecord>,
) {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut model = None;
    let mut weight = None;
    let mut value = None;
    let mut cur_efid = 0u32;
    let mut has_effect = false;
    let mut max_heal_hp = 0.0f32;
    let mut rad_delta = 0.0f32;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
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
                    weight = Some(w);
                }
            }
            b"ENIT" if sub_data.len() >= 4 => {
                value = Some(i32_le(&sub_data[0..4]));
            }
            b"EFID" if sub_data.len() >= 4 => {
                cur_efid = remapper.remap(u32_le(&sub_data[0..4]));
            }
            b"EFIT" if sub_data.len() >= 20 => {
                has_effect = true;
                let mag = u32_le(&sub_data[0..4]);
                let dur = u32_le(&sub_data[8..12]);
                let actor_val = i32_le(&sub_data[16..20]);
                let total = (mag as f32) * (dur.max(1) as f32);
                if actor_val == 16 || cur_efid == 0x0000_014e || cur_efid == 0x0009_fe63 {
                    if total > max_heal_hp {
                        max_heal_hp = total;
                    }
                } else if actor_val == 54 {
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

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if let Some(m) = model {
            existing.model = Some(m);
        }
        if let Some(w) = weight {
            existing.weight = w;
        }
        if let Some(v) = value {
            existing.value = v;
        }
        if has_effect {
            existing.heal_hp = max_heal_hp;
            existing.rad_delta = rad_delta;
        }
    } else {
        out.insert(
            form_id,
            AlchRecord {
                form_id,
                edid,
                full_name,
                model,
                weight: weight.unwrap_or(0.0),
                value: value.unwrap_or(0),
                heal_hp: max_heal_hp,
                rad_delta,
                enit_flags: 0,
                addiction_id: None,
                addiction_chance: 0.0,
                withdrawal_effect_id: None,
            },
        );
    }
}

fn merge_ammo_record(
    form_id: u32,
    body: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AmmoRecord>,
) {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut short_name = String::new();
    let mut abbr = String::new();
    let mut model = None;
    let mut data_stats: Option<(f32, u8, i32, u8)> = None;
    let mut dat2_stats: Option<(u32, f32)> = None;
    let mut ammo_effect_ids: Vec<u32> = Vec::new();

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
            b"ONAM" if short_name.is_empty() => short_name = read_cstr(sub_data),
            b"QNAM" if abbr.is_empty() => abbr = read_cstr(sub_data),
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"DATA" if sub_data.len() >= 13 => {
                data_stats = Some((
                    f32_le(&sub_data[0..4]),
                    sub_data[4],
                    i32_le(&sub_data[8..12]),
                    sub_data[12],
                ));
            }
            b"DAT2" if sub_data.len() >= 12 => {
                let pps = u32_le(&sub_data[0..4]);
                let w = f32_le(&sub_data[8..12]);
                dat2_stats = Some((pps, if w.is_finite() && w >= 0.0 { w } else { 0.0 }));
            }
            b"RCIL" if sub_data.len() >= 4 => {
                if let Some(eid) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                    if !ammo_effect_ids.contains(&eid) {
                        ammo_effect_ids.push(eid);
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if !short_name.is_empty() {
            existing.short_name = short_name;
        }
        if !abbr.is_empty() {
            existing.abbr = abbr;
        }
        if let Some(m) = model {
            existing.model = Some(m);
        }
        if let Some((speed, flags, value, clip_rounds)) = data_stats {
            existing.speed = speed;
            existing.flags = flags;
            existing.value = value;
            existing.clip_rounds = clip_rounds;
        }
        if let Some((pps, w)) = dat2_stats {
            existing.proj_per_shot = pps;
            existing.weight = w;
        }
        if !ammo_effect_ids.is_empty() {
            existing.ammo_effect_ids = ammo_effect_ids;
        }
    } else {
        let (speed, flags, value, clip_rounds) = data_stats.unwrap_or((1.0, 0, 1, 1));
        let (proj_per_shot, weight) = dat2_stats.unwrap_or((0, 0.0));
        out.insert(
            form_id,
            AmmoRecord {
                form_id,
                edid,
                full_name,
                short_name,
                abbr,
                model,
                speed,
                flags,
                value,
                clip_rounds,
                weight,
                proj_per_shot,
                ammo_effect_ids,
            },
        );
    }
}

fn merge_misc_record(form_id: u32, body: &[u8], out: &mut HashMap<u32, MiscRecord>) {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut model = None;
    let mut data_stats: Option<(i32, f32)> = None;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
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
                let value = i32_le(&sub_data[0..4]);
                let w = f32_le(&sub_data[4..8]);
                let weight = if w.is_finite() && w >= 0.0 { w } else { 0.0 };
                data_stats = Some((value, weight));
            }
            _ => {}
        }
    }

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if let Some(m) = model {
            existing.model = Some(m);
        }
        if let Some((v, w)) = data_stats {
            existing.value = v;
            existing.weight = w;
        }
    } else {
        let (value, weight) = data_stats.unwrap_or((0, 0.0));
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
    }
}

fn merge_container_record(
    form_id: u32,
    body: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ContRecord>,
) {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut model = None;
    let mut items = Vec::new();
    let mut open_sound_id = None;
    let mut cont_flags: Option<u8> = None;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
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
                    items.push((remapper.remap(item_id), count));
                }
            }
            b"SNAM" if sub_data.len() >= 4 && open_sound_id.is_none() => {
                open_sound_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
            }
            b"DATA" if !sub_data.is_empty() => {
                cont_flags = Some(sub_data[0]);
            }
            _ => {}
        }
    }

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if let Some(m) = model {
            existing.model = Some(m);
        }
        if !items.is_empty() {
            existing.items = items;
        }
        if let Some(s) = open_sound_id {
            existing.open_sound_id = Some(s);
        }
        if let Some(f) = cont_flags {
            existing.flags = f;
        }
    } else {
        out.insert(
            form_id,
            ContRecord {
                form_id,
                edid,
                full_name,
                model,
                items,
                open_sound_id,
                flags: cont_flags.unwrap_or(0),
            },
        );
    }
}

fn merge_terminal_record(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, TerminalRecord>,
) {
    let map_ref = |bytes: &[u8]| {
        let id = u32_le(&bytes[..4]);
        remapper.map_or(id, |rm| rm.remap(id))
    };
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut desc = String::new();
    let mut dnam: Option<(u8, u8)> = None;
    let mut items: Vec<TerminalMenuItem> = Vec::new();

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"DESC" => desc = read_cstr(sub_data),
            b"DNAM" if !sub_data.is_empty() => {
                let diff = sub_data[0];
                let flags = if sub_data.len() >= 2 { sub_data[1] } else { 0 };
                dnam = Some((diff, flags));
            }
            b"ITXT" => {
                items.push(TerminalMenuItem {
                    label: read_cstr(sub_data),
                    ..Default::default()
                });
            }
            b"RNAM" => {
                if let Some(last) = items.last_mut() {
                    last.result_text = read_cstr(sub_data);
                }
            }
            b"ANAM" if !sub_data.is_empty() => {
                if let Some(last) = items.last_mut() {
                    last.flags = sub_data[0];
                }
            }
            b"INAM" if sub_data.len() >= 4 => {
                if let Some(last) = items.last_mut() {
                    let id = map_ref(sub_data);
                    last.item_id = (id != 0).then_some(id);
                    last.note_id = last.item_id;
                }
            }
            b"TNAM" if sub_data.len() >= 4 => {
                if let Some(last) = items.last_mut() {
                    let id = map_ref(sub_data);
                    last.sub_menu_id = (id != 0).then_some(id);
                }
            }
            b"SCRO" if sub_data.len() >= 4 => {
                if let Some(last) = items.last_mut() {
                    last.result_refs.push(map_ref(sub_data));
                }
            }
            b"SCRV" if sub_data.len() >= 4 => {
                if let Some(last) = items.last_mut() {
                    last.result_refs.push(SCRV_REF_TAG | (u32_le(&sub_data[..4]) & 0xffff));
                }
            }
            b"CTDA" => {
                if let (Some(last), Some(c)) = (items.last_mut(), parse_ctda_subrecord(sub_data)) {
                    last.conditions.push(remapper.map_or(c, |rm| rm.remap_condition(c)));
                }
            }
            b"SCDA" if !sub_data.is_empty() => {
                if let Some(last) = items.last_mut() {
                    last.result_script = sub_data.to_vec();
                }
            }
            _ => {}
        }
    }

    if let Some(existing) = out.get_mut(&form_id) {
        if !edid.is_empty() {
            existing.edid = edid;
        }
        if !full_name.is_empty() {
            existing.full_name = full_name;
        }
        if !desc.is_empty() {
            existing.desc = desc;
        }
        if let Some((diff, flags)) = dnam {
            existing.difficulty = diff;
            existing.flags = flags;
        }
        if !items.is_empty() {
            existing.items = items;
        }
    } else {
        let (difficulty, flags) = dnam.unwrap_or((0, 0));
        out.insert(
            form_id,
            TerminalRecord {
                form_id,
                edid,
                full_name,
                desc,
                difficulty,
                flags,
                items,
            },
        );
    }
}

/// A complete actor record replaces optional INAM. Sparse edits may omit it,
/// while an explicit null always clears the previous link.
fn apply_death_item(
    links: &mut HashMap<u32, u32>,
    actor: u32,
    change: Option<Option<u32>>,
    has_acbs: bool,
) {
    if let Some(Some(list)) = change {
        links.insert(actor, list);
    } else if has_acbs || change.is_some() {
        links.remove(&actor);
    }
}

fn apply_npcs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, NpcRecord>,
    death_items: &mut HashMap<u32, u32>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"NPC_" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            death_items.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut death_item = None;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut acbs: Option<(u32, Option<i16>)> = None;
        let mut base_health = None;
        let mut aidt: Option<(u8, Option<u32>)> = None;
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
        let mut class_id = None;
        let mut repair_skill: Option<u8> = None;
        let mut fggs: Option<[f32; 50]> = None;
        let mut fgga: Option<[f32; 30]> = None;
        let mut fgts: Option<[f32; 50]> = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"INAM" if sub_data.len() == 4 => death_item = Some(remapper.remap_nz(u32_le(sub_data))),
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"CNAM" if sub_data.len() >= 4 => {
                    class_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"SCRI" if sub_data.len() >= 4 => {
                    script_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"ACBS" if sub_data.len() >= 4 => {
                    let acbs_flags = u32_le(&sub_data[0..4]);
                    let lvl = if sub_data.len() >= 10 {
                        Some(i16::from_le_bytes([sub_data[8], sub_data[9]]))
                    } else {
                        None
                    };
                    acbs = Some((acbs_flags, lvl));
                }
                b"DATA" if sub_data.len() >= 4 => {
                    let h = i32_le(&sub_data[0..4]);
                    if h > 0 {
                        base_health = Some(h);
                    }
                }
                b"AIDT" if !sub_data.is_empty() => {
                    let aggr = sub_data[0];
                    let svc = if sub_data.len() >= 12 {
                        Some(u32_le(&sub_data[8..12]))
                    } else {
                        None
                    };
                    aidt = Some((aggr, svc));
                }
                b"DNAM" if sub_data.len() >= 8 => {
                    let base = sub_data[7] as i32;
                    let off = if sub_data.len() >= 22 {
                        (sub_data[21] as i8) as i32
                    } else {
                        0
                    };
                    repair_skill = Some((base + off).clamp(0, 100) as u8);
                }
                b"RNAM" if sub_data.len() >= 4 => {
                    race_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"VTCK" if sub_data.len() >= 4 => {
                    voice_type_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"TPLT" if sub_data.len() >= 4 => {
                    template_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"HNAM" if sub_data.len() >= 4 => {
                    hair_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"HCLR" if sub_data.len() >= 3 => {
                    hair_color = Some([sub_data[0], sub_data[1], sub_data[2]]);
                }
                b"ENAM" if sub_data.len() >= 4 => {
                    eyes_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    if let Some(id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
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
                    if let Some(item_id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        let count = if sub_data.len() >= 8 {
                            i32_le(&sub_data[4..8]).max(1)
                        } else {
                            1
                        };
                        inventory.push(item_id);
                        item_counts.push((item_id, count));
                    }
                }
                b"SNAM" if sub_data.len() >= 5 => {
                    if let Some(fid) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        factions.push((fid, sub_data[4] as i8));
                    }
                }
                b"PKID" if sub_data.len() >= 4 => {
                    if let Some(pid) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        packages.push(pid);
                    }
                }
                b"FGGS" => {
                    if let Some(arr) = parse_facegen_f32_array::<50>(sub_data) {
                        fggs = Some(arr);
                    }
                }
                b"FGGA" => {
                    if let Some(arr) = parse_facegen_f32_array::<30>(sub_data) {
                        fgga = Some(arr);
                    }
                }
                b"FGTS" => {
                    if let Some(arr) = parse_facegen_f32_array::<50>(sub_data) {
                        fgts = Some(arr);
                    }
                }
                _ => {}
            }
        }

        apply_death_item(death_items, form_id, death_item, acbs.is_some());
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !full_name.is_empty() {
                existing.full_name = full_name;
            }
            if let Some((aflags, lvl)) = acbs {
                existing.acbs_flags = aflags;
                existing.is_female = (aflags & ACBS_FLAG_FEMALE) != 0;
                if let Some(l) = lvl {
                    existing.level = l;
                }
            }
            if let Some(h) = base_health {
                existing.base_health = h;
            }
            if let Some((aggr, svc)) = aidt {
                existing.aggression = aggr;
                if let Some(s) = svc {
                    existing.services = s;
                }
            }
            if let Some(id) = race_id {
                existing.race_id = Some(id);
            }
            if let Some(id) = voice_type_id {
                existing.voice_type_id = Some(id);
            }
            if let Some(id) = template_id {
                existing.template_id = Some(id);
            }
            if let Some(id) = hair_id {
                existing.hair_id = Some(id);
            }
            if let Some(c) = hair_color {
                existing.hair_color = Some(c);
            }
            if let Some(id) = eyes_id {
                existing.eyes_id = Some(id);
            }
            if !head_parts.is_empty() {
                existing.head_parts = head_parts;
            }
            if let Some(m) = skeleton_model {
                existing.skeleton_model = Some(m);
            }
            if !inventory.is_empty() {
                existing.inventory = inventory;
                existing.item_counts = item_counts;
            }
            if !factions.is_empty() {
                existing.factions = factions;
            }
            if !packages.is_empty() {
                existing.packages = packages;
            }
            if let Some(s) = script_id {
                existing.script_id = Some(s);
            }
            if let Some(cid) = class_id {
                existing.class_id = Some(cid);
            }
            if let Some(rs) = repair_skill {
                existing.repair_skill = rs;
            }
            if let Some(v) = fggs {
                existing.fggs = Some(v);
            }
            if let Some(v) = fgga {
                existing.fgga = Some(v);
            }
            if let Some(v) = fgts {
                existing.fgts = Some(v);
            }
            if (flags & REC_FLAG_STARTS_DEAD) != 0 {
                existing.starts_dead = true;
            }
            let st = ActorBaseStats::parse_npc(&body);
            if st.parsed {
                existing.stats = st;
            }
        } else {
            let (acbs_flags, level) = acbs
                .map(|(f, l)| (f, l.unwrap_or(1)))
                .unwrap_or((0, 1));
            let is_female = (acbs_flags & ACBS_FLAG_FEMALE) != 0;
            let (aggression, services) = aidt.map(|(a, s)| (a, s.unwrap_or(0))).unwrap_or((0, 0));
            out.insert(
                form_id,
                NpcRecord {
                    form_id,
                    edid,
                    full_name,
                    is_female,
                    acbs_flags,
                    level,
                    base_health: base_health.unwrap_or(50),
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
                    combat_style_id: None,
                    class_id,
                    starts_dead: (flags & REC_FLAG_STARTS_DEAD) != 0,
                    repair_skill: repair_skill.unwrap_or(0),
                    fggs,
                    fgga,
                    fgts,
                    stats: ActorBaseStats::parse_npc(&body),
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_creatures_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, CreaRecord>,
    death_items: &mut HashMap<u32, u32>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"CREA" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            death_items.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut death_item = None;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut skeleton_model = None;
        let mut model_parts = Vec::new();
        let mut voice_type_id = None;
        let mut template_id = None;
        let mut base_scale = None;
        let mut acbs_flags: Option<u32> = None;
        let mut level = None;
        let mut data_stats: Option<(u16, i16)> = None;
        let mut aggression = None;
        let mut inventory = Vec::new();
        let mut factions = Vec::new();
        let mut packages = Vec::new();
        let mut script_id = None;
        let mut body_part_data_id = None;
        let mut kffz = Vec::new();
        let mut cscr = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"INAM" if sub_data.len() == 4 => death_item = Some(remapper.remap_nz(u32_le(sub_data))),
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"SCRI" if sub_data.len() >= 4 => {
                    script_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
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
                            model_parts.push(decode_esm_text(part));
                        }
                    }
                }
                b"VTCK" if sub_data.len() >= 4 => {
                    voice_type_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"TPLT" if sub_data.len() >= 4 => {
                    template_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"BNAM" if sub_data.len() >= 4 => {
                    let sc = f32_le(&sub_data[0..4]);
                    if sc.is_finite() && sc > 0.05 && sc < 20.0 {
                        base_scale = Some(sc);
                    }
                }
                b"ACBS" if sub_data.len() >= 4 => {
                    acbs_flags = Some(u32_le(&sub_data[0..4]));
                    if sub_data.len() >= 10 {
                        level = Some(i16::from_le_bytes([sub_data[8], sub_data[9]]));
                    }
                }
                b"DATA" if sub_data.len() >= 10 => {
                    data_stats = Some((
                        u16::from_le_bytes([sub_data[4], sub_data[5]]),
                        i16::from_le_bytes([sub_data[8], sub_data[9]]),
                    ));
                }
                b"AIDT" if !sub_data.is_empty() => aggression = Some(sub_data[0]),
                b"CNTO" if sub_data.len() >= 8 => {
                    if let Some(item_id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        let count = i32_le(&sub_data[4..8]).max(1);
                        inventory.push((item_id, count));
                    }
                }
                b"SNAM" if sub_data.len() >= 5 => {
                    if let Some(fid) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        factions.push((fid, sub_data[4] as i8));
                    }
                }
                b"PKID" if sub_data.len() >= 4 => {
                    if let Some(pid) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        packages.push(pid);
                    }
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    body_part_data_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"KFFZ" => {
                    for part in sub_data.split(|&b| b == 0) {
                        if !part.is_empty() {
                            kffz.push(decode_esm_text(part));
                        }
                    }
                }
                b"CSCR" if sub_data.len() >= 4 => {
                    cscr = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                _ => {}
            }
        }

        apply_death_item(death_items, form_id, death_item, acbs_flags.is_some());
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !full_name.is_empty() {
                existing.full_name = full_name;
            }
            if let Some(m) = skeleton_model {
                existing.skeleton_model = Some(m);
            }
            if !model_parts.is_empty() {
                existing.model_parts = model_parts;
            }
            if let Some(id) = voice_type_id {
                existing.voice_type_id = Some(id);
            }
            if let Some(id) = template_id {
                existing.template_id = Some(id);
            }
            if let Some(sc) = base_scale {
                existing.base_scale = sc;
            }
            if let Some(af) = acbs_flags {
                existing.acbs_flags = af;
            }
            if let Some(lvl) = level {
                existing.level = lvl;
            }
            if let Some((hp, dmg)) = data_stats {
                existing.health = hp;
                existing.attack_damage = dmg;
            }
            if let Some(a) = aggression {
                existing.aggression = a;
            }
            if !inventory.is_empty() {
                existing.inventory = inventory;
            }
            if !factions.is_empty() {
                existing.factions = factions;
            }
            if !packages.is_empty() {
                existing.packages = packages;
            }
            if let Some(s) = script_id {
                existing.script_id = Some(s);
            }
            if let Some(b) = body_part_data_id {
                existing.body_part_data_id = Some(b);
            }
            if !kffz.is_empty() {
                existing.kffz = kffz;
            }
            if let Some(c) = cscr {
                existing.cscr = Some(c);
            }
            if (flags & REC_FLAG_STARTS_DEAD) != 0 {
                existing.starts_dead = true;
            }
            let st = ActorBaseStats::parse_crea(&body);
            if st.parsed {
                existing.stats = st;
            }
        } else {
            let (health, attack_damage) = data_stats.unwrap_or((0, 0));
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
                    base_scale: base_scale.unwrap_or(1.0),
                    acbs_flags: acbs_flags.unwrap_or(0),
                    level: level.unwrap_or(1),
                    health,
                    attack_damage,
                    aggression: aggression.unwrap_or(0),
                    inventory,
                    factions,
                    packages,
                    script_id,
                    combat_style_id: None,
                    body_part_data_id,
                    kffz,
                    cscr,
                    starts_dead: (flags & REC_FLAG_STARTS_DEAD) != 0,
                    stats: ActorBaseStats::parse_crea(&body),
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_quests_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, QuestRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"QUST" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut qflags: Option<u8> = None;
        let mut qprio: Option<u8> = None;
        let mut script_id = None;
        let mut stages: Vec<QuestStage> = Vec::new();
        let mut objectives: Vec<QuestObjective> = Vec::new();
        let mut cur_stage_idx: Option<usize> = None;
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();
        let mut cur_obj_idx: Option<usize> = None;
        let mut cur_qsta_target: Option<u32> = None;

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
                b"DATA" if !sub_data.is_empty() => {
                    qflags = Some(sub_data[0]);
                    if sub_data.len() >= 2 {
                        qprio = Some(sub_data[1]);
                    }
                }
                b"SCRI" if sub_data.len() >= 4 => {
                    script_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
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
                            flags: 0,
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
                b"QSDT" => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                    if let (Some(si), Some(&fl)) = (cur_stage_idx, sub_data.first()) {
                        stages[si].flags |= fl;
                    }
                }
                b"SCHR" | b"NEXT" => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                }
                b"SCDA" if !sub_data.is_empty() && cur_stage_idx.is_some() => {
                    cur_scda = Some(sub_data.to_vec());
                }
                b"SCRO" if sub_data.len() >= 4 && cur_stage_idx.is_some() => {
                    cur_scro.push(remapper.remap(u32_le(&sub_data[0..4])));
                }
                b"SCRV" if sub_data.len() >= 4 && cur_stage_idx.is_some() => {
                    cur_scro.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
                }
                b"QOBJ" if sub_data.len() >= 4 => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                    cur_stage_idx = None;
                    cur_qsta_target = None;
                    let idx = i32_le(&sub_data[0..4]);
                    objectives.push(QuestObjective {
                        index: idx,
                        text: String::new(),
                        target_refs: Vec::new(),
                        target_conditions: Vec::new(),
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
                        if let Some(tref) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                            cur_qsta_target = Some(tref);
                            if !objectives[oi].target_refs.contains(&tref) {
                                objectives[oi].target_refs.push(tref);
                            }
                        } else {
                            cur_qsta_target = None;
                        }
                    }
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    if let (Some(oi), Some(tref)) = (cur_obj_idx, cur_qsta_target) {
                        let Some(raw_cond) = parse_ctda_subrecord(sub_data) else {
                            continue;
                        };
                        let cond = remapper.remap_condition(raw_cond);
                        if let Some((_, list)) = objectives[oi]
                            .target_conditions
                            .iter_mut()
                            .find(|(r, _)| *r == tref)
                        {
                            list.push(cond);
                        } else {
                            objectives[oi].target_conditions.push((tref, vec![cond]));
                        }
                    }
                }
                _ => {}
            }
        }
        flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
        objectives.retain(|o| !o.text.is_empty() || !o.target_refs.is_empty());

        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !full_name.is_empty() {
                existing.full_name = full_name;
            }
            if let Some(f) = qflags {
                existing.flags = f;
            }
            if let Some(p) = qprio {
                existing.priority = p;
            }
            if let Some(s) = script_id {
                existing.script_id = Some(s);
            }
            for st in stages {
                if let Some(ex) = existing.stages.iter_mut().find(|s| s.index == st.index) {
                    if !st.log_entry.is_empty() {
                        ex.log_entry = st.log_entry;
                    }
                    ex.flags |= st.flags;
                    if !st.result_scripts.is_empty() {
                        ex.result_scripts = st.result_scripts;
                    }
                } else {
                    existing.stages.push(st);
                }
            }
            existing.stages.sort_by_key(|s| s.index);
            for obj in objectives {
                if let Some(ex) = existing.objectives.iter_mut().find(|o| o.index == obj.index) {
                    if !obj.text.is_empty() {
                        ex.text = obj.text;
                    }
                    if !obj.target_refs.is_empty() {
                        ex.target_refs = obj.target_refs;
                    }
                    if !obj.target_conditions.is_empty() {
                        ex.target_conditions = obj.target_conditions;
                    }
                } else {
                    existing.objectives.push(obj);
                }
            }
            existing.objectives.sort_by_key(|o| o.index);
        } else {
            stages.sort_by_key(|s| s.index);
            objectives.sort_by_key(|o| o.index);
            out.insert(
                form_id,
                QuestRecord {
                    form_id,
                    edid,
                    full_name,
                    flags: qflags.unwrap_or(0),
                    priority: qprio.unwrap_or(0),
                    script_id,
                    stages,
                    objectives,
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_dialogue_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    db: &mut DialogueDatabase,
    report: &mut PluginApplyReport,
) -> Result<()> {
    let mut info_index_by_id: HashMap<u32, usize> = HashMap::with_capacity(db.infos.len());
    for (idx, info) in db.infos.iter().enumerate() {
        info_index_by_id.insert(info.form_id, idx);
    }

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
                let raw_dial = u32_le(&buf[pos + 8..pos + 12]);
                let dial_id = current_dial_id.unwrap_or_else(|| remapper.remap(raw_dial));
                apply_topic_info_children_plugin(
                    &buf[pos + 24..pos + size],
                    dial_id,
                    remapper,
                    db,
                    &mut info_index_by_id,
                    report,
                )?;
            }
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"DIAL" {
            let form_id = remapper.remap(raw_id);
            if (flags & REC_FLAG_DELETED) != 0 {
                db.topics.remove(&form_id);
                if let Some(removed_idxs) = db.topic_infos.remove(&form_id) {
                    let removed_set: std::collections::HashSet<usize> =
                        removed_idxs.into_iter().collect();
                    for list in db.speaker_infos.values_mut() {
                        list.retain(|idx| !removed_set.contains(idx));
                    }
                    for &idx in &removed_set {
                        if let Some(info) = db.infos.get_mut(idx) {
                            for number in info.response_numbers.drain(..) {
                                db.emotions.remove(&(info.form_id, number));
                            }
                            info.responses.clear();
                        }
                    }
                }
                current_dial_id = None;
                report.records_deleted += 1;
            } else {
                let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                let mut edid = String::new();
                let mut full_name = String::new();
                let mut data_fields: Option<(u8, Option<u8>)> = None;
                for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                    match &sub_sig {
                        b"EDID" => edid = read_cstr(sub_data),
                        b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                        b"DATA" if !sub_data.is_empty() => {
                            let dtype = sub_data[0];
                            let dflags = if sub_data.len() >= 2 {
                                Some(sub_data[1])
                            } else {
                                None
                            };
                            data_fields = Some((dtype, dflags));
                        }
                        _ => {}
                    }
                }
                if let Some(existing) = db.topics.get_mut(&form_id) {
                    if !edid.is_empty() {
                        existing.edid = edid;
                    }
                    if !full_name.is_empty() {
                        existing.full_name = full_name;
                    }
                    if let Some((dt, df)) = data_fields {
                        existing.dialogue_type = dt;
                        if let Some(f) = df {
                            existing.flags = f;
                        }
                    }
                } else {
                    let (dialogue_type, dflags) = data_fields
                        .map(|(t, f)| (t, f.unwrap_or(0)))
                        .unwrap_or((0, 0));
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
                }
                current_dial_id = Some(form_id);
                report.dialogue_topics_applied += 1;
                report.records_applied += 1;
            }
        }
        pos += 24 + size;
    }

    Ok(())
}

fn apply_topic_info_children_plugin(
    buf: &[u8],
    dial_id: u32,
    remapper: &FormIdRemapper,
    db: &mut DialogueDatabase,
    info_index_by_id: &mut HashMap<u32, usize>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"INFO" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            if let Some(&idx) = info_index_by_id.get(&form_id) {
                let old_dial = db.infos[idx].dial_id;
                for number in db.infos[idx].response_numbers.drain(..) {
                    db.emotions.remove(&(form_id, number));
                }
                db.infos[idx].responses.clear();
                if let Some(list) = db.topic_infos.get_mut(&old_dial) {
                    list.retain(|&i| i != idx);
                }
                for list in db.speaker_infos.values_mut() {
                    list.retain(|&i| i != idx);
                }
            }
            report.records_deleted += 1;
            return Ok(());
        }

        let body = maybe_decompress(flags, raw)?;
        let mut quest_id: Option<u32> = None;
        let mut info_flags: Option<u8> = None;
        let mut prev_info_id: Option<u32> = None;
        let mut prompt_override: Option<String> = None;
        let mut responses = Vec::new();
        let mut response_numbers = Vec::new();
        let mut pending_resp_num: Option<u8> = None;
        let mut pending_emotion = None;
        let mut emotions = Vec::new();
        let mut response_sound_id: Option<u32> = None;
        let mut conditions = Vec::new();
        let mut linked_topics = Vec::new();
        let mut follow_up_infos = Vec::new();
        let mut add_topics = Vec::new();
        let mut speaker_ids = Vec::new();
        let mut speaker_override = None;
        let mut result_scripts: Vec<CompiledScript> = Vec::new();
        let mut end_scripts: Vec<CompiledScript> = Vec::new();
        let mut after_next = false;
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();

        let flush_info_script = |after_next: bool,
                                 result_scripts: &mut Vec<CompiledScript>,
                                 end_scripts: &mut Vec<CompiledScript>,
                                 cur_scda: &mut Option<Vec<u8>>,
                                 cur_scro: &mut Vec<u32>| {
            if let Some(bytecode) = cur_scda.take() {
                if !bytecode.is_empty() {
                    let compiled = CompiledScript {
                        bytecode,
                        refs: std::mem::take(cur_scro),
                    };
                    if after_next {
                        end_scripts.push(compiled);
                    } else {
                        result_scripts.push(compiled);
                    }
                    return;
                }
            }
            cur_scro.clear();
        };

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"DATA" if sub_data.len() >= 3 => {
                    info_flags = Some(sub_data[2]);
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    prev_info_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"QSTI" if sub_data.len() >= 4 => {
                    quest_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"RNAM" if prompt_override.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        prompt_override = Some(s);
                    }
                }
                b"TRDT" if sub_data.len() >= 13 => {
                    pending_resp_num = (sub_data[12] > 0).then_some(sub_data[12]);
                    pending_emotion = DialogueEmotion::from_trdt(sub_data);
                    if response_sound_id.is_none() && sub_data.len() >= 20 {
                        let sid = u32_le(&sub_data[16..20]);
                        if sid != 0 {
                            response_sound_id = Some(remapper.remap(sid));
                        }
                    }
                }
                b"NAM1" => {
                    let s = read_cstr(sub_data);
                    let rnum = pending_resp_num
                        .take()
                        .unwrap_or((responses.len() + 1).min(255) as u8);
                    let emotion = pending_emotion.take();
                    if !s.is_empty() {
                        responses.push(s);
                        response_numbers.push(rnum);
                        if let Some(emotion) = emotion {
                            emotions.push(((form_id, rnum), emotion));
                        }
                    }
                }
                b"TCLT" if sub_data.len() >= 4 => {
                    if let Some(id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        linked_topics.push(id);
                    }
                }
                b"TCFU" if sub_data.len() >= 4 => {
                    if let Some(id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        follow_up_infos.push(id);
                    }
                }
                b"NAME" if sub_data.len() >= 4 => {
                    if let Some(id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        add_topics.push(id);
                    }
                }
                b"ANAM" if sub_data.len() >= 4 => {
                    speaker_override = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"SCHR" => {
                    flush_info_script(
                        after_next,
                        &mut result_scripts,
                        &mut end_scripts,
                        &mut cur_scda,
                        &mut cur_scro,
                    );
                }
                b"NEXT" => {
                    flush_info_script(
                        after_next,
                        &mut result_scripts,
                        &mut end_scripts,
                        &mut cur_scda,
                        &mut cur_scro,
                    );
                    after_next = true;
                }
                b"SCDA" if !sub_data.is_empty() => {
                    cur_scda = Some(sub_data.to_vec());
                }
                b"SCRO" if sub_data.len() >= 4 => {
                    cur_scro.push(remapper.remap(u32_le(&sub_data[0..4])));
                }
                b"SCRV" if sub_data.len() >= 4 => {
                    cur_scro.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    let Some(raw_cond) = parse_ctda_subrecord(sub_data) else {
                        continue;
                    };
                    let cond = remapper.remap_condition(raw_cond);
                    if cond.func_id == CTDA_GET_IS_ID
                        && cond.run_on == 0
                        && cond.cmp_op() == 0
                        && (cond.comp_val - 1.0).abs() < 0.01
                        && cond.param1 != 0
                        && !speaker_ids.contains(&cond.param1)
                    {
                        speaker_ids.push(cond.param1);
                    }
                    conditions.push(cond);
                }
                _ => {}
            }
        }
        flush_info_script(
            after_next,
            &mut result_scripts,
            &mut end_scripts,
            &mut cur_scda,
            &mut cur_scro,
        );
        if let Some(ov) = speaker_override {
            if !speaker_ids.contains(&ov) {
                speaker_ids.push(ov);
            }
        }

        if let Some(&existing_idx) = info_index_by_id.get(&form_id) {
            let ex = &mut db.infos[existing_idx];
            if let Some(q) = quest_id {
                ex.quest_id = q;
            }
            if let Some(fl) = info_flags {
                ex.flags = fl;
            }
            if let Some(pn) = prev_info_id {
                ex.prev_info_id = Some(pn);
            }
            if let Some(p) = prompt_override {
                ex.prompt_override = Some(p);
            }
            if !responses.is_empty() {
                for &number in &ex.response_numbers {
                    db.emotions.remove(&(form_id, number));
                }
                db.emotions.extend(emotions);
                ex.responses = responses;
                ex.response_numbers = response_numbers;
            }
            if let Some(sid) = response_sound_id {
                ex.response_sound_id = Some(sid);
            }
            if !conditions.is_empty() {
                ex.conditions = conditions;
            }
            if !linked_topics.is_empty() {
                ex.linked_topics = linked_topics;
            }
            if !follow_up_infos.is_empty() {
                ex.follow_up_infos = follow_up_infos;
            }
            if !add_topics.is_empty() {
                ex.add_topics = add_topics;
            }
            if !result_scripts.is_empty() {
                ex.result_scripts = result_scripts;
            }
            if !end_scripts.is_empty() {
                ex.end_scripts = end_scripts;
            }
            if !speaker_ids.is_empty() {
                ex.speaker_id = speaker_ids.first().copied();
                for spk in speaker_ids {
                    let list = db.speaker_infos.entry(spk).or_default();
                    if !list.contains(&existing_idx) {
                        list.push(existing_idx);
                    }
                }
            }
            report.dialogue_infos_applied += 1;
            report.records_applied += 1;
        } else if !responses.is_empty()
            || !result_scripts.is_empty()
            || !end_scripts.is_empty()
            || !linked_topics.is_empty()
            || !follow_up_infos.is_empty()
            || !add_topics.is_empty()
        {
            db.emotions.extend(emotions);
            let primary_speaker = speaker_ids.first().copied();
            let idx = db.infos.len();
            db.infos.push(DialogueInfo {
                form_id,
                dial_id,
                quest_id: quest_id.unwrap_or(0),
                flags: info_flags.unwrap_or(0),
                prev_info_id,
                prompt_override,
                responses,
                response_numbers,
                response_sound_id,
                conditions,
                linked_topics,
                follow_up_infos,
                add_topics,
                speaker_id: primary_speaker,
                result_scripts,
                end_scripts,
            });
            info_index_by_id.insert(form_id, idx);
            db.topic_infos.entry(dial_id).or_default().push(idx);
            for spk in speaker_ids {
                db.speaker_infos.entry(spk).or_default().push(idx);
            }
            report.dialogue_infos_applied += 1;
            report.records_applied += 1;
        }
        Ok(())
    })?;
    reorder_topic_infos_by_pnam(dial_id, db);
    Ok(())
}

/// Topologically order a topic's `INFO` list according to Bethesda `PNAM` (`prev_info_id`) links.
/// Roots (`prev_info_id == None` or referencing an info absent from this topic) keep their relative
/// order, while each `INFO` with `prev_info_id == Some(p)` is placed immediately after `p`.
fn reorder_topic_infos_by_pnam(dial_id: u32, db: &mut DialogueDatabase) {
    let Some(list) = db.topic_infos.get(&dial_id) else {
        return;
    };
    if list.len() <= 1 {
        return;
    }
    let has_any_pnam = list.iter().any(|&idx| {
        db.infos
            .get(idx)
            .and_then(|i| i.prev_info_id)
            .is_some()
    });
    if !has_any_pnam {
        return;
    }

    let id_in_topic: HashSet<u32> = list
        .iter()
        .filter_map(|&idx| db.infos.get(idx).map(|i| i.form_id))
        .collect();
    let mut children_after: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for &idx in list {
        let prev = db.infos.get(idx).and_then(|i| i.prev_info_id);
        match prev {
            Some(pid) if pid != 0 && id_in_topic.contains(&pid) => {
                children_after.entry(pid).or_default().push(idx);
            }
            _ => roots.push(idx),
        }
    }

    let mut ordered: Vec<usize> = Vec::with_capacity(list.len());
    let mut visited: HashSet<usize> = HashSet::with_capacity(list.len());
    let mut stack: Vec<usize> = Vec::new();
    for root in roots {
        if !visited.insert(root) {
            continue;
        }
        stack.push(root);
        while let Some(cur) = stack.pop() {
            ordered.push(cur);
            if let Some(fid) = db.infos.get(cur).map(|i| i.form_id) {
                if let Some(nexts) = children_after.get(&fid) {
                    // Push in reverse so earlier siblings pop first (preserving deterministic order).
                    for &nxt in nexts.iter().rev() {
                        if visited.insert(nxt) {
                            stack.push(nxt);
                        }
                    }
                }
            }
        }
    }
    // Append any cycle members cleanly in original order.
    for &idx in list {
        if visited.insert(idx) {
            ordered.push(idx);
        }
    }
    db.topic_infos.insert(dial_id, ordered);
}

fn apply_messages_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, MessageRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"MESG" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut title = String::new();
        let mut desc = String::new();
        let mut dnam_flags = None;
        let mut buttons = Vec::new();
        let mut button_conditions = Vec::new();
        let mut icon_id = None;
        let mut display_time = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if title.is_empty() => title = read_cstr(sub_data),
                b"DESC" if desc.is_empty() => desc = read_cstr(sub_data),
                b"DNAM" if sub_data.len() >= 4 => dnam_flags = Some(u32_le(&sub_data[0..4])),
                b"DNAM" if !sub_data.is_empty() => dnam_flags = Some(sub_data[0] as u32),
                b"INAM" if sub_data.len() >= 4 => {
                    icon_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"TNAM" if sub_data.len() >= 4 => display_time = Some(u32_le(&sub_data[0..4])),
                b"ITXT" => {
                    buttons.push(read_cstr(sub_data));
                    button_conditions.push(Vec::new());
                }
                b"CTDA" => {
                    if let (Some(button), Some(c)) = (button_conditions.last_mut(), parse_ctda_subrecord(sub_data)) {
                        button.push(remapper.remap_condition(c));
                    }
                }
                _ => {}
            }
        }

        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !title.is_empty() {
                existing.title = title;
            }
            if !desc.is_empty() {
                existing.desc = desc;
            }
            if let Some(f) = dnam_flags {
                existing.flags = f;
            }
            if !buttons.is_empty() {
                existing.buttons = buttons;
                existing.button_conditions = button_conditions;
            }
            if let Some(ic) = icon_id {
                existing.icon_id = Some(ic);
            }
            if let Some(dt) = display_time {
                existing.display_time = dt;
            }
        } else {
            out.insert(
                form_id,
                MessageRecord {
                    form_id,
                    edid,
                    title,
                    desc,
                    flags: dnam_flags.unwrap_or(0),
                    buttons,
                    button_conditions,
                    icon_id,
                    display_time: display_time.unwrap_or(0),
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_loading_screens_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut Vec<LoadingScreenRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"LSCR" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            let before = out.len();
            out.retain(|r| r.form_id != form_id);
            if out.len() < before {
                report.records_deleted += 1;
            }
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
        if let Some(existing) = out.iter_mut().find(|r| r.form_id == form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !icon.is_empty() {
                existing.icon = icon;
            }
            if !desc.is_empty() {
                existing.desc = desc;
            }
            report.records_applied += 1;
        } else if !desc.is_empty() || !icon.is_empty() {
            out.push(LoadingScreenRecord {
                form_id,
                edid,
                icon,
                desc,
            });
            report.records_applied += 1;
        }
        Ok(())
    })
}

fn apply_factions_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, String>,
    out_records: &mut HashMap<u32, FactionRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"FACT" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            out_records.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut fflags = 0u32;
        let mut reactions = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if !sub_data.is_empty() => {
                    fflags = if sub_data.len() >= 4 {
                        u32_le(&sub_data[0..4])
                    } else {
                        sub_data[0] as u32
                    };
                }
                b"XNAM" if sub_data.len() >= 12 => {
                    let target = remapper.remap(u32_le(&sub_data[0..4]));
                    let modifier = i32_le(&sub_data[4..8]);
                    let gcr = u32_le(&sub_data[8..12]);
                    if target != 0 {
                        reactions.push(FactionReaction {
                            faction_id: target,
                            modifier,
                            group_combat_reaction: gcr,
                        });
                    }
                }
                _ => {}
            }
        }
        if !edid.is_empty() {
            out.insert(form_id, edid.clone());
        }
        out_records.insert(
            form_id,
            FactionRecord {
                form_id,
                edid,
                full_name,
                flags: fflags,
                reactions,
            },
        );
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_reputations_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ReputationRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"REPU" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut icon = String::new();
        let mut scale_val = None;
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
                        scale_val = Some(v);
                    }
                }
                _ => {}
            }
        }
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !full_name.is_empty() {
                existing.full_name = full_name;
            }
            if !icon.is_empty() {
                existing.icon = icon;
            }
            if let Some(sc) = scale_val {
                existing.positive_threshold = sc;
                existing.negative_threshold = sc;
            }
        } else {
            let sc = scale_val.unwrap_or(30.0);
            out.insert(
                form_id,
                ReputationRecord {
                    form_id,
                    edid,
                    full_name,
                    icon,
                    positive_threshold: sc,
                    negative_threshold: sc,
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_globals_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, GlobalRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"GLOB" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut value_type = None;
        let mut value = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" if !sub_data.is_empty() => value_type = Some(sub_data[0]),
                b"FLTV" if sub_data.len() >= 4 => {
                    let v = f32_le(&sub_data[0..4]);
                    if v.is_finite() {
                        value = Some(v);
                    }
                }
                _ => {}
            }
        }
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if let Some(vt) = value_type {
                existing.value_type = vt;
            }
            if let Some(v) = value {
                existing.value = v;
            }
        } else {
            out.insert(
                form_id,
                GlobalRecord {
                    form_id,
                    edid,
                    value_type: value_type.unwrap_or(b'f'),
                    value: value.unwrap_or(0.0),
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_packages_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, PackageRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"PACK" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut pkdt: Option<(u32, u8)> = None;
        let mut schedule: Option<PackageSchedule> = None;
        let mut location: Option<PackageLocation> = None;
        let mut location_alt: Option<PackageLocation> = None;
        let mut target: Option<PackageTarget> = None;
        let mut conditions = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"PKDT" if sub_data.len() >= 5 => {
                    pkdt = Some((u32_le(&sub_data[0..4]), sub_data[4]));
                }
                b"PSDT" if sub_data.len() >= 5 => {
                    let dur_raw = if sub_data.len() >= 8 {
                        i32_le(&sub_data[4..8])
                    } else {
                        sub_data[4] as i32
                    };
                    schedule = Some(PackageSchedule {
                        month: sub_data[0] as i8,
                        day_of_week: sub_data[1] as i8,
                        date: sub_data[2],
                        hour: sub_data[3] as i8,
                        duration: dur_raw.clamp(0, 255) as u8,
                    });
                }
                b"PLDT" if sub_data.len() >= 12 => {
                    let loc_type = i32_le(&sub_data[0..4]);
                    let raw_loc = u32_le(&sub_data[4..8]);
                    let loc_id = if matches!(loc_type, 0 | 1 | 4) && raw_loc != 0 {
                        remapper.remap(raw_loc)
                    } else {
                        raw_loc
                    };
                    location = Some(PackageLocation {
                        loc_type,
                        loc_id,
                        radius: i32_le(&sub_data[8..12]),
                    });
                }
                b"PLD2" if sub_data.len() >= 12 => {
                    let loc_type = i32_le(&sub_data[0..4]);
                    let raw_loc = u32_le(&sub_data[4..8]);
                    let loc_id = if matches!(loc_type, 0 | 1 | 4) && raw_loc != 0 {
                        remapper.remap(raw_loc)
                    } else {
                        raw_loc
                    };
                    location_alt = Some(PackageLocation {
                        loc_type,
                        loc_id,
                        radius: i32_le(&sub_data[8..12]),
                    });
                }
                b"PTDT" | b"PTD2" if sub_data.len() >= 12 && target.is_none() => {
                    let target_type = i32_le(&sub_data[0..4]);
                    let raw_tid = u32_le(&sub_data[4..8]);
                    let target_id = if matches!(target_type, 0 | 1) && raw_tid != 0 {
                        remapper.remap(raw_tid)
                    } else {
                        raw_tid
                    };
                    target = Some(PackageTarget {
                        target_type,
                        target_id,
                        count_or_dist: i32_le(&sub_data[8..12]),
                    });
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    if let Some(raw_cond) = parse_ctda_subrecord(sub_data) {
                        conditions.push(remapper.remap_condition(raw_cond));
                    }
                }
                _ => {}
            }
        }
        let final_loc = location.or(location_alt);
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if let Some((f, pt)) = pkdt {
                existing.flags = f;
                existing.package_type = pt;
            }
            if let Some(s) = schedule {
                existing.schedule = s;
            }
            if let Some(l) = final_loc {
                existing.location = Some(l);
            }
            if let Some(t) = target {
                existing.target = Some(t);
            }
            if !conditions.is_empty() {
                existing.conditions = conditions;
            }
        } else {
            let (pk_flags, package_type) = pkdt.unwrap_or((0, PACK_TYPE_SANDBOX));
            out.insert(
                form_id,
                PackageRecord {
                    form_id,
                    edid,
                    flags: pk_flags,
                    package_type,
                    schedule: schedule.unwrap_or_default(),
                    location: final_loc,
                    target,
                    conditions,
                    on_begin_script: None,
                    on_end_script: None,
                    on_change_script: None,
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_scripts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ScriptRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"SCPT" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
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
                b"SCDA" => bytecode = sub_data.to_vec(),
                b"SLSD" if sub_data.len() >= 17 => {
                    pending_var = Some((u32_le(&sub_data[0..4]), sub_data[16]));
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
                    refs.push(remapper.remap(u32_le(&sub_data[0..4])));
                }
                b"SCRV" if sub_data.len() >= 4 => {
                    refs.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
                }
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
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_voice_types_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, String>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"VTYP" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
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
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_sounds_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, SoundRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"SOUN" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut filename = String::new();
        let mut parsed_data: Option<(u8, u8, i8, u16, i16, u8, u8)> = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        filename = ensure_sound_prefix(&s);
                    }
                }
                b"SNDD" | b"SNDX" => {
                    if let Some(d) = parse_sound_data_12(sub_data) {
                        parsed_data = Some(d);
                    }
                }
                _ => {}
            }
        }
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if !filename.is_empty() {
                existing.filename = filename;
            }
            if let Some((mn, mx, fa, fl, sa, stp, strt)) = parsed_data {
                existing.min_atten_dist = mn;
                existing.max_atten_dist = mx;
                existing.freq_adj = fa;
                existing.flags = fl;
                existing.static_atten_cb = sa;
                existing.stop_time = stp;
                existing.start_time = strt;
            }
        } else if !filename.is_empty() {
            let (mn, mx, fa, fl, sa, stp, strt) = parsed_data.unwrap_or_default();
            out.insert(
                form_id,
                SoundRecord {
                    form_id,
                    edid,
                    filename,
                    min_atten_dist: mn,
                    max_atten_dist: mx,
                    freq_adj: fa,
                    flags: fl,
                    static_atten_cb: sa,
                    stop_time: stp,
                    start_time: strt,
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}


fn remap_cell_meta(mut cell: CellMeta, remapper: &FormIdRemapper) -> CellMeta {
    cell.owner_id = cell.owner_id.map(|id| remapper.remap(id));
    cell.music_type_id = cell.music_type_id.map(|id| remapper.remap(id));
    cell.lighting_template_id = cell.lighting_template_id.map(|id| remapper.remap(id));
    cell.water_id = cell.water_id.map(|id| remapper.remap(id));
    cell.image_space_id = cell.image_space_id.map(|id| remapper.remap(id));
    cell.encounter_zone_id = cell.encounter_zone_id.map(|id| remapper.remap(id));
    cell.acoustic_space_id = cell.acoustic_space_id.map(|id| remapper.remap(id));
    for rid in &mut cell.region_ids {
        *rid = remapper.remap(*rid);
    }
    cell
}

fn merge_cell_meta(dst: &mut CellMeta, src: &CellMeta) {
    if !src.edid.is_empty() {
        dst.edid = src.edid.clone();
    }
    if !src.full_name.is_empty() {
        dst.full_name = src.full_name.clone();
    }
    if src.owner_id.is_some() {
        dst.owner_id = src.owner_id;
    }
    if src.owner_rank.is_some() {
        dst.owner_rank = src.owner_rank;
    }
    if src.music_type_id.is_some() {
        dst.music_type_id = src.music_type_id;
    }
    if src.lighting.is_some() {
        dst.lighting = src.lighting;
    }
    if src.lighting_template_id.is_some() {
        dst.lighting_template_id = src.lighting_template_id;
    }
    if src.inherit_flags != 0 {
        dst.inherit_flags = src.inherit_flags;
    }
    if src.water_id.is_some() {
        dst.water_id = src.water_id;
    }
    if !src.region_ids.is_empty() {
        dst.region_ids = src.region_ids.clone();
    }
    if src.image_space_id.is_some() {
        dst.image_space_id = src.image_space_id;
    }
    if src.encounter_zone_id.is_some() {
        dst.encounter_zone_id = src.encounter_zone_id;
    }
    if src.acoustic_space_id.is_some() {
        dst.acoustic_space_id = src.acoustic_space_id;
    }
    if src.water_height.is_some() {
        dst.water_height = src.water_height;
    }
}

/// Index persistent/temporary child `REFR`/`ACHR`/`ACRE`/`PGRE` records inside a plugin's cell
/// child `GRUP`, remapping all FormIDs and upserting into `esm`'s global door/actor/marker/radio/XESP maps.
#[allow(clippy::too_many_arguments)]
fn index_plugin_cell_children_buf(
    buf: &[u8],
    owner: DoorOwner,
    world_form_id: Option<u32>,
    world_edid: Option<&str>,
    in_persistent: bool,
    remapper: &FormIdRemapper,
    esm: &mut EsmIndex,
    mut persistent_grid_counts: Option<&mut HashMap<(i32, i32), u32>>,
    report: &mut PluginApplyReport,
) -> u32 {
    let mut pos = 0usize;
    let mut count = 0u32;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            let gtype = u32_le(&buf[pos + 12..pos + 16]);
            let child_persistent = in_persistent || gtype == 8;
            count = count.saturating_add(index_plugin_cell_children_buf(
                &buf[pos + 24..pos + size],
                owner,
                world_form_id,
                world_edid,
                child_persistent,
                remapper,
                esm,
                persistent_grid_counts.as_deref_mut(),
                report,
            ));
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        let is_ref_like = &sig == b"REFR" || &sig == b"ACHR" || &sig == b"ACRE" || &sig == b"PGRE";
        if is_ref_like {
            let form_id = remapper.remap(raw_id);
            if (flags & REC_FLAG_DELETED) != 0 {
                esm.door_portals.retain(|d| d.door_ref_id != form_id);
                esm.map_markers.retain(|m| m.form_id != form_id);
                esm.radio_transmitters.retain(|r| r.refr_id != form_id);
                esm.persistent_actors.remove(&form_id);
                esm.enable_parents.remove(&form_id);
                esm.initially_disabled_refs.remove(&form_id);
                report.records_deleted += 1;
                pos += 24 + size;
                continue;
            }
            count = count.saturating_add(1);
            let init_disabled = (flags & REC_FLAG_INITIALLY_DISABLED) != 0;
            if init_disabled {
                esm.initially_disabled_refs.insert(form_id);
            } else {
                esm.initially_disabled_refs.remove(&form_id);
            }
            let is_actor = &sig == b"ACHR" || &sig == b"ACRE";
            let is_creature = &sig == b"ACRE";
            let raw = &buf[pos + 24..pos + 24 + size];
            if let Ok(body) = maybe_decompress(flags, raw) {
                let mut ref_pos: Option<[f32; 3]> = None;
                let mut ref_rot_z: f32 = 0.0;
                let mut xtel: Option<DoorTeleport> = None;
                let mut base_id: u32 = 0;
                let mut edid = String::new();
                let mut is_map_marker = false;
                let mut marker_name = String::new();
                let mut marker_flags: Option<u8> = None;
                let mut marker_type: Option<u16> = None;
                let mut xrdo: Option<(f32, u8, f32)> = None;
                for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                    match &sub_sig {
                        b"EDID" => edid = read_cstr(sub_data),
                        b"NAME" if sub_data.len() >= 4 => {
                            base_id = remapper.remap(u32_le(&sub_data[0..4]));
                        }
                        b"XESP" if sub_data.len() >= 4 => {
                            if let Some(parent) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                                let opposite =
                                    sub_data.len() >= 5 && (sub_data[4] & XESP_FLAG_OPPOSITE) != 0;
                                esm.enable_parents.insert(form_id, (parent, opposite));
                            }
                        }
                        b"XMRK" if !is_actor => is_map_marker = true,
                        b"FULL" if !is_actor => marker_name = read_cstr(sub_data),
                        b"FNAM" if !is_actor && !sub_data.is_empty() => {
                            marker_flags = Some(sub_data[0]);
                        }
                        b"TNAM" if !is_actor && sub_data.len() >= 2 => {
                            marker_type = Some(u16::from_le_bytes([sub_data[0], sub_data[1]]));
                        }
                        b"XRDO" if !is_actor && sub_data.len() >= 12 => {
                            let radius = f32_le(&sub_data[0..4]);
                            let btype = u32_le(&sub_data[4..8]).min(255) as u8;
                            let static_pct = f32_le(&sub_data[8..12]);
                            if radius.is_finite() && static_pct.is_finite() {
                                xrdo = Some((radius.max(0.0), btype, static_pct.max(0.0)));
                            }
                        }
                        b"DATA" if sub_data.len() >= 12 => {
                            let p = [
                                f32_le(&sub_data[0..4]),
                                f32_le(&sub_data[4..8]),
                                f32_le(&sub_data[8..12]),
                            ];
                            if p[0].is_finite() && p[1].is_finite() && p[2].is_finite() {
                                ref_pos = Some(p);
                            }
                            if sub_data.len() >= 24 {
                                let rz = f32_le(&sub_data[20..24]);
                                if rz.is_finite() {
                                    ref_rot_z = rz;
                                }
                            }
                        }
                        b"XTEL" if !is_actor && sub_data.len() >= 28 => {
                            if let Some(dest_door) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                                let dp = [
                                    f32_le(&sub_data[4..8]),
                                    f32_le(&sub_data[8..12]),
                                    f32_le(&sub_data[12..16]),
                                ];
                                let dr = [
                                    f32_le(&sub_data[16..20]),
                                    f32_le(&sub_data[20..24]),
                                    f32_le(&sub_data[24..28]),
                                ];
                                let dflags = if sub_data.len() >= 32 {
                                    u32_le(&sub_data[28..32])
                                } else {
                                    0
                                };
                                if dp.iter().all(|v| v.is_finite()) {
                                    xtel = Some(DoorTeleport {
                                        dest_door_ref_id: dest_door,
                                        dest_pos: dp,
                                        dest_rot: dr,
                                        flags: dflags,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }

                if in_persistent || xtel.is_some() || is_map_marker || xrdo.is_some() {
                    esm.door_owners.insert(form_id, owner);
                    if let Some(sp) = ref_pos {
                        esm.persistent_positions.insert(form_id, sp);
                    }
                }
                if let (Some(counts), Some(sp)) = (persistent_grid_counts.as_deref_mut(), ref_pos) {
                    let g = (
                        (sp[0] / 4096.0).floor() as i32,
                        (sp[1] / 4096.0).floor() as i32,
                    );
                    let entry = counts.entry(g).or_insert(0);
                    *entry = entry.saturating_add(1);
                }
                if let (Some(xt), Some(sp)) = (xtel, ref_pos) {
                    let portal = DoorPortalRecord {
                        door_ref_id: form_id,
                        source_owner: owner,
                        source_pos: sp,
                        dest_door_ref_id: xt.dest_door_ref_id,
                        dest_pos: xt.dest_pos,
                        dest_rot: xt.dest_rot,
                        flags: xt.flags,
                    };
                    if let Some(ex) = esm
                        .door_portals
                        .iter_mut()
                        .find(|p| p.door_ref_id == form_id)
                    {
                        *ex = portal;
                    } else {
                        esm.door_portals.push(portal);
                    }
                }
                if !is_actor && (is_map_marker || base_id == FORM_ID_MAP_MARKER_BASE) {
                    if let Some(existing) =
                        esm.map_markers.iter_mut().find(|m| m.form_id == form_id)
                    {
                        if !edid.is_empty() {
                            existing.edid = edid.clone();
                        }
                        if !marker_name.is_empty() {
                            existing.full_name = marker_name;
                        }
                        if let Some(f) = marker_flags {
                            existing.flags = f;
                        }
                        if let Some(t) = marker_type {
                            existing.marker_type = t;
                        }
                        if let Some(sp) = ref_pos {
                            existing.pos = sp;
                            existing.rot_z = ref_rot_z;
                        }
                    } else if let Some(sp) = ref_pos {
                        esm.map_markers.push(MapMarkerRecord {
                            form_id,
                            edid: edid.clone(),
                            full_name: marker_name,
                            world_id: world_form_id.unwrap_or(0),
                            world_edid: world_edid.unwrap_or_default().to_string(),
                            pos: sp,
                            rot_z: ref_rot_z,
                            flags: marker_flags.unwrap_or(0),
                            marker_type: marker_type.unwrap_or(0),
                        });
                    }
                    report.records_applied += 1;
                }
                if !is_actor && base_id != 0 {
                    if let Some((radius, broadcast_type, static_pct)) = xrdo {
                        let world_or_cell_id = match owner {
                            DoorOwner::Interior { cell_idx } => esm
                                .interior_cells
                                .get(cell_idx)
                                .map(|c| c.form_id)
                                .unwrap_or(0),
                            DoorOwner::World { world_idx } => {
                                esm.worlds.get(world_idx).map(|w| w.form_id).unwrap_or(0)
                            }
                        };
                        let tact = esm.talking_activators.get(&base_id);
                        let name = tact
                            .map(|t| {
                                if !t.name.is_empty() {
                                    t.name.clone()
                                } else {
                                    t.edid.clone()
                                }
                            })
                            .or_else(|| {
                                esm.base_objects.get(&base_id).map(|b| {
                                    if !b.full_name.is_empty() {
                                        b.full_name.clone()
                                    } else {
                                        b.edid.clone()
                                    }
                                })
                            })
                            .unwrap_or_default();
                        let voice_type_id = tact.and_then(|t| t.voice_type_id);
                        let tx = RadioTransmitter {
                            refr_id: form_id,
                            base_id,
                            world_or_cell_id,
                            pos: ref_pos.unwrap_or([0.0; 3]),
                            radius,
                            broadcast_type,
                            static_pct,
                            name,
                            voice_type_id,
                            initially_disabled: init_disabled,
                        };
                        if let Some(ex) = esm
                            .radio_transmitters
                            .iter_mut()
                            .find(|r| r.refr_id == form_id)
                        {
                            *ex = tx;
                        } else {
                            esm.radio_transmitters.push(tx);
                            esm.radio_transmitters.sort_by_key(|r| r.refr_id);
                        }
                    }
                }
                if is_actor && in_persistent && base_id != 0 {
                    if let Some(sp) = ref_pos {
                        esm.persistent_actors.insert(
                            form_id,
                            PersistentActorMeta {
                                ref_id: form_id,
                                base_id,
                                is_creature,
                                edid,
                                home_owner: owner,
                                home_pos: sp,
                                home_rot_z: ref_rot_z,
                            },
                        );
                    }
                }
            }
        }
        pos += 24 + size;
    }
    count
}

fn apply_cells_plugin(
    buf: &[u8],
    base_file_offset: u64,
    plugin_idx: u8,
    remapper: &FormIdRemapper,
    esm: &mut EsmIndex,
    report: &mut PluginApplyReport,
) -> Result<()> {
    #[derive(Clone, Copy)]
    enum LastCellTarget {
        Interior(usize),
        World(usize, usize),
    }

    let mut pos = 0usize;
    let mut last_target: Option<LastCellTarget> = None;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            let gtype = u32_le(&buf[pos + 12..pos + 16]);
            let child_off = base_file_offset + (pos as u64) + 24;
            let child_buf = &buf[pos + 24..pos + size];
            match gtype {
                2 | 3 | 4 | 5 => {
                    apply_cells_plugin(child_buf, child_off, plugin_idx, remapper, esm, report)?;
                }
                6 => {
                    let span = PluginSpan {
                        plugin_idx,
                        offset: child_off,
                        len: (size - 24) as u64,
                    };
                    if let Some(tgt) = last_target {
                        match tgt {
                            LastCellTarget::Interior(ci) => {
                                if let Some(c) = esm.interior_cells.get_mut(ci) {
                                    c.overlay_child_grups.push(span);
                                }
                                let added = index_plugin_cell_children_buf(
                                    child_buf,
                                    DoorOwner::Interior { cell_idx: ci },
                                    None,
                                    None,
                                    false,
                                    remapper,
                                    esm,
                                    None,
                                    report,
                                );
                                if let Some(c) = esm.interior_cells.get_mut(ci) {
                                    if c.ref_count == CELL_REF_COUNT_UNKNOWN {
                                        c.ref_count = added;
                                    } else {
                                        c.ref_count = c.ref_count.saturating_add(added);
                                    }
                                }
                            }
                            LastCellTarget::World(wi, ci) => {
                                let (wid, wedid) = match esm.worlds.get(wi) {
                                    Some(w) => (w.form_id, w.edid.clone()),
                                    None => (0, String::new()),
                                };
                                if let Some(c) =
                                    esm.worlds.get_mut(wi).and_then(|w| w.cells.get_mut(ci))
                                {
                                    c.overlay_child_grups.push(span);
                                }
                                let added = index_plugin_cell_children_buf(
                                    child_buf,
                                    DoorOwner::World { world_idx: wi },
                                    Some(wid),
                                    Some(&wedid),
                                    false,
                                    remapper,
                                    esm,
                                    None,
                                    report,
                                );
                                if let Some(c) =
                                    esm.worlds.get_mut(wi).and_then(|w| w.cells.get_mut(ci))
                                {
                                    if c.ref_count == CELL_REF_COUNT_UNKNOWN {
                                        c.ref_count = added;
                                    } else {
                                        c.ref_count = c.ref_count.saturating_add(added);
                                    }
                                }
                            }
                        }
                    }
                    last_target = None;
                }
                _ => {}
            }
            pos += size;
            continue;
        }

        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"CELL" {
            let form_id = remapper.remap(raw_id);
            if (flags & REC_FLAG_DELETED) != 0 {
                let before = esm.interior_cells.len();
                esm.interior_cells.retain(|c| c.form_id != form_id);
                if esm.interior_cells.len() < before {
                    report.records_deleted += 1;
                }
                for w in &mut esm.worlds {
                    let wb = w.cells.len();
                    w.cells.retain(|c| c.form_id != form_id);
                    if w.cells.len() < wb {
                        w.grid_index.clear();
                        for (idx, c) in w.cells.iter().enumerate() {
                            if let Some(g) = c.grid {
                                w.grid_index.insert(g, idx);
                            }
                        }
                        report.records_deleted += 1;
                    }
                }
                last_target = None;
                pos += 24 + size;
                continue;
            }
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let parsed = remap_cell_meta(parse_cell_meta(form_id, None, &body), remapper);
            if let Some(ci) = esm.interior_cells.iter().position(|c| c.form_id == form_id) {
                merge_cell_meta(&mut esm.interior_cells[ci], &parsed);
                last_target = Some(LastCellTarget::Interior(ci));
                report.cells_updated += 1;
                report.records_applied += 1;
            } else if let Some((wi, ci)) = esm.worlds.iter().enumerate().find_map(|(wi, w)| {
                w.cells
                    .iter()
                    .position(|c| c.form_id == form_id)
                    .map(|ci| (wi, ci))
            }) {
                merge_cell_meta(&mut esm.worlds[wi].cells[ci], &parsed);
                last_target = Some(LastCellTarget::World(wi, ci));
                report.cells_updated += 1;
                report.records_applied += 1;
            } else {
                let new_ci = esm.interior_cells.len();
                esm.interior_cells.push(parsed);
                last_target = Some(LastCellTarget::Interior(new_ci));
                report.cells_added += 1;
                report.records_applied += 1;
            }
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_world_meta_body(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> WorldMeta {
    let mut w = WorldMeta {
        form_id,
        ..WorldMeta::default()
    };
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => w.edid = read_cstr(sub_data),
            b"FULL" => w.full_name = read_cstr(sub_data),
            b"ZNAM" if sub_data.len() >= 4 => {
                w.music_type_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"WNAM" if sub_data.len() >= 4 => {
                w.parent_world_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"PNAM" if sub_data.len() >= 2 => {
                w.parent_use_flags = u16::from_le_bytes([sub_data[0], sub_data[1]]);
            }
            b"CNAM" if sub_data.len() >= 4 => {
                w.climate_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"INAM" if sub_data.len() >= 4 => {
                w.image_space_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"NAM2" if sub_data.len() >= 4 => {
                w.water_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"DATA" if !sub_data.is_empty() => {
                w.flags = sub_data[0];
            }
            b"NAM0" if sub_data.len() >= 8 => {
                w.object_bounds_min = Some([f32_le(&sub_data[0..4]), f32_le(&sub_data[4..8])]);
            }
            b"NAM9" if sub_data.len() >= 8 => {
                w.object_bounds_max = Some([f32_le(&sub_data[0..4]), f32_le(&sub_data[4..8])]);
            }
            b"ONAM" if sub_data.len() >= 12 => {
                w.parent_map_scale = f32_le(&sub_data[0..4]);
                w.parent_map_offset = [f32_le(&sub_data[4..8]), f32_le(&sub_data[8..12])];
            }
            b"DNAM" if sub_data.len() >= 8 => {
                let lh = f32_le(&sub_data[0..4]);
                let wh = f32_le(&sub_data[4..8]);
                if lh.is_finite() {
                    w.default_land_height = Some(lh);
                }
                if wh.is_finite() && wh.abs() < 1e9 {
                    w.default_water_height = Some(wh);
                }
            }
            b"NAM3" if sub_data.len() >= 4 => {
                w.lod_water_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"NAM4" if sub_data.len() >= 4 => {
                let h = f32_le(&sub_data[0..4]);
                if h.is_finite() && h.abs() < 1e9 {
                    w.lod_water_height = Some(h);
                }
            }
            _ => {}
        }
    }
    w
}

#[allow(clippy::too_many_arguments)]
fn apply_world_children_plugin(
    buf: &[u8],
    base_file_offset: u64,
    plugin_idx: u8,
    world_idx: usize,
    is_world_root: bool,
    remapper: &FormIdRemapper,
    esm: &mut EsmIndex,
    persistent_grid_counts: &mut HashMap<(i32, i32), u32>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    let mut pos = 0usize;
    let mut last_cell_was_persistent = false;
    let mut last_cell_idx: Option<usize> = None;

    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            let gtype = u32_le(&buf[pos + 12..pos + 16]);
            let child_off = base_file_offset + (pos as u64) + 24;
            let child_buf = &buf[pos + 24..pos + size];
            match gtype {
                2 | 3 | 4 | 5 => {
                    apply_world_children_plugin(
                        child_buf,
                        child_off,
                        plugin_idx,
                        world_idx,
                        false,
                        remapper,
                        esm,
                        persistent_grid_counts,
                        report,
                    )?;
                }
                6 => {
                    let span = PluginSpan {
                        plugin_idx,
                        offset: child_off,
                        len: (size - 24) as u64,
                    };
                    let (wid, wedid) = match esm.worlds.get(world_idx) {
                        Some(w) => (w.form_id, w.edid.clone()),
                        None => (0, String::new()),
                    };
                    if last_cell_was_persistent {
                        if let Some(w) = esm.worlds.get_mut(world_idx) {
                            w.overlay_persistent_grups.push(span);
                        }
                        let _ = index_plugin_cell_children_buf(
                            child_buf,
                            DoorOwner::World { world_idx },
                            Some(wid),
                            Some(&wedid),
                            true,
                            remapper,
                            esm,
                            Some(persistent_grid_counts),
                            report,
                        );
                    } else if let Some(ci) = last_cell_idx {
                        if let Some(c) = esm
                            .worlds
                            .get_mut(world_idx)
                            .and_then(|w| w.cells.get_mut(ci))
                        {
                            c.overlay_child_grups.push(span);
                        }
                        let added = index_plugin_cell_children_buf(
                            child_buf,
                            DoorOwner::World { world_idx },
                            Some(wid),
                            Some(&wedid),
                            false,
                            remapper,
                            esm,
                            None,
                            report,
                        );
                        if let Some(c) = esm
                            .worlds
                            .get_mut(world_idx)
                            .and_then(|w| w.cells.get_mut(ci))
                        {
                            if c.ref_count == CELL_REF_COUNT_UNKNOWN {
                                c.ref_count = added;
                            } else {
                                c.ref_count = c.ref_count.saturating_add(added);
                            }
                        }
                    }
                    last_cell_was_persistent = false;
                    last_cell_idx = None;
                }
                _ => {}
            }
            pos += size;
            continue;
        }

        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"CELL" {
            let form_id = remapper.remap(raw_id);
            if (flags & REC_FLAG_DELETED) != 0 {
                if let Some(w) = esm.worlds.get_mut(world_idx) {
                    let wb = w.cells.len();
                    w.cells.retain(|c| c.form_id != form_id);
                    if w.cells.len() < wb {
                        w.grid_index.clear();
                        for (idx, c) in w.cells.iter().enumerate() {
                            if let Some(g) = c.grid {
                                w.grid_index.insert(g, idx);
                            }
                        }
                        report.records_deleted += 1;
                    }
                }
                last_cell_was_persistent = false;
                last_cell_idx = None;
                pos += 24 + size;
                continue;
            }
            let wid = esm.worlds.get(world_idx).map(|w| w.form_id);
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let parsed = remap_cell_meta(parse_cell_meta(form_id, wid, &body), remapper);
            if is_world_root && parsed.grid.is_none() {
                last_cell_was_persistent = true;
                last_cell_idx = None;
            } else {
                last_cell_was_persistent = false;
                if let Some(w) = esm.worlds.get_mut(world_idx) {
                    let existing_ci = w
                        .cells
                        .iter()
                        .position(|c| c.form_id == form_id)
                        .or_else(|| parsed.grid.and_then(|g| w.grid_index.get(&g).copied()));
                    if let Some(ci) = existing_ci {
                        merge_cell_meta(&mut w.cells[ci], &parsed);
                        last_cell_idx = Some(ci);
                        report.cells_updated += 1;
                        report.records_applied += 1;
                    } else {
                        let new_ci = w.cells.len();
                        let grid = parsed.grid;
                        w.cells.push(parsed);
                        if let Some(g) = grid {
                            w.grid_index.insert(g, new_ci);
                        }
                        last_cell_idx = Some(new_ci);
                        report.cells_added += 1;
                        report.records_applied += 1;
                    }
                }
            }
        }
        pos += 24 + size;
    }
    Ok(())
}

fn apply_worlds_plugin(
    buf: &[u8],
    base_file_offset: u64,
    plugin_idx: u8,
    remapper: &FormIdRemapper,
    esm: &mut EsmIndex,
    report: &mut PluginApplyReport,
) -> Result<()> {
    let mut pos = 0usize;
    let mut last_world_idx: Option<usize> = None;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            let gtype = u32_le(&buf[pos + 12..pos + 16]);
            if gtype == 1 {
                let raw_wid = u32_le(&buf[pos + 8..pos + 12]);
                let target_wi = last_world_idx.or_else(|| {
                    let wid = remapper.remap(raw_wid);
                    esm.worlds.iter().position(|w| w.form_id == wid)
                });
                if let Some(wi) = target_wi {
                    let mut persistent_grid_counts: HashMap<(i32, i32), u32> = HashMap::new();
                    apply_world_children_plugin(
                        &buf[pos + 24..pos + size],
                        base_file_offset + (pos as u64) + 24,
                        plugin_idx,
                        wi,
                        true,
                        remapper,
                        esm,
                        &mut persistent_grid_counts,
                        report,
                    )?;
                    if let Some(w) = esm.worlds.get_mut(wi) {
                        for (g, cnt) in persistent_grid_counts {
                            if let Some(&ci) = w.grid_index.get(&g) {
                                if w.cells[ci].ref_count == CELL_REF_COUNT_UNKNOWN {
                                    w.cells[ci].ref_count = cnt;
                                } else {
                                    w.cells[ci].ref_count =
                                        w.cells[ci].ref_count.saturating_add(cnt);
                                }
                            }
                        }
                    }
                }
            }
            pos += size;
            continue;
        }

        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"WRLD" {
            let form_id = remapper.remap(raw_id);
            if (flags & REC_FLAG_DELETED) != 0 {
                let before = esm.worlds.len();
                esm.worlds.retain(|w| w.form_id != form_id);
                if esm.worlds.len() < before {
                    report.records_deleted += 1;
                }
                last_world_idx = None;
                pos += 24 + size;
                continue;
            }
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let parsed = parse_world_meta_body(form_id, &body, Some(remapper));
            if let Some(wi) = esm.worlds.iter().position(|w| w.form_id == form_id) {
                let w = &mut esm.worlds[wi];
                if !parsed.edid.is_empty() {
                    w.edid = parsed.edid;
                }
                if !parsed.full_name.is_empty() {
                    w.full_name = parsed.full_name;
                }
                if parsed.music_type_id.is_some() {
                    w.music_type_id = parsed.music_type_id;
                }
                if parsed.parent_world_id.is_some() {
                    w.parent_world_id = parsed.parent_world_id;
                }
                if parsed.parent_use_flags != 0 {
                    w.parent_use_flags = parsed.parent_use_flags;
                }
                if parsed.climate_id.is_some() {
                    w.climate_id = parsed.climate_id;
                }
                if parsed.image_space_id.is_some() {
                    w.image_space_id = parsed.image_space_id;
                }
                if parsed.water_id.is_some() {
                    w.water_id = parsed.water_id;
                }
                if parsed.flags != 0 {
                    w.flags = parsed.flags;
                }
                if parsed.object_bounds_min.is_some() {
                    w.object_bounds_min = parsed.object_bounds_min;
                }
                if parsed.object_bounds_max.is_some() {
                    w.object_bounds_max = parsed.object_bounds_max;
                }
                if parsed.default_land_height.is_some() {
                    w.default_land_height = parsed.default_land_height;
                }
                if parsed.default_water_height.is_some() {
                    w.default_water_height = parsed.default_water_height;
                }
                if parsed.lod_water_id.is_some() {
                    w.lod_water_id = parsed.lod_water_id;
                }
                if parsed.lod_water_height.is_some() {
                    w.lod_water_height = parsed.lod_water_height;
                }
                last_world_idx = Some(wi);
                report.records_applied += 1;
            } else {
                let new_wi = esm.worlds.len();
                esm.worlds.push(parsed);
                last_world_idx = Some(new_wi);
                report.worlds_added += 1;
                report.records_applied += 1;
            }
        }
        pos += 24 + size;
    }
    Ok(())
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

    fn read_into_at(&mut self, offset: u64, len: usize, buf: &mut Vec<u8>) -> Result<()> {
        self.seek_to(offset)?;
        buf.resize(len, 0);
        self.reader.read_exact(buf)?;
        self.pos += len as u64;
        Ok(())
    }
}

#[derive(Default)]
struct RefEnableIndex {
    enable_parents: HashMap<u32, (u32, bool)>,
    initially_disabled: HashSet<u32>,
    /// Collected persistent `REFR::XRDO` records:
    /// `(refr_id, base_id, owner, pos, radius, broadcast_type, static_pct, initially_disabled)`.
    raw_radios: Vec<(u32, u32, DoorOwner, [f32; 3], f32, u8, f32, bool)>,
    /// Milestone M12: `ACHR::XMRC` merchant container links (`actor_ref -> container_ref`).
    merchant_links: HashMap<u32, u32>,
    /// Milestone M12: persistent non-actor `REFR -> base` (pruned to merchant chests at the end).
    persistent_ref_bases: HashMap<u32, u32>,
    scratch: Vec<u8>,
}

/// Fast subrecord scanner extracting `(parent_ref_id, opposite)` from an `XESP` subrecord if present.
fn find_xesp_in_record(flags: u32, raw: &[u8]) -> Option<(u32, bool)> {
    let scan = |body: &[u8]| -> Option<(u32, bool)> {
        for (sig, data) in SubrecordIter::new(body) {
            if &sig == b"XESP" && data.len() >= 4 {
                let parent = u32_le(&data[0..4]);
                if parent != 0 {
                    let opposite = data.len() >= 5 && (data[4] & XESP_FLAG_OPPOSITE) != 0;
                    return Some((parent, opposite));
                }
            }
        }
        None
    };
    if (flags & REC_FLAG_COMPRESSED) != 0 {
        let body = maybe_decompress(flags, raw).ok()?;
        scan(&body)
    } else {
        scan(raw)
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
    world_edid: Option<&str>,
    is_world_root: bool,
    out_cells: &mut Vec<CellMeta>,
    mut persistent_out: Option<&mut Option<ByteSpan>>,
    mut persistent_grid_counts: Option<&mut HashMap<(i32, i32), u32>>,
    door_owners: &mut HashMap<u32, DoorOwner>,
    door_portals: &mut Vec<DoorPortalRecord>,
    persistent_actors: &mut HashMap<u32, PersistentActorMeta>,
    persistent_positions: &mut HashMap<u32, [f32; 3]>,
    map_markers: &mut Vec<MapMarkerRecord>,
    enable_idx: &mut RefEnableIndex,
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
                        world_edid,
                        false,
                        out_cells,
                        None,
                        persistent_grid_counts.as_deref_mut(),
                        door_owners,
                        door_portals,
                        persistent_actors,
                        persistent_positions,
                        map_markers,
                        enable_idx,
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
                            let _ = index_persistent_refrs_in_child_grup(
                                reader,
                                span,
                                DoorOwner::World { world_idx: wi },
                                world_form_id,
                                world_edid,
                                persistent_grid_counts.as_deref_mut(),
                                door_owners,
                                door_portals,
                                persistent_actors,
                                persistent_positions,
                                map_markers,
                                enable_idx,
                            )?;
                        }
                    } else if !out_cells.is_empty() {
                        let cell_idx = out_cells.len() - 1;
                        out_cells[cell_idx].child_grup = Some(span);
                        // For interior cells, also index persistent REFR/ACHR/ACRE (gtype == 8) for O(1) XTEL & QSTA lookup,
                        // and count all non-deleted REFR/ACHR/ACRE headers across persistent & temporary children.
                        if world_idx.is_none() {
                            out_cells[cell_idx].ref_count = index_persistent_refrs_in_child_grup(
                                reader,
                                span,
                                DoorOwner::Interior { cell_idx },
                                None,
                                None,
                                None,
                                door_owners,
                                door_portals,
                                persistent_actors,
                                persistent_positions,
                                map_markers,
                                enable_idx,
                            )?;
                        } else {
                            out_cells[cell_idx].ref_count =
                                count_refs_in_child_grup(reader, span, enable_idx)?;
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

/// Count non-deleted `REFR`/`ACHR`/`ACRE` records inside a cell child `GRUP` and collect their
/// `InitiallyDisabled` flags and `XESP` enable-parent links (skipping `LAND`/`NAVM` payloads).
fn count_refs_in_child_grup(
    reader: &mut BufferedCursor,
    span: ByteSpan,
    enable_idx: &mut RefEnableIndex,
) -> Result<u32> {
    let mut pos = span.offset;
    let end = span.offset + span.len;
    let mut hdr = [0u8; 24];
    let mut count = 0u32;
    while pos + 24 <= end {
        reader.read_exact_at(pos, &mut hdr)?;
        let sig: [u8; 4] = hdr[0..4].try_into().unwrap();
        let size = u32_le(&hdr[4..8]) as u64;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > end {
                break;
            }
            count = count.saturating_add(count_refs_in_child_grup(
                reader,
                ByteSpan {
                    offset: pos + 24,
                    len: size - 24,
                },
                enable_idx,
            )?);
            pos += size;
        } else {
            let flags = u32_le(&hdr[8..12]);
            let form_id = u32_le(&hdr[12..16]);
            let rec_end = pos + 24 + size;
            if rec_end > end {
                break;
            }
            if (&sig == b"REFR" || &sig == b"ACHR" || &sig == b"ACRE")
                && (flags & REC_FLAG_DELETED) == 0
            {
                count = count.saturating_add(1);
                if (flags & REC_FLAG_INITIALLY_DISABLED) != 0 {
                    enable_idx.initially_disabled.insert(form_id);
                }
                // `XESP` needs at least 6-byte header + 4-byte FormID; cap single-ref scan at 1 MiB.
                if (10..=1_048_576).contains(&size)
                    && reader
                        .read_into_at(pos + 24, size as usize, &mut enable_idx.scratch)
                        .is_ok()
                {
                    if let Some(link) = find_xesp_in_record(flags, &enable_idx.scratch) {
                        enable_idx.enable_parents.insert(form_id, link);
                    }
                }
            }
            pos = rec_end;
        }
    }
    Ok(count)
}

/// Index `gtype == 8` (Persistent Children) `REFR`/`ACHR`/`ACRE` FormIDs, `XTEL` portals,
/// actor metadata, map markers, and positions inside a cell child `GRUP` (`gtype == 6`), and
/// count non-deleted `REFR`/`ACHR`/`ACRE` headers across child groups.
#[allow(clippy::too_many_arguments)]
fn index_persistent_refrs_in_child_grup(
    reader: &mut BufferedCursor,
    span: ByteSpan,
    owner: DoorOwner,
    world_form_id: Option<u32>,
    world_edid: Option<&str>,
    mut persistent_grid_counts: Option<&mut HashMap<(i32, i32), u32>>,
    door_owners: &mut HashMap<u32, DoorOwner>,
    door_portals: &mut Vec<DoorPortalRecord>,
    persistent_actors: &mut HashMap<u32, PersistentActorMeta>,
    persistent_positions: &mut HashMap<u32, [f32; 3]>,
    map_markers: &mut Vec<MapMarkerRecord>,
    enable_idx: &mut RefEnableIndex,
) -> Result<u32> {
    let mut pos = span.offset;
    let end = span.offset + span.len;
    let mut hdr = [0u8; 24];
    let mut total_refs = 0u32;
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
                total_refs = total_refs.saturating_add(index_refr_headers_buf(
                    &buf,
                    owner,
                    world_form_id,
                    world_edid,
                    persistent_grid_counts.as_deref_mut(),
                    door_owners,
                    door_portals,
                    persistent_actors,
                    persistent_positions,
                    map_markers,
                    enable_idx,
                ));
            } else {
                total_refs = total_refs.saturating_add(count_refs_in_child_grup(
                    reader,
                    ByteSpan {
                        offset: pos + 24,
                        len: size - 24,
                    },
                    enable_idx,
                )?);
            }
            pos += size;
        } else {
            let flags = u32_le(&hdr[8..12]);
            let form_id = u32_le(&hdr[12..16]);
            if &sig == b"REFR" || &sig == b"ACHR" || &sig == b"ACRE" {
                door_owners.insert(form_id, owner);
                if (flags & REC_FLAG_DELETED) == 0 {
                    total_refs = total_refs.saturating_add(1);
                }
            }
            let rec_end = pos + 24 + size;
            if rec_end > end {
                break;
            }
            pos = rec_end;
        }
    }
    Ok(total_refs)
}

#[allow(clippy::too_many_arguments)]
fn index_refr_headers_buf(
    buf: &[u8],
    owner: DoorOwner,
    world_form_id: Option<u32>,
    world_edid: Option<&str>,
    mut persistent_grid_counts: Option<&mut HashMap<(i32, i32), u32>>,
    door_owners: &mut HashMap<u32, DoorOwner>,
    door_portals: &mut Vec<DoorPortalRecord>,
    persistent_actors: &mut HashMap<u32, PersistentActorMeta>,
    persistent_positions: &mut HashMap<u32, [f32; 3]>,
    map_markers: &mut Vec<MapMarkerRecord>,
    enable_idx: &mut RefEnableIndex,
) -> u32 {
    let mut pos = 0usize;
    let mut count = 0u32;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            count = count.saturating_add(index_refr_headers_buf(
                &buf[pos + 24..pos + size],
                owner,
                world_form_id,
                world_edid,
                persistent_grid_counts.as_deref_mut(),
                door_owners,
                door_portals,
                persistent_actors,
                persistent_positions,
                map_markers,
                enable_idx,
            ));
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let form_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        if (&sig == b"REFR" || &sig == b"ACHR" || &sig == b"ACRE")
            && (flags & REC_FLAG_DELETED) == 0
        {
            count = count.saturating_add(1);
            door_owners.insert(form_id, owner);
            if (flags & REC_FLAG_INITIALLY_DISABLED) != 0 {
                enable_idx.initially_disabled.insert(form_id);
            }
            let is_actor = &sig == b"ACHR" || &sig == b"ACRE";
            let is_creature = &sig == b"ACRE";
            let raw = &buf[pos + 24..pos + 24 + size];
            if let Ok(body) = maybe_decompress(flags, raw) {
                let mut ref_pos: Option<[f32; 3]> = None;
                let mut ref_rot_z: f32 = 0.0;
                let mut xtel: Option<DoorTeleport> = None;
                let mut base_id: u32 = 0;
                let mut edid = String::new();
                let mut is_map_marker = false;
                let mut marker_name = String::new();
                let mut marker_flags: u8 = 0;
                let mut marker_type: u16 = 0;
                let mut xrdo: Option<(f32, u8, f32)> = None;
                let mut merchant_cont: Option<u32> = None;
                for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                    match &sub_sig {
                        b"EDID" => edid = read_cstr(sub_data),
                        b"NAME" if sub_data.len() >= 4 => {
                            base_id = u32_le(&sub_data[0..4]);
                        }
                        b"XMRC" if is_actor && sub_data.len() >= 4 => {
                            let c = u32_le(&sub_data[0..4]);
                            if c != 0 {
                                merchant_cont = Some(c);
                            }
                        }
                        b"XESP" if sub_data.len() >= 4 => {
                            let parent = u32_le(&sub_data[0..4]);
                            if parent != 0 {
                                let opposite =
                                    sub_data.len() >= 5 && (sub_data[4] & XESP_FLAG_OPPOSITE) != 0;
                                enable_idx.enable_parents.insert(form_id, (parent, opposite));
                            }
                        }
                        b"XMRK" if !is_actor => is_map_marker = true,
                        b"FULL" if !is_actor => marker_name = read_cstr(sub_data),
                        b"FNAM" if !is_actor && !sub_data.is_empty() => {
                            marker_flags = sub_data[0];
                        }
                        b"TNAM" if !is_actor && sub_data.len() >= 2 => {
                            marker_type = u16::from_le_bytes([sub_data[0], sub_data[1]]);
                        }
                        b"XRDO" if !is_actor && sub_data.len() >= 12 => {
                            let radius = f32_le(&sub_data[0..4]);
                            let btype = u32_le(&sub_data[4..8]).min(255) as u8;
                            let static_pct = f32_le(&sub_data[8..12]);
                            if radius.is_finite() && static_pct.is_finite() {
                                xrdo = Some((radius.max(0.0), btype, static_pct.max(0.0)));
                            }
                        }
                        b"DATA" if sub_data.len() >= 12 => {
                            let p = [
                                f32_le(&sub_data[0..4]),
                                f32_le(&sub_data[4..8]),
                                f32_le(&sub_data[8..12]),
                            ];
                            if p[0].is_finite() && p[1].is_finite() && p[2].is_finite() {
                                ref_pos = Some(p);
                                persistent_positions.insert(form_id, p);
                            }
                            if sub_data.len() >= 24 {
                                let rz = f32_le(&sub_data[20..24]);
                                if rz.is_finite() {
                                    ref_rot_z = rz;
                                }
                            }
                        }
                        b"XTEL" if !is_actor && sub_data.len() >= 28 => {
                            let dest_door = u32_le(&sub_data[0..4]);
                            let dp = [
                                f32_le(&sub_data[4..8]),
                                f32_le(&sub_data[8..12]),
                                f32_le(&sub_data[12..16]),
                            ];
                            let dr = [
                                f32_le(&sub_data[16..20]),
                                f32_le(&sub_data[20..24]),
                                f32_le(&sub_data[24..28]),
                            ];
                            let dflags = if sub_data.len() >= 32 {
                                u32_le(&sub_data[28..32])
                            } else {
                                0
                            };
                            if dest_door != 0
                                && dp[0].is_finite()
                                && dp[1].is_finite()
                                && dp[2].is_finite()
                            {
                                xtel = Some(DoorTeleport {
                                    dest_door_ref_id: dest_door,
                                    dest_pos: dp,
                                    dest_rot: dr,
                                    flags: dflags,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                if let (Some(counts), Some(sp)) = (persistent_grid_counts.as_deref_mut(), ref_pos) {
                    let g = (
                        (sp[0] / 4096.0).floor() as i32,
                        (sp[1] / 4096.0).floor() as i32,
                    );
                    let entry = counts.entry(g).or_insert(0);
                    *entry = entry.saturating_add(1);
                }
                if let (Some(xt), Some(sp)) = (xtel, ref_pos) {
                    door_portals.push(DoorPortalRecord {
                        door_ref_id: form_id,
                        source_owner: owner,
                        source_pos: sp,
                        dest_door_ref_id: xt.dest_door_ref_id,
                        dest_pos: xt.dest_pos,
                        dest_rot: xt.dest_rot,
                        flags: xt.flags,
                    });
                }
                if !is_actor && (is_map_marker || base_id == FORM_ID_MAP_MARKER_BASE) {
                    if let Some(sp) = ref_pos {
                        let w_id = world_form_id.unwrap_or(0);
                        let w_edid = world_edid.unwrap_or_default().to_string();
                        map_markers.push(MapMarkerRecord {
                            form_id,
                            edid: edid.clone(),
                            full_name: marker_name,
                            world_id: w_id,
                            world_edid: w_edid,
                            pos: sp,
                            rot_z: ref_rot_z,
                            flags: marker_flags,
                            marker_type,
                        });
                    }
                }
                if !is_actor && base_id != 0 {
                    if let Some((radius, btype, static_pct)) = xrdo {
                        let sp = ref_pos.unwrap_or([0.0, 0.0, 0.0]);
                        enable_idx.raw_radios.push((
                            form_id,
                            base_id,
                            owner,
                            sp,
                            radius,
                            btype,
                            static_pct,
                            (flags & REC_FLAG_INITIALLY_DISABLED) != 0,
                        ));
                    }
                }
                if let Some(c) = merchant_cont {
                    enable_idx.merchant_links.insert(form_id, c);
                }
                if !is_actor && base_id != 0 && (flags & REC_FLAG_PERSISTENT) != 0 {
                    enable_idx.persistent_ref_bases.insert(form_id, base_id);
                }
                if is_actor && base_id != 0 {
                    if let Some(sp) = ref_pos {
                        persistent_actors.insert(
                            form_id,
                            PersistentActorMeta {
                                ref_id: form_id,
                                base_id,
                                is_creature,
                                edid,
                                home_owner: owner,
                                home_pos: sp,
                                home_rot_z: ref_rot_z,
                            },
                        );
                    }
                }
            }
        }
        pos += 24 + size;
    }
    count
}

#[allow(clippy::too_many_arguments)]
fn index_wrld_group(
    reader: &mut BufferedCursor,
    mut pos: u64,
    end: u64,
    out_worlds: &mut Vec<WorldMeta>,
    door_owners: &mut HashMap<u32, DoorOwner>,
    door_portals: &mut Vec<DoorPortalRecord>,
    persistent_actors: &mut HashMap<u32, PersistentActorMeta>,
    persistent_positions: &mut HashMap<u32, [f32; 3]>,
    map_markers: &mut Vec<MapMarkerRecord>,
    enable_idx: &mut RefEnableIndex,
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
                    let wedid = world.edid.clone();
                    let mut persistent_grid_counts: HashMap<(i32, i32), u32> = HashMap::new();
                    index_cell_group(
                        reader,
                        pos + 24,
                        group_end,
                        Some(wid),
                        Some(world_idx),
                        Some(&wedid),
                        true,
                        &mut world.cells,
                        Some(&mut world.persistent_grup),
                        Some(&mut persistent_grid_counts),
                        door_owners,
                        door_portals,
                        persistent_actors,
                        persistent_positions,
                        map_markers,
                        enable_idx,
                    )?;
                    for (idx, cell) in world.cells.iter().enumerate() {
                        if let Some(g) = cell.grid {
                            world.grid_index.insert(g, idx);
                        }
                    }
                    for (g, cnt) in persistent_grid_counts {
                        if let Some(&idx) = world.grid_index.get(&g) {
                            world.cells[idx].ref_count =
                                world.cells[idx].ref_count.saturating_add(cnt);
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
                let mut music_type_id = None;
                let mut parent_world_id = None;
                let mut parent_use_flags = 0u16;
                let mut climate_id = None;
                let mut image_space_id = None;
                let mut water_id = None;
                let mut wrld_flags = 0u8;
                let mut object_bounds_min = None;
                let mut object_bounds_max = None;
                let mut parent_map_scale = 1.0f32;
                let mut parent_map_offset = [0.0f32; 2];
                let mut default_land_height = None;
                let mut default_water_height = None;
                let mut lod_water_id = None;
                let mut lod_water_height = None;
                for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                    match &sub_sig {
                        b"EDID" => edid = read_cstr(sub_data),
                        b"FULL" => full_name = read_cstr(sub_data),
                        b"ZNAM" if sub_data.len() >= 4 => {
                            let id = u32_le(&sub_data[0..4]);
                            if id != 0 {
                                music_type_id = Some(id);
                            }
                        }
                        b"WNAM" if sub_data.len() >= 4 => {
                            let id = u32_le(&sub_data[0..4]);
                            if id != 0 {
                                parent_world_id = Some(id);
                            }
                        }
                        b"PNAM" if sub_data.len() >= 2 => {
                            parent_use_flags = u16::from_le_bytes([sub_data[0], sub_data[1]]);
                        }
                        b"CNAM" if sub_data.len() >= 4 => {
                            let id = u32_le(&sub_data[0..4]);
                            if id != 0 {
                                climate_id = Some(id);
                            }
                        }
                        b"INAM" if sub_data.len() >= 4 => {
                            let id = u32_le(&sub_data[0..4]);
                            if id != 0 {
                                image_space_id = Some(id);
                            }
                        }
                        b"NAM2" if sub_data.len() >= 4 => {
                            let id = u32_le(&sub_data[0..4]);
                            if id != 0 {
                                water_id = Some(id);
                            }
                        }
                        b"DATA" if !sub_data.is_empty() => {
                            wrld_flags = sub_data[0];
                        }
                        b"NAM0" if sub_data.len() >= 8 => {
                            object_bounds_min = Some([f32_le(&sub_data[0..4]), f32_le(&sub_data[4..8])]);
                        }
                        b"NAM9" if sub_data.len() >= 8 => {
                            object_bounds_max = Some([f32_le(&sub_data[0..4]), f32_le(&sub_data[4..8])]);
                        }
                        b"ONAM" if sub_data.len() >= 12 => {
                            parent_map_scale = f32_le(&sub_data[0..4]);
                            parent_map_offset = [f32_le(&sub_data[4..8]), f32_le(&sub_data[8..12])];
                        }
                        b"DNAM" if sub_data.len() >= 8 => {
                            let lh = f32_le(&sub_data[0..4]);
                            let wh = f32_le(&sub_data[4..8]);
                            if lh.is_finite() {
                                default_land_height = Some(lh);
                            }
                            if wh.is_finite() && wh.abs() < 1e9 {
                                default_water_height = Some(wh);
                            }
                        }
                        b"NAM3" if sub_data.len() >= 4 => {
                            let id = u32_le(&sub_data[0..4]);
                            if id != 0 {
                                lod_water_id = Some(id);
                            }
                        }
                        b"NAM4" if sub_data.len() >= 4 => {
                            let h = f32_le(&sub_data[0..4]);
                            if h.is_finite() && h.abs() < 1e9 {
                                lod_water_height = Some(h);
                            }
                        }
                        _ => {}
                    }
                }
                out_worlds.push(WorldMeta {
                    form_id,
                    edid,
                    full_name,
                    music_type_id,
                    parent_world_id,
                    parent_use_flags,
                    climate_id,
                    image_space_id,
                    water_id,
                    flags: wrld_flags,
                    object_bounds_min,
                    object_bounds_max,
                    parent_map_scale,
                    parent_map_offset,
                    default_land_height,
                    default_water_height,
                    lod_water_id,
                    lod_water_height,
                    persistent_grup: None,
                    overlay_persistent_grups: Vec::new(),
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
    let mut music_type_id = None;
    let mut lighting_template_id = None;
    let mut inherit_flags = 0u32;
    let mut water_id = None;
    let mut region_ids = Vec::new();
    let mut image_space_id = None;
    let mut encounter_zone_id = None;
    let mut acoustic_space_id = None;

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
            b"XCMO" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    music_type_id = Some(id);
                }
            }
            b"LTMP" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    lighting_template_id = Some(id);
                }
            }
            b"LNAM" if data.len() >= 4 => {
                inherit_flags = u32_le(&data[0..4]);
            }
            b"XCWT" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    water_id = Some(id);
                }
            }
            b"XCLR" if data.len() >= 4 => {
                for chunk in data.chunks_exact(4) {
                    let id = u32_le(chunk);
                    if id != 0 {
                        region_ids.push(id);
                    }
                }
            }
            b"XCIM" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    image_space_id = Some(id);
                }
            }
            b"XEZN" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    encounter_zone_id = Some(id);
                }
            }
            b"XCAS" if data.len() >= 4 => {
                let id = u32_le(&data[0..4]);
                if id != 0 {
                    acoustic_space_id = Some(id);
                }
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
                lighting = Some(parse_lighting_40(data));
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
        overlay_child_grups: Vec::new(),
        owner_id,
        owner_rank,
        music_type_id,
        lighting_template_id,
        inherit_flags,
        water_id,
        region_ids,
        image_space_id,
        encounter_zone_id,
        acoustic_space_id,
        ref_count: 0,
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
            let mut desc = String::new();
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
                    b"DESC" if desc.is_empty() => desc = read_cstr(sub_data),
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
                    desc,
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

/// Parse the shared 12-byte header of `SOUN::SNDD` (36 bytes) and `SOUN::SNDX` (12 bytes).
/// Layout verified against `FalloutNV.esm` (`SNDD` = 3,054, `SNDX` = 136):
/// `[0]=min_atten_dist, [1]=max_atten_dist, [2]=freq_adj(i8), [3]=pad, [4..6]=flags(u16),
///  [6..8]=pad, [8..10]=static_atten_cb(i16), [10]=stop_time, [11]=start_time`.
#[inline]
fn parse_sound_data_12(data: &[u8]) -> Option<(u8, u8, i8, u16, i16, u8, u8)> {
    if data.len() < 12 {
        return None;
    }
    let min_atten_dist = data[0];
    let max_atten_dist = data[1];
    let freq_adj = data[2] as i8;
    let flags = u16::from_le_bytes([data[4], data[5]]);
    let static_atten_cb = i16::from_le_bytes([data[8], data[9]]);
    let stop_time = data[10];
    let start_time = data[11];
    Some((
        min_atten_dist,
        max_atten_dist,
        freq_adj,
        flags,
        static_atten_cb,
        stop_time,
        start_time,
    ))
}

fn parse_sounds_buf(buf: &[u8], out: &mut HashMap<u32, SoundRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"SOUN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut filename = String::new();
        let mut parsed_data: (u8, u8, i8, u16, i16, u8, u8) = (0, 0, 0, 0, 0, 0, 0);
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        filename = ensure_sound_prefix(&s);
                    }
                }
                b"SNDD" | b"SNDX" => {
                    if let Some(d) = parse_sound_data_12(sub_data) {
                        parsed_data = d;
                    }
                }
                _ => {}
            }
        }
        if !filename.is_empty() {
            let (mn, mx, fa, fl, sa, stp, strt) = parsed_data;
            out.insert(
                form_id,
                SoundRecord {
                    form_id,
                    edid,
                    filename,
                    min_atten_dist: mn,
                    max_atten_dist: mx,
                    freq_adj: fa,
                    flags: fl,
                    static_atten_cb: sa,
                    stop_time: stp,
                    start_time: strt,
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

fn parse_npcs_buf(
    buf: &[u8],
    out: &mut HashMap<u32, NpcRecord>,
    death_items: &mut HashMap<u32, u32>,
) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"NPC_" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut is_female = false;
        let mut acbs_flags = 0u32;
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
        let mut combat_style_id = None;
        let mut class_id = None;
        let mut repair_skill = 0u8;
        let mut fggs = None;
        let mut fgga = None;
        let mut fgts = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"INAM" if sub_data.len() == 4 && u32_le(sub_data) != 0 => {
                    death_items.insert(form_id, u32_le(sub_data));
                }
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"CNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        class_id = Some(id);
                    }
                }
                b"SCRI" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        script_id = Some(id);
                    }
                }
                b"ZNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        combat_style_id = Some(id);
                    }
                }
                b"ACBS" if sub_data.len() >= 4 => {
                    acbs_flags = u32_le(&sub_data[0..4]);
                    is_female = (acbs_flags & ACBS_FLAG_FEMALE) != 0;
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
                b"DNAM" if sub_data.len() >= 8 => {
                    let base = sub_data[7] as i32;
                    let off = if sub_data.len() >= 22 {
                        (sub_data[21] as i8) as i32
                    } else {
                        0
                    };
                    repair_skill = (base + off).clamp(0, 100) as u8;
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
                b"FGGS" => fggs = parse_facegen_f32_array::<50>(sub_data),
                b"FGGA" => fgga = parse_facegen_f32_array::<30>(sub_data),
                b"FGTS" => fgts = parse_facegen_f32_array::<50>(sub_data),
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
                acbs_flags,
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
                combat_style_id,
                class_id,
                starts_dead: (flags & REC_FLAG_STARTS_DEAD) != 0,
                repair_skill,
                fggs,
                fgga,
                fgts,
                stats: ActorBaseStats::parse_npc(&body),
            },
        );
        Ok(())
    })
}

fn parse_creatures_buf(
    buf: &[u8],
    out: &mut HashMap<u32, CreaRecord>,
    death_items: &mut HashMap<u32, u32>,
) -> Result<()> {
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
        let mut acbs_flags = 0u32;
        let mut level = 1i16;
        let mut health = 0u16;
        let mut attack_damage = 0i16;
        let mut aggression = 0u8;
        let mut inventory = Vec::new();
        let mut factions = Vec::new();
        let mut packages = Vec::new();
        let mut script_id = None;
        let mut combat_style_id = None;
        let mut body_part_data_id = None;
        let mut kffz = Vec::new();
        let mut cscr = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"INAM" if sub_data.len() == 4 && u32_le(sub_data) != 0 => {
                    death_items.insert(form_id, u32_le(sub_data));
                }
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" => full_name = read_cstr(sub_data),
                b"SCRI" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        script_id = Some(id);
                    }
                }
                b"ZNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        combat_style_id = Some(id);
                    }
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        body_part_data_id = Some(id);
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
                            model_parts.push(decode_esm_text(part));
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
                b"ACBS" if sub_data.len() >= 4 => {
                    acbs_flags = u32_le(&sub_data[0..4]);
                    if sub_data.len() >= 10 {
                        level = i16::from_le_bytes([sub_data[8], sub_data[9]]);
                    }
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
                b"KFFZ" => {
                    for part in sub_data.split(|&b| b == 0) {
                        if !part.is_empty() {
                            kffz.push(decode_esm_text(part));
                        }
                    }
                }
                b"CSCR" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        cscr = Some(id);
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
                acbs_flags,
                level,
                health,
                attack_damage,
                aggression,
                inventory,
                factions,
                packages,
                script_id,
                combat_style_id,
                body_part_data_id,
                kffz,
                cscr,
                starts_dead: (flags & REC_FLAG_STARTS_DEAD) != 0,
                stats: ActorBaseStats::parse_crea(&body),
            },
        );
        Ok(())
    })
}

// RACE::DATA contains seven skill pairs, padding, heights, weights, then flags at 32.
// Track both flag values so a missing field cannot silently satisfy IsChild == 0.
fn read_child_flags(
    data: &[u8],
    remapper: Option<&FormIdRemapper>,
    flags_by_race: &mut HashMap<u32, bool>,
) -> Result<()> {
    walk_records(data, |sig, flags, id, raw| {
        if &sig != b"RACE" {
            return Ok(());
        }
        let id = remap_opt_id(id, remapper);
        if flags & REC_FLAG_DELETED != 0 {
            flags_by_race.remove(&id);
        } else {
            let body = maybe_decompress(flags, raw)?;
            for (name, bytes) in SubrecordIter::new(&body) {
                if &name == b"DATA" && bytes.len() >= 36 {
                    flags_by_race.insert(id, u32_le(&bytes[32..36]) & 4 != 0);
                }
            }
        }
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
        let mut enchantment_id = None;
        let mut repair_list_id = None;
        let mut script_id = None;
        let mut biped_model_list_id = None;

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
                b"EITM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        enchantment_id = Some(id);
                    }
                }
                b"REPL" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        repair_list_id = Some(id);
                    }
                }
                b"BIPL" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        biped_model_list_id = Some(id);
                    }
                }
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
                enchantment_id,
                repair_list_id,
                script_id,
                biped_model_list_id,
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
        let mut projectile_id = None;
        let mut enchantment_id = None;
        let mut repair_list_id = None;
        let mut crit_damage = 0i16;
        let mut crit_mult = 1.0f32;
        let mut mod_ids: [Option<u32>; 3] = [None; 3];
        let mut mod_effects: [(u32, f32); 3] = [(0, 0.0); 3];
        let mut impact_data_set_id = None;
    let mut first_person_model_id = None;
    let mut reload_anim: Option<u8> = None;
    let mut attack_anim: Option<u8> = None;
    let mut fire_rate: Option<f32> = None;
    let mut embedded_ammo: Option<u16> = None;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"WMI1" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        mod_ids[0] = Some(id);
                    }
                }
                b"WMI2" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        mod_ids[1] = Some(id);
                    }
                }
                b"WMI3" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        mod_ids[2] = Some(id);
                    }
                }
                b"EITM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        enchantment_id = Some(id);
                    }
                }
                b"REPL" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        repair_list_id = Some(id);
                    }
                }
                b"CRDT" if sub_data.len() >= 8 => {
                    crit_damage = i16::from_le_bytes([sub_data[0], sub_data[1]]);
                    let cm = f32_le(&sub_data[4..8]);
                    if cm.is_finite() && cm >= 0.0 {
                        crit_mult = cm;
                    }
                }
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
                    reload_anim = Some(sub_data[15]);
                    if sub_data.len() >= 42 {
                        attack_anim = Some(sub_data[41]);
                    }
                    if sub_data.len() >= 92 {
                        let fr = f32_le(&sub_data[88..92]);
                        if fr.is_finite() && fr >= 0.0 {
                            fire_rate = Some(fr);
                        }
                    }
                    if sub_data.len() >= 40 {
                        let pid = u32_le(&sub_data[36..40]);
                        if pid != 0 {
                            projectile_id = Some(pid);
                        }
                    }
                    if sub_data.len() >= 164 {
                        for i in 0..3 {
                            let code = u32_le(&sub_data[140 + i * 4..144 + i * 4]);
                            let val = f32_le(&sub_data[152 + i * 4..156 + i * 4]);
                            mod_effects[i] = (code, if val.is_finite() { val } else { 0.0 });
                        }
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
                b"INAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        impact_data_set_id = Some(id);
                    }
                }
                b"WNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        first_person_model_id = Some(id);
                    }
                }
                b"EAMT" if sub_data.len() >= 2 => {
                    embedded_ammo = Some(u16::from_le_bytes([sub_data[0], sub_data[1]]));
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
                projectile_id,
                enchantment_id,
                repair_list_id,
                crit_damage,
                crit_mult,
                mod_ids,
                mod_effects,
                impact_data_set_id,
                first_person_model_id,
                reload_anim: reload_anim.unwrap_or(0),
                attack_anim: attack_anim.unwrap_or(255),
                fire_rate: fire_rate.unwrap_or(0.0),
                embedded_ammo,
                combat: weapon_combat_from_body(&body),
            },
        );
        Ok(())
    })
}

/// Parse `WeaponCombatData` from the (last) `DNAM` subrecord of a `WEAP` body.
fn weapon_combat_from_body(body: &[u8]) -> WeaponCombatData {
    let mut out = WeaponCombatData::default();
    for (sig, d) in SubrecordIter::new(body) {
        if &sig == b"DNAM" {
            out = WeaponCombatData::parse_dnam(d);
        }
    }
    out
}

fn parse_alchs_buf(
    buf: &[u8],
    out: &mut HashMap<u32, AlchRecord>,
    alch_effects: &mut HashMap<u32, Vec<SpellEffectEntry>>,
) -> Result<()> {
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
        let mut enit_flags = 0u32;
        let mut addiction_id = None;
        let mut addiction_chance = 0.0f32;
        let mut withdrawal_effect_id = None;
        let mut cur_efid = 0u32;
        let mut max_heal_hp = 0.0f32;
        let mut rad_delta = 0.0f32;
        let mut effects = Vec::new();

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
                    if sub_data.len() >= 8 {
                        enit_flags = u32_le(&sub_data[4..8]);
                    }
                    if sub_data.len() >= 12 {
                        let aid = u32_le(&sub_data[8..12]);
                        if aid != 0 {
                            addiction_id = Some(aid);
                        }
                    }
                    if sub_data.len() >= 16 {
                        let ac = f32_le(&sub_data[12..16]);
                        if ac.is_finite() && ac >= 0.0 {
                            addiction_chance = ac;
                        }
                    }
                    if sub_data.len() >= 20 {
                        let wid = u32_le(&sub_data[16..20]);
                        if wid != 0 {
                            withdrawal_effect_id = Some(wid);
                        }
                    }
                }
                b"EFID" if sub_data.len() >= 4 => {
                    cur_efid = u32_le(&sub_data[0..4]);
                }
                b"EFIT" if sub_data.len() >= 20 => {
                    let mag = u32_le(&sub_data[0..4]);
                    let area = u32_le(&sub_data[4..8]);
                    let dur = u32_le(&sub_data[8..12]);
                    let actor_val = i32_le(&sub_data[16..20]);
                    if cur_efid != 0 {
                        effects.push(SpellEffectEntry {
                            mgef_id: cur_efid,
                            magnitude: mag as f32,
                            area,
                            duration: dur,
                            actor_value: actor_val,
                        });
                    }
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
        if !effects.is_empty() {
            alch_effects.insert(form_id, effects);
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
                enit_flags,
                addiction_id,
                addiction_chance,
                withdrawal_effect_id,
            },
        );
        Ok(())
    })
}

fn parse_magic_effects_buf(buf: &[u8], out: &mut HashMap<u32, MagicEffectRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"MGEF" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut mgef_flags = 0u32;
        let mut base_cost = 0.0f32;
        let mut associated_item = 0u32;
        let mut archetype = 0u32;
        let mut actor_value = -1i32;
        let mut script_id = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 68 => {
                    mgef_flags = u32_le(&sub_data[0..4]);
                    let bc = f32_le(&sub_data[4..8]);
                    if bc.is_finite() {
                        base_cost = bc;
                    }
                    associated_item = u32_le(&sub_data[8..12]);
                    archetype = u32_le(&sub_data[64..68]);
                    if sub_data.len() >= 72 {
                        actor_value = i32_le(&sub_data[68..72]);
                    }
                    if archetype == 1 && associated_item != 0 {
                        script_id = Some(associated_item);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            MagicEffectRecord {
                form_id,
                edid,
                full_name,
                flags: mgef_flags,
                base_cost,
                associated_item,
                archetype,
                actor_value,
                script_id,
            },
        );
        Ok(())
    })
}

fn parse_spells_buf(buf: &[u8], out: &mut HashMap<u32, SpellRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"SPEL" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut cur_efid = 0u32;
        let mut effects = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"EFID" if sub_data.len() >= 4 => {
                    cur_efid = u32_le(&sub_data[0..4]);
                }
                b"EFIT" if sub_data.len() >= 12 => {
                    let mag = u32_le(&sub_data[0..4]);
                    let area = u32_le(&sub_data[4..8]);
                    let dur = u32_le(&sub_data[8..12]);
                    let actor_value = if sub_data.len() >= 20 {
                        i32_le(&sub_data[16..20])
                    } else {
                        -1
                    };
                    if cur_efid != 0 {
                        effects.push(SpellEffectEntry {
                            mgef_id: cur_efid,
                            magnitude: mag as f32,
                            area,
                            duration: dur,
                            actor_value,
                        });
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            SpellRecord {
                form_id,
                edid,
                full_name,
                effects,
            },
        );
        Ok(())
    })
}

fn parse_ctda_subrecord(sub_data: &[u8]) -> Option<Condition> {
    if sub_data.len() < 20 {
        return None;
    }
    Some(Condition {
        operator: sub_data[0],
        comp_val: f32_le(&sub_data[4..8]),
        func_id: u16::from_le_bytes([sub_data[8], sub_data[9]]),
        param1: u32_le(&sub_data[12..16]),
        param2: u32_le(&sub_data[16..20]),
        run_on: if sub_data.len() >= 24 {
            u32_le(&sub_data[20..24])
        } else {
            0
        },
        reference: if sub_data.len() >= 28 {
            u32_le(&sub_data[24..28])
        } else {
            0
        },
    })
}

fn parse_gmsts_buf(buf: &[u8], out: &mut HashMap<u32, GmstRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"GMST" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut raw_data: Option<&[u8]> = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DATA" => raw_data = Some(sub_data),
                _ => {}
            }
        }
        if edid.is_empty() {
            return Ok(());
        }
        let first = edid.as_bytes()[0];
        let value = match (first, raw_data) {
            (b'f' | b'F', Some(d)) if d.len() >= 4 => {
                let v = f32_le(&d[0..4]);
                GmstValue::Float(if v.is_finite() { v } else { 0.0 })
            }
            (b'i' | b'I', Some(d)) if d.len() >= 4 => GmstValue::Int(i32_le(&d[0..4])),
            (b's' | b'S', Some(d)) => GmstValue::Str(read_cstr(d)),
            (_, Some(d)) if d.len() == 4 => GmstValue::Int(i32_le(&d[0..4])),
            (_, Some(d)) => GmstValue::Str(read_cstr(d)),
            (_, None) => GmstValue::Str(String::new()),
        };
        out.insert(form_id, GmstRecord { form_id, edid, value });
        Ok(())
    })
}

fn parse_perks_buf(buf: &[u8], out: &mut HashMap<u32, PerkRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"PERK" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut desc = String::new();
        let mut is_trait = false;
        let mut min_level = 0u8;
        let mut num_ranks = 1u8;
        let mut is_playable = false;
        let mut is_hidden = false;
        let mut has_header_data = false;
        let mut conditions = Vec::new();
        let mut entries = Vec::new();

        struct PendingPrke {
            prke_type: u8,
            rank: u8,
            priority: u8,
            quest_id: u32,
            quest_stage: u8,
            ability_id: u32,
            entry_point: u8,
            function: u8,
            epft: u8,
            epfd_float: f32,
            conditions: Vec<Condition>,
        }
        let mut cur: Option<PendingPrke> = None;

        let flush_prke = |cur: &mut Option<PendingPrke>, entries: &mut Vec<PerkEffectEntry>| {
            if let Some(p) = cur.take() {
                let kind = match p.prke_type {
                    0 => PerkEntryKind::Quest {
                        quest_id: p.quest_id,
                        stage: p.quest_stage,
                    },
                    1 => PerkEntryKind::Ability {
                        spell_id: p.ability_id,
                    },
                    _ => PerkEntryKind::EntryPoint {
                        entry_point: p.entry_point,
                        function: p.function,
                        value: p.epfd_float,
                    },
                };
                entries.push(PerkEffectEntry {
                    rank: p.rank,
                    priority: p.priority,
                    kind,
                    conditions: p.conditions,
                });
            }
        };

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DESC" if desc.is_empty() => desc = read_cstr(sub_data),
                b"PRKE" if sub_data.len() >= 3 => {
                    flush_prke(&mut cur, &mut entries);
                    cur = Some(PendingPrke {
                        prke_type: sub_data[0],
                        rank: sub_data[1],
                        priority: sub_data[2],
                        quest_id: 0,
                        quest_stage: 0,
                        ability_id: 0,
                        entry_point: 0,
                        function: 0,
                        epft: 0,
                        epfd_float: 0.0,
                        conditions: Vec::new(),
                    });
                }
                b"PRKF" => {
                    flush_prke(&mut cur, &mut entries);
                }
                b"DATA" => {
                    if let Some(p) = cur.as_mut() {
                        match p.prke_type {
                            0 if sub_data.len() >= 5 => {
                                p.quest_id = u32_le(&sub_data[0..4]);
                                p.quest_stage = sub_data[4];
                            }
                            1 if sub_data.len() >= 4 => {
                                p.ability_id = u32_le(&sub_data[0..4]);
                            }
                            2 if sub_data.len() >= 2 => {
                                p.entry_point = sub_data[0];
                                p.function = sub_data[1];
                            }
                            _ => {}
                        }
                    } else if !has_header_data && sub_data.len() >= 5 {
                        is_trait = sub_data[0] != 0;
                        min_level = sub_data[1];
                        num_ranks = sub_data[2].max(1);
                        is_playable = sub_data[3] != 0;
                        is_hidden = sub_data[4] != 0;
                        has_header_data = true;
                    }
                }
                b"EPFT" if !sub_data.is_empty() => {
                    if let Some(p) = cur.as_mut() {
                        p.epft = sub_data[0];
                    }
                }
                b"EPFD" if sub_data.len() >= 4 => {
                    if let Some(p) = cur.as_mut() {
                        if p.epft == 1 || p.epft == 2 {
                            let v = f32_le(&sub_data[0..4]);
                            if v.is_finite() {
                                p.epfd_float = v;
                            }
                        }
                    }
                }
                b"CTDA" => {
                    if let Some(c) = parse_ctda_subrecord(sub_data) {
                        if let Some(p) = cur.as_mut() {
                            p.conditions.push(c);
                        } else {
                            conditions.push(c);
                        }
                    }
                }
                _ => {}
            }
        }
        flush_prke(&mut cur, &mut entries);

        out.insert(
            form_id,
            PerkRecord {
                form_id,
                edid,
                full_name,
                desc,
                is_trait,
                min_level,
                num_ranks,
                is_playable,
                is_hidden,
                conditions,
                entries,
            },
        );
        Ok(())
    })
}

fn parse_enchs_buf(buf: &[u8], out: &mut HashMap<u32, EnchRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"ENCH" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut ench_type = 0u32;
        let mut cur_efid = 0u32;
        let mut effects = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"ENIT" if sub_data.len() >= 4 => ench_type = u32_le(&sub_data[0..4]),
                b"EFID" if sub_data.len() >= 4 => cur_efid = u32_le(&sub_data[0..4]),
                b"EFIT" if sub_data.len() >= 12 => {
                    let mag = u32_le(&sub_data[0..4]);
                    let area = u32_le(&sub_data[4..8]);
                    let dur = u32_le(&sub_data[8..12]);
                    let actor_value = if sub_data.len() >= 20 {
                        i32_le(&sub_data[16..20])
                    } else {
                        -1
                    };
                    if cur_efid != 0 {
                        effects.push(SpellEffectEntry {
                            mgef_id: cur_efid,
                            magnitude: mag as f32,
                            area,
                            duration: dur,
                            actor_value,
                        });
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            EnchRecord {
                form_id,
                edid,
                full_name,
                ench_type,
                effects,
            },
        );
        Ok(())
    })
}

fn parse_projs_buf(buf: &[u8], out: &mut HashMap<u32, ProjRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"PROJ" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut proj_flags = 0u16;
        let mut proj_type = 1u16;
        let mut gravity = 0.0f32;
        let mut speed = 3000.0f32;
        let mut range = 5000.0f32;
        let mut light_id = None;
        let mut explosion_id = None;
        let mut impact_force = 0.0f32;
        let mut explosion_proximity = 0.0f32;
        let mut explosion_timer = 0.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 16 => {
                    proj_flags = u16::from_le_bytes([sub_data[0], sub_data[1]]);
                    proj_type = u16::from_le_bytes([sub_data[2], sub_data[3]]);
                    let g = f32_le(&sub_data[4..8]);
                    if g.is_finite() {
                        gravity = g;
                    }
                    let s = f32_le(&sub_data[8..12]);
                    if s.is_finite() && s > 0.0 {
                        speed = s;
                    }
                    let r = f32_le(&sub_data[12..16]);
                    if r.is_finite() && r > 0.0 {
                        range = r;
                    }
                    if sub_data.len() >= 20 {
                        let lid = u32_le(&sub_data[16..20]);
                        if lid != 0 {
                            light_id = Some(lid);
                        }
                    }
                    if sub_data.len() >= 36 {
                        let prox = f32_le(&sub_data[28..32]);
                        if prox.is_finite() && prox >= 0.0 {
                            explosion_proximity = prox;
                        }
                        let tmr = f32_le(&sub_data[32..36]);
                        if tmr.is_finite() && tmr >= 0.0 {
                            explosion_timer = tmr;
                        }
                    }
                    if sub_data.len() >= 40 {
                        let eid = u32_le(&sub_data[36..40]);
                        if eid != 0 {
                            explosion_id = Some(eid);
                        }
                    }
                    if sub_data.len() >= 64 {
                        let imp = f32_le(&sub_data[60..64]);
                        if imp.is_finite() {
                            impact_force = imp;
                        }
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ProjRecord {
                form_id,
                edid,
                full_name,
                flags: proj_flags,
                proj_type,
                gravity,
                speed,
                range,
                light_id,
                explosion_id,
                impact_force,
                explosion_proximity,
                explosion_timer,
            },
        );
        Ok(())
    })
}

fn parse_expls_buf(buf: &[u8], out: &mut HashMap<u32, ExplRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"EXPL" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut force = 0.0f32;
        let mut damage = 0.0f32;
        let mut radius = 250.0f32;
        let mut light_id = None;
        let mut sound_id = None;
        let mut expl_flags = 0u32;
        let mut is_radius = 0.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 12 => {
                    let f = f32_le(&sub_data[0..4]);
                    if f.is_finite() {
                        force = f;
                    }
                    let d = f32_le(&sub_data[4..8]);
                    if d.is_finite() && d >= 0.0 {
                        damage = d;
                    }
                    let r = f32_le(&sub_data[8..12]);
                    if r.is_finite() && r >= 0.0 {
                        radius = r;
                    }
                    if sub_data.len() >= 16 {
                        let lid = u32_le(&sub_data[12..16]);
                        if lid != 0 {
                            light_id = Some(lid);
                        }
                    }
                    if sub_data.len() >= 20 {
                        let sid = u32_le(&sub_data[16..20]);
                        if sid != 0 {
                            sound_id = Some(sid);
                        }
                    }
                    if sub_data.len() >= 24 {
                        expl_flags = u32_le(&sub_data[20..24]);
                    }
                    if sub_data.len() >= 28 {
                        let ir = f32_le(&sub_data[24..28]);
                        if ir.is_finite() {
                            is_radius = ir;
                        }
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ExplRecord {
                form_id,
                edid,
                full_name,
                force,
                damage,
                radius,
                light_id,
                sound_id,
                flags: expl_flags,
                is_radius,
            },
        );
        Ok(())
    })
}

fn parse_bptd_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> BptdRecord {
    let mut edid = String::new();
    let mut model = None;
    let mut parts: Vec<BodyPartEntry> = Vec::new();
    let mut ragdoll_id = None;
    let mut cur_name = String::new();
    let mut cur_node = String::new();
    let mut cur_vats = String::new();
    let mut cur_ik = String::new();

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"BPTN" => {
                cur_name = read_cstr(sub_data);
                cur_node.clear();
                cur_vats.clear();
                cur_ik.clear();
            }
            b"BPNN" => cur_node = read_cstr(sub_data),
            b"BPNT" => cur_vats = read_cstr(sub_data),
            b"BPNI" => cur_ik = read_cstr(sub_data),
            b"BPND" if sub_data.len() >= 9 => {
                let dm = f32_le(&sub_data[0..4]);
                let damage_mult = if dm.is_finite() && dm > 0.0 { dm } else { 1.0 };
                let bp_flags = sub_data[4];
                let part_type = sub_data[5];
                let health_percent = sub_data[6];
                let actor_value = sub_data[7];
                let to_hit_chance = sub_data[8];
                let mut entry = BodyPartEntry {
                    name: std::mem::take(&mut cur_name),
                    node_name: std::mem::take(&mut cur_node),
                    vats_target: std::mem::take(&mut cur_vats),
                    ik_data_start: std::mem::take(&mut cur_ik),
                    damage_mult,
                    flags: bp_flags,
                    part_type,
                    health_percent,
                    actor_value,
                    to_hit_chance,
                    ..BodyPartEntry::default()
                };
                if sub_data.len() >= 10 {
                    entry.explodable_chance = sub_data[9];
                }
                if sub_data.len() >= 12 {
                    entry.explodable_debris_count = u16::from_le_bytes([sub_data[10], sub_data[11]]);
                }
                if sub_data.len() >= 16 {
                    entry.explodable_debris_id = remap_opt_nz(u32_le(&sub_data[12..16]), remapper);
                }
                if sub_data.len() >= 20 {
                    entry.explodable_explosion_id =
                        remap_opt_nz(u32_le(&sub_data[16..20]), remapper);
                }
                if sub_data.len() >= 24 {
                    let v = f32_le(&sub_data[20..24]);
                    if v.is_finite() {
                        entry.tracking_max_angle = v;
                    }
                }
                if sub_data.len() >= 28 {
                    let v = f32_le(&sub_data[24..28]);
                    if v.is_finite() && v > 0.0 {
                        entry.explodable_debris_scale = v;
                    }
                }
                if sub_data.len() >= 32 {
                    entry.severable_debris_count = i32_le(&sub_data[28..32]);
                }
                if sub_data.len() >= 36 {
                    entry.severable_debris_id = remap_opt_nz(u32_le(&sub_data[32..36]), remapper);
                }
                if sub_data.len() >= 40 {
                    entry.severable_explosion_id =
                        remap_opt_nz(u32_le(&sub_data[36..40]), remapper);
                }
                if sub_data.len() >= 44 {
                    let v = f32_le(&sub_data[40..44]);
                    if v.is_finite() && v > 0.0 {
                        entry.severable_debris_scale = v;
                    }
                }
                if sub_data.len() >= 56 {
                    let gt = [
                        f32_le(&sub_data[44..48]),
                        f32_le(&sub_data[48..52]),
                        f32_le(&sub_data[52..56]),
                    ];
                    if gt.iter().all(|v| v.is_finite()) {
                        entry.gore_translate = gt;
                    }
                }
                if sub_data.len() >= 68 {
                    let gr = [
                        f32_le(&sub_data[56..60]),
                        f32_le(&sub_data[60..64]),
                        f32_le(&sub_data[64..68]),
                    ];
                    if gr.iter().all(|v| v.is_finite()) {
                        entry.gore_rotate = gr;
                    }
                }
                if sub_data.len() >= 72 {
                    entry.severable_impact_dataset_id =
                        remap_opt_nz(u32_le(&sub_data[68..72]), remapper);
                }
                if sub_data.len() >= 76 {
                    entry.explodable_impact_dataset_id =
                        remap_opt_nz(u32_le(&sub_data[72..76]), remapper);
                }
                if sub_data.len() >= 78 {
                    entry.severable_decal_count = sub_data[76];
                    entry.explodable_decal_count = sub_data[77];
                }
                if sub_data.len() >= 84 {
                    let v = f32_le(&sub_data[80..84]);
                    if v.is_finite() && v > 0.0 {
                        entry.limb_replacement_scale = v;
                    }
                }
                parts.push(entry);
            }
            b"NAM1" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    if let Some(last) = parts.last_mut() {
                        last.replacement_model = Some(ensure_meshes_prefix(&s));
                    }
                }
            }
            b"NAM4" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    if let Some(last) = parts.last_mut() {
                        last.gore_target_bone = s;
                    }
                }
            }
            b"RAGA" if sub_data.len() >= 4 => {
                ragdoll_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }
    BptdRecord {
        form_id,
        edid,
        model,
        parts,
        ragdoll_id,
    }
}

fn parse_bptds_buf(buf: &[u8], out: &mut HashMap<u32, BptdRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"BPTD" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_bptd_single(form_id, &body, None));
        Ok(())
    })
}

fn parse_cstys_buf(buf: &[u8], out: &mut HashMap<u32, CstyRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CSTY" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut dodge_chance = 50u8;
        let mut lr_chance = 50u8;
        let mut strafe_mult = 1.0f32;
        let mut ranged_mult = 1.0f32;
        let mut cover_search_radius = 1024.0f32;
        let mut take_cover_chance = 50.0f32;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"CSTD" if sub_data.len() >= 2 => {
                    dodge_chance = sub_data[0];
                    lr_chance = sub_data[1];
                    if sub_data.len() >= 68 {
                        let dodge_lr_timer_max = f32_le(&sub_data[8..12]);
                        if dodge_lr_timer_max.is_finite() && dodge_lr_timer_max > 0.05 {
                            strafe_mult = (1.5 / dodge_lr_timer_max).clamp(0.4, 2.5);
                        }
                    }
                }
                b"CSSD" if sub_data.len() >= 8 => {
                    let csr = f32_le(&sub_data[0..4]);
                    if csr.is_finite() && csr >= 0.0 {
                        cover_search_radius = csr;
                    }
                    let tcc = f32_le(&sub_data[4..8]);
                    if tcc.is_finite() && tcc >= 0.0 {
                        take_cover_chance = tcc;
                    }
                    if sub_data.len() >= 36 {
                        let rm = f32_le(&sub_data[32..36]);
                        if rm.is_finite() && rm > 0.05 {
                            ranged_mult = rm;
                        }
                    }
                    if sub_data.len() >= 48 {
                        let sm = f32_le(&sub_data[44..48]);
                        if sm.is_finite() && sm > 0.05 {
                            strafe_mult = sm.clamp(0.3, 3.0);
                        }
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CstyRecord {
                form_id,
                edid,
                dodge_chance,
                lr_chance,
                strafe_mult,
                ranged_mult,
                cover_search_radius,
                take_cover_chance,
            },
        );
        Ok(())
    })
}

fn parse_rccts_buf(buf: &[u8], out: &mut HashMap<u32, RcctRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"RCCT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut rc_flags = 0u8;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if !sub_data.is_empty() => rc_flags = sub_data[0],
                _ => {}
            }
        }
        out.insert(
            form_id,
            RcctRecord {
                form_id,
                edid,
                full_name,
                flags: rc_flags,
            },
        );
        Ok(())
    })
}

fn parse_rcpes_buf(buf: &[u8], out: &mut HashMap<u32, RcpeRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"RCPE" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut skill_av = -1i32;
        let mut skill_level = 0u32;
        let mut category_id = 0u32;
        let mut subcategory_id = 0u32;
        let mut conditions = Vec::new();
        let mut inputs: Vec<(u32, u32)> = Vec::new();
        let mut outputs: Vec<(u32, u32)> = Vec::new();

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Mode {
            None,
            Input(u32),
            Output(u32),
        }
        let mut mode = Mode::None;

        let flush_pending = |mode: &mut Mode, inputs: &mut Vec<(u32, u32)>, outputs: &mut Vec<(u32, u32)>| {
            match *mode {
                Mode::Input(id) if id != 0 => inputs.push((id, 1)),
                Mode::Output(id) if id != 0 => outputs.push((id, 1)),
                _ => {}
            }
            *mode = Mode::None;
        };

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 16 => {
                    skill_av = i32_le(&sub_data[0..4]);
                    skill_level = u32_le(&sub_data[4..8]);
                    category_id = u32_le(&sub_data[8..12]);
                    subcategory_id = u32_le(&sub_data[12..16]);
                }
                b"CTDA" => {
                    if let Some(c) = parse_ctda_subrecord(sub_data) {
                        conditions.push(c);
                    }
                }
                b"RCIL" if sub_data.len() >= 4 => {
                    flush_pending(&mut mode, &mut inputs, &mut outputs);
                    mode = Mode::Input(u32_le(&sub_data[0..4]));
                }
                b"RCOD" if sub_data.len() >= 4 => {
                    flush_pending(&mut mode, &mut inputs, &mut outputs);
                    mode = Mode::Output(u32_le(&sub_data[0..4]));
                }
                b"RCQY" if sub_data.len() >= 4 => {
                    let qty = u32_le(&sub_data[0..4]).max(1);
                    match mode {
                        Mode::Input(id) if id != 0 => inputs.push((id, qty)),
                        Mode::Output(id) if id != 0 => outputs.push((id, qty)),
                        _ => {}
                    }
                    mode = Mode::None;
                }
                _ => {}
            }
        }
        flush_pending(&mut mode, &mut inputs, &mut outputs);

        out.insert(
            form_id,
            RcpeRecord {
                form_id,
                edid,
                full_name,
                skill_av,
                skill_level,
                category_id,
                subcategory_id,
                conditions,
                inputs,
                outputs,
            },
        );
        Ok(())
    })
}

fn parse_csnos_buf(buf: &[u8], out: &mut HashMap<u32, CsnoRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CSNO" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut decks_shuffle_percent = 0.25f32;
        let mut blackjack_payout_ratio = 1.5f32;
        let mut slot_reel_stops = [2u32; 7];
        let mut number_of_decks = 2u32;
        let mut max_winnings = 5_000u32;
        let mut chip_form_id = None;
        let mut winnings_quest_id = None;
        let mut casino_flags = 0u32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 56 => {
                    let shuf = f32_le(&sub_data[0..4]);
                    if shuf.is_finite() && (0.0..=1.0).contains(&shuf) {
                        decks_shuffle_percent = shuf;
                    }
                    let pay = f32_le(&sub_data[4..8]);
                    if pay.is_finite() && pay > 0.0 && pay <= 5.0 {
                        blackjack_payout_ratio = pay;
                    }
                    for (i, slot) in slot_reel_stops.iter_mut().enumerate() {
                        *slot = u32_le(&sub_data[8 + i * 4..12 + i * 4]);
                    }
                    number_of_decks = u32_le(&sub_data[36..40]).clamp(1, 8);
                    max_winnings = u32_le(&sub_data[40..44]);
                    let chip = u32_le(&sub_data[44..48]);
                    chip_form_id = (chip != 0).then_some(chip);
                    let quest = u32_le(&sub_data[48..52]);
                    winnings_quest_id = (quest != 0).then_some(quest);
                    casino_flags = u32_le(&sub_data[52..56]);
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CsnoRecord {
                form_id,
                edid,
                full_name,
                decks_shuffle_percent,
                blackjack_payout_ratio,
                slot_reel_stops,
                number_of_decks,
                max_winnings,
                chip_form_id,
                winnings_quest_id,
                flags: casino_flags,
            },
        );
        Ok(())
    })
}

fn parse_ccrds_buf(buf: &[u8], out: &mut HashMap<u32, CcrdRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CCRD" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut suit = 0u8;
        let mut value = 0u8;
        let mut intv_seen = 0u8;
        let mut cap_value = 0u32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"INTV" if sub_data.len() >= 4 => {
                    let v = u32_le(&sub_data[0..4]).min(255) as u8;
                    if intv_seen == 0 {
                        suit = v;
                    } else if intv_seen == 1 {
                        value = v;
                    }
                    intv_seen = intv_seen.saturating_add(1);
                }
                b"DATA" if sub_data.len() >= 4 => {
                    cap_value = u32_le(&sub_data[0..4]);
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CcrdRecord {
                form_id,
                edid,
                full_name,
                suit,
                value,
                cap_value,
            },
        );
        Ok(())
    })
}

fn parse_cdcks_buf(buf: &[u8], out: &mut HashMap<u32, CdckRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CDCK" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut card_ids = Vec::new();
        let mut declared_count = 0u32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"CARD" if sub_data.len() >= 4 => {
                    let cid = u32_le(&sub_data[0..4]);
                    if cid != 0 {
                        card_ids.push(cid);
                    }
                }
                b"DATA" if sub_data.len() >= 4 => {
                    declared_count = u32_le(&sub_data[0..4]);
                }
                _ => {}
            }
        }
        if declared_count == 0 {
            declared_count = card_ids.len() as u32;
        }
        out.insert(
            form_id,
            CdckRecord {
                form_id,
                edid,
                full_name,
                card_ids,
                declared_count,
            },
        );
        Ok(())
    })
}

fn parse_cmnys_buf(buf: &[u8], out: &mut HashMap<u32, CmnyRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CMNY" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut cap_value = 0u32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 4 => {
                    cap_value = u32_le(&sub_data[0..4]);
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CmnyRecord {
                form_id,
                edid,
                full_name,
                cap_value,
            },
        );
        Ok(())
    })
}

fn parse_imods_buf(buf: &[u8], out: &mut HashMap<u32, ImodRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"IMOD" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut desc = String::new();
        let mut value = 0i32;
        let mut weight = 0.0f32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DESC" if desc.is_empty() => desc = read_cstr(sub_data),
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
            ImodRecord {
                form_id,
                edid,
                full_name,
                desc,
                value,
                weight,
            },
        );
        Ok(())
    })
}

fn parse_wthr_color_row(nam0: &[u8], row: usize, stride: usize) -> WthrColorSlots {
    let base = row * stride;
    if base + 16 > nam0.len() {
        return WthrColorSlots::default();
    }
    let read_rgba = |slot: usize| -> [u8; 4] {
        let off = base + slot * 4;
        [nam0[off], nam0[off + 1], nam0[off + 2], nam0[off + 3]]
    };
    WthrColorSlots {
        sunrise: read_rgba(0),
        day: read_rgba(1),
        sunset: read_rgba(2),
        night: read_rgba(3),
    }
}

fn parse_wthrs_buf(buf: &[u8], out: &mut HashMap<u32, WthrRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"WTHR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut sky_upper = WthrColorSlots::default();
        let mut fog = WthrColorSlots::default();
        let mut clouds_lower = WthrColorSlots::default();
        let mut ambient = WthrColorSlots::default();
        let mut sunlight = WthrColorSlots::default();
        let mut sun = WthrColorSlots::default();
        let mut stars = WthrColorSlots::default();
        let mut sky_lower = WthrColorSlots::default();
        let mut horizon = WthrColorSlots::default();
        let mut clouds_upper = WthrColorSlots::default();
        let mut fog_day_near = 0.0f32;
        let mut fog_day_far = 100000.0f32;
        let mut fog_night_near = 0.0f32;
        let mut fog_night_far = 100000.0f32;
        let mut wind_speed = 0u8;
        let mut cloud_speed = 0u8;
        let mut trans_delta = 50u8;
        let mut sun_glare = 0u8;
        let mut sun_damage = 0u8;
        let mut precip_flags = 0u8;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"NAM0" if sub_data.len() >= 160 => {
                    let stride = if sub_data.len() >= 240 { 24 } else { 16 };
                    sky_upper = parse_wthr_color_row(sub_data, 0, stride);
                    fog = parse_wthr_color_row(sub_data, 1, stride);
                    clouds_lower = parse_wthr_color_row(sub_data, 2, stride);
                    ambient = parse_wthr_color_row(sub_data, 3, stride);
                    sunlight = parse_wthr_color_row(sub_data, 4, stride);
                    sun = parse_wthr_color_row(sub_data, 5, stride);
                    stars = parse_wthr_color_row(sub_data, 6, stride);
                    sky_lower = parse_wthr_color_row(sub_data, 7, stride);
                    horizon = parse_wthr_color_row(sub_data, 8, stride);
                    clouds_upper = parse_wthr_color_row(sub_data, 9, stride);
                }
                b"FNAM" if sub_data.len() >= 16 => {
                    let dn = f32_le(&sub_data[0..4]);
                    let df = f32_le(&sub_data[4..8]);
                    let nn = f32_le(&sub_data[8..12]);
                    let nf = f32_le(&sub_data[12..16]);
                    if dn.is_finite() {
                        fog_day_near = dn;
                    }
                    if df.is_finite() {
                        fog_day_far = df;
                    }
                    if nn.is_finite() {
                        fog_night_near = nn;
                    }
                    if nf.is_finite() {
                        fog_night_far = nf;
                    }
                }
                b"DATA" if sub_data.len() >= 12 => {
                    wind_speed = sub_data[0];
                    cloud_speed = sub_data[1];
                    trans_delta = sub_data[3];
                    sun_glare = sub_data[4];
                    sun_damage = sub_data[5];
                    precip_flags = sub_data[11];
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            WthrRecord {
                form_id,
                edid,
                sky_upper,
                fog,
                clouds_lower,
                ambient,
                sunlight,
                sun,
                stars,
                sky_lower,
                horizon,
                clouds_upper,
                fog_day_near,
                fog_day_far,
                fog_night_near,
                fog_night_far,
                wind_speed,
                cloud_speed,
                trans_delta,
                sun_glare,
                sun_damage,
                precip_flags,
            },
        );
        Ok(())
    })
}

fn parse_clmts_buf(buf: &[u8], out: &mut HashMap<u32, ClmtRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"CLMT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut weather_chances = Vec::new();
        let mut sunrise_begin = 36u8;
        let mut sunrise_end = 48u8;
        let mut sunset_begin = 108u8;
        let mut sunset_end = 120u8;
        let mut volatility = 0u8;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"WLST" => {
                    let mut i = 0usize;
                    while i + 12 <= sub_data.len() {
                        let wid = u32_le(&sub_data[i..i + 4]);
                        let chance = u32_le(&sub_data[i + 4..i + 8]);
                        if wid != 0 {
                            weather_chances.push((wid, chance));
                        }
                        i += 12;
                    }
                }
                b"TNAM" if sub_data.len() >= 5 => {
                    sunrise_begin = sub_data[0];
                    sunrise_end = sub_data[1];
                    sunset_begin = sub_data[2];
                    sunset_end = sub_data[3];
                    volatility = sub_data[4];
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ClmtRecord {
                form_id,
                edid,
                weather_chances,
                sunrise_begin,
                sunrise_end,
                sunset_begin,
                sunset_end,
                volatility,
            },
        );
        Ok(())
    })
}

fn parse_leveled_npcs_buf(buf: &[u8], out: &mut HashMap<u32, LeveledNpcRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"LVLN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut lvlf = 0u8;
        let mut entries = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"LVLF" if !sub_data.is_empty() => lvlf = sub_data[0],
                b"LVLO" if sub_data.len() >= 10 => {
                    let level = u16::from_le_bytes([sub_data[0], sub_data[1]]);
                    let npc_id = u32_le(&sub_data[4..8]);
                    let count = u16::from_le_bytes([sub_data[8], sub_data[9]]).max(1);
                    if npc_id != 0 {
                        entries.push(LeveledNpcEntry {
                            level,
                            npc_id,
                            count,
                        });
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            LeveledNpcRecord {
                form_id,
                edid,
                flags: lvlf,
                entries,
            },
        );
        Ok(())
    })
}

fn parse_amefs_buf(buf: &[u8], out: &mut HashMap<u32, AmmoEffectRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"AMEF" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut type_code = 0u32;
        let mut operation = 0u32;
        let mut value = 0.0f32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 12 => {
                    type_code = u32_le(&sub_data[0..4]);
                    operation = u32_le(&sub_data[4..8]);
                    let v = f32_le(&sub_data[8..12]);
                    if v.is_finite() {
                        value = v;
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            AmmoEffectRecord {
                form_id,
                edid,
                full_name,
                type_code,
                operation,
                value,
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
        let mut abbr = String::new();
        let mut model = None;
        let mut speed = 1.0f32;
        let mut aflags = 0u8;
        let mut value = 1i32;
        let mut clip_rounds = 1u8;
        let mut weight = 0.0f32;
        let mut proj_per_shot = 0u32;
        let mut ammo_effect_ids: Vec<u32> = Vec::new();

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"ONAM" if short_name.is_empty() => short_name = read_cstr(sub_data),
                b"QNAM" if abbr.is_empty() => abbr = read_cstr(sub_data),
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
                b"DAT2" if sub_data.len() >= 12 => {
                    proj_per_shot = u32_le(&sub_data[0..4]);
                    let w = f32_le(&sub_data[8..12]);
                    if w.is_finite() && w >= 0.0 {
                        weight = w;
                    }
                }
                b"RCIL" if sub_data.len() >= 4 => {
                    let eid = u32_le(&sub_data[0..4]);
                    if eid != 0 && !ammo_effect_ids.contains(&eid) {
                        ammo_effect_ids.push(eid);
                    }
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
                abbr,
                model,
                speed,
                flags: aflags,
                value,
                clip_rounds,
                weight,
                proj_per_shot,
                ammo_effect_ids,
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
        let mut cont_flags = 0u8;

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
                b"DATA" if !sub_data.is_empty() => {
                    cont_flags = sub_data[0];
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
                flags: cont_flags,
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
        let mut entry_levels = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"LVLO" if sub_data.len() >= 8 => {
                    let lvl = u16_le(&sub_data[0..2]);
                    let id = u32_le(&sub_data[4..8]);
                    if id != 0 {
                        entries.push(id);
                        entry_levels.push(lvl);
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
                entry_levels,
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
        let mut qflags: Option<u8> = None;
        let mut qprio: Option<u8> = None;
        let mut script_id = None;
        let mut stages: Vec<QuestStage> = Vec::new();
        let mut objectives: Vec<QuestObjective> = Vec::new();
        let mut cur_stage_idx: Option<usize> = None;
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();
        let mut cur_obj_idx: Option<usize> = None;
        let mut cur_qsta_target: Option<u32> = None;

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
                b"DATA" if !sub_data.is_empty() => {
                    qflags = Some(sub_data[0]);
                    if sub_data.len() >= 2 {
                        qprio = Some(sub_data[1]);
                    }
                }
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
                            flags: 0,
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
                b"QSDT" => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                    if let (Some(si), Some(&fl)) = (cur_stage_idx, sub_data.first()) {
                        stages[si].flags |= fl;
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
                b"SCRV" if sub_data.len() >= 4 && cur_stage_idx.is_some() => {
                    cur_scro.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
                }
                b"QOBJ" if sub_data.len() >= 4 => {
                    flush_stage_script(&mut stages, cur_stage_idx, &mut cur_scda, &mut cur_scro);
                    cur_stage_idx = None;
                    cur_qsta_target = None;
                    let idx = i32_le(&sub_data[0..4]);
                    objectives.push(QuestObjective {
                        index: idx,
                        text: String::new(),
                        target_refs: Vec::new(),
                        target_conditions: Vec::new(),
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
                        if target_ref != 0 {
                            cur_qsta_target = Some(target_ref);
                            if !objectives[oi].target_refs.contains(&target_ref) {
                                objectives[oi].target_refs.push(target_ref);
                            }
                        } else {
                            cur_qsta_target = None;
                        }
                    }
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    if let (Some(oi), Some(tref)) = (cur_obj_idx, cur_qsta_target) {
                        let Some(cond) = parse_ctda_subrecord(sub_data) else {
                            continue;
                        };
                        if let Some((_, list)) = objectives[oi]
                            .target_conditions
                            .iter_mut()
                            .find(|(r, _)| *r == tref)
                        {
                            list.push(cond);
                        } else {
                            objectives[oi].target_conditions.push((tref, vec![cond]));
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
                flags: qflags.unwrap_or(0),
                priority: qprio.unwrap_or(0),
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
        let mut info_flags = 0u8;
        let mut prev_info_id = None;
        let mut prompt_override = None;
        let mut responses = Vec::new();
        let mut response_numbers = Vec::new();
        let mut pending_resp_num: Option<u8> = None;
        let mut pending_emotion = None;
        let mut emotions = Vec::new();
        let mut response_sound_id: Option<u32> = None;
        let mut conditions = Vec::new();
        let mut linked_topics = Vec::new();
        let mut follow_up_infos = Vec::new();
        let mut add_topics = Vec::new();
        let mut speaker_ids = Vec::new();
        let mut speaker_override = None;
        let mut result_scripts: Vec<CompiledScript> = Vec::new();
        let mut end_scripts: Vec<CompiledScript> = Vec::new();
        let mut after_next = false;
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();

        let flush_info_script = |after_next: bool,
                                 result_scripts: &mut Vec<CompiledScript>,
                                 end_scripts: &mut Vec<CompiledScript>,
                                 cur_scda: &mut Option<Vec<u8>>,
                                 cur_scro: &mut Vec<u32>| {
            if let Some(bytecode) = cur_scda.take() {
                if !bytecode.is_empty() {
                    let compiled = CompiledScript {
                        bytecode,
                        refs: std::mem::take(cur_scro),
                    };
                    if after_next {
                        end_scripts.push(compiled);
                    } else {
                        result_scripts.push(compiled);
                    }
                    return;
                }
            }
            cur_scro.clear();
        };

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"DATA" if sub_data.len() >= 3 => {
                    info_flags = sub_data[2];
                }
                b"PNAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        prev_info_id = Some(id);
                    }
                }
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
                    pending_resp_num = (sub_data[12] > 0).then_some(sub_data[12]);
                    pending_emotion = DialogueEmotion::from_trdt(sub_data);
                    if response_sound_id.is_none() && sub_data.len() >= 20 {
                        let sid = u32_le(&sub_data[16..20]);
                        if sid != 0 {
                            response_sound_id = Some(sid);
                        }
                    }
                }
                b"NAM1" => {
                    let s = read_cstr(sub_data);
                    let rnum = pending_resp_num
                        .take()
                        .unwrap_or((responses.len() + 1).min(255) as u8);
                    let emotion = pending_emotion.take();
                    if !s.is_empty() {
                        responses.push(s);
                        response_numbers.push(rnum);
                        if let Some(emotion) = emotion {
                            emotions.push(((form_id, rnum), emotion));
                        }
                    }
                }
                b"TCLT" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        linked_topics.push(id);
                    }
                }
                b"TCFU" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        follow_up_infos.push(id);
                    }
                }
                b"NAME" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        add_topics.push(id);
                    }
                }
                b"ANAM" if sub_data.len() >= 4 => {
                    let id = u32_le(&sub_data[0..4]);
                    if id != 0 {
                        speaker_override = Some(id);
                    }
                }
                b"SCHR" => {
                    flush_info_script(
                        after_next,
                        &mut result_scripts,
                        &mut end_scripts,
                        &mut cur_scda,
                        &mut cur_scro,
                    );
                }
                b"NEXT" => {
                    flush_info_script(
                        after_next,
                        &mut result_scripts,
                        &mut end_scripts,
                        &mut cur_scda,
                        &mut cur_scro,
                    );
                    after_next = true;
                }
                b"SCDA" if !sub_data.is_empty() => {
                    cur_scda = Some(sub_data.to_vec());
                }
                b"SCRO" if sub_data.len() >= 4 => {
                    cur_scro.push(u32_le(&sub_data[0..4]));
                }
                b"SCRV" if sub_data.len() >= 4 => {
                    cur_scro.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
                }
                b"CTDA" if sub_data.len() >= 20 => {
                    let Some(cond) = parse_ctda_subrecord(sub_data) else {
                        continue;
                    };
                    let func_id = cond.func_id;
                    let run_on = cond.run_on;
                    let comp_val = cond.comp_val;
                    let param1 = cond.param1;
                    if func_id == CTDA_GET_IS_ID
                        && run_on == 0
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
        flush_info_script(
            after_next,
            &mut result_scripts,
            &mut end_scripts,
            &mut cur_scda,
            &mut cur_scro,
        );

        if responses.is_empty() {
            return Ok(());
        }
        if let Some(ov) = speaker_override {
            if !speaker_ids.contains(&ov) {
                speaker_ids.push(ov);
            }
        }
        db.emotions.extend(emotions);
        let primary_speaker = speaker_ids.first().copied();
        let idx = db.infos.len();
        db.infos.push(DialogueInfo {
            form_id,
            dial_id,
            quest_id,
            flags: info_flags,
            prev_info_id,
            prompt_override,
            responses,
            response_numbers,
            response_sound_id,
            conditions,
            linked_topics,
            follow_up_infos,
            add_topics,
            speaker_id: primary_speaker,
            result_scripts,
            end_scripts,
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

fn parse_factions_buf(
    buf: &[u8],
    out: &mut HashMap<u32, String>,
    out_records: &mut HashMap<u32, FactionRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"FACT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut full_name = String::new();
        let mut fflags = 0u32;
        let mut reactions = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FULL" if full_name.is_empty() => full_name = read_cstr(sub_data),
                b"DATA" if !sub_data.is_empty() => {
                    fflags = if sub_data.len() >= 4 {
                        u32_le(&sub_data[0..4])
                    } else {
                        sub_data[0] as u32
                    };
                }
                b"XNAM" if sub_data.len() >= 12 => {
                    let target = u32_le(&sub_data[0..4]);
                    let modifier = i32_le(&sub_data[4..8]);
                    let gcr = u32_le(&sub_data[8..12]);
                    if target != 0 {
                        reactions.push(FactionReaction {
                            faction_id: target,
                            modifier,
                            group_combat_reaction: gcr,
                        });
                    }
                }
                _ => {}
            }
        }
        if !edid.is_empty() {
            out.insert(form_id, edid.clone());
        }
        out_records.insert(
            form_id,
            FactionRecord {
                form_id,
                edid,
                full_name,
                flags: fflags,
                reactions,
            },
        );
        Ok(())
    })
}

fn parse_terminals_buf(buf: &[u8], out: &mut HashMap<u32, TerminalRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"TERM" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        merge_terminal_record(form_id, &body, None, out);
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
                b"SCRV" if sub_data.len() >= 4 => {
                    refs.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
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
        let mut on_begin_script: Option<CompiledScript> = None;
        let mut on_end_script: Option<CompiledScript> = None;
        let mut on_change_script: Option<CompiledScript> = None;
        let mut cur_po_kind: u8 = 0;
        let mut cur_scda: Option<Vec<u8>> = None;
        let mut cur_scro: Vec<u32> = Vec::new();

        let flush_po_script = |kind: u8,
                               cur_scda: &mut Option<Vec<u8>>,
                               cur_scro: &mut Vec<u32>,
                               on_begin: &mut Option<CompiledScript>,
                               on_end: &mut Option<CompiledScript>,
                               on_change: &mut Option<CompiledScript>| {
            if let Some(bytecode) = cur_scda.take() {
                if !bytecode.is_empty() {
                    let cs = CompiledScript {
                        bytecode,
                        refs: std::mem::take(cur_scro),
                    };
                    match kind {
                        1 => *on_begin = Some(cs),
                        2 => *on_end = Some(cs),
                        3 => *on_change = Some(cs),
                        _ => {}
                    }
                    return;
                }
            }
            cur_scro.clear();
        };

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
                    if let Some(cond) = parse_ctda_subrecord(sub_data) {
                        conditions.push(cond);
                    }
                }
                b"POBA" => {
                    flush_po_script(
                        cur_po_kind,
                        &mut cur_scda,
                        &mut cur_scro,
                        &mut on_begin_script,
                        &mut on_end_script,
                        &mut on_change_script,
                    );
                    cur_po_kind = 1;
                }
                b"POEA" => {
                    flush_po_script(
                        cur_po_kind,
                        &mut cur_scda,
                        &mut cur_scro,
                        &mut on_begin_script,
                        &mut on_end_script,
                        &mut on_change_script,
                    );
                    cur_po_kind = 2;
                }
                b"POCA" => {
                    flush_po_script(
                        cur_po_kind,
                        &mut cur_scda,
                        &mut cur_scro,
                        &mut on_begin_script,
                        &mut on_end_script,
                        &mut on_change_script,
                    );
                    cur_po_kind = 3;
                }
                b"SCDA" if !sub_data.is_empty() && cur_po_kind != 0 => {
                    cur_scda = Some(sub_data.to_vec());
                }
                b"SCRO" if sub_data.len() >= 4 && cur_po_kind != 0 => {
                    cur_scro.push(u32_le(&sub_data[0..4]));
                }
                b"SCRV" if sub_data.len() >= 4 && cur_po_kind != 0 => {
                    cur_scro.push(SCRV_REF_TAG | (u32_le(&sub_data[0..4]) & 0xFFFF));
                }
                _ => {}
            }
        }
        flush_po_script(
            cur_po_kind,
            &mut cur_scda,
            &mut cur_scro,
            &mut on_begin_script,
            &mut on_end_script,
            &mut on_change_script,
        );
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
                on_begin_script,
                on_end_script,
                on_change_script,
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
        let mut button_conditions = Vec::new();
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
                    buttons.push(read_cstr(sub_data));
                    button_conditions.push(Vec::new());
                }
                b"CTDA" => {
                    if let (Some(button), Some(c)) = (button_conditions.last_mut(), parse_ctda_subrecord(sub_data)) {
                        button.push(c);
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
                button_conditions,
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

fn parse_imad_color_keys(data: &[u8]) -> Vec<ImadColorKey> {
    let mut out = Vec::with_capacity(data.len() / 20);
    for chunk in data.chunks_exact(20) {
        let time = f32_le(&chunk[0..4]);
        let r = f32_le(&chunk[4..8]);
        let g = f32_le(&chunk[8..12]);
        let b = f32_le(&chunk[12..16]);
        let a = f32_le(&chunk[16..20]);
        if time.is_finite() && r.is_finite() && g.is_finite() && b.is_finite() && a.is_finite() {
            out.push(ImadColorKey {
                time: time.clamp(0.0, 1.0),
                rgba: [
                    r.clamp(0.0, 1.0),
                    g.clamp(0.0, 1.0),
                    b.clamp(0.0, 1.0),
                    a.clamp(0.0, 1.0),
                ],
            });
        }
    }
    out
}

fn parse_imad_float_keys(data: &[u8]) -> Vec<ImadFloatKey> {
    let mut out = Vec::with_capacity(data.len() / 8);
    for chunk in data.chunks_exact(8) {
        let time = f32_le(&chunk[0..4]);
        let value = f32_le(&chunk[4..8]);
        if time.is_finite() && value.is_finite() {
            out.push(ImadFloatKey {
                time: time.clamp(0.0, 1.0),
                value,
            });
        }
    }
    out
}

fn parse_imads_buf(buf: &[u8], out: &mut HashMap<u32, ImadRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"IMAD" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut animatable = false;
        let mut duration = 1.0f32;
        let mut fade_keys = Vec::new();
        let mut tint_keys = Vec::new();
        let mut blur_keys = Vec::new();
        let mut wobble_keys = Vec::new();
        let mut radial_keys = Vec::new();
        let mut brightness_mult_zero = false;

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DNAM" if sub_data.len() >= 8 => {
                    animatable = (u32_le(&sub_data[0..4]) & 0x01) != 0;
                    let d = f32_le(&sub_data[4..8]);
                    if d.is_finite() && d > 0.0 {
                        duration = d;
                    }
                }
                b"NAM3" => {
                    let keys = parse_imad_color_keys(sub_data);
                    if keys.iter().any(|k| k.rgba[3] > 0.001) {
                        fade_keys = keys;
                    }
                }
                b"TNAM" => {
                    let keys = parse_imad_color_keys(sub_data);
                    if keys.iter().any(|k| k.rgba[3] > 0.001) {
                        tint_keys = keys;
                    }
                }
                b"BNAM" => {
                    let keys = parse_imad_float_keys(sub_data);
                    if keys.iter().any(|k| k.value.abs() > 0.001) {
                        blur_keys = keys;
                    }
                }
                b"VNAM" => {
                    let keys = parse_imad_float_keys(sub_data);
                    if keys.iter().any(|k| k.value.abs() > 0.001) {
                        wobble_keys = keys;
                    }
                }
                b"RNAM" => {
                    let keys = parse_imad_float_keys(sub_data);
                    if keys.iter().any(|k| k.value.abs() > 0.001) {
                        radial_keys = keys;
                    }
                }
                [0x12, b'I', b'A', b'D'] | [0x14, b'I', b'A', b'D'] if sub_data.len() >= 8 => {
                    let v0 = f32_le(&sub_data[4..8]);
                    if v0.is_finite() && v0 <= 0.01 {
                        brightness_mult_zero = true;
                    }
                }
                _ => {}
            }
        }
        let is_blackout = (!animatable && brightness_mult_zero)
            || (!animatable
                && fade_keys
                    .first()
                    .map(|k| {
                        k.rgba[3] >= 0.98
                            && k.rgba[0] <= 0.02
                            && k.rgba[1] <= 0.02
                            && k.rgba[2] <= 0.02
                    })
                    .unwrap_or(false));
        out.insert(
            form_id,
            ImadRecord {
                form_id,
                edid,
                animatable,
                duration,
                fade_keys,
                tint_keys,
                blur_keys,
                wobble_keys,
                radial_keys,
                is_blackout,
            },
        );
        Ok(())
    })
}

fn parse_imgs_buf(buf: &[u8], out: &mut HashMap<u32, ImgsRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"IMGS" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut saturation = 1.0f32;
        let mut brightness = 1.0f32;
        let mut contrast = 1.0f32;
        let mut tint_amount = 0.0f32;
        let mut tint_color = [1.0f32; 3];
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DNAM" if sub_data.len() >= 152 => {
                    let s = f32_le(&sub_data[124..128]);
                    let b = f32_le(&sub_data[128..132]);
                    let c = f32_le(&sub_data[132..136]);
                    let ta = f32_le(&sub_data[136..140]);
                    let tr = f32_le(&sub_data[140..144]);
                    let tg = f32_le(&sub_data[144..148]);
                    let tb = f32_le(&sub_data[148..152]);
                    if s.is_finite() { saturation = s; }
                    if b.is_finite() { brightness = b; }
                    if c.is_finite() { contrast = c; }
                    if ta.is_finite() { tint_amount = ta.clamp(0.0, 1.0); }
                    if tr.is_finite() && tg.is_finite() && tb.is_finite() {
                        tint_color = [tr.clamp(0.0, 1.0), tg.clamp(0.0, 1.0), tb.clamp(0.0, 1.0)];
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            ImgsRecord {
                form_id,
                edid,
                saturation,
                brightness,
                contrast,
                tint_amount,
                tint_color,
            },
        );
        Ok(())
    })
}

fn parse_idles_buf(buf: &[u8], out: &mut HashMap<u32, IdleRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"IDLE" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut kf_path = None;
        let mut anim_flags = 0u8;
        let mut loop_min = 0u8;
        let mut loop_max = 0u8;
        let mut parent_id = None;
        let mut prev_sibling_id = None;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" if kf_path.is_none() => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        kf_path = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"DATA" if !sub_data.is_empty() => {
                    anim_flags = sub_data[0];
                    if sub_data.len() >= 2 {
                        loop_min = sub_data[1];
                    }
                    if sub_data.len() >= 3 {
                        loop_max = sub_data[2];
                    }
                }
                b"ANAM" if sub_data.len() >= 8 => {
                    let p = u32_le(&sub_data[0..4]);
                    let s = u32_le(&sub_data[4..8]);
                    if p != 0 {
                        parent_id = Some(p);
                    }
                    if s != 0 {
                        prev_sibling_id = Some(s);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            IdleRecord {
                form_id,
                edid,
                kf_path,
                anim_flags,
                loop_min,
                loop_max,
                parent_id,
                prev_sibling_id,
            },
        );
        Ok(())
    })
}

fn parse_muscs_buf(buf: &[u8], out: &mut HashMap<u32, MuscRecord>) -> Result<()> {
    walk_records(buf, |sig, flags, form_id, raw| {
        if &sig != b"MUSC" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut filename = String::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"FNAM" if filename.is_empty() => {
                    filename = normalize_vfs_path(&read_cstr(sub_data));
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            MuscRecord {
                form_id,
                edid,
                filename,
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
        let mut entry_levels = Vec::new();
        let mut entry_counts = Vec::new();
        let mut lvl_flags = 0u8;
        let mut chance_none = 0u8;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            if &sub_sig == b"LVLO" && sub_data.len() >= 8 {
                let lvl = u16_le(&sub_data[0..2]);
                let item_id = u32_le(&sub_data[4..8]);
                let count = if sub_data.len() >= 10 { u16_le(&sub_data[8..10]).max(1) } else { 1 };
                if item_id != 0 {
                    entries.push(item_id);
                    entry_levels.push(lvl);
                    entry_counts.push(count);
                }
            } else if &sub_sig == b"LVLF" && !sub_data.is_empty() {
                lvl_flags = sub_data[0];
            } else if &sub_sig == b"LVLD" && !sub_data.is_empty() {
                chance_none = sub_data[0];
            }
        }
        out.insert(
            form_id,
            LeveledItemRecord {
                form_id,
                entries,
                entry_levels,
                entry_counts,
                flags: lvl_flags,
                chance_none,
            },
        );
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
        let node_name = decode_esm_text(&data[cur..cur + name_len]);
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
            let mut normal_map = None;
            let mut env_mask = None;
            let mut glow_map = None;
            let mut height_map = None;
            let mut env_map = None;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"TX00" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            diffuse = Some(s);
                        }
                    }
                    b"TX01" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            normal_map = Some(s);
                        }
                    }
                    b"TX02" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            env_mask = Some(s);
                        }
                    }
                    b"TX03" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            glow_map = Some(s);
                        }
                    }
                    b"TX04" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            height_map = Some(s);
                        }
                    }
                    b"TX05" => {
                        let s = read_cstr(sub_data);
                        if !s.is_empty() {
                            env_map = Some(s);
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
                    normal_map,
                    env_mask,
                    glow_map,
                    height_map,
                    env_map,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_efsh_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, EfshRecord>,
) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_efsh_buf(&buf[pos + 24..pos + size], remapper, out)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        let form_id = match remapper {
            Some(rm) => rm.remap(raw_id),
            None => raw_id,
        };
        if pos + 24 + size > buf.len() {
            break;
        }
        if &sig == b"EFSH" {
            if (flags & REC_FLAG_DELETED) != 0 {
                out.remove(&form_id);
                pos += 24 + size;
                continue;
            }
            let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
            let mut edid = String::new();
            let mut rec_flags = 0u32;
            let mut fill_color = [0u8; 4];
            let mut fill_alpha_ratio = 0.0f32;
            let mut edge_color = [0u8; 4];
            let mut edge_alpha_ratio = 0.0f32;
            let mut edge_falloff = 1.0f32;
            let mut pulse_freq = 0.0f32;
            for (sub_sig, sub_data) in SubrecordIter::new(&body) {
                match &sub_sig {
                    b"EDID" => edid = read_cstr(sub_data),
                    b"DATA" => {
                        if !sub_data.is_empty() {
                            rec_flags = sub_data[0] as u32;
                        }
                        if sub_data.len() >= 20 {
                            fill_color = [sub_data[16], sub_data[17], sub_data[18], sub_data[19]];
                        }
                        let fill_persist = if sub_data.len() >= 36 {
                            f32_le(&sub_data[32..36])
                        } else {
                            0.0
                        };
                        let fill_freq = if sub_data.len() >= 44 {
                            f32_le(&sub_data[40..44])
                        } else {
                            0.0
                        };
                        if sub_data.len() >= 56 {
                            let ef = f32_le(&sub_data[52..56]);
                            if ef.is_finite() && ef > 0.0 {
                                edge_falloff = ef.clamp(0.05, 8.0);
                            }
                        }
                        if sub_data.len() >= 60 {
                            edge_color = [sub_data[56], sub_data[57], sub_data[58], sub_data[59]];
                        }
                        let edge_persist = if sub_data.len() >= 76 {
                            f32_le(&sub_data[72..76])
                        } else {
                            0.0
                        };
                        let edge_freq = if sub_data.len() >= 84 {
                            f32_le(&sub_data[80..84])
                        } else {
                            0.0
                        };
                        let fill_full = if sub_data.len() >= 88 {
                            f32_le(&sub_data[84..88])
                        } else {
                            0.0
                        };
                        let edge_full = if sub_data.len() >= 92 {
                            f32_le(&sub_data[88..92])
                        } else {
                            0.0
                        };
                        let san = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                        fill_alpha_ratio = san(fill_full).max(san(fill_persist));
                        edge_alpha_ratio = san(edge_full).max(san(edge_persist));
                        let pf = fill_freq.max(edge_freq);
                        pulse_freq = if pf.is_finite() && pf > 0.0 {
                            pf.clamp(0.0, 20.0)
                        } else {
                            0.0
                        };
                    }
                    _ => {}
                }
            }
            out.insert(
                form_id,
                EfshRecord {
                    form_id,
                    edid,
                    flags: rec_flags,
                    fill_color,
                    fill_alpha_ratio,
                    edge_color,
                    edge_alpha_ratio,
                    edge_falloff,
                    pulse_freq,
                },
            );
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_facegen_f32_array<const N: usize>(sub_data: &[u8]) -> Option<[f32; N]> {
    if sub_data.len() < N * 4 {
        return None;
    }
    let mut out = [0.0f32; N];
    let mut nonzero = false;
    for (i, dst) in out.iter_mut().enumerate() {
        let v = f32_le(&sub_data[i * 4..i * 4 + 4]);
        let clean = if v.is_finite() { v } else { 0.0 };
        if clean.abs() > 1e-6 {
            nonzero = true;
        }
        *dst = clean;
    }
    if nonzero {
        Some(out)
    } else {
        None
    }
}

fn parse_gras_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, GrasRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"GRAS" {
            return Ok(());
        }
        let form_id = match remapper {
            Some(rm) => rm.remap(raw_id),
            None => raw_id,
        };
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut model = None;
        let mut density = 0u8;
        let mut min_slope = 0u8;
        let mut max_slope = 90u8;
        let mut units_from_water = 0u16;
        let mut units_from_water_type = 0u32;
        let mut position_range = 0.0f32;
        let mut height_range = 0.0f32;
        let mut color_range = 0.0f32;
        let mut wave_period = 10.0f32;
        let mut gras_flags = 0u8;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"DATA" if sub_data.len() >= 29 => {
                    density = sub_data[0];
                    min_slope = sub_data[1];
                    max_slope = sub_data[2];
                    units_from_water = u16::from_le_bytes([sub_data[4], sub_data[5]]);
                    units_from_water_type = u32_le(&sub_data[8..12]);
                    position_range = f32_le(&sub_data[12..16]);
                    height_range = f32_le(&sub_data[16..20]);
                    color_range = f32_le(&sub_data[20..24]);
                    wave_period = f32_le(&sub_data[24..28]);
                    gras_flags = sub_data[28];
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            GrasRecord {
                form_id,
                edid,
                model,
                density,
                min_slope,
                max_slope,
                units_from_water,
                units_from_water_type,
                position_range: if position_range.is_finite() { position_range } else { 0.0 },
                height_range: if height_range.is_finite() { height_range } else { 0.0 },
                color_range: if color_range.is_finite() { color_range } else { 0.0 },
                wave_period: if wave_period.is_finite() && wave_period > 0.01 {
                    wave_period
                } else {
                    15.0
                },
                flags: gras_flags,
            },
        );
        Ok(())
    })
}

fn parse_cams_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, CamsRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"CAMS" {
            return Ok(());
        }
        let form_id = match remapper {
            Some(rm) => rm.remap(raw_id),
            None => raw_id,
        };
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut action = 0u32;
        let mut location = 0u32;
        let mut target = 0u32;
        let mut cam_flags = 0u32;
        let mut player_time_mult = 1.0f32;
        let mut target_time_mult = 1.0f32;
        let mut global_time_mult = 0.35f32;
        let mut max_time = 2.0f32;
        let mut min_time = 0.8f32;
        let mut target_pct_between_actors = 0.0f32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DATA" if sub_data.len() >= 36 => {
                    action = u32_le(&sub_data[0..4]);
                    location = u32_le(&sub_data[4..8]);
                    target = u32_le(&sub_data[8..12]);
                    cam_flags = u32_le(&sub_data[12..16]);
                    let san = |v: f32, def: f32| if v.is_finite() { v } else { def };
                    player_time_mult = san(f32_le(&sub_data[16..20]), 1.0);
                    target_time_mult = san(f32_le(&sub_data[20..24]), 1.0);
                    global_time_mult = san(f32_le(&sub_data[24..28]), 0.35);
                    max_time = san(f32_le(&sub_data[28..32]), 2.0);
                    min_time = san(f32_le(&sub_data[32..36]), 0.8);
                    if sub_data.len() >= 40 {
                        target_pct_between_actors = san(f32_le(&sub_data[36..40]), 0.0);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CamsRecord {
                form_id,
                edid,
                action,
                location,
                target,
                flags: cam_flags,
                player_time_mult,
                target_time_mult,
                global_time_mult,
                max_time,
                min_time,
                target_pct_between_actors,
            },
        );
        Ok(())
    })
}

fn parse_cpth_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, CpthRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"CPTH" {
            return Ok(());
        }
        let form_id = match remapper {
            Some(rm) => rm.remap(raw_id),
            None => raw_id,
        };
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut conditions = Vec::new();
        let mut camera_zoom = 0u8;
        let mut shot_ids = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"CTDA" => {
                    if let Some(cond) = parse_ctda_subrecord(sub_data) {
                        conditions.push(match remapper {
                            Some(rm) => rm.remap_condition(cond),
                            None => cond,
                        });
                    }
                }
                b"DATA" if !sub_data.is_empty() => camera_zoom = sub_data[0],
                b"SNAM" if sub_data.len() >= 4 => {
                    let raw_shot = u32_le(&sub_data[0..4]);
                    let shot = match remapper {
                        Some(rm) => rm.remap_nz(raw_shot),
                        None => (raw_shot != 0).then_some(raw_shot),
                    };
                    if let Some(sid) = shot {
                        shot_ids.push(sid);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            CpthRecord {
                form_id,
                edid,
                conditions,
                camera_zoom,
                shot_ids,
            },
        );
        Ok(())
    })
}

fn parse_addn_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, AddnRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"ADDN" {
            return Ok(());
        }
        let form_id = match remapper {
            Some(rm) => rm.remap(raw_id),
            None => raw_id,
        };
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut model = None;
        let mut node_index = -1i32;
        let mut sound_id = None;
        let mut master_particle_cap = 0u16;
        let mut addn_flags = 0u16;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"MODL" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        model = Some(ensure_meshes_prefix(&s));
                    }
                }
                b"DATA" if sub_data.len() >= 4 => {
                    node_index = i32_le(&sub_data[0..4]);
                }
                b"SNAM" if sub_data.len() >= 4 => {
                    let raw_snd = u32_le(&sub_data[0..4]);
                    sound_id = match remapper {
                        Some(rm) => rm.remap_nz(raw_snd),
                        None => (raw_snd != 0).then_some(raw_snd),
                    };
                }
                b"DNAM" if sub_data.len() >= 4 => {
                    master_particle_cap = u16::from_le_bytes([sub_data[0], sub_data[1]]);
                    addn_flags = u16::from_le_bytes([sub_data[2], sub_data[3]]);
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            AddnRecord {
                form_id,
                edid,
                model,
                node_index,
                sound_id,
                master_particle_cap,
                flags: addn_flags,
            },
        );
        Ok(())
    })
}

fn parse_lsct_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, LsctRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"LSCT" {
            return Ok(());
        }
        let form_id = match remapper {
            Some(rm) => rm.remap(raw_id),
            None => raw_id,
        };
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut screen_type = 0u32;
        let mut data_len = 0u32;
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DATA" => {
                    data_len = sub_data.len() as u32;
                    if sub_data.len() >= 4 {
                        screen_type = u32_le(&sub_data[0..4]);
                    }
                }
                _ => {}
            }
        }
        out.insert(
            form_id,
            LsctRecord {
                form_id,
                edid,
                screen_type,
                data_len,
            },
        );
        Ok(())
    })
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
            let mut havok_material = 0u8;
            let mut friction = 0u8;
            let mut restitution = 0u8;
            let mut grass_ids = Vec::new();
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
                    b"HNAM" if !sub_data.is_empty() => {
                        havok_material = sub_data[0];
                        if sub_data.len() >= 2 {
                            friction = sub_data[1];
                        }
                        if sub_data.len() >= 3 {
                            restitution = sub_data[2];
                        }
                    }
                    b"GNAM" if sub_data.len() >= 4 => {
                        let gid = u32_le(&sub_data[0..4]);
                        if gid != 0 {
                            grass_ids.push(gid);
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
                    havok_material,
                    friction,
                    restitution,
                    grass_ids,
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
    remapper: Option<&FormIdRemapper>,
) -> Result<()> {
    let mut pos = 0usize;
    while pos + 24 <= buf.len() {
        let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
        let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
        if &sig == b"GRUP" {
            if size < 24 || pos + size > buf.len() {
                break;
            }
            parse_cell_children_buf(&buf[pos + 24..pos + size], out, xy_bounds, remapper)?;
            pos += size;
            continue;
        }
        let flags = u32_le(&buf[pos + 8..pos + 12]);
        let raw_id = u32_le(&buf[pos + 12..pos + 16]);
        if pos + 24 + size > buf.len() {
            break;
        }
        let form_id = remap_opt_id(raw_id, remapper);
        if (flags & REC_FLAG_DELETED) != 0 {
            if remapper.is_some() {
                match &sig {
                    b"REFR" => out.refrs.retain(|r| r.form_id != form_id),
                    b"ACHR" | b"ACRE" => out.actors.retain(|a| a.form_id != form_id),
                    b"PGRE" => out.placed_grenades.retain(|g| g.form_id != form_id),
                    b"NAVM" => out.navmeshes.retain(|n| n.form_id != form_id),
                    b"LAND" => {
                        if out.land.as_ref().is_some_and(|l| l.form_id == form_id) {
                            out.land = None;
                        }
                    }
                    _ => {}
                }
            }
            pos += 24 + size;
            continue;
        }

        let init_disabled = (flags & REC_FLAG_INITIALLY_DISABLED) != 0;
        let is_overlay = remapper.is_some();
        match &sig {
            b"REFR" => {
                let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                if let Some(refr) = parse_refr(form_id, init_disabled, &body, remapper) {
                    if init_disabled && refr.primitive.is_none() && refr.enable_parent_id.is_none() {
                        if is_overlay {
                            out.refrs.retain(|r| r.form_id != form_id);
                        }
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
                        if is_overlay {
                            if let Some(ex) = out.refrs.iter_mut().find(|r| r.form_id == form_id) {
                                *ex = refr;
                            } else {
                                out.refrs.push(refr);
                            }
                        } else {
                            out.refrs.push(refr);
                        }
                    } else if is_overlay {
                        out.refrs.retain(|r| r.form_id != form_id);
                    }
                }
            }
            b"ACHR" | b"ACRE" => {
                let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                if let Some(mut actor) =
                    parse_actor_ref(form_id, &sig == b"ACRE", init_disabled, &body, remapper)
                {
                    if (flags & REC_FLAG_STARTS_DEAD) != 0 {
                        actor.starts_dead = true;
                    }
                    // Disabled ACHR/ACRE records can become active via Enable or XESP while
                    // their tile is loaded. Preserve the instance and its original mesh for
                    // both raw scenes and packed cells. Visibility is resolved by the RPG.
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
                        if is_overlay {
                            if let Some(ex) = out.actors.iter_mut().find(|a| a.form_id == form_id) {
                                *ex = actor;
                            } else {
                                out.actors.push(actor);
                            }
                        } else {
                            out.actors.push(actor);
                        }
                    } else if is_overlay {
                        out.actors.retain(|a| a.form_id != form_id);
                    }
                }
            }
            b"PGRE" => {
                let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                if let Some(pgre) = parse_pgre_ref(form_id, init_disabled, &body, remapper) {
                    if init_disabled && pgre.enable_parent_id.is_none() {
                        if is_overlay {
                            out.placed_grenades.retain(|g| g.form_id != form_id);
                        }
                        pos += 24 + size;
                        continue;
                    }
                    let in_bounds = match xy_bounds {
                        Some((min_x, max_x, min_y, max_y)) => {
                            pgre.pos[0] >= min_x
                                && pgre.pos[0] <= max_x
                                && pgre.pos[1] >= min_y
                                && pgre.pos[1] <= max_y
                        }
                        None => true,
                    };
                    if in_bounds {
                        if is_overlay {
                            if let Some(ex) = out
                                .placed_grenades
                                .iter_mut()
                                .find(|g| g.form_id == form_id)
                            {
                                *ex = pgre;
                            } else {
                                out.placed_grenades.push(pgre);
                            }
                        } else {
                            out.placed_grenades.push(pgre);
                        }
                    } else if is_overlay {
                        out.placed_grenades.retain(|g| g.form_id != form_id);
                    }
                }
            }
            b"LAND" if !init_disabled && xy_bounds.is_none() => {
                let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                out.land = Some(parse_land(form_id, &body));
            }
            b"NAVM" if !init_disabled && xy_bounds.is_none() => {
                let body = maybe_decompress(flags, &buf[pos + 24..pos + 24 + size])?;
                if let Some(navm) = parse_navm(form_id, &body, remapper) {
                    if is_overlay {
                        if let Some(ex) = out.navmeshes.iter_mut().find(|n| n.form_id == form_id) {
                            *ex = navm;
                        } else {
                            out.navmeshes.push(navm);
                        }
                    } else {
                        out.navmeshes.push(navm);
                    }
                }
            }
            _ => {}
        }
        pos += 24 + size;
    }
    Ok(())
}

fn parse_pgre_ref(
    form_id: u32,
    initially_disabled: bool,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> Option<PlacedGrenadeRef> {
    let mut edid = String::new();
    let mut base_id = None;
    let mut pos_rot = None;
    let mut scale = 1.0f32;
    let mut owner_id = None;
    let mut enable_parent_id = None;
    let mut enable_parent_flags = 0u8;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => {
                base_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"DATA" if data.len() >= 24 => {
                let p = [
                    f32_le(&data[0..4]),
                    f32_le(&data[4..8]),
                    f32_le(&data[8..12]),
                ];
                let r = [
                    f32_le(&data[12..16]),
                    f32_le(&data[16..20]),
                    f32_le(&data[20..24]),
                ];
                if p.iter().all(|v| v.is_finite()) && r.iter().all(|v| v.is_finite()) {
                    pos_rot = Some((p, r));
                }
            }
            b"XSCL" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s > 1e-4 {
                    scale = s;
                }
            }
            b"XOWN" if data.len() >= 4 => {
                owner_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"XESP" if data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&data[0..4]), remapper) {
                    enable_parent_id = Some(id);
                    enable_parent_flags = if data.len() >= 5 { data[4] } else { 0 };
                }
            }
            _ => {}
        }
    }
    let base_id = base_id?;
    let (pos, rot) = pos_rot?;
    Some(PlacedGrenadeRef {
        form_id,
        edid,
        base_id,
        pos,
        rot,
        scale,
        owner_id,
        enable_parent_id,
        enable_parent_flags,
        initially_disabled,
    })
}

fn parse_refr(
    form_id: u32,
    initially_disabled: bool,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> Option<PlacedRef> {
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
    let mut radio_radius = None;
    let mut radio_range = None;
    let mut encounter_zone_id = None;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => {
                base_id = Some(remap_opt_id(u32_le(&data[0..4]), remapper));
            }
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
                    remap_opt_nz(u32_le(&data[4..8]), remapper)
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
                owner_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"XRNK" if data.len() >= 4 => {
                owner_rank = Some(i32_le(&data[0..4]));
            }
            b"XLKR" if data.len() >= 4 => {
                linked_ref_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"XEZN" if data.len() >= 4 => {
                encounter_zone_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"XPRD" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s >= 0.0 {
                    patrol_idle_secs = Some(s);
                }
            }
            b"XRAD" if data.len() >= 4 => {
                let r = f32_le(&data[0..4]);
                if r.is_finite() {
                    radio_radius = Some(r);
                }
            }
            b"XRDO" if data.len() >= 8 => {
                let r = f32_le(&data[0..4]);
                let btype = u32_le(&data[4..8]).min(255) as u8;
                if r.is_finite() {
                    radio_range = Some((r.max(0.0), btype));
                }
            }
            b"XPPA" => {
                is_patrol_point = true;
            }
            b"INAM" if data.len() >= 4 => {
                patrol_idle_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"XESP" if data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&data[0..4]), remapper) {
                    enable_parent_id = Some(id);
                    enable_parent_flags = if data.len() >= 5 { data[4] } else { 0 };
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
                if let Some(dest_door_ref_id) = remap_opt_nz(u32_le(&data[0..4]), remapper) {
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
                    if dest_pos.iter().all(|v| v.is_finite())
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
        initially_disabled,
        primitive,
        radio_radius,
        radio_range,
        encounter_zone_id,
    })
}

fn parse_actor_ref(
    form_id: u32,
    is_creature: bool,
    initially_disabled: bool,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> Option<PlacedActor> {
    let mut edid = String::new();
    let mut base_id = None;
    let mut pos_rot = None;
    let mut scale = 1.0f32;
    let mut linked_ref_id = None;
    let mut patrol_idle_secs = None;
    let mut enable_parent_id = None;
    let mut enable_parent_flags = 0u8;
    let mut starts_dead = false;

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"EDID" => edid = read_cstr(data),
            b"NAME" if data.len() >= 4 => {
                base_id = Some(remap_opt_id(u32_le(&data[0..4]), remapper));
            }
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
                linked_ref_id = remap_opt_nz(u32_le(&data[0..4]), remapper);
            }
            b"XPRD" if data.len() >= 4 => {
                let s = f32_le(&data[0..4]);
                if s.is_finite() && s >= 0.0 {
                    patrol_idle_secs = Some(s);
                }
            }
            b"XESP" if data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&data[0..4]), remapper) {
                    enable_parent_id = Some(id);
                    enable_parent_flags = if data.len() >= 5 { data[4] } else { 0 };
                }
            }
            b"XRGD" => {
                starts_dead = true;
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
        enable_parent_flags,
        initially_disabled,
        starts_dead,
    })
}

/// Parse a Bethesda `NAVM` record (supports both native Fallout 3/NV split `NVER`/`DATA`/`NVVX`/`NVTR`/`NVEX`
/// subrecords and monolithic `NVNM` format).
fn parse_navm(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> Option<NavMeshRecord> {
    let mut version = 11u32;
    let mut cell_id = 0u32;
    let mut vertices: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<NavMeshTriangle> = Vec::new();
    let mut external_conns: Vec<NavMeshExtConn> = Vec::new();
    let mut door_portals: Vec<NavMeshDoorPortal> = Vec::new();

    for (sig, data) in SubrecordIter::new(body) {
        match &sig {
            b"NVER" if data.len() >= 4 => {
                version = u32_le(&data[0..4]);
            }
            b"DATA" if data.len() >= 12 => {
                cell_id = remap_opt_id(u32_le(&data[0..4]), remapper);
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
                    let target_navm_id = remap_opt_id(u32_le(&chunk[4..8]), remapper);
                    let target_tri = u16::from_le_bytes([chunk[8], chunk[9]]);
                    external_conns.push(NavMeshExtConn {
                        flags,
                        target_navm_id,
                        target_tri,
                    });
                }
            }
            b"NVDP" => {
                door_portals.reserve(data.len() / 8);
                for chunk in data.chunks_exact(8) {
                    let door_ref_id = remap_opt_id(u32_le(&chunk[0..4]), remapper);
                    let tri_idx = u16::from_le_bytes([chunk[4], chunk[5]]);
                    if door_ref_id != 0 {
                        door_portals.push(NavMeshDoorPortal { door_ref_id, tri_idx });
                    }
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
        door_portals,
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

/// Smart pure-Rust Bethesda string decoder:
/// 1. Accepts valid ASCII and UTF-8 directly (zero overhead for English and UTF-8 Chinese `.esp`s).
/// 2. Detects GB18030 / GBK (Windows CP936) community Chinese `.esp` localization strings when
///    multi-byte GB2312/GBK high-byte pairs are present, decoding cleanly via `encoding_rs::GB18030`.
/// 3. Falls back to `WINDOWS_1252` for single-byte Western accented/curly-quote characters
///    (e.g. `Don\x92t`, `caf\xE9`, `Se\xF1or`) so English ESM punctuation renders crisply.
pub fn decode_esm_text(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    let slice = &data[..end];
    if slice.is_empty() {
        return String::new();
    }
    if let Ok(s) = std::str::from_utf8(slice) {
        return s.to_string();
    }

    let mut gb2312_pairs = 0usize;
    let mut gbk_hi_pairs = 0usize;
    let mut isolated_high = 0usize;
    let mut i = 0usize;
    while i < slice.len() {
        let b0 = slice[i];
        if b0 < 0x80 {
            i += 1;
            continue;
        }
        if (0x81..=0xFE).contains(&b0) && i + 1 < slice.len() {
            let b1 = slice[i + 1];
            if (0xA1..=0xFE).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
                gb2312_pairs += 1;
                i += 2;
                continue;
            }
            if (0x80..=0xFE).contains(&b1) {
                gbk_hi_pairs += 1;
                i += 2;
                continue;
            }
            if (0x40..=0x7E).contains(&b1) {
                i += 2;
                continue;
            }
        }
        isolated_high += 1;
        i += 1;
    }

    if let Some(decoded) =
        encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(slice)
    {
        if gb2312_pairs > 0 || gbk_hi_pairs > 0 {
            return decoded.into_owned();
        }
    } else if gb2312_pairs >= 2 && gb2312_pairs > isolated_high * 2 {
        return encoding_rs::GB18030
            .decode_without_bom_handling(slice)
            .0
            .into_owned();
    }

    encoding_rs::WINDOWS_1252
        .decode_without_bom_handling(slice)
        .0
        .into_owned()
}

#[inline]
fn remap_opt_id(raw: u32, remapper: Option<&FormIdRemapper>) -> u32 {
    match remapper {
        Some(r) => r.remap(raw),
        None => raw,
    }
}

#[inline]
fn remap_opt_nz(raw: u32, remapper: Option<&FormIdRemapper>) -> Option<u32> {
    if raw == 0 {
        None
    } else {
        Some(remap_opt_id(raw, remapper))
    }
}

#[inline]
fn parse_obnd(data: &[u8]) -> [i16; 6] {
    [
        i16_le(&data[0..2]),
        i16_le(&data[2..4]),
        i16_le(&data[4..6]),
        i16_le(&data[6..8]),
        i16_le(&data[8..10]),
        i16_le(&data[10..12]),
    ]
}

fn parse_lighting_40(data: &[u8]) -> CellLighting {
    let mut out = CellLighting {
        ambient: [
            data[0] as f32 / 255.0,
            data[1] as f32 / 255.0,
            data[2] as f32 / 255.0,
        ],
        directional: [
            data[4] as f32 / 255.0,
            data[5] as f32 / 255.0,
            data[6] as f32 / 255.0,
        ],
        fog_color: [
            data[8] as f32 / 255.0,
            data[9] as f32 / 255.0,
            data[10] as f32 / 255.0,
        ],
        fog_near: f32_le(&data[12..16]),
        fog_far: f32_le(&data[16..20]),
        ..CellLighting::default()
    };
    if data.len() >= 40 {
        out.dir_rot_xy = i32_le(&data[20..24]);
        out.dir_rot_z = i32_le(&data[24..28]);
        out.dir_fade = f32_le(&data[28..32]);
        out.fog_clip_dist = f32_le(&data[32..36]);
        out.fog_power = f32_le(&data[36..40]);
    }
    out
}

/// 2D ray-casting point-in-polygon test (`REGN::RPLD` vertices).
pub fn point_in_polygon_2d(x: f32, y: f32, verts: &[(f32, f32)]) -> bool {
    let n = verts.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = verts[i];
        let (xj, yj) = verts[j];
        let intersects = ((yi > y) != (yj > y))
            && (x < (xj - xi) * (y - yi) / ((yj - yi) + 1e-30) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Scan every record header (including inside nested `GRUP`s) of an `.esm`/`.esp` file
/// and return sorted `(signature, count)` pairs for `--audit-esm`.
pub fn scan_record_signature_counts<P: AsRef<Path>>(path: P) -> Result<Vec<([u8; 4], usize)>> {
    use std::collections::BTreeMap;
    let bytes = std::fs::read(path)?;
    let mut counts: BTreeMap<[u8; 4], usize> = BTreeMap::new();
    fn walk(buf: &[u8], counts: &mut BTreeMap<[u8; 4], usize>) {
        let mut pos = 0usize;
        while pos + 24 <= buf.len() {
            let sig: [u8; 4] = buf[pos..pos + 4].try_into().unwrap();
            let size = u32_le(&buf[pos + 4..pos + 8]) as usize;
            if &sig == b"GRUP" {
                if size < 24 || pos + size > buf.len() {
                    break;
                }
                walk(&buf[pos + 24..pos + size], counts);
                pos += size;
            } else {
                *counts.entry(sig).or_insert(0) += 1;
                let Some(next) = pos.checked_add(24 + size) else {
                    break;
                };
                if next > buf.len() {
                    break;
                }
                pos = next;
            }
        }
    }
    walk(&bytes, &mut counts);
    Ok(counts.into_iter().collect())
}

fn parse_regn_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> RegnRecord {
    let mut edid = String::new();
    let mut map_color = [0u8; 4];
    let mut world_id = None;
    let mut icon = String::new();
    let mut areas = Vec::new();
    let mut cur_falloff = 0u32;
    let mut cur_flags = 0u8;
    let mut cur_priority = 0u8;
    let mut max_priority = 0u8;
    let mut map_name = String::new();
    let mut map_name_priority = 0u8;
    let mut weathers = Vec::new();
    let mut weather_priority = 0u8;
    let mut sounds = Vec::new();
    let mut sound_priority = 0u8;
    let mut inc_music_id = None;
    let mut battle_music_id = None;
    let mut imposter_refs = Vec::new();
    let mut object_count = 0u32;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"RCLR" if sub_data.len() >= 4 => {
                map_color = [sub_data[0], sub_data[1], sub_data[2], sub_data[3]];
            }
            b"WNAM" if sub_data.len() >= 4 => {
                world_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"ICON" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    icon = ensure_textures_prefix(&s);
                }
            }
            b"RPLI" if sub_data.len() >= 4 => {
                cur_falloff = u32_le(&sub_data[0..4]);
            }
            b"RPLD" => {
                let mut vertices = Vec::with_capacity(sub_data.len() / 8);
                for chunk in sub_data.chunks_exact(8) {
                    let x = f32_le(&chunk[0..4]);
                    let y = f32_le(&chunk[4..8]);
                    if x.is_finite() && y.is_finite() {
                        vertices.push((x, y));
                    }
                }
                if !vertices.is_empty() {
                    areas.push(RegionArea {
                        edge_falloff: cur_falloff,
                        vertices,
                    });
                }
            }
            b"RDAT" if sub_data.len() >= 6 => {
                cur_flags = sub_data[4];
                cur_priority = sub_data[5];
                if cur_priority > max_priority {
                    max_priority = cur_priority;
                }
            }
            b"RDMP" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() && (map_name.is_empty() || cur_priority >= map_name_priority) {
                    map_name = s;
                    map_name_priority = cur_priority;
                }
            }
            b"RDWT" => {
                for chunk in sub_data.chunks_exact(12) {
                    let wid = remap_opt_id(u32_le(&chunk[0..4]), remapper);
                    let chance = u32_le(&chunk[4..8]);
                    let global_id = remap_opt_nz(u32_le(&chunk[8..12]), remapper);
                    if wid != 0 {
                        weathers.push(RegionWeatherEntry {
                            weather_id: wid,
                            chance,
                            global_id,
                            priority: cur_priority,
                            flags: cur_flags,
                        });
                        if cur_priority > weather_priority {
                            weather_priority = cur_priority;
                        }
                    }
                }
            }
            b"RDSD" => {
                for chunk in sub_data.chunks_exact(12) {
                    let sid = remap_opt_id(u32_le(&chunk[0..4]), remapper);
                    let flags = u32_le(&chunk[4..8]);
                    let chance = u32_le(&chunk[8..12]);
                    if sid != 0 {
                        sounds.push(RegionSoundEntry {
                            sound_id: sid,
                            flags,
                            chance,
                            priority: cur_priority,
                        });
                        if cur_priority > sound_priority {
                            sound_priority = cur_priority;
                        }
                    }
                }
            }
            b"RDOT" => {
                object_count = object_count.saturating_add((sub_data.len() / 52) as u32);
            }
            b"RDID" => {
                for chunk in sub_data.chunks_exact(4) {
                    if let Some(id) = remap_opt_nz(u32_le(chunk), remapper) {
                        imposter_refs.push(id);
                    }
                }
            }
            b"RDSI" if sub_data.len() >= 4 => {
                inc_music_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"RDSB" if sub_data.len() >= 4 => {
                battle_music_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }

    RegnRecord {
        form_id,
        edid,
        map_color,
        world_id,
        icon,
        areas,
        map_name,
        map_name_priority,
        weathers,
        weather_priority,
        sounds,
        sound_priority,
        inc_music_id,
        battle_music_id,
        imposter_refs,
        object_count,
        priority: max_priority,
    }
}

fn parse_regns_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, RegnRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"REGN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_regn_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_navi_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut Option<NaviRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, _raw_id, raw| {
        if &sig != b"NAVI" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let navi = out.get_or_insert_with(NaviRecord::default);
        let mut info_idx: HashMap<u32, usize> = if remapper.is_some() {
            navi.infos
                .iter()
                .enumerate()
                .map(|(i, e)| (e.navmesh_id, i))
                .collect()
        } else {
            HashMap::new()
        };
        let mut conn_idx: HashMap<u32, usize> = if remapper.is_some() {
            navi.conns
                .iter()
                .enumerate()
                .map(|(i, e)| (e.navmesh_id, i))
                .collect()
        } else {
            HashMap::new()
        };

        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"NVER" if sub_data.len() >= 4 => {
                    navi.version = u32_le(&sub_data[0..4]);
                }
                b"NVMI" if sub_data.len() >= 28 => {
                    let nv_flags = u32_le(&sub_data[0..4]);
                    let navmesh_id = remap_opt_id(u32_le(&sub_data[4..8]), remapper);
                    let location_id = remap_opt_id(u32_le(&sub_data[8..12]), remapper);
                    // FNV `NVMI` stores `grid_y` FIRST (`[12..14]`), `grid_x` SECOND (`[14..16]`).
                    let grid_y = i16_le(&sub_data[12..14]);
                    let grid_x = i16_le(&sub_data[14..16]);
                    let pos = [
                        f32_le(&sub_data[16..20]),
                        f32_le(&sub_data[20..24]),
                        f32_le(&sub_data[24..28]),
                    ];
                    let entry = NaviMeshInfo {
                        flags: nv_flags,
                        navmesh_id,
                        location_id,
                        grid_x,
                        grid_y,
                        pos,
                        has_island: (nv_flags & 0x20) != 0,
                    };
                    if remapper.is_some() {
                        if let Some(&idx) = info_idx.get(&navmesh_id) {
                            navi.infos[idx] = entry;
                        } else {
                            info_idx.insert(navmesh_id, navi.infos.len());
                            navi.infos.push(entry);
                        }
                    } else {
                        navi.infos.push(entry);
                    }
                }
                b"NVCI" if sub_data.len() >= 16 => {
                    let mut p = 0usize;
                    let navmesh_id = remap_opt_id(u32_le(&sub_data[p..p + 4]), remapper);
                    p += 4;
                    let read_list = |pos: &mut usize| -> Option<Vec<u32>> {
                        if *pos + 4 > sub_data.len() {
                            return None;
                        }
                        let cnt = u32_le(&sub_data[*pos..*pos + 4]) as usize;
                        *pos += 4;
                        let end = pos.checked_add(cnt.checked_mul(4)?)?;
                        if end > sub_data.len() {
                            return None;
                        }
                        let mut v = Vec::with_capacity(cnt);
                        for ch in sub_data[*pos..end].chunks_exact(4) {
                            v.push(remap_opt_id(u32_le(ch), remapper));
                        }
                        *pos = end;
                        Some(v)
                    };
                    if let (Some(connected), Some(preferred), Some(doors)) =
                        (read_list(&mut p), read_list(&mut p), read_list(&mut p))
                    {
                        let entry = NaviConnInfo {
                            navmesh_id,
                            connected,
                            preferred,
                            doors,
                        };
                        if remapper.is_some() {
                            if let Some(&idx) = conn_idx.get(&navmesh_id) {
                                navi.conns[idx] = entry;
                            } else {
                                conn_idx.insert(navmesh_id, navi.conns.len());
                                navi.conns.push(entry);
                            }
                        } else {
                            navi.conns.push(entry);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    })
}

fn parse_lgtm_single(form_id: u32, body: &[u8]) -> LgtmRecord {
    let mut edid = String::new();
    let mut lighting = CellLighting::default();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"DATA" if sub_data.len() >= 20 => lighting = parse_lighting_40(sub_data),
            _ => {}
        }
    }
    LgtmRecord {
        form_id,
        edid,
        lighting,
    }
}

fn parse_lgtms_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, LgtmRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"LGTM" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_lgtm_single(form_id, &body));
        Ok(())
    })
}

fn parse_watr_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> WatrRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut noise_tex = String::new();
    let mut opacity = 100u8;
    let mut wflags = 0u8;
    let mut material = 0u8;
    let mut ambient_sound_id = None;
    let mut actor_effect_id = None;
    let mut variant_ids = [None; 3];
    let mut damage_per_sec = 0u16;
    let mut shallow_color = [52, 75, 66, 0];
    let mut deep_color = [22, 41, 34, 0];
    let mut reflection_color = [21, 32, 23, 0];
    let mut fog_near = 0.0f32;
    let mut fog_far = 0.0f32;
    let mut has_dnam = false;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"NNAM" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    noise_tex = ensure_textures_prefix(&s);
                }
            }
            b"ANAM" if !sub_data.is_empty() => opacity = sub_data[0],
            b"FNAM" if !sub_data.is_empty() => wflags = sub_data[0],
            b"MNAM" if !sub_data.is_empty() => material = sub_data[0],
            b"SNAM" if sub_data.len() >= 4 => {
                ambient_sound_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"XNAM" if sub_data.len() >= 4 => {
                actor_effect_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"GNAM" if sub_data.len() >= 12 => {
                variant_ids = [
                    remap_opt_nz(u32_le(&sub_data[0..4]), remapper),
                    remap_opt_nz(u32_le(&sub_data[4..8]), remapper),
                    remap_opt_nz(u32_le(&sub_data[8..12]), remapper),
                ];
            }
            b"DATA" if sub_data.len() == 2 => {
                damage_per_sec = u16_le(&sub_data[0..2]);
            }
            b"DATA" if sub_data.len() >= 186 => {
                damage_per_sec = u16_le(&sub_data[184..186]);
                if !has_dnam {
                    shallow_color = sub_data[40..44].try_into().unwrap();
                    deep_color = sub_data[44..48].try_into().unwrap();
                    reflection_color = sub_data[48..52].try_into().unwrap();
                    let fn_ = f32_le(&sub_data[144..148]);
                    let ff_ = f32_le(&sub_data[148..152]);
                    if fn_.is_finite() {
                        fog_near = fn_;
                    }
                    if ff_.is_finite() {
                        fog_far = ff_;
                    }
                }
            }
            b"DNAM" if sub_data.len() >= 152 => {
                has_dnam = true;
                shallow_color = sub_data[40..44].try_into().unwrap();
                deep_color = sub_data[44..48].try_into().unwrap();
                reflection_color = sub_data[48..52].try_into().unwrap();
                let fn_ = f32_le(&sub_data[144..148]);
                let ff_ = f32_le(&sub_data[148..152]);
                if fn_.is_finite() {
                    fog_near = fn_;
                }
                if ff_.is_finite() {
                    fog_far = ff_;
                }
            }
            _ => {}
        }
    }

    WatrRecord {
        form_id,
        edid,
        full_name,
        noise_tex,
        opacity,
        flags: wflags,
        material,
        ambient_sound_id,
        actor_effect_id,
        variant_ids,
        damage_per_sec,
        shallow_color,
        deep_color,
        reflection_color,
        fog_near,
        fog_far,
    }
}

fn parse_watrs_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, WatrRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"WATR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_watr_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_pwat_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> PwatRecord {
    let mut edid = String::new();
    let mut obnd = [0i16; 6];
    let mut model = None;
    let mut pflags = 0u32;
    let mut water_id = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"OBND" if sub_data.len() >= 12 => obnd = parse_obnd(sub_data),
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"DNAM" if sub_data.len() >= 8 => {
                pflags = u32_le(&sub_data[0..4]);
                water_id = remap_opt_nz(u32_le(&sub_data[4..8]), remapper);
            }
            _ => {}
        }
    }
    PwatRecord {
        form_id,
        edid,
        obnd,
        model,
        flags: pflags,
        water_id,
    }
}

fn parse_pwats_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, PwatRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"PWAT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_pwat_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_chal_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> ChalRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut desc = String::new();
    let mut script_id = None;
    let mut chal_type = 0u32;
    let mut threshold = 0u32;
    let mut cflags = 0u32;
    let mut interval = 0u32;
    let mut value1 = 0u16;
    let mut value2 = 0u16;
    let mut value3 = 0u32;
    let mut dep_form_id = None;
    let mut dep_form2_id = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"DESC" => desc = read_cstr(sub_data),
            b"SCRI" if sub_data.len() >= 4 => {
                script_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"DATA" if sub_data.len() >= 24 => {
                chal_type = u32_le(&sub_data[0..4]);
                threshold = u32_le(&sub_data[4..8]);
                cflags = u32_le(&sub_data[8..12]);
                interval = u32_le(&sub_data[12..16]);
                value1 = u16_le(&sub_data[16..18]);
                value2 = u16_le(&sub_data[18..20]);
                value3 = u32_le(&sub_data[20..24]);
            }
            b"SNAM" if sub_data.len() >= 4 => {
                dep_form_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"XNAM" if sub_data.len() >= 4 => {
                dep_form2_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }
    ChalRecord {
        form_id,
        edid,
        full_name,
        desc,
        script_id,
        chal_type,
        threshold,
        flags: cflags,
        interval,
        value1,
        value2,
        value3,
        dep_form_id,
        dep_form2_id,
    }
}

fn parse_chals_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, ChalRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"CHAL" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_chal_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_chip_single(form_id: u32, body: &[u8]) -> ChipRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut obnd = [0i16; 6];
    let mut model = None;
    let mut icon = String::new();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"OBND" if sub_data.len() >= 12 => obnd = parse_obnd(sub_data),
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"ICON" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    icon = ensure_textures_prefix(&s);
                }
            }
            _ => {}
        }
    }
    ChipRecord {
        form_id,
        edid,
        full_name,
        obnd,
        model,
        icon,
    }
}

fn parse_chips_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, ChipRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"CHIP" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_chip_single(form_id, &body));
        Ok(())
    })
}

fn parse_note_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> NoteRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut note_type = 1u8;
    let mut raw_tnam: Option<&[u8]> = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"DATA" if !sub_data.is_empty() => note_type = sub_data[0],
            b"TNAM" => raw_tnam = Some(sub_data),
            _ => {}
        }
    }
    let mut text = String::new();
    let mut tnam_form_id = None;
    match (note_type, raw_tnam) {
        (1, Some(sd)) | (2, Some(sd)) => {
            text = read_cstr(sd).replace("\r\n", "\n");
        }
        (0 | 3, Some(sd)) if sd.len() >= 4 => {
            tnam_form_id = remap_opt_nz(u32_le(&sd[0..4]), remapper);
        }
        _ => {}
    }
    NoteRecord {
        form_id,
        edid,
        full_name,
        note_type,
        text,
        tnam_form_id,
    }
}

fn parse_notes_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, NoteRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"NOTE" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_note_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_clas_single(form_id: u32, body: &[u8]) -> ClasRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut desc = String::new();
    let mut tag_skills = [-1i32; 4];
    let mut cflags = 0u32;
    let mut services = 0u32;
    let mut teaches = -1i8;
    let mut max_training_level = 0u8;
    let mut attributes = [5u8; 7];
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"DESC" => desc = read_cstr(sub_data),
            b"DATA" if sub_data.len() >= 28 => {
                for i in 0..4 {
                    tag_skills[i] = i32_le(&sub_data[i * 4..i * 4 + 4]);
                }
                cflags = u32_le(&sub_data[16..20]);
                services = u32_le(&sub_data[20..24]);
                teaches = sub_data[24] as i8;
                max_training_level = sub_data[25];
            }
            b"ATTR" if sub_data.len() >= 7 => {
                attributes.copy_from_slice(&sub_data[0..7]);
            }
            _ => {}
        }
    }
    ClasRecord {
        form_id,
        edid,
        full_name,
        desc,
        tag_skills,
        flags: cflags,
        services,
        teaches,
        max_training_level,
        attributes,
    }
}

fn parse_class_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, ClasRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"CLAS" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_clas_single(form_id, &body));
        Ok(())
    })
}

fn parse_avif_single(form_id: u32, body: &[u8]) -> AvifRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut desc = String::new();
    let mut abbreviation = String::new();
    let mut icon = String::new();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"DESC" => desc = read_cstr(sub_data),
            b"ANAM" => abbreviation = read_cstr(sub_data),
            b"ICON" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    icon = ensure_textures_prefix(&s);
                }
            }
            _ => {}
        }
    }
    AvifRecord {
        form_id,
        edid,
        full_name,
        desc,
        abbreviation,
        icon,
    }
}

fn parse_avifs_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, AvifRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"AVIF" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_avif_single(form_id, &body));
        Ok(())
    })
}

fn parse_micn_single(form_id: u32, body: &[u8]) -> MicnRecord {
    let mut edid = String::new();
    let mut icon = String::new();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"ICON" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    let path = normalize_vfs_path(&s);
                    // MICN accepts TypeIcons relative to Interface/Icons as well
                    // as fully qualified texture paths. The VFS key is shared
                    // by the raw renderer and the offline packer.
                    icon = if path.starts_with("typeicons\\") {
                        format!("textures\\interface\\icons\\{path}")
                    } else {
                        ensure_textures_prefix(&path)
                    };
                }
            }
            _ => {}
        }
    }
    MicnRecord {
        form_id,
        edid,
        icon,
    }
}

fn parse_micns_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, MicnRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"MICN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_micn_single(form_id, &body));
        Ok(())
    })
}

fn parse_ipct_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> IpctRecord {
    let mut edid = String::new();
    let mut model = None;
    let mut effect_duration = 0.0f32;
    let mut effect_orientation = 0u32;
    let mut angle_threshold = 0.0f32;
    let mut placement_radius = 0.0f32;
    let mut sound_level = 0u32;
    let mut iflags = 0u32;
    let mut decal = None;
    let mut texture_set_id = None;
    let mut sound_id = None;
    let mut sound2_id = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"DATA" if sub_data.len() >= 24 => {
                effect_duration = f32_le(&sub_data[0..4]);
                effect_orientation = u32_le(&sub_data[4..8]);
                angle_threshold = f32_le(&sub_data[8..12]);
                placement_radius = f32_le(&sub_data[12..16]);
                sound_level = u32_le(&sub_data[16..20]);
                iflags = u32_le(&sub_data[20..24]);
            }
            b"DODT" if sub_data.len() >= 36 => {
                decal = Some(ImpactDecalData {
                    min_width: f32_le(&sub_data[0..4]),
                    max_width: f32_le(&sub_data[4..8]),
                    min_height: f32_le(&sub_data[8..12]),
                    max_height: f32_le(&sub_data[12..16]),
                    depth: f32_le(&sub_data[16..20]),
                    shininess: f32_le(&sub_data[20..24]),
                    parallax_scale: f32_le(&sub_data[24..28]),
                    parallax_passes: sub_data[28],
                    flags: sub_data[29],
                    color: sub_data[32..36].try_into().unwrap(),
                });
            }
            b"DNAM" if sub_data.len() >= 4 => {
                texture_set_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"SNAM" if sub_data.len() >= 4 => {
                sound_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"NAM1" if sub_data.len() >= 4 => {
                sound2_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }
    IpctRecord {
        form_id,
        edid,
        model,
        effect_duration,
        effect_orientation,
        angle_threshold,
        placement_radius,
        sound_level,
        flags: iflags,
        decal,
        texture_set_id,
        sound_id,
        sound2_id,
    }
}

fn parse_ipcts_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, IpctRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"IPCT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_ipct_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_ipds_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> IpdsRecord {
    let mut edid = String::new();
    let mut impact_ids = [None; 12];
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"DATA" => {
                for (i, chunk) in sub_data.chunks_exact(4).take(12).enumerate() {
                    impact_ids[i] = remap_opt_nz(u32_le(chunk), remapper);
                }
            }
            _ => {}
        }
    }
    IpdsRecord {
        form_id,
        edid,
        impact_ids,
    }
}

fn parse_ipds_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, IpdsRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"IPDS" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_ipds_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_map_plugin<T, F>(
    buf: &[u8],
    wanted_sig: [u8; 4],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, T>,
    report: &mut PluginApplyReport,
    mut parse_one: F,
) -> Result<()>
where
    F: FnMut(u32, &[u8]) -> T,
{
    walk_records(buf, |sig, flags, raw_id, raw| {
        if sig != wanted_sig {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_one(form_id, &body));
        report.records_applied += 1;
        Ok(())
    })
}


fn apply_regns_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, RegnRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"REGN", remapper, out, report, |id, body| {
        parse_regn_single(id, body, Some(remapper))
    })
}

fn apply_lgtms_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, LgtmRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"LGTM", remapper, out, report, parse_lgtm_single)
}

fn apply_watrs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, WatrRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"WATR", remapper, out, report, |id, body| {
        parse_watr_single(id, body, Some(remapper))
    })
}

fn apply_chals_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ChalRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"CHAL", remapper, out, report, |id, body| {
        parse_chal_single(id, body, Some(remapper))
    })
}

fn apply_chips_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ChipRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"CHIP", remapper, out, report, parse_chip_single)
}

fn apply_class_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ClasRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"CLAS", remapper, out, report, parse_clas_single)
}

fn apply_avifs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AvifRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"AVIF", remapper, out, report, parse_avif_single)
}

fn apply_micns_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, MicnRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"MICN", remapper, out, report, parse_micn_single)
}

fn apply_ipcts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, IpctRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"IPCT", remapper, out, report, |id, body| {
        parse_ipct_single(id, body, Some(remapper))
    })
}

fn apply_ipds_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, IpdsRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"IPDS", remapper, out, report, |id, body| {
        parse_ipds_single(id, body, Some(remapper))
    })
}

fn parse_rgdl_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> RgdlRecord {
    let mut edid = String::new();
    let mut version = 0u32;
    let mut num_bones = 0u32;
    let mut unused_data = 0u32;
    let mut feedback_type = 0u8;
    let mut foot_ik = 0u8;
    let mut look_ik = 0u8;
    let mut grab_ik = 0u8;
    let mut match_pose = 0u8;
    let mut unused_byte = 0u8;
    let mut actor_base_id = None;
    let mut body_part_data_id = None;
    let mut feedback_data = Vec::new();
    let mut pose_matching_data = Vec::new();
    let mut dynamic_bone_bytes = Vec::new();
    let mut death_pose_path = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"NVER" if sub_data.len() >= 4 => version = u32_le(&sub_data[0..4]),
            b"DATA" if sub_data.len() >= 14 => {
                num_bones = u32_le(&sub_data[0..4]);
                unused_data = u32_le(&sub_data[4..8]);
                feedback_type = sub_data[8];
                foot_ik = sub_data[9];
                look_ik = sub_data[10];
                grab_ik = sub_data[11];
                match_pose = sub_data[12];
                unused_byte = sub_data[13];
            }
            b"XNAM" if sub_data.len() >= 4 => {
                actor_base_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"TNAM" if sub_data.len() >= 4 => {
                body_part_data_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"RAFD" => {
                feedback_data = sub_data
                    .chunks_exact(4)
                    .map(f32_le)
                    .collect();
            }
            b"RAPS" => {
                pose_matching_data = sub_data
                    .chunks_exact(4)
                    .map(f32_le)
                    .collect();
            }
            b"RAFB" => {
                dynamic_bone_bytes = sub_data.to_vec();
            }
            b"ANAM" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    death_pose_path = Some(ensure_meshes_prefix(&s));
                }
            }
            _ => {}
        }
    }
    RgdlRecord {
        form_id,
        edid,
        version,
        num_bones,
        unused_data,
        feedback_type,
        foot_ik,
        look_ik,
        grab_ik,
        match_pose,
        unused_byte,
        actor_base_id,
        body_part_data_id,
        feedback_data,
        pose_matching_data,
        dynamic_bone_bytes,
        death_pose_path,
    }
}

fn parse_rgdls_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, RgdlRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"RGDL" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_rgdl_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_rgdls_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, RgdlRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"RGDL", remapper, out, report, |id, body| {
        parse_rgdl_single(id, body, Some(remapper))
    })
}

fn parse_idlm_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> IdleMarkerRecord {
    let mut edid = String::new();
    let mut flags = 0u8;
    let mut idle_timer = 0.0f32;
    let mut idle_ids = Vec::new();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"IDLF" if !sub_data.is_empty() => flags = sub_data[0],
            b"IDLT" if sub_data.len() >= 4 => {
                let t = f32_le(&sub_data[0..4]);
                if t.is_finite() {
                    idle_timer = t;
                }
            }
            b"IDLA" => {
                for chunk in sub_data.chunks_exact(4) {
                    if let Some(id) = remap_opt_nz(u32_le(chunk), remapper) {
                        idle_ids.push(id);
                    }
                }
            }
            _ => {}
        }
    }
    IdleMarkerRecord {
        form_id,
        edid,
        flags,
        idle_timer,
        idle_ids,
    }
}

fn parse_tact_single(form_id: u32, body: &[u8], remapper: Option<&FormIdRemapper>) -> TactRecord {
    let mut edid = String::new();
    let mut name = String::new();
    let mut model = None;
    let mut voice_type_id = None;
    let mut loop_sound_id = None;
    let mut radio_template_id = None;
    let mut script_id = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" if name.is_empty() => name = read_cstr(sub_data),
            b"MODL" if model.is_none() => {
                let m = read_cstr(sub_data);
                if !m.is_empty() {
                    model = Some(ensure_meshes_prefix(&m));
                }
            }
            b"VNAM" if sub_data.len() >= 4 => {
                let id = u32_le(&sub_data[0..4]);
                if id != 0 {
                    voice_type_id = Some(remap_opt_id(id, remapper));
                }
            }
            b"SNAM" if sub_data.len() >= 4 => {
                let id = u32_le(&sub_data[0..4]);
                if id != 0 {
                    loop_sound_id = Some(remap_opt_id(id, remapper));
                }
            }
            b"INAM" if sub_data.len() >= 4 => {
                let id = u32_le(&sub_data[0..4]);
                if id != 0 {
                    radio_template_id = Some(remap_opt_id(id, remapper));
                }
            }
            b"SCRI" if sub_data.len() >= 4 => {
                let id = u32_le(&sub_data[0..4]);
                if id != 0 {
                    script_id = Some(remap_opt_id(id, remapper));
                }
            }
            _ => {}
        }
    }
    TactRecord {
        form_id,
        edid,
        name,
        model,
        voice_type_id,
        loop_sound_id,
        radio_template_id,
        script_id,
    }
}

fn parse_tacts_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, TactRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"TACT" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_tact_single(form_id, &body, remapper));
        Ok(())
    })
}

fn parse_idlms_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, IdleMarkerRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"IDLM" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_idlm_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_ltex_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, LandTexture>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"LTEX" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut txst_id = None;
        let mut icon_fallback = None;
        let mut hnam = None;
        let mut grass_ids = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"TNAM" if sub_data.len() >= 4 => {
                    txst_id = remapper.remap_nz(u32_le(&sub_data[0..4]));
                }
                b"ICON" => {
                    let s = read_cstr(sub_data);
                    if !s.is_empty() {
                        icon_fallback = Some(s);
                    }
                }
                b"HNAM" if !sub_data.is_empty() => {
                    hnam = Some((
                        sub_data[0],
                        sub_data.get(1).copied().unwrap_or(0),
                        sub_data.get(2).copied().unwrap_or(0),
                    ));
                }
                b"GNAM" if sub_data.len() >= 4 => {
                    if let Some(gid) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        grass_ids.push(gid);
                    }
                }
                _ => {}
            }
        }
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            if let Some(t) = txst_id {
                existing.txst_id = Some(t);
            }
            if let Some(ic) = icon_fallback {
                existing.icon_fallback = Some(ic);
            }
            if let Some((m, f, r)) = hnam {
                existing.havok_material = m;
                existing.friction = f;
                existing.restitution = r;
            }
            if !grass_ids.is_empty() {
                existing.grass_ids = grass_ids;
            }
        } else {
            let (havok_material, friction, restitution) = hnam.unwrap_or((0, 0, 0));
            out.insert(
                form_id,
                LandTexture {
                    form_id,
                    edid,
                    txst_id,
                    icon_fallback,
                    havok_material,
                    friction,
                    restitution,
                    grass_ids,
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}

/// Generic plugin-overlay adapter that reuses a base `parse_*_buf` parser on each non-deleted
/// record, handles `REC_FLAG_DELETED` removals, remaps the record's own FormID, and runs
/// `remap_fields` on all embedded FormIDs.
fn apply_via_base_parser<T, P, R>(
    buf: &[u8],
    wanted_sig: [u8; 4],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, T>,
    report: &mut PluginApplyReport,
    mut parse_buf: P,
    mut remap_fields: R,
) -> Result<()>
where
    P: FnMut(&[u8], &mut HashMap<u32, T>) -> Result<()>,
    R: FnMut(&mut T, &FormIdRemapper),
{
    let mut one_rec: Vec<u8> = Vec::new();
    let mut tmp: HashMap<u32, T> = HashMap::with_capacity(1);
    walk_records(buf, |sig, flags, raw_id, raw| {
        if sig != wanted_sig {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        one_rec.clear();
        one_rec.reserve(24 + body.len());
        one_rec.extend_from_slice(&sig);
        one_rec.extend_from_slice(&(body.len() as u32).to_le_bytes());
        one_rec.extend_from_slice(&0u32.to_le_bytes());
        one_rec.extend_from_slice(&form_id.to_le_bytes());
        one_rec.extend_from_slice(&0u64.to_le_bytes());
        one_rec.extend_from_slice(&body);
        tmp.clear();
        parse_buf(&one_rec, &mut tmp)?;
        if let Some(mut rec) = tmp.remove(&form_id) {
            remap_fields(&mut rec, remapper);
            out.insert(form_id, rec);
            report.records_applied += 1;
        }
        Ok(())
    })
}

fn apply_races_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, RaceRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"RACE", remapper, out, report, parse_races_buf, |_, _| {})
}

fn apply_hairs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, HairRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"HAIR", remapper, out, report, parse_hairs_buf, |_, _| {})
}

fn apply_head_parts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, HeadPartRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"HDPT",
        remapper,
        out,
        report,
        parse_head_parts_buf,
        |_, _| {},
    )
}

fn apply_eyes_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, EyesRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"EYES", remapper, out, report, parse_eyes_buf, |_, _| {})
}

/// Merge `FLST` FormLists using union-append semantics so multiple DLCs / GRA / mods injecting
/// entries into the same vanilla list preserve each other's additions, while respecting `REC_FLAG_DELETED`.
fn apply_form_lists_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, FormListRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"FLST" {
            return Ok(());
        }
        let form_id = remapper.remap(raw_id);
        if (flags & REC_FLAG_DELETED) != 0 {
            out.remove(&form_id);
            report.records_deleted += 1;
            return Ok(());
        }
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut entries = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"LNAM" if sub_data.len() >= 4 => {
                    if let Some(id) = remapper.remap_nz(u32_le(&sub_data[0..4])) {
                        entries.push(id);
                    }
                }
                _ => {}
            }
        }
        if let Some(existing) = out.get_mut(&form_id) {
            if !edid.is_empty() {
                existing.edid = edid;
            }
            for id in entries {
                if !existing.entries.contains(&id) {
                    existing.entries.push(id);
                }
            }
        } else {
            out.insert(
                form_id,
                FormListRecord {
                    form_id,
                    edid,
                    entries,
                },
            );
        }
        report.records_applied += 1;
        Ok(())
    })
}

fn apply_leveled_items_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, LeveledItemRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"LVLI",
        remapper,
        out,
        report,
        parse_leveled_items_buf,
        |rec, rm| {
            for id in &mut rec.entries {
                *id = rm.remap(*id);
            }
        },
    )
}

fn apply_leveled_creatures_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, LeveledCreatureRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"LVLC",
        remapper,
        out,
        report,
        parse_leveled_creatures_buf,
        |rec, rm| {
            for id in &mut rec.entries {
                *id = rm.remap(*id);
            }
        },
    )
}

fn apply_magic_effects_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, MagicEffectRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"MGEF",
        remapper,
        out,
        report,
        parse_magic_effects_buf,
        |rec, rm| {
            if rec.associated_item != 0 {
                rec.associated_item = rm.remap(rec.associated_item);
            }
            rec.script_id = rec.script_id.map(|id| rm.remap(id));
        },
    )
}

fn apply_spells_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, SpellRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"SPEL",
        remapper,
        out,
        report,
        parse_spells_buf,
        |rec, rm| {
            for ef in &mut rec.effects {
                ef.mgef_id = rm.remap(ef.mgef_id);
            }
        },
    )
}

fn apply_imads_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ImadRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"IMAD", remapper, out, report, parse_imads_buf, |_, _| {})
}

fn apply_imgs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ImgsRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"IMGS", remapper, out, report, parse_imgs_buf, |_, _| {})
}

fn apply_idles_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, IdleRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"IDLE",
        remapper,
        out,
        report,
        parse_idles_buf,
        |rec, rm| {
            rec.parent_id = rec.parent_id.map(|id| rm.remap(id));
            rec.prev_sibling_id = rec.prev_sibling_id.map(|id| rm.remap(id));
        },
    )
}

fn apply_muscs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, MuscRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"MUSC", remapper, out, report, parse_muscs_buf, |_, _| {})
}

fn apply_txsts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, TextureSet>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"TXST", remapper, out, report, parse_txst_buf, |_, _| {})
}

fn apply_amefs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AmmoEffectRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"AMEF", remapper, out, report, parse_amefs_buf, |_, _| {})
}

fn apply_csnos_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, CsnoRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"CSNO",
        remapper,
        out,
        report,
        parse_csnos_buf,
        |rec, rm| {
            rec.chip_form_id = rec.chip_form_id.map(|id| rm.remap(id));
            rec.winnings_quest_id = rec.winnings_quest_id.map(|id| rm.remap(id));
        },
    )
}

fn apply_ccrds_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, CcrdRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"CCRD", remapper, out, report, parse_ccrds_buf, |_, _| {})
}

fn apply_cdcks_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, CdckRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"CDCK",
        remapper,
        out,
        report,
        parse_cdcks_buf,
        |rec, rm| {
            for cid in &mut rec.card_ids {
                *cid = rm.remap(*cid);
            }
        },
    )
}

fn apply_cmnys_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, CmnyRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"CMNY", remapper, out, report, parse_cmnys_buf, |_, _| {})
}

fn apply_gmsts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, GmstRecord>,
    by_name: &mut HashMap<String, GmstValue>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"GMST", remapper, out, report, parse_gmsts_buf, |_, _| {})?;
    by_name.clear();
    for rec in out.values() {
        if !rec.edid.is_empty() {
            by_name.insert(rec.edid.to_ascii_lowercase(), rec.value.clone());
        }
    }
    Ok(())
}

fn apply_perks_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, PerkRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"PERK",
        remapper,
        out,
        report,
        parse_perks_buf,
        |rec, rm| {
            for c in &mut rec.conditions {
                *c = rm.remap_condition(*c);
            }
            for e in &mut rec.entries {
                match &mut e.kind {
                    PerkEntryKind::Quest { quest_id, .. } if *quest_id != 0 => {
                        *quest_id = rm.remap(*quest_id);
                    }
                    PerkEntryKind::Ability { spell_id } if *spell_id != 0 => {
                        *spell_id = rm.remap(*spell_id);
                    }
                    _ => {}
                }
                for c in &mut e.conditions {
                    *c = rm.remap_condition(*c);
                }
            }
        },
    )
}

fn apply_enchs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, EnchRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"ENCH",
        remapper,
        out,
        report,
        parse_enchs_buf,
        |rec, rm| {
            for ef in &mut rec.effects {
                ef.mgef_id = rm.remap(ef.mgef_id);
            }
        },
    )
}

fn apply_projs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ProjRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"PROJ",
        remapper,
        out,
        report,
        parse_projs_buf,
        |rec, rm| {
            rec.light_id = rec.light_id.map(|id| rm.remap(id));
            rec.explosion_id = rec.explosion_id.map(|id| rm.remap(id));
        },
    )
}

fn apply_expls_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ExplRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"EXPL",
        remapper,
        out,
        report,
        parse_expls_buf,
        |rec, rm| {
            rec.light_id = rec.light_id.map(|id| rm.remap(id));
            rec.sound_id = rec.sound_id.map(|id| rm.remap(id));
        },
    )
}

fn apply_bptds_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, BptdRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"BPTD", remapper, out, report, |id, body| {
        parse_bptd_single(id, body, Some(remapper))
    })
}

fn apply_cstys_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, CstyRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"CSTY", remapper, out, report, parse_cstys_buf, |_, _| {})
}

fn apply_rccts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, RcctRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"RCCT", remapper, out, report, parse_rccts_buf, |_, _| {})
}

fn apply_rcpes_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, RcpeRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"RCPE",
        remapper,
        out,
        report,
        parse_rcpes_buf,
        |rec, rm| {
            if rec.category_id != 0 {
                rec.category_id = rm.remap(rec.category_id);
            }
            if rec.subcategory_id != 0 {
                rec.subcategory_id = rm.remap(rec.subcategory_id);
            }
            for c in &mut rec.conditions {
                *c = rm.remap_condition(*c);
            }
            for (id, _) in &mut rec.inputs {
                *id = rm.remap(*id);
            }
            for (id, _) in &mut rec.outputs {
                *id = rm.remap(*id);
            }
        },
    )
}

fn apply_imods_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ImodRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"IMOD", remapper, out, report, parse_imods_buf, |_, _| {})
}

fn apply_wthrs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, WthrRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(buf, *b"WTHR", remapper, out, report, parse_wthrs_buf, |_, _| {})
}

fn apply_clmts_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, ClmtRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"CLMT",
        remapper,
        out,
        report,
        parse_clmts_buf,
        |rec, rm| {
            for (wid, _) in &mut rec.weather_chances {
                *wid = rm.remap(*wid);
            }
        },
    )
}

fn apply_leveled_npcs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, LeveledNpcRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_via_base_parser(
        buf,
        *b"LVLN",
        remapper,
        out,
        report,
        parse_leveled_npcs_buf,
        |rec, rm| {
            for entry in &mut rec.entries {
                entry.npc_id = rm.remap(entry.npc_id);
            }
        },
    )
}

// ---- Milestone M11: Remaining 12 top-level ESM record parsers (completing 108/108 = 100%) ----

fn parse_need_stage_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> NeedStageRecord {
    let mut edid = String::new();
    let mut trigger_threshold = 0u32;
    let mut effect_spell_id = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"DATA" if sub_data.len() >= 4 => {
                trigger_threshold = u32_le(&sub_data[0..4]);
                if sub_data.len() >= 8 {
                    effect_spell_id = remap_opt_nz(u32_le(&sub_data[4..8]), remapper);
                }
            }
            b"INAM" if sub_data.len() >= 4 && effect_spell_id.is_none() => {
                effect_spell_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }
    NeedStageRecord {
        form_id,
        edid,
        trigger_threshold,
        effect_spell_id,
    }
}

fn parse_need_stages_buf(
    buf: &[u8],
    wanted_sig: [u8; 4],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, NeedStageRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if sig != wanted_sig || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_need_stage_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_need_stages_plugin(
    buf: &[u8],
    wanted_sig: [u8; 4],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, NeedStageRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, wanted_sig, remapper, out, report, |id, body| {
        parse_need_stage_single(id, body, Some(remapper))
    })
}

fn parse_eczn_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> EcznRecord {
    let mut edid = String::new();
    let mut owner_id = None;
    let mut rank = 0i8;
    let mut min_level = 0i8;
    let mut flags = 0u8;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"DATA" if sub_data.len() >= 7 => {
                owner_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
                rank = sub_data[4] as i8;
                min_level = sub_data[5] as i8;
                flags = sub_data[6];
            }
            _ => {}
        }
    }
    EcznRecord {
        form_id,
        edid,
        owner_id,
        rank,
        min_level,
        flags,
    }
}

fn parse_eczns_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, EcznRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"ECZN" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_eczn_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_eczns_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, EcznRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"ECZN", remapper, out, report, |id, body| {
        parse_eczn_single(id, body, Some(remapper))
    })
}

fn parse_dobj_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut Option<DefaultObjectsRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"DOBJ" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        let mut edid = String::new();
        let mut slots = Vec::new();
        for (sub_sig, sub_data) in SubrecordIter::new(&body) {
            match &sub_sig {
                b"EDID" => edid = read_cstr(sub_data),
                b"DATA" => {
                    for chunk in sub_data.chunks_exact(4) {
                        let raw_slot = u32_le(chunk);
                        slots.push(if raw_slot == 0 {
                            0
                        } else {
                            remap_opt_id(raw_slot, remapper)
                        });
                    }
                }
                _ => {}
            }
        }
        *out = Some(DefaultObjectsRecord {
            form_id,
            edid,
            slots,
        });
        Ok(())
    })
}

fn parse_debr_single(form_id: u32, body: &[u8]) -> DebrRecord {
    let mut edid = String::new();
    let mut models = Vec::new();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"DATA" if sub_data.len() >= 3 => {
                let pct = sub_data[0];
                let rest = &sub_data[1..];
                let nul = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                let raw_path = decode_esm_text(&rest[..nul]);
                let flags = rest.get(nul + 1).copied().unwrap_or(0);
                if !raw_path.is_empty() {
                    models.push(DebrModelEntry {
                        pct,
                        model: ensure_meshes_prefix(&raw_path),
                        has_collision: (flags & 0x01) != 0,
                    });
                }
            }
            _ => {}
        }
    }
    DebrRecord {
        form_id,
        edid,
        models,
    }
}

fn parse_debrs_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, DebrRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"DEBR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_debr_single(form_id, &body));
        Ok(())
    })
}

fn apply_debrs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, DebrRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"DEBR", remapper, out, report, parse_debr_single)
}

fn parse_mset_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> MsetRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut set_type = 1u32;
    let mut tracks: [Option<String>; 6] = [None, None, None, None, None, None];
    let mut track_db = [0.0f32; 6];
    let mut flags = 0u8;
    let mut min_time = 0.0f32;
    let mut max_time = 0.0f32;
    let mut fade_time = 0.0f32;
    let mut intro_sound_id = None;
    let mut outro_sound_id = None;

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"NAM1" if sub_data.len() >= 4 => set_type = u32_le(&sub_data[0..4]),
            b"NAM2" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    tracks[0] = Some(normalize_vfs_path(&s));
                }
            }
            b"NAM3" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    tracks[1] = Some(normalize_vfs_path(&s));
                }
            }
            b"NAM4" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    tracks[2] = Some(normalize_vfs_path(&s));
                }
            }
            b"NAM5" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    tracks[3] = Some(normalize_vfs_path(&s));
                }
            }
            b"NAM6" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    tracks[4] = Some(normalize_vfs_path(&s));
                }
            }
            b"NAM7" => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    tracks[5] = Some(normalize_vfs_path(&s));
                }
            }
            b"NAM8" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    track_db[0] = v;
                }
            }
            b"NAM9" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    track_db[1] = v;
                }
            }
            b"NAM0" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    track_db[2] = v;
                }
            }
            b"ANAM" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    track_db[3] = v;
                }
            }
            b"BNAM" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    track_db[4] = v;
                }
            }
            b"CNAM" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    track_db[5] = v;
                }
            }
            b"PNAM" if !sub_data.is_empty() => flags = sub_data[0],
            b"DNAM" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    min_time = v;
                }
            }
            b"ENAM" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    max_time = v;
                }
            }
            b"FNAM" if sub_data.len() >= 4 => {
                let v = f32_le(&sub_data[0..4]);
                if v.is_finite() {
                    fade_time = v;
                }
            }
            b"HNAM" if sub_data.len() >= 4 => {
                intro_sound_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"INAM" if sub_data.len() >= 4 => {
                outro_sound_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }
    MsetRecord {
        form_id,
        edid,
        full_name,
        set_type,
        tracks,
        track_db,
        flags,
        min_time,
        max_time,
        fade_time,
        intro_sound_id,
        outro_sound_id,
    }
}

fn parse_msets_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, MsetRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"MSET" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_mset_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_msets_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, MsetRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"MSET", remapper, out, report, |id, body| {
        parse_mset_single(id, body, Some(remapper))
    })
}

fn parse_aloc_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> AlocRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut flags = 0u32;
    let mut neutral_sets = Vec::new();
    let mut ally_sets = Vec::new();
    let mut friend_sets = Vec::new();
    let mut enemy_sets = Vec::new();
    let mut location_sets = Vec::new();
    let mut battle_sets = Vec::new();
    let mut conditional_factions = Vec::new();

    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"FULL" => full_name = read_cstr(sub_data),
            b"NAM1" if sub_data.len() >= 4 => flags = u32_le(&sub_data[0..4]),
            b"HNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    neutral_sets.push(id);
                }
            }
            b"ZNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    ally_sets.push(id);
                }
            }
            b"XNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    friend_sets.push(id);
                }
            }
            b"YNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    enemy_sets.push(id);
                }
            }
            b"LNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    location_sets.push(id);
                }
            }
            b"GNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    battle_sets.push(id);
                }
            }
            b"RNAM" if sub_data.len() >= 4 => {
                if let Some(id) = remap_opt_nz(u32_le(&sub_data[0..4]), remapper) {
                    conditional_factions.push(id);
                }
            }
            _ => {}
        }
    }
    AlocRecord {
        form_id,
        edid,
        full_name,
        flags,
        neutral_sets,
        ally_sets,
        friend_sets,
        enemy_sets,
        location_sets,
        battle_sets,
        conditional_factions,
    }
}

fn parse_alocs_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, AlocRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"ALOC" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_aloc_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_alocs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AlocRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"ALOC", remapper, out, report, |id, body| {
        parse_aloc_single(id, body, Some(remapper))
    })
}

fn parse_aspc_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> AspcRecord {
    let mut edid = String::new();
    let mut snams: [Option<u32>; 5] = [None; 5];
    let mut snam_idx = 0usize;
    let mut walla_trigger_count = 0u32;
    let mut region_id = None;
    let mut env_type = 0u32;
    let mut is_interior = false;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"SNAM" if sub_data.len() >= 4 => {
                if snam_idx < 5 {
                    snams[snam_idx] = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
                    snam_idx += 1;
                }
            }
            b"WNAM" if sub_data.len() >= 4 => walla_trigger_count = u32_le(&sub_data[0..4]),
            b"RDAT" if sub_data.len() >= 4 => {
                region_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            b"ANAM" if sub_data.len() >= 4 => env_type = u32_le(&sub_data[0..4]),
            b"INAM" if sub_data.len() >= 4 => is_interior = u32_le(&sub_data[0..4]) != 0,
            _ => {}
        }
    }
    AspcRecord {
        form_id,
        edid,
        dawn_sound_id: snams[0],
        afternoon_sound_id: snams[1],
        dusk_sound_id: snams[2],
        night_sound_id: snams[3],
        walla_sound_id: snams[4],
        walla_trigger_count,
        region_id,
        env_type,
        is_interior,
    }
}

fn parse_aspcs_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, AspcRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"ASPC" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_aspc_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_aspcs_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AspcRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"ASPC", remapper, out, report, |id, body| {
        parse_aspc_single(id, body, Some(remapper))
    })
}

fn parse_anio_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> AnioRecord {
    let mut edid = String::new();
    let mut model = None;
    let mut idle_id = None;
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
        match &sub_sig {
            b"EDID" => edid = read_cstr(sub_data),
            b"MODL" if model.is_none() => {
                let s = read_cstr(sub_data);
                if !s.is_empty() {
                    model = Some(ensure_meshes_prefix(&s));
                }
            }
            b"DATA" if sub_data.len() >= 4 => {
                idle_id = remap_opt_nz(u32_le(&sub_data[0..4]), remapper);
            }
            _ => {}
        }
    }
    AnioRecord {
        form_id,
        edid,
        model,
        idle_id,
    }
}

fn parse_anios_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, AnioRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"ANIO" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_anio_single(form_id, &body, remapper));
        Ok(())
    })
}

fn apply_anios_plugin(
    buf: &[u8],
    remapper: &FormIdRemapper,
    out: &mut HashMap<u32, AnioRecord>,
    report: &mut PluginApplyReport,
) -> Result<()> {
    apply_map_plugin(buf, *b"ANIO", remapper, out, report, |id, body| {
        parse_anio_single(id, body, Some(remapper))
    })
}

fn parse_ingr_single(
    form_id: u32,
    body: &[u8],
    remapper: Option<&FormIdRemapper>,
) -> IngrRecord {
    let mut edid = String::new();
    let mut full_name = String::new();
    let mut model = None;
    let mut weight = 0.0f32;
    let mut value = 0u32;
    let mut flags = 0u8;
    let mut cur_efid = 0u32;
    let mut effects = Vec::new();
    for (sub_sig, sub_data) in SubrecordIter::new(body) {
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
            b"ENIT" if sub_data.len() >= 5 => {
                value = u32_le(&sub_data[0..4]);
                flags = sub_data[4];
            }
            b"EFID" if sub_data.len() >= 4 => {
                cur_efid = remap_opt_id(u32_le(&sub_data[0..4]), remapper);
            }
            b"EFIT" if sub_data.len() >= 12 => {
                let mag = u32_le(&sub_data[0..4]);
                let area = u32_le(&sub_data[4..8]);
                let dur = u32_le(&sub_data[8..12]);
                let actor_value = if sub_data.len() >= 20 {
                    i32_le(&sub_data[16..20])
                } else {
                    -1
                };
                if cur_efid != 0 {
                    effects.push(SpellEffectEntry {
                        mgef_id: cur_efid,
                        magnitude: mag as f32,
                        area,
                        duration: dur,
                        actor_value,
                    });
                }
            }
            _ => {}
        }
    }
    IngrRecord {
        form_id,
        edid,
        full_name,
        model,
        weight,
        value,
        flags,
        effects,
    }
}

fn parse_ingrs_buf(
    buf: &[u8],
    remapper: Option<&FormIdRemapper>,
    out: &mut HashMap<u32, IngrRecord>,
) -> Result<()> {
    walk_records(buf, |sig, flags, raw_id, raw| {
        if &sig != b"INGR" || (flags & REC_FLAG_DELETED) != 0 {
            return Ok(());
        }
        let form_id = remap_opt_id(raw_id, remapper);
        let body = maybe_decompress(flags, raw)?;
        out.insert(form_id, parse_ingr_single(form_id, &body, remapper));
        Ok(())
    })
}

fn read_cstr(data: &[u8]) -> String {
    decode_esm_text(data)
}

#[inline]
fn u16_le(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

#[inline]
fn i16_le(b: &[u8]) -> i16 {
    i16::from_le_bytes([b[0], b[1]])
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

    /// M12: `WEAP::DNAM` combat fields at the offsets confirmed on `FalloutNV.esm`
    /// (42 projectile count, 44/48 ranges, 64 auto fire rate, 92 reload, 104 skill AV,
    /// 128/132 semi-auto delay, 168 strength req, 200 skill req).
    #[test]
    fn weap_dnam_combat_fields_parse_at_fnv_offsets() {
        let mut d = vec![0u8; 204];
        d[12] = WEAP_FLAG1_AUTOMATIC;
        d[14] = 2;
        d[42] = 9;
        d[44..48].copy_from_slice(&100.0f32.to_le_bytes());
        d[48..52].copy_from_slice(&1500.0f32.to_le_bytes());
        d[60..64].copy_from_slice(&1.0f32.to_le_bytes());
        d[64..68].copy_from_slice(&10.0f32.to_le_bytes());
        d[92..96].copy_from_slice(&2.25f32.to_le_bytes());
        d[104..108].copy_from_slice(&(AV_GUNS as i32).to_le_bytes());
        d[116..120].copy_from_slice(&1.0f32.to_le_bytes());
        d[128..132].copy_from_slice(&0.1f32.to_le_bytes());
        d[132..136].copy_from_slice(&0.4f32.to_le_bytes());
        d[168..172].copy_from_slice(&6u32.to_le_bytes());
        d[200..204].copy_from_slice(&75u32.to_le_bytes());
        let c = WeaponCombatData::parse_dnam(&d);
        assert!(c.parsed && c.is_automatic());
        assert_eq!((c.ammo_use, c.projectile_count), (2, 9));
        assert_eq!((c.min_range, c.max_range), (100.0, 1500.0));
        assert_eq!(c.auto_fire_rate, 10.0);
        assert_eq!(c.anim_reload_time, 2.25);
        assert_eq!(c.skill_av, AV_GUNS as i32);
        assert_eq!((c.semi_auto_delay_min, c.semi_auto_delay_max), (0.1, 0.4));
        assert_eq!((c.strength_req, c.skill_req), (6, 75));
        // Truncated (pre-FNV / synthetic) DNAM keeps the unparsed defaults.
        let short = WeaponCombatData::parse_dnam(&d[..100]);
        assert!(!short.parsed);
        assert_eq!(short.projectile_count, 1);
    }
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

    fn condition(func_id: u16, param1: u32, comp_val: f32) -> Condition {
        Condition { operator: 0, comp_val, func_id, param1, param2: 0, run_on: 0, reference: 0 }
    }

    #[test]
    fn death_items_follow_actor_traits_and_remapped_plugin_records() {
        let actor = |id, sig, list: u32, template: u32, traits: u16| {
            let mut acbs = [0; 24];
            acbs[22..].copy_from_slice(&traits.to_le_bytes());
            rec(sig, REC_FLAG_COMPRESSED, id, &[
                sub(b"ACBS", &acbs), sub(b"INAM", &list.to_le_bytes()),
                sub(b"TPLT", &template.to_le_bytes()),
            ].concat())
        };
        let npcs = [
            actor(501, b"NPC_", 701, 0, 0),
            actor(502, b"NPC_", 702, 501, TPLT_USE_TRAITS),
            actor(503, b"NPC_", 0, 501, TPLT_USE_INVENTORY),
            actor(504, b"NPC_", 0, 504, TPLT_USE_TRAITS),
        ].concat();
        let creatures = [
            actor(601, b"CREA", 702, 0, 0),
            actor(602, b"CREA", 0, 603, TPLT_USE_TRAITS),
        ].concat();
        let tmp = std::env::temp_dir().join(format!("openbryo_inam_{}.esm", std::process::id()));
        std::fs::write(&tmp, [
            rec(b"TES4", 0, 0, &[]), grup(b"NPC_", 0, &npcs), grup(b"CREA", 0, &creatures),
            grup(b"LVLI", 0, &[rec(b"LVLI", 0, 701, &[]), rec(b"LVLI", 0, 702, &[])].concat()),
        ].concat()).unwrap();
        let mut esm = EsmIndex::open(&tmp).unwrap();
        std::fs::remove_file(tmp).unwrap();
        assert_eq!(esm.actor_death_items.len(), 3);
        assert_eq!(esm.actor_death_item(501, 1, 9), Some(701));
        assert_eq!(esm.actor_death_item(502, 1, 9), Some(701));
        assert_eq!(esm.actor_death_item(503, 1, 9), None);
        assert_eq!(esm.actor_death_item(504, 1, 9), None);
        assert_eq!(esm.actor_death_item(602, 1, 9), None);
        esm.leveled_creatures.insert(603, LeveledCreatureRecord {
            form_id: 603, edid: String::new(), entries: vec![601], entry_levels: vec![1],
        });
        assert_eq!(esm.actor_death_item(602, 1, 9), Some(702));
        esm.leveled_npcs.insert(505, LeveledNpcRecord {
            form_id: 505, edid: String::new(), flags: 0,
            entries: vec![
                LeveledNpcEntry { level: 1, npc_id: 501, count: 1 },
                LeveledNpcEntry { level: 2, npc_id: 503, count: 1 },
            ],
        });
        esm.npcs.get_mut(&502).unwrap().template_id = Some(505);
        assert_eq!(esm.actor_death_item(502, 1, 9), Some(701));
        assert_eq!(esm.actor_death_item(502, 2, 9), None);

        let remap = FormIdRemapper { master_map: vec![0], plugin_slot: 3 };
        let mut report = PluginApplyReport::default();
        let plugins = [
            actor(501, b"NPC_", 0x0100_0001, 0, 0),
            actor(0x0100_0002, b"NPC_", 0, 501, TPLT_USE_TRAITS),
        ].concat();
        apply_npcs_plugin(&plugins, &remap, &mut esm.npcs, &mut esm.actor_death_items, &mut report).unwrap();
        assert_eq!(esm.actor_death_items[&501], 0x0300_0001);
        assert_eq!(esm.actor_death_item(502, 1, 9), None); // dangling LVLI
        apply_leveled_items_plugin(&rec(b"LVLI", 0, 0x0100_0001, &[]), &remap, &mut esm.leveled_items, &mut report).unwrap();
        assert_eq!(esm.actor_death_item(0x0300_0002, 1, 9), Some(0x0300_0001));
        assert_eq!(esm.actor_death_item(502, 1, 9), Some(0x0300_0001));
        apply_npcs_plugin(&rec(b"NPC_", 0, 501, &sub(b"INAM", &[0; 4])), &remap,
            &mut esm.npcs, &mut esm.actor_death_items, &mut report).unwrap();
        assert_eq!(esm.actor_death_item(502, 1, 9), None);
        let plugin = actor(601, b"CREA", 0x0100_0001, 0, 0);
        apply_creatures_plugin(&plugin, &remap, &mut esm.creatures, &mut esm.actor_death_items, &mut report).unwrap();
        assert_eq!(esm.actor_death_item(602, 1, 9), Some(0x0300_0001));
        apply_creatures_plugin(&rec(b"CREA", REC_FLAG_DELETED, 601, &[]), &remap,
            &mut esm.creatures, &mut esm.actor_death_items, &mut report).unwrap();
        assert!(!esm.actor_death_items.contains_key(&601));
        assert_eq!(esm.actor_death_item(602, 1, 9), None);
    }

    #[test]
    fn dialogue_emotions_follow_response_numbers_and_plugin_replacements() {
        let response = |number: u8, kind: u32, value: i32, text: &str| {
            let mut trdt = [0u8; 24];
            trdt[..4].copy_from_slice(&kind.to_le_bytes());
            trdt[4..8].copy_from_slice(&value.to_le_bytes());
            trdt[12] = number;
            trdt[20] = 1;
            [sub(b"TRDT", &trdt), sub(b"NAM1", text.as_bytes())].concat()
        };
        let mut db = DialogueDatabase::default();
        let id = 0x0300_0111;
        let first = [response(1, 3, 75, "First"), response(7, 5, 40, "Second"),
            response(8, 5, 0, ""), sub(b"NAM1", b"No metadata"), response(10, 8, 0, "Unknown")].concat();
        parse_topic_info_children(&rec(b"INFO", 0, id, &first), 99, &mut db).unwrap();
        assert_eq!(db.emotions.len(), 2);
        assert_eq!(db.emotions[&(id, 1)], DialogueEmotion { kind: 3, value: 75, use_animation: true });
        assert_eq!(db.emotions[&(id, 7)].kind, 5);
        let remap = FormIdRemapper { master_map: vec![0], plugin_slot: 3 };
        let mut index = HashMap::from([(id, 0)]);
        let mut report = PluginApplyReport::default();
        let apply = |db: &mut DialogueDatabase, idx: &mut HashMap<u32, usize>, report: &mut PluginApplyReport, flags, body: &[u8]| {
            apply_topic_info_children_plugin(&rec(b"INFO", flags, 0x0100_0111, body), 99, &remap, db, idx, report).unwrap();
        };
        apply(&mut db, &mut index, &mut report, 0, &response(6, 0, -5, "Replacement"));
        assert_eq!(db.emotions.len(), 1);
        assert_eq!(db.emotions[&(id, 6)].value, -5);
        apply(&mut db, &mut index, &mut report, REC_FLAG_DELETED, &[]);
        assert!(db.emotions.is_empty());
    }

    #[test]
    fn ctda_alignment_uses_karma_of_the_selected_actor() {
        let mut ctx = ConditionContext { speaker_ref_id: 91, speaker_base_id: 191, ..Default::default() };
        let target = |kind| Condition { run_on: 1, ..condition(CTDA_GET_IS_ALIGNMENT, kind, 1.0) };
        assert_eq!(eval_condition(&target(1), &ctx), None);
        for (karma, band) in [(-750.0, 4), (-749.0, 2), (-250.0, 2), (-249.0, 1), (0.0, 1),
            (249.0, 1), (250.0, 0), (749.0, 0), (750.0, 3)] {
            ctx.actor_values.insert(23, karma);
            for selector in 0..=4 {
                assert_eq!(eval_condition(&target(selector), &ctx), Some(selector == band));
            }
        }
        assert_eq!(eval_condition(&target(5), &ctx), None);
        let subject = condition(CTDA_GET_IS_ALIGNMENT, 4, 1.0);
        assert_eq!(eval_condition(&subject, &ctx), None);
        ctx.script_locals.insert((91, 0x8000 | 23), -950.0);
        assert_eq!(eval_condition(&subject, &ctx), Some(true));
        assert_eq!(eval_condition(&target(4), &ctx), Some(false));
        ctx.actor_values.insert(23, f32::NAN);
        assert_eq!(eval_condition(&target(1), &ctx), None);
    }

    #[test]
    fn ctda_unavailable_is_never_zero_and_or_stops_at_the_group_boundary() {
        let ctx = ConditionContext::default();
        let unknown = condition(0xfffa, 0, 0.0);
        let yes = condition(CTDA_GET_STAGE, 1, 0.0);
        let no = condition(CTDA_GET_STAGE, 1, 1.0);
        let or = |c: Condition| Condition { operator: c.operator | 1, ..c };
        for c in [
            unknown,
            Condition { operator: 32, comp_val: 1.0, ..unknown },
            Condition { operator: 4, comp_val: f32::from_bits(44), ..yes },
            Condition { operator: 0xc0, ..yes },
            Condition { run_on: 2, ..yes },
            Condition { run_on: 3, ..yes },
            Condition { run_on: 4, ..yes },
            Condition { run_on: 20, ..yes },
            condition(CTDA_GET_GLOBAL_VALUE, 99, 0.0),
            condition(CTDA_GET_ACTOR_VALUE, 999, 0.0),
            condition(CTDA_IS_PC_1ST_PERSON, 0, 0.0),
            condition(CTDA_GET_VATS_VALUE, 0, 0.0),
        ] {
            assert_eq!(eval_condition(&c, &ctx), None, "{c:?}");
            assert!(!eval_conditions(&[c], &ctx));
            assert!(!eval_conditions(&[or(c), no], &ctx));
            assert!(eval_conditions(&[or(c), yes], &ctx));
            assert!(eval_conditions(&[or(yes), or(c), no, yes], &ctx));
            assert!(!eval_conditions(&[or(yes), c, no], &ctx));
            assert!(!eval_conditions(&[yes, or(c)], &ctx));
        }
        assert!(eval_conditions(&[], &ctx));
        assert!(!Condition { operator: 0xe0, ..yes }.compare(0.0));
        assert!(note_unimplemented_ctda(0xfeee));
        assert!(note_unimplemented_ctda(0xeeee));
        assert!(!note_unimplemented_ctda(0xfeee));
    }

    #[test]
    fn ctda_groups_follow_live_engagements_and_distinct_opponents() {
        let mut ctx = ConditionContext { speaker_ref_id: 91, speaker_base_id: 191, ..Default::default() };
        let world = std::sync::Arc::make_mut(&mut ctx.world);
        world.loaded = true;
        let player = 0x14;
        // 91 and 92 fight the player. 93 attacks 92 in support of the player.
        // 94 and 95 are fighting a different battle. 96 is unrelated to 91.
        for (id, faction, target) in [
            (91, 1, player), (92, 2, player), (93, 3, 92), (94, 1, 95), (95, 3, 94),
            (96, 4, player), (97, 1, 0), (98, 1, player), (99, 1, player),
        ] {
            world.actors.insert(id, ActorConditionState {
                in_combat: target != 0,
                combat_target: target,
                dead: id == 98,
                unconscious: id == 99,
                factions: vec![(faction, 0)],
                ..Default::default()
            });
        }
        world.condition_frame_mut().player_allies.insert(93);
        let count = |id, run_on, expected| Condition { run_on, ..condition(id, 0, expected) };
        assert!(eval_conditions(&[count(416, 0, 1.0), count(417, 0, 1.0)], &ctx));
        ctx.faction_runtime.set_ally(1, 2, false, false);
        assert!(eval_conditions(&[count(416, 0, 2.0), count(417, 0, 2.0)], &ctx));
        assert!(eval_conditions(&[count(416, 3, 2.0), count(417, 3, 3.0)], &ctx));
        ctx.disabled_refs.insert(92);
        assert!(eval_conditions(&[count(416, 0, 1.0), count(417, 0, 1.0)], &ctx));
        for id in [97, 98, 99, 100] {
            assert_eq!(eval_condition(&Condition { reference: id, ..count(416, 2, 0.0) }, &ctx), None);
        }
    }

    #[test]
    fn ctda_uses_combat_targets_explicit_refs_and_live_procedures() {
        let mut ctx = ConditionContext { speaker_ref_id: 101, speaker_base_id: 201, ..Default::default() };
        let world = std::sync::Arc::make_mut(&mut ctx.world);
        world.actors.insert(
            101,
            ActorConditionState {
                combat_target: 102,
                in_combat: true,
                health: 50.0,
                max_health: 100.0,
                ..Default::default()
            },
        );
        world.actors.insert(
            102,
            ActorConditionState {
                base_id: 202,
                current_package: 9,
                current_package_type: i32::from(PACK_TYPE_FOLLOW),
                health: 15.0,
                max_health: 60.0,
                ..Default::default()
            },
        );
        let frame = world.condition_frame_mut();
        frame.linked_refs.insert(101, 102);
        frame.destruction_stages.insert(102, 2);
        ctx.destroyed_refs.insert(102);
        let on = |run_on, id, val| Condition { run_on, reference: 102, ..condition(id, 0, val) };
        for run_on in [2, 3, 4] {
            assert!(eval_conditions(
                &[on(run_on, 431, 0.25), on(run_on, 143, 11.0), on(run_on, 203, 1.0), on(run_on, 471, 2.0),],
                &ctx
            ));
        }
        assert!(eval_conditions(&[on(0, 431, 0.5), on(0, 143, 13.0), on(0, 203, 0.0)], &ctx));
        let world = std::sync::Arc::make_mut(&mut ctx.world);
        let target = world.actors.get_mut(&102).unwrap();
        // xNVSE TESPackage::eProcedure ordinals, distinct from PKDT package types.
        for (package, procedure) in [(PACK_TYPE_PATROL, 41), (PACK_TYPE_GUARD, 44), (PACK_TYPE_SANDBOX, 45)] {
            target.current_package_type = i32::from(package);
            assert_eq!(target.ai_procedure(false, None), Some(procedure));
        }
        target.sleeping = true;
        target.dead = true;
        assert!(eval_conditions(&[on(3, 431, 0.0)], &ctx));
        assert_eq!(eval_condition(&on(3, 143, 0.0), &ctx), None);
        let target = std::sync::Arc::make_mut(&mut ctx.world).actors.get_mut(&102).unwrap();
        target.dead = false;
        target.max_health = 0.0;
        assert!(eval_conditions(&[on(3, 143, 8.0)], &ctx));
        assert_eq!(eval_condition(&on(3, 431, 1.0), &ctx), None);
    }

    #[test]
    fn ctda_race_data_and_form_parameters_are_remapped_without_rewriting_selectors() {
        let mut flags = HashMap::new();
        let race = |child| {
            let mut data = [0; 36];
            data[32] = if child { 4 } else { 1 };
            rec(b"RACE", REC_FLAG_COMPRESSED, 0x0100_0801, &sub(b"DATA", &data))
        };
        let remap = FormIdRemapper { master_map: vec![0], plugin_slot: 3 };
        read_child_flags(&race(true), Some(&remap), &mut flags).unwrap();
        assert!(flags[&0x0300_0801]);
        read_child_flags(&race(false), Some(&remap), &mut flags).unwrap();
        assert!(!flags[&0x0300_0801]);
        for id in [76, 99, 246, 278, 415, 518, 519, 520, 521, 525, 526, 527, 528, 612] {
            assert_eq!(remap.remap_condition(condition(id, 0x0100_0801, 1.0)).param1, 0x0300_0801);
        }
        let c = Condition { param2: 0x0100_0801, ..condition(408, 0, 1.0) };
        assert_eq!(remap.remap_condition(c).param2, 0x0300_0801);
        assert_eq!(remap.remap_condition(Condition { param1: 15, ..c }).param2, c.param2);
        let mut region = parse_regn_single(9, &[], None);
        region.world_id = Some(2);
        region.areas.push(RegionArea {
            edge_falloff: 0,
            vertices: vec![(1.0, 1.0), (5.0, 1.0), (5.0, 5.0), (1.0, 5.0)],
        });
        let tmp = std::env::temp_dir().join(format!("openbryo_ctda_flags_{}.esm", std::process::id()));
        std::fs::write(&tmp, [rec(b"TES4", 0, 0, &[]), grup(b"RACE", 0, &race(true))].concat()).unwrap();
        let mut esm = EsmIndex::open(&tmp).unwrap();
        std::fs::remove_file(tmp).unwrap();
        esm.regions.insert(9, region);
        let mut ctx = ConditionContext {
            speaker_race_id: Some(0x0100_0801),
            speaker_ref_id: 15,
            speaker_base_id: 45,
            ..Default::default()
        };
        let world = std::sync::Arc::make_mut(&mut ctx.world);
        world.loaded = true;
        world.worldspace_id = Some(2);
        world.player_pos = [3.0, 2.0, 0.0];
        assert!(eval_conditions_with_esm(&[condition(365, 0, 1.0), condition(612, 9, 1.0)], &ctx, &esm));
        assert_eq!(player_in_region(&esm, 9, false, Some(2), [7.0; 3]), Some(false));
        assert_eq!(player_in_region(&esm, 9, false, None, [2.0; 3]), None);
        assert_eq!(player_in_region(&esm, 10, false, Some(2), [2.0; 3]), None);
        esm.race_is_child.clear();
        assert_eq!(eval_condition_with_esm(&condition(365, 0, 0.0), &ctx, &esm), None);
        ctx.script_locals.insert((80, 0xFF2A), 15.0);
        assert!(eval_conditions_with_esm(&[condition(430, 0, 0.0)], &ctx, &esm));
        ctx.talking_refs.insert(80);
        assert!(eval_conditions_with_esm(&[condition(430, 0, 1.0)], &ctx, &esm));
        let frame = std::sync::Arc::make_mut(&mut ctx.world).condition_frame_mut();
        frame.active_menu = Some(1009);
        frame.casino_stages.insert(70, 3);
        frame.map_markers.insert(15, 2);
        assert!(eval_conditions_with_esm(
            &[condition(36, 1009, 1.0), condition(36, 1, 1.0), condition(610, 70, 3.0), condition(492, 0, 2.0)],
            &ctx, &esm,
        ));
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
    fn menu_icon_resolves_relative_and_qualified_paths_once() {
        for (src, expected) in [
            ("TypeIcons/Example.dds", "textures/interface/icons/typeicons/example.dds"),
            ("Interface/Icons/Other.dds", "textures/interface/icons/other.dds"),
            ("Textures/Mods/Example.dds", "textures/mods/example.dds"),
        ] {
            let record = parse_micn_single(5, &sub(b"ICON", src.as_bytes()));
            assert_eq!(record.icon, normalize_vfs_path(expected));
        }
    }

    #[test]
    fn disabled_actors_remain_available_in_their_native_tile() {
        let mut records = Vec::new();
        for (id, signature, flags, x) in [
            (21u32, b"ACRE", REC_FLAG_INITIALLY_DISABLED, -2.0f32),
            (22, b"ACHR", REC_FLAG_INITIALLY_DISABLED, -3.0),
            (23, b"ACRE", REC_FLAG_INITIALLY_DISABLED, 20.0),
            (24, b"ACRE", REC_FLAG_DELETED, -1.0),
        ] {
            let mut position = [0u8; 24];
            position[..4].copy_from_slice(&x.to_le_bytes());
            let mut body = sub(b"NAME", &5u32.to_le_bytes());
            body.extend(sub(b"DATA", &position));
            records.extend_from_slice(signature);
            records.extend_from_slice(&(body.len() as u32).to_le_bytes());
            records.extend_from_slice(&flags.to_le_bytes());
            records.extend_from_slice(&id.to_le_bytes());
            records.extend_from_slice(&[0; 8]);
            records.extend(body);
        }
        let mut cell = CellContents::default();
        parse_cell_children_buf(&records, &mut cell, Some((-4096.0, 0.0, -1.0, 1.0)), None).unwrap();
        assert_eq!(cell.actors.iter().map(|a| a.form_id).collect::<Vec<_>>(), [21, 22]);
        assert!(cell.actors.iter().all(|a| a.initially_disabled));
        assert!(cell.actors[0].is_creature && !cell.actors[1].is_creature);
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
        assert!(eval_conditions(&info.conditions, &ctx));
        ctx.speaker_base_id = 0x9999;
        assert!(!eval_conditions(&info.conditions, &ctx));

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
        assert_eq!(dlg.infos[0].result_scripts.len(), 1);
        assert_eq!(dlg.infos[0].result_scripts[0].refs, vec![0x14]);
        assert_eq!(dlg.infos[0].end_scripts.len(), 1);
        assert_eq!(dlg.infos[0].end_scripts[0].refs, vec![0x3003]);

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
    fn esm_parses_imad_imgs_idle_musc_and_qust_flags_tcfu() {
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // IMAD with DNAM (anim=1, dur=7.0), NAM3 (fade white -> clear), BNAM (blur 5->0), VNAM (wobble 0.1->0)
        let mut imad_dnam = Vec::new();
        imad_dnam.extend_from_slice(&1u32.to_le_bytes());
        imad_dnam.extend_from_slice(&7.0f32.to_le_bytes());
        let mut nam3 = Vec::new();
        for &(t, r, g, b, a) in &[
            (0.0f32, 1.0f32, 1.0f32, 1.0f32, 1.0f32),
            (1.0, 1.0, 1.0, 1.0, 0.0),
        ] {
            nam3.extend_from_slice(&t.to_le_bytes());
            nam3.extend_from_slice(&r.to_le_bytes());
            nam3.extend_from_slice(&g.to_le_bytes());
            nam3.extend_from_slice(&b.to_le_bytes());
            nam3.extend_from_slice(&a.to_le_bytes());
        }
        let mut bnam = Vec::new();
        for &(t, v) in &[(0.0f32, 5.0f32), (1.0, 0.0)] {
            bnam.extend_from_slice(&t.to_le_bytes());
            bnam.extend_from_slice(&v.to_le_bytes());
        }
        let imad_body = [
            sub(b"EDID", b"VCG01FadeInFromBlackISFX\0"),
            sub(b"DNAM", &imad_dnam),
            sub(b"NAM3", &nam3),
            sub(b"BNAM", &bnam),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"IMAD", 0, &rec(b"IMAD", 0, 0x120E95, &imad_body)));

        // IMGS with 152-byte DNAM
        let mut imgs_dnam = vec![0u8; 152];
        imgs_dnam[124..128].copy_from_slice(&1.15f32.to_le_bytes());
        imgs_dnam[128..132].copy_from_slice(&0.95f32.to_le_bytes());
        imgs_dnam[132..136].copy_from_slice(&1.05f32.to_le_bytes());
        let imgs_body = [sub(b"EDID", b"DefaultIS\0"), sub(b"DNAM", &imgs_dnam)].concat();
        esm_bytes.extend_from_slice(&grup(b"IMGS", 0, &rec(b"IMGS", 0, 0x0A0001, &imgs_body)));

        // IDLE with MODL, DATA, ANAM
        let mut idle_anam = Vec::new();
        idle_anam.extend_from_slice(&0x0010_0001u32.to_le_bytes());
        idle_anam.extend_from_slice(&0x0010_0002u32.to_le_bytes());
        let idle_body = [
            sub(b"EDID", b"VCG01DocGiveMirror\0"),
            sub(b"MODL", b"Characters\\_Male\\IdleAnims\\DocMirror.kf\0"),
            sub(b"DATA", &[0x05, 1, 2]),
            sub(b"ANAM", &idle_anam),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"IDLE", 0, &rec(b"IDLE", 0, 0x105501, &idle_body)));

        // MUSC with FNAM
        let musc_body = [
            sub(b"EDID", b"MUSGoodsprings\0"),
            sub(b"FNAM", b"Music\\Goodsprings\\Explore.mp3\0"),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"MUSC", 0, &rec(b"MUSC", 0, 0x0A0002, &musc_body)));

        // QUST with Start Game Enabled (0x11) and Priority 76 (0x4C)
        let qust_body = [
            sub(b"EDID", b"VCG01\0"),
            sub(b"FULL", b"Ain't That a Kick in the Head\0"),
            sub(b"DATA", &[0x11, 0x4C]),
        ]
        .concat();
        esm_bytes.extend_from_slice(&grup(b"QUST", 0, &rec(b"QUST", 0, 0x104C1C, &qust_body)));

        let tmp = std::env::temp_dir().join(format!("openbryo_pr17_esm_{}.tmp", std::process::id()));
        std::fs::write(&tmp, &esm_bytes).unwrap();
        let esm = EsmIndex::open(&tmp).unwrap();

        let imad = esm.find_imad_by_edid("VCG01FadeInFromBlackISFX").unwrap();
        assert!(imad.animatable);
        assert!((imad.duration - 7.0).abs() < 1e-4);
        let s0 = imad.sample_at(0.0);
        assert!(s0.fade_rgba[3] > 0.99 && s0.blur_strength > 0.99);
        let s_mid = imad.sample_at(3.5);
        assert!((s_mid.fade_rgba[3] - 0.5).abs() < 0.05);

        let imgs = esm.imgs.get(&0x0A0001).unwrap();
        assert!((imgs.saturation - 1.15).abs() < 1e-4);

        let idle = esm.find_idle_by_edid("VCG01DocGiveMirror").unwrap();
        assert_eq!(
            idle.kf_path.as_deref(),
            Some("meshes\\characters\\_male\\idleanims\\docmirror.kf")
        );
        assert_eq!(idle.parent_id, Some(0x0010_0001));
        assert_eq!(idle.prev_sibling_id, Some(0x0010_0002));

        let musc = esm.find_musc_by_edid("MUSGoodsprings").unwrap();
        assert_eq!(musc.filename, "music\\goodsprings\\explore.mp3");

        let q = esm.find_quest_by_edid("VCG01").unwrap();
        assert!(q.is_start_game_enabled());
        assert_eq!(q.priority, 76);
        assert_eq!(esm.start_game_enabled_quests().len(), 1);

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
            reference: 0,
        };
        let c_med_fail = Condition {
            operator: 4 << 5, // <
            comp_val: 30.0,
            func_id: CTDA_GET_ACTOR_VALUE,
            param1: 37, // Medicine
            param2: 0,
            run_on: 1,
            reference: 0,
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
    fn terminal_compiled_entries_keep_separate_operands_and_remap_forms() {
        let mut cond = [0; 28];
        cond[8..10].copy_from_slice(&CTDA_GET_QUEST_VARIABLE.to_le_bytes());
        cond[12..16].copy_from_slice(&0x0100_1001u32.to_le_bytes());
        cond[16..20].copy_from_slice(&7u32.to_le_bytes());
        cond[20..24].copy_from_slice(&2u32.to_le_bytes());
        cond[24..28].copy_from_slice(&0x0100_1002u32.to_le_bytes());
        let body = [
            sub(b"ITXT", b"Link\0"),
            sub(b"TNAM", &0x0100_1003u32.to_le_bytes()),
            sub(b"SCDA", &[1, 2]),
            sub(b"SCRO", &0u32.to_le_bytes()),
            sub(b"SCRV", &2u32.to_le_bytes()),
            sub(b"SCRO", &0x0100_1004u32.to_le_bytes()),
            sub(b"CTDA", &cond),
            sub(b"ITXT", b"Read\0"),
            sub(b"INAM", &0x0100_1005u32.to_le_bytes()),
        ].concat();
        let mut terms = HashMap::new();
        parse_terminals_buf(&rec(b"TERM", 0, 1234, &body), &mut terms).unwrap();
        let items = &terms[&1234].items;
        assert_eq!(items[0].result_refs, [0, SCRV_REF_TAG | 2, 0x0100_1004]);
        assert_eq!(items[0].conditions[0].reference, 0x0100_1002);
        let mapper = FormIdRemapper { master_map: vec![0], plugin_slot: 8 };
        merge_terminal_record(1234, &body, Some(&mapper), &mut terms);
        let items = &terms[&1234].items;
        assert_eq!(items[0].result_script, [1, 2]);
        assert_eq!(items[0].result_refs, [0, SCRV_REF_TAG | 2, 0x0800_1004]);
        assert_eq!(items[0].sub_menu_id, Some(0x0800_1003));
        assert_eq!(items[0].note_id, None);
        assert_eq!(items[0].conditions[0].param1, 0x0800_1001);
        assert_eq!(items[0].conditions[0].param2, 7);
        assert_eq!(items[0].conditions[0].reference, 0x0800_1002);
        assert_eq!(items[1].item_id, Some(0x0800_1005));
        assert!(items[1].conditions.is_empty() && items[1].result_refs.is_empty());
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
            sub(b"CTDA", &ctda),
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
        assert!(eval_conditions(&pack.conditions, &ctx));
        ctx.speaker_voice_type_id = Some(0x0000_0001);
        assert!(!eval_conditions(&pack.conditions, &ctx));

        let mesg = esm.find_message_by_edid("CGTutorialPipboy").unwrap();
        assert!(mesg.is_message_box());
        assert_eq!(mesg.title, "Pip-Boy 3000");
        assert_eq!(mesg.buttons, vec!["Got it", "More Help"]);
        assert_eq!(mesg.visible_button_indices(&esm, &ctx), [1]);
        ctx.speaker_voice_type_id = Some(0x0010_512e);
        assert_eq!(mesg.visible_button_indices(&esm, &ctx), [0, 1]);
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

    #[test]
    fn decode_esm_text_handles_utf8_gb18030_and_windows1252() {
        // Pure ASCII
        assert_eq!(decode_esm_text(b"Doc Mitchell\0trailing"), "Doc Mitchell");

        // UTF-8 Chinese
        let utf8_zh = "米切尔医生 · 哔哔小子 3000 · 勘探者酒馆\0".as_bytes();
        assert_eq!(decode_esm_text(utf8_zh), "米切尔医生 · 哔哔小子 3000 · 勘探者酒馆");

        // GB18030 / GBK (Windows CP936) Chinese strings encoded directly
        for expected in [
            "米切尔医生",
            "哔哔小子 3000",
            "勘探者酒馆",
            "9毫米手枪 (Goodsprings)",
            "醒来了？放轻松，你头部中了一枪。",
        ] {
            let (gb_bytes, _, had_unmapped) = encoding_rs::GB18030.encode(expected);
            assert!(!had_unmapped, "failed encoding {expected} to GB18030");
            let mut nul_term = gb_bytes.into_owned();
            nul_term.push(0);
            assert_eq!(
                decode_esm_text(&nul_term),
                expected,
                "GB18030 decode mismatch for {expected}"
            );
        }

        // Windows-1252 Western punctuation & accented letters must NOT be garbled as GBK!
        assert_eq!(decode_esm_text(b"Don\x92t worry, Se\xf1or.\0"), "Don\u{2019}t worry, Se\u{00f1}or.");
        assert_eq!(decode_esm_text(b"Mojave caf\xe9\0"), "Mojave caf\u{00e9}");
        assert_eq!(decode_esm_text(b"\x93Goodsprings\x94\0"), "\u{201c}Goodsprings\u{201d}");
    }

    #[test]
    fn apply_plugin_merges_gb18030_overrides_mast_remapping_and_deletions() {
        let to_gbk = |s: &str| -> Vec<u8> {
            let mut v = encoding_rs::GB18030.encode(s).0.into_owned();
            v.push(0);
            v
        };

        // 1. Build minimal master ESM (`MasterTest.esm`)
        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &[]));

        // NPC_: Doc Mitchell (0x0010_4C0C) + Deleted NPC (0x0010_9999)
        let doc_npc = rec(
            b"NPC_",
            0,
            0x0010_4C0C,
            &[
                sub(b"EDID", b"DocMitchell\0"),
                sub(b"FULL", b"Doc Mitchell\0"),
                sub(b"RNAM", &0x0000_0019u32.to_le_bytes()),
            ]
            .concat(),
        );
        let dead_npc = rec(
            b"NPC_",
            0,
            0x0010_9999,
            &[sub(b"EDID", b"TempNpc\0"), sub(b"FULL", b"Remove Me\0")].concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"NPC_", 0, &[doc_npc, dead_npc].concat()));

        // WEAP: 9mm Pistol (0x000E_3778)
        let mut wdata = Vec::new();
        wdata.extend_from_slice(&100i32.to_le_bytes()); // value
        wdata.extend_from_slice(&125i32.to_le_bytes()); // health
        wdata.extend_from_slice(&1.5f32.to_le_bytes()); // weight
        wdata.extend_from_slice(&16u16.to_le_bytes()); // dmg
        wdata.push(13); // clip
        let weap_rec = rec(
            b"WEAP",
            0,
            0x000E_3778,
            &[
                sub(b"EDID", b"WeapNV9mmPistol\0"),
                sub(b"FULL", b"9mm Pistol\0"),
                sub(b"MODL", b"weapons\\1handpistol\\9mmpistol.nif\0"),
                sub(b"DATA", &wdata),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"WEAP", 0, &weap_rec));

        // QUST: VCG01 (0x0010_4C1C)
        let qust_rec = rec(
            b"QUST",
            0,
            0x0010_4C1C,
            &[
                sub(b"EDID", b"VCG01\0"),
                sub(b"FULL", b"Ain't That a Kick in the Head\0"),
                sub(b"INDX", &10i16.to_le_bytes()),
                sub(b"CNAM", b"Talk to Doc Mitchell.\0"),
                sub(b"QOBJ", &10i32.to_le_bytes()),
                sub(b"NNAM", b"Follow Doc Mitchell.\0"),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"QUST", 0, &qust_rec));

        // DIAL + INFO: GREETING (0x0000_0018 -> keep > 0x800 for override test: 0x0010_5000)
        let mut ctda_doc = vec![0u8; 24];
        ctda_doc[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        ctda_doc[8..10].copy_from_slice(&CTDA_GET_IS_ID.to_le_bytes());
        ctda_doc[12..16].copy_from_slice(&0x0010_4C0Cu32.to_le_bytes());
        let dial_rec = rec(
            b"DIAL",
            0,
            0x0010_5000,
            &[
                sub(b"EDID", b"GREETING\0"),
                sub(b"FULL", b"Hello\0"),
                sub(b"DATA", &[0u8, 0x02u8]),
            ]
            .concat(),
        );
        let info_rec = rec(
            b"INFO",
            0,
            0x0010_5001,
            &[
                sub(b"QSTI", &0x0010_4C1Cu32.to_le_bytes()),
                sub(b"NAM1", b"Whoa. Easy there. You've been out cold.\0"),
                sub(b"RNAM", b"Who are you?\0"),
                sub(b"CTDA", &ctda_doc),
            ]
            .concat(),
        );
        let dial_children = grup(&0x0010_5000u32.to_le_bytes(), 7, &info_rec);
        esm_bytes.extend_from_slice(&grup(b"DIAL", 0, &[dial_rec, dial_children].concat()));

        // MESG (0x0010_6000)
        let mesg_rec = rec(
            b"MESG",
            0,
            0x0010_6000,
            &[
                sub(b"EDID", b"VCG01PipBoyMsg\0"),
                sub(b"FULL", b"Pip-Boy 3000\0"),
                sub(b"DESC", b"Press Tab to open your Pip-Boy.\0"),
                sub(b"DNAM", &1u32.to_le_bytes()),
                sub(b"ITXT", b"OK\0"),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"MESG", 0, &mesg_rec));

        // LSCR (0x0010_7000)
        let lscr_rec = rec(
            b"LSCR",
            0,
            0x0010_7000,
            &[
                sub(b"EDID", b"LoadGoodsprings\0"),
                sub(b"DESC", b"Goodsprings is a quiet Mojave settlement.\0"),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"LSCR", 0, &lscr_rec));

        // REPU (0x0010_4C22)
        let repu_rec = rec(
            b"REPU",
            0,
            0x0010_4C22,
            &[
                sub(b"EDID", b"RepNVGoodsprings\0"),
                sub(b"FULL", b"Goodsprings\0"),
                sub(b"DATA", &15.0f32.to_le_bytes()),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"REPU", 0, &repu_rec));

        // CELL (0x0010_4C00)
        let cell_rec = rec(
            b"CELL",
            0,
            0x0010_4C00,
            &[
                sub(b"EDID", b"GSDocMitchellHouse\0"),
                sub(b"FULL", b"Doc Mitchell's House\0"),
                sub(b"DATA", &[0x01u8]),
            ]
            .concat(),
        );
        esm_bytes.extend_from_slice(&grup(b"CELL", 0, &cell_rec));

        let dir = std::env::temp_dir().join(format!("openbryo_esp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let esm_path = dir.join("FalloutNV.esm");
        std::fs::write(&esm_path, &esm_bytes).unwrap();

        let mut esm = EsmIndex::open(&esm_path).unwrap();
        assert_eq!(esm.npcs[&0x0010_4C0C].full_name, "Doc Mitchell");
        assert!(esm.npcs.contains_key(&0x0010_9999));

        // 2. Build GB18030 Chinese translation + mod `.esp` with TES4 MAST = FalloutNV.esm
        let mut esp_bytes = Vec::new();
        esp_bytes.extend_from_slice(&rec(b"TES4", 0, 0, &sub(b"MAST", b"FalloutNV.esm\0")));

        // Override Doc Mitchell (FULL only -> preserves RNAM race_id!), Delete TempNpc, Add new NPC (0x0100_0801)
        let npc_ov = rec(
            b"NPC_",
            0,
            0x0010_4C0C,
            &[sub(b"FULL", &to_gbk("米切尔医生"))].concat(),
        );
        let npc_del = rec(b"NPC_", REC_FLAG_DELETED, 0x0010_9999, &[]);
        let npc_new = rec(
            b"NPC_",
            0,
            0x0100_0801,
            &[sub(b"EDID", b"ModCourierHelper\0"), sub(b"FULL", &to_gbk("莫哈韦向导"))].concat(),
        );
        esp_bytes.extend_from_slice(&grup(b"NPC_", 0, &[npc_ov, npc_del, npc_new].concat()));

        // Override 9mm Pistol name ONLY (must preserve model & damage=16!)
        let weap_ov = rec(
            b"WEAP",
            0,
            0x000E_3778,
            &sub(b"FULL", &to_gbk("9毫米手枪")),
        );
        esp_bytes.extend_from_slice(&grup(b"WEAP", 0, &weap_ov));

        // Override Quest title, stage log, and objective
        let qust_ov = rec(
            b"QUST",
            0,
            0x0010_4C1C,
            &[
                sub(b"FULL", &to_gbk("当头一棒")),
                sub(b"INDX", &10i16.to_le_bytes()),
                sub(b"CNAM", &to_gbk("与米切尔医生交谈。")),
                sub(b"QOBJ", &10i32.to_le_bytes()),
                sub(b"NNAM", &to_gbk("跟随米切尔医生前往活力测试机。")),
            ]
            .concat(),
        );
        esp_bytes.extend_from_slice(&grup(b"QUST", 0, &qust_ov));

        // Override DIAL FULL + INFO NAM1/RNAM ONLY (must preserve original speaker_id & CTDA!)
        let dial_ov = rec(
            b"DIAL",
            0,
            0x0010_5000,
            &sub(b"FULL", &to_gbk("你好")),
        );
        let info_ov = rec(
            b"INFO",
            0,
            0x0010_5001,
            &[
                sub(b"NAM1", &to_gbk("喔，放轻松，你昏迷了好一阵子。")),
                sub(b"RNAM", &to_gbk("你是谁？")),
            ]
            .concat(),
        );
        let dial_ov_children = grup(&0x0010_5000u32.to_le_bytes(), 7, &info_ov);
        esp_bytes.extend_from_slice(&grup(b"DIAL", 0, &[dial_ov, dial_ov_children].concat()));

        // Override MESG, LSCR, REPU, CELL
        let mesg_ov = rec(
            b"MESG",
            0,
            0x0010_6000,
            &[
                sub(b"FULL", &to_gbk("哔哔小子 3000")),
                sub(b"DESC", &to_gbk("按 Tab 键打开你的哔哔小子。")),
                sub(b"ITXT", &to_gbk("确定")),
            ]
            .concat(),
        );
        esp_bytes.extend_from_slice(&grup(b"MESG", 0, &mesg_ov));

        let lscr_ov = rec(
            b"LSCR",
            0,
            0x0010_7000,
            &sub(b"DESC", &to_gbk("清泉镇是莫哈韦荒原上宁静的小镇。")),
        );
        esp_bytes.extend_from_slice(&grup(b"LSCR", 0, &lscr_ov));

        let repu_ov = rec(
            b"REPU",
            0,
            0x0010_4C22,
            &sub(b"FULL", &to_gbk("清泉镇")),
        );
        esp_bytes.extend_from_slice(&grup(b"REPU", 0, &repu_ov));

        let cell_ov = rec(
            b"CELL",
            0,
            0x0010_4C00,
            &sub(b"FULL", &to_gbk("米切尔医生的家")),
        );
        esp_bytes.extend_from_slice(&grup(b"CELL", 0, &cell_ov));

        let esp_path = dir.join("FNV_Chinese_Patch.esp");
        std::fs::write(&esp_path, &esp_bytes).unwrap();

        // Also test plugins.txt auto-discovery (skips comments, FalloutNV.esm, missing optional files)
        std::fs::write(
            dir.join("plugins.txt"),
            "# Bethesda load order\nFalloutNV.esm\n*FNV_Chinese_Patch.esp\nMissingOptional.esp\n",
        )
        .unwrap();
        let discovered = discover_plugins_txt(&dir);
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].file_name().unwrap(), "FNV_Chinese_Patch.esp");

        // Apply plugin and verify every override, preserved field, remapped FormID, and deletion!
        let report = esm.apply_plugin(&esp_path).unwrap();
        assert_eq!(report.plugin_slot, 1);
        assert_eq!(report.masters, vec!["FalloutNV.esm"]);
        assert_eq!(report.records_deleted, 1);
        assert!(report.records_applied >= 10);
        assert_eq!(report.cells_updated, 1);

        let doc = &esm.npcs[&0x0010_4C0C];
        assert_eq!(doc.full_name, "米切尔医生");
        assert_eq!(doc.race_id, Some(0x0000_0019), "translation override must preserve race_id");
        assert!(!esm.npcs.contains_key(&0x0010_9999), "REC_FLAG_DELETED must remove NPC");
        assert_eq!(esm.npcs[&0x0100_0801].full_name, "莫哈韦向导");

        let pistol = &esm.weapons[&0x000E_3778];
        assert_eq!(pistol.full_name, "9毫米手枪");
        assert_eq!(pistol.base_damage, 16, "translation override must preserve weapon damage");
        assert_eq!(pistol.model.as_deref(), Some("meshes\\weapons\\1handpistol\\9mmpistol.nif"));

        let q = &esm.quests[&0x0010_4C1C];
        assert_eq!(q.full_name, "当头一棒");
        assert_eq!(q.stages[0].log_entry, "与米切尔医生交谈。");
        assert_eq!(q.objectives[0].text, "跟随米切尔医生前往活力测试机。");

        let db = esm.dialogue();
        assert_eq!(db.topics[&0x0010_5000].full_name, "你好");
        assert_eq!(db.infos[0].responses[0], "喔，放轻松，你昏迷了好一阵子。");
        assert_eq!(db.infos[0].prompt_override.as_deref(), Some("你是谁？"));
        assert_eq!(db.infos[0].speaker_id, Some(0x0010_4C0C), "INFO override must preserve speaker_id");

        let msg = &esm.messages[&0x0010_6000];
        assert_eq!(msg.title, "哔哔小子 3000");
        assert_eq!(msg.desc, "按 Tab 键打开你的哔哔小子。");
        assert_eq!(msg.buttons, vec!["确定"]);

        assert_eq!(esm.loading_screens[0].desc, "清泉镇是莫哈韦荒原上宁静的小镇。");
        assert_eq!(esm.reputations[&0x0010_4C22].full_name, "清泉镇");
        assert_eq!(esm.find_interior_cell("GSDocMitchellHouse").unwrap().full_name, "米切尔医生的家");

        // Second plugin with 2 masters (`FalloutNV.esm`, `FNV_Chinese_Patch.esp`) gets slot 0x02
        let mut esp2 = Vec::new();
        esp2.extend_from_slice(&rec(
            b"TES4",
            0,
            0,
            &[sub(b"MAST", b"FalloutNV.esm\0"), sub(b"MAST", b"FNV_Chinese_Patch.esp\0")].concat(),
        ));
        let npc2 = rec(
            b"NPC_",
            0,
            0x0200_0900,
            &[sub(b"EDID", b"SecondSlotNpc\0"), sub(b"FULL", "二号插件角色\0".as_bytes())].concat(),
        );
        esp2.extend_from_slice(&grup(b"NPC_", 0, &npc2));
        let rep2 = esm.merge_plugin_bytes("SecondPatch.esp", &esp2).unwrap();
        assert_eq!(rep2.plugin_slot, 2);
        assert_eq!(esm.npcs[&0x0200_0900].full_name, "二号插件角色");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_dialogue_stage_tags_handles_cjk_multi_tags_and_unmatched_braces() {
        assert_eq!(
            strip_dialogue_stage_tags("{INTERCOM}你好，信使。"),
            "你好，信使。"
        );
        assert_eq!(
            strip_dialogue_stage_tags("{INTERCOM, NOASSASSIN}别急，先检查一下身体。"),
            "别急，先检查一下身体。"
        );
        assert_eq!(
            strip_dialogue_stage_tags("{delighted}欢迎来到{mo-HA-vee}莫哈韦废土！"),
            "欢迎来到莫哈韦废土！"
        );
        assert_eq!(
            strip_dialogue_stage_tags("｛旁白｝保持冷静。"),
            "保持冷静。"
        );
        assert_eq!(
            strip_dialogue_stage_tags("Hello {whisper} world"),
            "Hello world"
        );
        // Unmatched opening brace must NOT swallow the rest of the dialogue line!
        assert_eq!(
            strip_dialogue_stage_tags("{broken tag without close 剩下的台词"),
            "{broken tag without close 剩下的台词"
        );
    }

    #[test]
    fn open_at_path_decodes_utf8_base_esm_strings_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_utf8_base_esm_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sub = |sig: &[u8; 4], data: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(6 + data.len());
            v.extend_from_slice(sig);
            v.extend_from_slice(&(data.len() as u16).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let rec = |sig: &[u8; 4], form_id: u32, body: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(24 + body.len());
            v.extend_from_slice(sig);
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&form_id.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(body);
            v
        };
        let grup = |label: &[u8; 4], gtype: u32, body: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(24 + body.len());
            v.extend_from_slice(b"GRUP");
            v.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
            v.extend_from_slice(label);
            v.extend_from_slice(&gtype.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(body);
            v
        };

        let mut esm_bytes = Vec::new();
        esm_bytes.extend_from_slice(&rec(b"TES4", 0, &[]));
        esm_bytes.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(
                b"NPC_",
                0x0010_4C0C,
                &[
                    sub(b"EDID", b"DocMitchell\0"),
                    sub(b"FULL", "米切尔医生\0".as_bytes()),
                ]
                .concat(),
            ),
        ));
        esm_bytes.extend_from_slice(&grup(
            b"TERM",
            0,
            &rec(
                b"TERM",
                0x0006_4B87,
                &[
                    sub(b"EDID", b"DefaultUnlockTermDESK1Easy\0"),
                    sub(b"FULL", "终端机\0".as_bytes()),
                    sub(b"DESC", "系统状态正常\0".as_bytes()),
                    sub(b"ITXT", "解除保险箱锁\0".as_bytes()),
                    sub(b"RNAM", "权限已批准，正在解锁。\0".as_bytes()),
                ]
                .concat(),
            ),
        ));
        let custom_esm = dir.join("custom_zh.esm");
        std::fs::write(&custom_esm, &esm_bytes).unwrap();

        let idx = EsmIndex::open_at_path(&custom_esm).unwrap();
        assert_eq!(idx.npcs[&0x0010_4C0C].edid, "DocMitchell");
        assert_eq!(idx.npcs[&0x0010_4C0C].full_name, "米切尔医生");
        let term = &idx.terminals[&0x0006_4B87];
        assert_eq!(term.full_name, "终端机");
        assert_eq!(term.desc, "系统状态正常");
        assert_eq!(term.items[0].label, "解除保险箱锁");
        assert_eq!(term.items[0].result_text, "权限已批准，正在解锁。");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_layer3_records_parse_synthetic_and_real_esm() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_phase3_esm_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sub = |sig: &[u8; 4], data: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(6 + data.len());
            v.extend_from_slice(sig);
            v.extend_from_slice(&(data.len() as u16).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let rec = |sig: &[u8; 4], form_id: u32, body: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(24 + body.len());
            v.extend_from_slice(sig);
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&form_id.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(body);
            v
        };
        let grup = |label: &[u8; 4], body: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(24 + body.len());
            v.extend_from_slice(b"GRUP");
            v.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
            v.extend_from_slice(label);
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(body);
            v
        };

        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        // GMST (float, int, str)
        let gmsts = [
            rec(b"GMST", 0x1001, &[sub(b"EDID", b"fBarterBuyBase\0"), sub(b"DATA", &1.65f32.to_le_bytes())].concat()),
            rec(b"GMST", 0x1002, &[sub(b"EDID", b"iXPBase\0"), sub(b"DATA", &250i32.to_le_bytes())].concat()),
            rec(b"GMST", 0x1003, &[sub(b"EDID", b"sMojaveTag\0"), sub(b"DATA", b"New Vegas\0")].concat()),
        ].concat();
        esm.extend_from_slice(&grup(b"GMST", &gmsts));

        // PERK with PRKE EntryPoint (+3 DT)
        let perk_body = [
            sub(b"EDID", b"Toughness\0"),
            sub(b"FULL", b"Toughness\0"),
            sub(b"DESC", "获得“坚韧”专长，护甲阈值 +3。".as_bytes()),
            sub(b"DATA", &[0u8, 6, 2, 1, 0]),
            sub(b"PRKE", &[2u8, 0, 0]),
            sub(b"DATA", &[0x38u8, 2, 1]),
            sub(b"EPFT", &[1u8]),
            sub(b"EPFD", &3.0f32.to_le_bytes()),
            sub(b"PRKF", &[]),
        ].concat();
        esm.extend_from_slice(&grup(b"PERK", &rec(b"PERK", 0x2001, &perk_body)));

        // ENCH
        let mut efit = vec![0u8; 20];
        efit[0..4].copy_from_slice(&5u32.to_le_bytes());
        efit[16..20].copy_from_slice(&43i32.to_le_bytes()); // Speech +5
        let ench_body = [
            sub(b"EDID", b"EnchVault21\0"),
            sub(b"FULL", b"Vault 21 Bonus\0"),
            sub(b"ENIT", &3u32.to_le_bytes()),
            sub(b"EFID", &0x3001u32.to_le_bytes()),
            sub(b"EFIT", &efit),
        ].concat();
        esm.extend_from_slice(&grup(b"ENCH", &rec(b"ENCH", 0x3002, &ench_body)));

        // PROJ + EXPL
        let mut proj_d = vec![0u8; 64];
        proj_d[0..2].copy_from_slice(&0x0002u16.to_le_bytes()); // explosion
        proj_d[4..8].copy_from_slice(&0.5f32.to_le_bytes());
        proj_d[8..12].copy_from_slice(&1400.0f32.to_le_bytes());
        proj_d[12..16].copy_from_slice(&4000.0f32.to_le_bytes());
        proj_d[36..40].copy_from_slice(&0x4002u32.to_le_bytes());
        esm.extend_from_slice(&grup(b"PROJ", &rec(b"PROJ", 0x4001, &[sub(b"EDID", b"PlasmaBolt\0"), sub(b"DATA", &proj_d)].concat())));
        let mut expl_d = vec![0u8; 40];
        expl_d[0..4].copy_from_slice(&60.0f32.to_le_bytes());
        expl_d[4..8].copy_from_slice(&90.0f32.to_le_bytes());
        expl_d[8..12].copy_from_slice(&280.0f32.to_le_bytes());
        esm.extend_from_slice(&grup(b"EXPL", &rec(b"EXPL", 0x4002, &[sub(b"EDID", b"PlasmaExpl\0"), sub(b"DATA", &expl_d)].concat())));

        // BPTD
        let mut bpnd = vec![0u8; 24];
        bpnd[0..4].copy_from_slice(&2.0f32.to_le_bytes());
        bpnd[5] = 1; // Head1
        bpnd[6] = 20;
        bpnd[7] = 25; // AV Head
        bpnd[8] = 65;
        esm.extend_from_slice(&grup(b"BPTD", &rec(b"BPTD", 0x5001, &[sub(b"EDID", b"DefaultBodyPartData\0"), sub(b"BPTN", b"Head\0"), sub(b"BPND", &bpnd)].concat())));

        // CSTY
        let mut cstd = vec![0u8; 80];
        cstd[0] = 40;
        cstd[1] = 55;
        cstd[60..64].copy_from_slice(&1.25f32.to_le_bytes());
        cstd[68..72].copy_from_slice(&0.85f32.to_le_bytes());
        esm.extend_from_slice(&grup(b"CSTY", &rec(b"CSTY", 0x5002, &[sub(b"EDID", b"Gunfighter\0"), sub(b"CSTD", &cstd)].concat())));

        // RCCT + RCPE + IMOD
        esm.extend_from_slice(&grup(b"RCCT", &rec(b"RCCT", 0x6001, &[sub(b"EDID", b"CampfireRecipes\0"), sub(b"FULL", b"Campfire\0")].concat())));
        let mut rcpe_d = vec![0u8; 16];
        rcpe_d[0..4].copy_from_slice(&44i32.to_le_bytes());
        rcpe_d[4..8].copy_from_slice(&25u32.to_le_bytes());
        rcpe_d[8..12].copy_from_slice(&0x6001u32.to_le_bytes());
        let rcpe_body = [
            sub(b"EDID", b"RecipeGeckoSteak\0"),
            sub(b"FULL", b"Gecko Steak\0"),
            sub(b"DATA", &rcpe_d),
            sub(b"RCIL", &0x6101u32.to_le_bytes()),
            sub(b"RCQY", &1u32.to_le_bytes()),
            sub(b"RCOD", &0x6102u32.to_le_bytes()),
            sub(b"RCQY", &1u32.to_le_bytes()),
        ].concat();
        esm.extend_from_slice(&grup(b"RCPE", &rec(b"RCPE", 0x6002, &rcpe_body)));
        let mut imod_d = vec![0u8; 8];
        imod_d[0..4].copy_from_slice(&120u32.to_le_bytes());
        imod_d[4..8].copy_from_slice(&0.5f32.to_le_bytes());
        esm.extend_from_slice(&grup(b"IMOD", &rec(b"IMOD", 0x6003, &[sub(b"EDID", b"ModScope\0"), sub(b"FULL", b"Scope\0"), sub(b"DATA", &imod_d)].concat())));

        // WTHR + CLMT + LVLN
        let mut nam0 = vec![0u8; 240];
        nam0[4..8].copy_from_slice(&[60, 110, 210, 255]); // sky_upper day
        let mut fnam = vec![0u8; 16];
        fnam[0..4].copy_from_slice(&500.0f32.to_le_bytes());
        fnam[4..8].copy_from_slice(&8000.0f32.to_le_bytes());
        let mut wdata = vec![0u8; 15];
        wdata[0] = 45;
        esm.extend_from_slice(&grup(b"WTHR", &rec(b"WTHR", 0x7001, &[sub(b"EDID", b"NVWastelandGS\0"), sub(b"NAM0", &nam0), sub(b"FNAM", &fnam), sub(b"DATA", &wdata)].concat())));
        let mut wlst = vec![0u8; 12];
        wlst[0..4].copy_from_slice(&0x7001u32.to_le_bytes());
        wlst[4..8].copy_from_slice(&100u32.to_le_bytes());
        esm.extend_from_slice(&grup(b"CLMT", &rec(b"CLMT", 0x7002, &[sub(b"EDID", b"MojaveClimate\0"), sub(b"WLST", &wlst), sub(b"TNAM", &[36, 48, 108, 120, 4, 0])].concat())));
        let mut lvlo = vec![0u8; 12];
        lvlo[0..2].copy_from_slice(&1u16.to_le_bytes());
        lvlo[4..8].copy_from_slice(&0x8001u32.to_le_bytes());
        lvlo[8..10].copy_from_slice(&1u16.to_le_bytes());
        esm.extend_from_slice(&grup(b"LVLN", &rec(b"LVLN", 0x7003, &[sub(b"EDID", b"LvlRaider\0"), sub(b"LVLF", &[1]), sub(b"LVLO", &lvlo)].concat())));

        let path = dir.join("phase3_synth.esm");
        std::fs::write(&path, &esm).unwrap();
        let idx = EsmIndex::open_at_path(&path).unwrap();
        assert!((idx.gmst_float("fBarterBuyBase", 0.0) - 1.65).abs() < 1e-4);
        assert_eq!(idx.gmst_int("iXPBase", 0), 250);
        assert_eq!(idx.gmst_str("sMojaveTag"), Some("New Vegas"));
        assert_eq!(idx.perks[&0x2001].entries.len(), 1);
        assert_eq!(idx.enchantments[&0x3002].effects.len(), 1);
        assert_eq!(idx.projectiles[&0x4001].explosion_id, Some(0x4002));
        assert!((idx.explosions[&0x4002].radius - 280.0).abs() < 1e-3);
        assert!((idx.body_part_datas[&0x5001].parts[0].damage_mult - 2.0).abs() < 1e-3);
        assert_eq!(idx.combat_styles[&0x5002].dodge_chance, 40);
        assert_eq!(idx.recipe_categories[&0x6001].edid, "CampfireRecipes");
        assert_eq!(idx.recipes[&0x6002].inputs, vec![(0x6101, 1)]);
        assert_eq!(idx.recipes[&0x6002].outputs, vec![(0x6102, 1)]);
        assert_eq!(idx.item_mods[&0x6003].value, 120);
        assert_eq!(idx.weathers[&0x7001].sky_upper.day[2], 210);
        assert_eq!(idx.climates[&0x7002].weather_chances, vec![(0x7001, 100)]);
        assert_eq!(idx.leveled_npcs[&0x7003].entries[0].npc_id, 0x8001);
        let _ = std::fs::remove_dir_all(&dir);

        // If local real `FalloutNV.esm` is available, verify authentic Layer-3 record counts!
        let real_esm = std::path::Path::new("/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm");
        if real_esm.is_file() {
            let real = EsmIndex::open_at_path(real_esm).unwrap();
            assert!(real.gmsts.len() >= 600, "GMST={}", real.gmsts.len());
            assert!(real.perks.len() > 100, "PERK={}", real.perks.len());
            assert!(real.enchantments.len() > 100, "ENCH={}", real.enchantments.len());
            assert!(real.projectiles.len() > 50, "PROJ={}", real.projectiles.len());
            assert!(real.explosions.len() > 100, "EXPL={}", real.explosions.len());
            assert!(real.body_part_datas.len() > 30, "BPTD={}", real.body_part_datas.len());
            assert!(real.combat_styles.len() > 50, "CSTY={}", real.combat_styles.len());
            assert!(real.recipes.len() > 50, "RCPE={}", real.recipes.len());
            assert!(real.recipe_categories.len() >= 5, "RCCT={}", real.recipe_categories.len());
            assert!(real.item_mods.len() > 30, "IMOD={}", real.item_mods.len());
            assert!(real.weathers.len() > 15, "WTHR={}", real.weathers.len());
            assert!(real.climates.len() > 10, "CLMT={}", real.climates.len());
            assert!(real.leveled_npcs.len() > 100, "LVLN={}", real.leveled_npcs.len());
        }
    }

    #[test]
    fn phase4_map_marker_parsing_synthetic_and_real_mojave() {
        let dir = std::env::temp_dir().join(format!(
            "openbryo_p4_markers_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sub = |sig: &[u8; 4], data: &[u8]| -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(sig);
            v.extend_from_slice(&(data.len() as u16).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let rec = |sig: &[u8; 4], id: u32, body: &[u8]| -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(sig);
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&id.to_le_bytes());
            v.extend_from_slice(&0u64.to_le_bytes());
            v.extend_from_slice(body);
            v
        };
        let grup = |label: &[u8; 4], gtype: u32, body: &[u8]| -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(b"GRUP");
            v.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
            v.extend_from_slice(label);
            v.extend_from_slice(&gtype.to_le_bytes());
            v.extend_from_slice(&0u64.to_le_bytes());
            v.extend_from_slice(body);
            v
        };

        let mut data_primm = [0u8; 24];
        data_primm[0..4].copy_from_slice(&(-56752.0f32).to_le_bytes());
        data_primm[4..8].copy_from_slice(&(-52992.0f32).to_le_bytes());
        data_primm[8..12].copy_from_slice(&(5824.0f32).to_le_bytes());
        data_primm[20..24].copy_from_slice(&(1.25f32).to_le_bytes());

        let refr_marker = rec(
            b"REFR",
            0x000C_DF46,
            &[
                sub(b"EDID", b"PrimmMapMarker\0"),
                sub(b"NAME", &FORM_ID_MAP_MARKER_BASE.to_le_bytes()),
                sub(b"XMRK", &[]),
                sub(b"FNAM", &[MAP_MARKER_FLAG_VISIBLE | MAP_MARKER_FLAG_CAN_TRAVEL_TO]),
                sub(b"FULL", "普里姆\0".as_bytes()),
                sub(b"TNAM", &1u16.to_le_bytes()),
                sub(b"DATA", &data_primm),
            ]
            .concat(),
        );
        let persist_cell = rec(b"CELL", 0x000D_A727, &sub(b"DATA", &[0u8]));
        let persist_g8 = grup(&0x000D_A727u32.to_le_bytes(), 8, &refr_marker);
        let persist_g6 = grup(&0x000D_A727u32.to_le_bytes(), 6, &persist_g8);
        let wrld = rec(
            b"WRLD",
            0x000D_A726,
            &[sub(b"EDID", b"WastelandNV\0"), sub(b"FULL", b"Mojave Wasteland\0")].concat(),
        );
        let wrld_children = grup(&0x000D_A726u32.to_le_bytes(), 1, &[persist_cell, persist_g6].concat());
        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        esm.extend_from_slice(&grup(b"WRLD", 0, &[wrld, wrld_children].concat()));

        let path = dir.join("p4_markers.esm");
        std::fs::write(&path, &esm).unwrap();
        let idx = EsmIndex::open_at_path(&path).unwrap();
        assert_eq!(idx.map_markers.len(), 1);
        let m = &idx.map_markers[0];
        assert_eq!(m.form_id, 0x000C_DF46);
        assert_eq!(m.edid, "PrimmMapMarker");
        assert_eq!(m.full_name, "普里姆");
        assert_eq!(m.world_edid, "WastelandNV");
        assert_eq!(m.marker_type, 1);
        assert!(m.is_initially_visible());
        assert!(m.can_initially_travel());
        assert_eq!(m.grid(), (-14, -13));
        assert!(idx.persistent_positions.contains_key(&0x000C_DF46));
        let _ = std::fs::remove_dir_all(&dir);

        // Verify real EN & ZH Mojave Wasteland MapMarkers if local ESMs exist
        let real_en = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm",
        );
        if real_en.is_file() {
            let esm_en = EsmIndex::open_at_path(real_en).unwrap();
            let mojave: Vec<_> = esm_en.map_markers_in_world("WastelandNV").collect();
            assert!(
                mojave.len() >= 150,
                "Expected >= 150 Mojave map markers, got {}",
                mojave.len()
            );
            assert!(esm_en.find_map_marker_by_edid_or_name("Goodsprings").is_some());
            assert!(esm_en.find_map_marker_by_edid_or_name("PrimmMapMarker").is_some());
            assert!(esm_en.find_map_marker_by_edid_or_name("MojaveOutpostMapMarker").is_some());
            assert!(esm_en.find_map_marker_by_edid_or_name("NiptonMapMarker").is_some());
            assert!(esm_en.find_map_marker_by_edid_or_name("NovacMapMarker").is_some());
        }
        let real_zh = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/gles/zh-hans/FalloutNV.esm",
        );
        if real_zh.is_file() {
            let esm_zh = EsmIndex::open_at_path(real_zh).unwrap();
            let mojave_zh: Vec<_> = esm_zh.map_markers_in_world("WastelandNV").collect();
            assert!(mojave_zh.len() >= 150);
            let primm = esm_zh.find_map_marker_by_edid_or_name("PrimmMapMarker").unwrap();
            assert!(!primm.full_name.is_ascii(), "Expected localized ZH name for Primm, got '{}'", primm.full_name);
            let novac = esm_zh.find_map_marker_by_edid_or_name("NovacMapMarker").unwrap();
            assert!(!novac.full_name.is_ascii(), "Expected localized ZH name for Novac, got '{}'", novac.full_name);
        }
    }

    #[test]
    fn stage2_weapon_mods_amef_ammo_armor_scri_and_fact_xnam_parse() {
        let dir = std::env::temp_dir().join("openbryo_stage2_esm_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sub = |sig: &[u8; 4], data: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(6 + data.len());
            v.extend_from_slice(sig);
            v.extend_from_slice(&(data.len() as u16).to_le_bytes());
            v.extend_from_slice(data);
            v
        };
        let rec = |sig: &[u8; 4], fid: u32, body: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(24 + body.len());
            v.extend_from_slice(sig);
            v.extend_from_slice(&(body.len() as u32).to_le_bytes());
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&fid.to_le_bytes());
            v.extend_from_slice(&0u64.to_le_bytes());
            v.extend_from_slice(body);
            v
        };
        let grup = |label: &[u8; 4], body: &[u8]| -> Vec<u8> {
            let mut v = Vec::with_capacity(24 + body.len());
            v.extend_from_slice(b"GRUP");
            v.extend_from_slice(&((24 + body.len()) as u32).to_le_bytes());
            v.extend_from_slice(label);
            v.extend_from_slice(&0u32.to_le_bytes());
            v.extend_from_slice(&0u64.to_le_bytes());
            v.extend_from_slice(body);
            v
        };

        let mut dnam = vec![0u8; 204];
        dnam[0..4].copy_from_slice(&5u32.to_le_bytes());
        dnam[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        dnam[140..144].copy_from_slice(&WEAP_MOD_INCREASE_CLIP.to_le_bytes());
        dnam[144..148].copy_from_slice(&WEAP_MOD_INCREASE_ZOOM.to_le_bytes());
        dnam[148..152].copy_from_slice(&WEAP_MOD_SILENCE.to_le_bytes());
        dnam[152..156].copy_from_slice(&3.0f32.to_le_bytes());
        dnam[156..160].copy_from_slice(&15.0f32.to_le_bytes());
        dnam[160..164].copy_from_slice(&0.0f32.to_le_bytes());

        let mut weap_data = [0u8; 15];
        weap_data[12..14].copy_from_slice(&18u16.to_le_bytes());
        weap_data[14] = 5;

        let weap = rec(
            b"WEAP",
            0x7001,
            &[
                sub(b"EDID", b"WeapTestRifle\0"),
                sub(b"FULL", b"Test Varmint Rifle\0"),
                sub(b"DATA", &weap_data),
                sub(b"DNAM", &dnam),
                sub(b"WMI1", &0x7101u32.to_le_bytes()),
                sub(b"WMI2", &0x7102u32.to_le_bytes()),
                sub(b"WMI3", &0x7103u32.to_le_bytes()),
            ]
            .concat(),
        );

        let mut amef_data = [0u8; 12];
        amef_data[0..4].copy_from_slice(&2u32.to_le_bytes()); // DTMod
        amef_data[4..8].copy_from_slice(&2u32.to_le_bytes()); // Subtract
        amef_data[8..12].copy_from_slice(&15.0f32.to_le_bytes());
        let amef = rec(
            b"AMEF",
            0x7201,
            &[
                sub(b"EDID", b"AmmoEffectTestAP\0"),
                sub(b"FULL", b"DT Reduction\0"),
                sub(b"DATA", &amef_data),
            ]
            .concat(),
        );

        let mut ammo_data = [0u8; 13];
        ammo_data[0..4].copy_from_slice(&1.0f32.to_le_bytes());
        ammo_data[8..12].copy_from_slice(&4i32.to_le_bytes());
        ammo_data[12] = 24;
        let mut ammo_dat2 = [0u8; 20];
        ammo_dat2[0..4].copy_from_slice(&1u32.to_le_bytes());
        ammo_dat2[8..12].copy_from_slice(&0.026f32.to_le_bytes());
        let ammo = rec(
            b"AMMO",
            0x7301,
            &[
                sub(b"EDID", b"Ammo556APTest\0"),
                sub(b"FULL", b"5.56mm, AP\0"),
                sub(b"ONAM", b"5.56mm AP\0"),
                sub(b"QNAM", b"AP\0"),
                sub(b"DATA", &ammo_data),
                sub(b"DAT2", &ammo_dat2),
                sub(b"RCIL", &0x7201u32.to_le_bytes()),
            ]
            .concat(),
        );

        let armo = rec(
            b"ARMO",
            0x7401,
            &[
                sub(b"EDID", b"ArmorPowderTest\0"),
                sub(b"FULL", b"Powder Guard Armor\0"),
                sub(b"SCRI", &0x7501u32.to_le_bytes()),
            ]
            .concat(),
        );

        let mut xnam = [0u8; 12];
        xnam[0..4].copy_from_slice(&0x7602u32.to_le_bytes());
        xnam[4..8].copy_from_slice(&(-50i32).to_le_bytes());
        xnam[8..12].copy_from_slice(&1u32.to_le_bytes()); // Enemy
        let fact = rec(
            b"FACT",
            0x7601,
            &[
                sub(b"EDID", b"PowderTestFaction\0"),
                sub(b"FULL", b"Powder Gangers\0"),
                sub(b"DATA", &0x0101u32.to_le_bytes()),
                sub(b"XNAM", &xnam),
            ]
            .concat(),
        );

        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        esm.extend_from_slice(&grup(b"WEAP", &weap));
        esm.extend_from_slice(&grup(b"AMEF", &amef));
        esm.extend_from_slice(&grup(b"AMMO", &ammo));
        esm.extend_from_slice(&grup(b"ARMO", &armo));
        esm.extend_from_slice(&grup(b"FACT", &fact));

        let path = dir.join("stage2_synth.esm");
        std::fs::write(&path, &esm).unwrap();
        let idx = EsmIndex::open_at_path(&path).unwrap();

        let w = &idx.weapons[&0x7001];
        assert_eq!(w.mod_ids, [Some(0x7101), Some(0x7102), Some(0x7103)]);
        assert_eq!(w.mod_effects[0], (WEAP_MOD_INCREASE_CLIP, 3.0));
        assert_eq!(w.mod_effects[1], (WEAP_MOD_INCREASE_ZOOM, 15.0));
        assert_eq!(w.mod_effects[2], (WEAP_MOD_SILENCE, 0.0));

        let ae = &idx.ammo_effects[&0x7201];
        assert_eq!(ae.type_code, 2);
        assert_eq!(ae.operation, 2);
        assert!((ae.value - 15.0).abs() < 1e-4);

        let am = &idx.ammos[&0x7301];
        assert_eq!(am.short_name, "5.56mm AP");
        assert_eq!(am.abbr, "AP");
        assert!((am.weight - 0.026).abs() < 1e-5);
        assert_eq!(am.ammo_effect_ids, vec![0x7201]);
        assert!((idx.item_weight(0x7301) - 0.0).abs() < 1e-6);
        assert!((idx.item_weight_for_mode(0x7301, true) - 0.026).abs() < 1e-5);

        assert_eq!(idx.armors[&0x7401].script_id, Some(0x7501));
        let fr = &idx.faction_records[&0x7601];
        assert_eq!(fr.full_name, "Powder Gangers");
        assert_eq!(fr.reactions.len(), 1);
        assert_eq!(fr.reactions[0].faction_id, 0x7602);
        assert_eq!(fr.reactions[0].group_combat_reaction, 1);

        let _ = std::fs::remove_dir_all(&dir);

        // Verify exact binary offsets on real FalloutNV.esm if installed locally
        let real_en = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm",
        );
        if real_en.is_file() {
            let esm_en = EsmIndex::open_at_path(real_en).unwrap();
            let pistol = esm_en.find_weapon_by_edid("WeapNV9mmPistol").unwrap();
            assert!(pistol.mod_ids[0].is_some());
            assert_eq!(pistol.mod_effects[0].0, WEAP_MOD_INCREASE_CLIP);
            assert!((pistol.mod_effects[0].1 - 7.0).abs() < 1e-3);

            let varmint = esm_en.find_weapon_by_edid("WeapNVVarmintRifle").unwrap();
            assert!(varmint.mod_ids[0].is_some() && varmint.mod_ids[1].is_some() && varmint.mod_ids[2].is_some());
            assert_eq!(varmint.mod_effects[0], (WEAP_MOD_INCREASE_CLIP, 3.0));
            assert_eq!(varmint.mod_effects[1], (WEAP_MOD_INCREASE_ZOOM, 15.0));
            assert_eq!(varmint.mod_effects[2].0, WEAP_MOD_SILENCE);

            assert!(esm_en.ammo_effects.len() >= 45);
            let ap = esm_en.find_ammo_by_edid("Ammo556mmArmorPiercing").unwrap();
            assert_eq!(ap.abbr, "AP");
            assert!(ap.weight > 0.01);
            assert!(ap.ammo_effect_ids.len() >= 2);

            let pg_armor = esm_en.find_armor_by_edid("ArmorNVPGGuardArmor").unwrap();
            assert!(pg_armor.script_id.is_some());

            let ncr_fid = esm_en.find_faction_by_edid("NCRFactionNV").unwrap();
            let pg_fid = esm_en.find_faction_by_edid("PowderGangerFactionNV").unwrap();
            let pg_rec = &esm_en.faction_records[&pg_fid];
            assert!(
                pg_rec
                    .reactions
                    .iter()
                    .any(|r| r.faction_id == ncr_fid && r.group_combat_reaction == 1),
                "Expected PowderGangerFactionNV XNAM Enemy reaction toward NCRFactionNV"
            );

            // Engine Stage 3: CELL::XCMO and PROJ proximity/timer classification
            assert!(esm_en.cell_music_type_by_edid("Vault3a").is_some());
            assert!(esm_en.cell_music_type_by_edid("GSDocMitchellHouse").is_some());
            let mine_proj = esm_en
                .projectiles
                .values()
                .find(|p| p.edid.eq_ignore_ascii_case("MineFragProjectile"))
                .expect("MineFragProjectile");
            assert!(mine_proj.is_proximity_mine());
            assert!(mine_proj.explosion_proximity >= 50.0);
            let dyn_proj = esm_en
                .projectiles
                .values()
                .find(|p| p.edid.eq_ignore_ascii_case("NVDynamiteFragProjectile"))
                .expect("NVDynamiteFragProjectile");
            assert!(!dyn_proj.is_proximity_mine());
            assert!(dyn_proj.explosion_timer >= 2.0);
        }
    }

    #[test]
    fn parse_cell_meta_reads_xcmo_and_proj_reads_prox_timer() {
        let mut cell_body = Vec::new();
        cell_body.extend_from_slice(&sub(b"EDID", b"TestVault\0"));
        cell_body.extend_from_slice(&sub(b"DATA", &[0x01]));
        cell_body.extend_from_slice(&sub(b"XCMO", &0x0009_0907u32.to_le_bytes()));
        let cm = parse_cell_meta(0x5555, None, &cell_body);
        assert_eq!(cm.music_type_id, Some(0x0009_0907));

        let mut data = vec![0u8; 64];
        data[0..2].copy_from_slice(&0x0066u16.to_le_bytes());
        data[2..4].copy_from_slice(&2u16.to_le_bytes());
        data[8..12].copy_from_slice(&300.0f32.to_le_bytes());
        data[12..16].copy_from_slice(&1000.0f32.to_le_bytes());
        data[28..32].copy_from_slice(&100.0f32.to_le_bytes());
        data[32..36].copy_from_slice(&3.0f32.to_le_bytes());
        data[36..40].copy_from_slice(&0x7777u32.to_le_bytes());
        let mut pbody = Vec::new();
        pbody.extend_from_slice(&sub(b"EDID", b"TestMine\0"));
        pbody.extend_from_slice(&sub(b"DATA", &data));
        let mut map = HashMap::new();
        parse_projs_buf(&rec(b"PROJ", 0, 0x8888, &pbody), &mut map).unwrap();
        let pr = &map[&0x8888];
        assert!(pr.is_proximity_mine());
        assert!((pr.explosion_proximity - 100.0).abs() < 1e-3);
        assert!((pr.explosion_timer - 3.0).abs() < 1e-3);
    }

    #[test]
    fn parse_csno_ccrd_cdck_cmny_synthetic_and_real_esm() {
        let mut csno_data = vec![0u8; 56];
        csno_data[0..4].copy_from_slice(&0.35f32.to_le_bytes());
        csno_data[4..8].copy_from_slice(&1.5f32.to_le_bytes());
        for i in 0..7 {
            csno_data[8 + i * 4..12 + i * 4].copy_from_slice(&2u32.to_le_bytes());
        }
        csno_data[36..40].copy_from_slice(&4u32.to_le_bytes());
        csno_data[40..44].copy_from_slice(&10_000u32.to_le_bytes());
        csno_data[44..48].copy_from_slice(&0x0014_4C3Bu32.to_le_bytes());
        csno_data[48..52].copy_from_slice(&0x0014_5F88u32.to_le_bytes());
        csno_data[52..56].copy_from_slice(&1u32.to_le_bytes());
        let mut csno_body = Vec::new();
        csno_body.extend_from_slice(&sub(b"EDID", b"TestCasino\0"));
        csno_body.extend_from_slice(&sub(b"FULL", "测试娱乐场\0".as_bytes()));
        csno_body.extend_from_slice(&sub(b"DATA", &csno_data));
        let mut csno_map = HashMap::new();
        parse_csnos_buf(&rec(b"CSNO", 0, 0x0014_4C3F, &csno_body), &mut csno_map).unwrap();
        let c = &csno_map[&0x0014_4C3F];
        assert_eq!(c.full_name, "测试娱乐场");
        assert!((c.decks_shuffle_percent - 0.35).abs() < 1e-4);
        assert!((c.blackjack_payout_ratio - 1.5).abs() < 1e-4);
        assert_eq!(c.number_of_decks, 4);
        assert_eq!(c.max_winnings, 10_000);
        assert_eq!(c.chip_form_id, Some(0x0014_4C3B));
        assert!(c.dealer_stays_on_soft_17());
        assert_eq!(c.winnings_level(0), 0);
        assert_eq!(c.winnings_level(2_500), 1);
        assert_eq!(c.winnings_level(5_000), 2);
        assert_eq!(c.winnings_level(7_500), 3);
        assert_eq!(c.winnings_level(10_000), 4);

        let mut ccrd_body = Vec::new();
        ccrd_body.extend_from_slice(&sub(b"EDID", b"CardSpadesKing\0"));
        ccrd_body.extend_from_slice(&sub(b"FULL", b"King of Spades\0"));
        ccrd_body.extend_from_slice(&sub(b"INTV", &2u32.to_le_bytes()));
        ccrd_body.extend_from_slice(&sub(b"INTV", &14u32.to_le_bytes()));
        ccrd_body.extend_from_slice(&sub(b"DATA", &2u32.to_le_bytes()));
        let mut ccrd_map = HashMap::new();
        parse_ccrds_buf(&rec(b"CCRD", 0, 0x0016_6F60, &ccrd_body), &mut ccrd_map).unwrap();
        let card = &ccrd_map[&0x0016_6F60];
        assert_eq!((card.suit, card.value, card.cap_value), (2, 14, 2));

        let mut cdck_body = Vec::new();
        cdck_body.extend_from_slice(&sub(b"EDID", b"DeckTest\0"));
        cdck_body.extend_from_slice(&sub(b"FULL", b"Test Deck\0"));
        cdck_body.extend_from_slice(&sub(b"CARD", &0x0016_6F60u32.to_le_bytes()));
        cdck_body.extend_from_slice(&sub(b"DATA", &1u32.to_le_bytes()));
        let mut cdck_map = HashMap::new();
        parse_cdcks_buf(&rec(b"CDCK", 0, 0x0015_D7A2, &cdck_body), &mut cdck_map).unwrap();
        assert_eq!(cdck_map[&0x0015_D7A2].card_ids, vec![0x0016_6F60]);

        let mut cmny_body = Vec::new();
        cmny_body.extend_from_slice(&sub(b"EDID", b"MoneyNCR100\0"));
        cmny_body.extend_from_slice(&sub(b"FULL", b"$100 NCR\0"));
        cmny_body.extend_from_slice(&sub(b"DATA", &40u32.to_le_bytes()));
        let mut cmny_map = HashMap::new();
        parse_cmnys_buf(&rec(b"CMNY", 0, 0x0017_6AC9, &cmny_body), &mut cmny_map).unwrap();
        assert_eq!(cmny_map[&0x0017_6AC9].cap_value, 40);

        let zh_esm = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/gles/zh-hans/FalloutNV.esm",
        );
        if zh_esm.is_file() {
            let idx = EsmIndex::open(zh_esm).expect("open ZH FalloutNV.esm");
            assert_eq!(idx.casinos.len(), 5);
            assert_eq!(idx.caravan_cards.len(), 270);
            assert_eq!(idx.caravan_decks.len(), 13);
            assert_eq!(idx.currencies.len(), 6);
            let tops = idx.find_casino_by_edid("TheTopsCasinoData").expect("Tops");
            assert_eq!(tops.max_winnings, 10_000);
            let ringo = idx.find_caravan_deck_by_edid("CaravanDeckRingo").expect("Ringo deck");
            assert_eq!(ringo.card_ids.len(), 30);
        }
    }

    #[test]
    fn wrld_metadata_subrecords_inheritance_and_onam_projection() {
        let mut parent_body = Vec::new();
        parent_body.extend_from_slice(&sub(b"EDID", b"Tamriel\0"));
        parent_body.extend_from_slice(&sub(b"FULL", b"Tamriel\0"));
        parent_body.extend_from_slice(&sub(b"CNAM", &0x0008_0001u32.to_le_bytes()));
        parent_body.extend_from_slice(&sub(b"INAM", &0x0008_0002u32.to_le_bytes()));
        parent_body.extend_from_slice(&sub(b"NAM2", &0x0008_0003u32.to_le_bytes()));
        parent_body.extend_from_slice(&sub(b"ZNAM", &0x0008_0004u32.to_le_bytes()));
        parent_body.extend_from_slice(&sub(b"DATA", &[WORLD_DATA_NEEDS_WATER_ADJUSTMENT]));
        let mut nam0 = Vec::new();
        nam0.extend_from_slice(&(-100_000.0f32).to_le_bytes());
        nam0.extend_from_slice(&(-80_000.0f32).to_le_bytes());
        parent_body.extend_from_slice(&sub(b"NAM0", &nam0));
        let mut nam9 = Vec::new();
        nam9.extend_from_slice(&100_000.0f32.to_le_bytes());
        nam9.extend_from_slice(&120_000.0f32.to_le_bytes());
        parent_body.extend_from_slice(&sub(b"NAM9", &nam9));

        let make_ext_cell = |fid: u32, gx: i32, gy: i32, has_refr: bool| -> Vec<u8> {
            let mut cb = Vec::new();
            let mut xclc = Vec::new();
            xclc.extend_from_slice(&gx.to_le_bytes());
            xclc.extend_from_slice(&gy.to_le_bytes());
            xclc.extend_from_slice(&0u32.to_le_bytes());
            cb.extend_from_slice(&sub(b"XCLC", &xclc));
            let mut out = rec(b"CELL", 0, fid, &cb);
            if has_refr {
                let r = rec(b"REFR", 0, fid + 0x1000, &sub(b"NAME", &0x0001u32.to_le_bytes()));
                out.extend_from_slice(&grup(&fid.to_le_bytes(), 6, &grup(&fid.to_le_bytes(), 9, &r)));
            }
            out
        };
        let parent_children = grup(
            &0x0001_0000u32.to_le_bytes(),
            1,
            &grup(
                &[0, 0, 0, 0],
                4,
                &[make_ext_cell(0x0001_0100, 0, 0, true), make_ext_cell(0x0001_0101, 1, 0, true)].concat(),
            ),
        );

        let mut child_body = Vec::new();
        child_body.extend_from_slice(&sub(b"EDID", b"ImperialCity\0"));
        child_body.extend_from_slice(&sub(b"FULL", b"Imperial City\0"));
        child_body.extend_from_slice(&sub(b"WNAM", &0x0001_0000u32.to_le_bytes()));
        let pnam = WORLD_PNAM_USE_LOD | WORLD_PNAM_USE_MAP | WORLD_PNAM_USE_CLIMATE | WORLD_PNAM_USE_IMAGE_SPACE;
        child_body.extend_from_slice(&sub(b"PNAM", &pnam.to_le_bytes()));
        child_body.extend_from_slice(&sub(b"CNAM", &0x0009_9999u32.to_le_bytes())); // overridden by PNAM
        child_body.extend_from_slice(&sub(b"DATA", &[WORLD_DATA_SMALL_WORLD | WORLD_DATA_CANT_FAST_TRAVEL]));
        let mut onam = Vec::new();
        onam.extend_from_slice(&0.5f32.to_le_bytes());
        onam.extend_from_slice(&(-16_000.0f32).to_le_bytes());
        onam.extend_from_slice(&103_000.0f32.to_le_bytes());
        child_body.extend_from_slice(&sub(b"ONAM", &onam));
        let child_children = grup(
            &0x0002_0000u32.to_le_bytes(),
            1,
            &grup(&[0, 0, 0, 0], 4, &make_ext_cell(0x0002_0100, 0, 0, true)),
        );

        let test_body = [sub(b"EDID", b"TestMap99\0"), sub(b"FULL", b"Test\0")].concat();
        let test_children = grup(
            &0x0003_0000u32.to_le_bytes(),
            1,
            &grup(&[0, 0, 0, 0], 4, &make_ext_cell(0x0003_0100, 0, 0, true)),
        );
        let empty_body = [sub(b"EDID", b"EmptyWorld\0"), sub(b"FULL", b"Empty\0")].concat();
        let empty_children = grup(
            &0x0004_0000u32.to_le_bytes(),
            1,
            &grup(&[0, 0, 0, 0], 4, &make_ext_cell(0x0004_0100, 0, 0, false)),
        );

        let mut esm = rec(b"TES4", 0, 0, &[]);
        let wrld_contents = [
            rec(b"WRLD", 0, 0x0001_0000, &parent_body),
            parent_children,
            rec(b"WRLD", 0, 0x0002_0000, &child_body),
            child_children,
            rec(b"WRLD", 0, 0x0003_0000, &test_body),
            test_children,
            rec(b"WRLD", 0, 0x0004_0000, &empty_body),
            empty_children,
        ]
        .concat();
        esm.extend_from_slice(&grup(b"WRLD", 0, &wrld_contents));

        let path = std::env::temp_dir().join(format!("openbryo_wrld_meta_{}.esm", std::process::id()));
        std::fs::write(&path, &esm).unwrap();
        let idx = EsmIndex::open(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(idx.default_world().unwrap().edid, "Tamriel");
        let playable: Vec<&str> = idx.playable_worlds().iter().map(|w| w.edid.as_str()).collect();
        assert_eq!(playable, vec!["Tamriel", "ImperialCity"]);

        let parent = idx.find_world("Tamriel").unwrap();
        let child = idx.find_world("ImperialCity").unwrap();
        assert_eq!(parent.object_bounds_min, Some([-100_000.0, -80_000.0]));
        assert_eq!(parent.object_bounds_max, Some([100_000.0, 120_000.0]));
        assert!(parent.can_fast_travel());
        assert!(!child.can_fast_travel());
        assert_eq!(child.parent_world_id, Some(parent.form_id));
        assert_eq!(idx.resolve_world_climate(child), Some(0x0008_0001));
        assert_eq!(idx.resolve_world_image_space(child), Some(0x0008_0002));
        assert_eq!(idx.resolve_world_water(child), Some(0x0008_0003));
        assert_eq!(idx.resolve_world_music(child), Some(0x0008_0004));
        assert_eq!(idx.resolve_world_lod_source(child).form_id, parent.form_id);
        assert_eq!(idx.world_for_cell_id(0x0002_0100).unwrap().form_id, child.form_id);
        let (map_w, pxy) = idx.project_world_pos_to_map_parent(child, [400.0, -200.0]);
        assert_eq!(map_w.form_id, parent.form_id);
        assert!((pxy[0] - (-15_800.0)).abs() < 0.01);
        assert!((pxy[1] - 102_900.0).abs() < 0.01);

        let fnv_esm = std::path::Path::new(
            "/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm",
        );
        if fnv_esm.is_file() {
            let fnv = EsmIndex::open(fnv_esm).unwrap();
            assert_eq!(fnv.worlds.len(), 14);
            assert_eq!(fnv.default_world().unwrap().edid, "WastelandNV");
            assert_eq!(fnv.playable_worlds().len(), 10);
            let strip = fnv.find_world("TheStripWorldNew").unwrap();
            assert_eq!(strip.parent_world_id, Some(0x000D_A726));
            assert_eq!(strip.parent_use_flags, 0x0004);
            assert!((strip.parent_map_scale - 1.0).abs() < 0.001);
            assert!((strip.parent_map_offset[0] - (-20_500.0)).abs() < 0.5);
            assert!(!fnv.find_world("GamorrahWorld").unwrap().can_fast_travel());
            assert!(!fnv.find_world("TheFortWorld").unwrap().can_fast_travel());
            assert!(!fnv.find_world("Lucky38World").unwrap().can_fast_travel());
            assert!(fnv.find_world("BoulderCityWorld").unwrap().can_fast_travel());
            assert!(!fnv.find_world("TestMap01").unwrap().is_playable_worldspace());
            assert!(!fnv.find_world("WastelandNVmini").unwrap().is_playable_worldspace());
        }
    }

    #[test]
    fn xesp_chain_resolution_cycles_and_respawn_flags() {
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
        // Chain: root(1) [disabled] <- mid(2, opposite=true) <- leaf(3, opposite=false)
        esm.initially_disabled_refs.insert(1);
        esm.enable_parents.insert(2, (1, true));
        esm.enable_parents.insert(3, (2, false));
        // Cycle: 10 -> 11 -> 10, plus tail 12 -> 10; self-loop: 20 -> 20
        esm.enable_parents.insert(10, (11, false));
        esm.enable_parents.insert(11, (10, false));
        esm.enable_parents.insert(12, (10, false));
        esm.enable_parents.insert(20, (20, false));

        assert!(!esm.is_ref_initially_enabled(1));
        assert!(esm.is_ref_initially_enabled(2));
        assert!(esm.is_ref_initially_enabled(3));

        let mut enabled = HashSet::new();
        let disabled = HashSet::new();
        enabled.insert(1);
        assert!(esm.is_ref_enabled_with_overrides(1, &enabled, &disabled));
        assert!(!esm.is_ref_enabled_with_overrides(2, &enabled, &disabled));
        assert!(!esm.is_ref_enabled_with_overrides(3, &enabled, &disabled));

        // Cycle termination check (must never infinite-loop)
        let _ = esm.is_ref_initially_enabled(10);
        let _ = esm.is_ref_initially_enabled(12);
        let _ = esm.is_ref_initially_enabled(20);

        let stats = esm.analyze_xesp_chains();
        assert_eq!(stats.total_links, 6);
        assert_eq!(stats.opposite_links, 1);
        assert_eq!(stats.initially_disabled_count, 1);
        assert_eq!(stats.cycle_count, 2); // {10,11} (even with tail 12) + {20}

        // Parse CONT DATA respawn flag 0x02 & ACHR XESP opposite flag 0x01
        let mut cont_body = Vec::new();
        cont_body.extend_from_slice(&sub(b"EDID", b"RespCrate\0"));
        cont_body.extend_from_slice(&sub(b"DATA", &[CONT_FLAG_RESPAWN, 0, 0, 0, 0]));
        let mut cont_rec = Vec::new();
        cont_rec.extend_from_slice(b"CONT");
        cont_rec.extend_from_slice(&(cont_body.len() as u32).to_le_bytes());
        cont_rec.extend_from_slice(&0u32.to_le_bytes());
        cont_rec.extend_from_slice(&0x0050_0001u32.to_le_bytes());
        cont_rec.extend_from_slice(&[0u8; 8]);
        cont_rec.extend_from_slice(&cont_body);
        let mut conts = HashMap::new();
        parse_containers_buf(&cont_rec, &mut conts).unwrap();
        assert!(conts[&0x0050_0001].respawns());

        let mut achr_body = Vec::new();
        achr_body.extend_from_slice(&sub(b"NAME", &0x0000_0007u32.to_le_bytes()));
        achr_body.extend_from_slice(&sub(b"DATA", &[0u8; 24]));
        achr_body.extend_from_slice(&sub(b"XESP", &[0x01, 0x00, 0x00, 0x00, 0x03, 0, 0, 0]));
        let actor = parse_actor_ref(0x0050_0002, false, true, &achr_body, None).unwrap();
        assert!(actor.initially_disabled);
        assert_eq!(actor.enable_parent_id, Some(1));
        assert!(actor.xesp_opposite());
        assert!(actor.xesp_pop_in());
    }
}
