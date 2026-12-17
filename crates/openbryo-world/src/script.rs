//! Clean-room Gamebryo `SCPT` / `QUST` / `INFO` compiled `SCDA` bytecode virtual machine.
//!
//! Interprets authentic Fallout: New Vegas compiled `SCDA` instruction streams and RPN
//! expressions deterministically and panic-free across 130+ verified FNV opcodes, mutating
//! `RpgState` (globals, quests, stages + stage result scripts, objectives, inventory, caps,
//! HP, XP, locks, enable/disable refs, notes, faction reputation, local & cross-quest script
//! variables) and emitting structured side effects for `ScriptDirector` & `openbryo-app`
//! (`ShowMessage`, `GetButtonPressed`, `AddScriptPackage`/`evp`, `Say`/`SayTo`/`StartConversation`,
//! `AddReputation`/`RemoveReputation`, `ShowBarterMenu`, `PlaySound`, `PlayIdle`, `MoveTo`).

use openbryo_formats::esm::{CompiledScript, EsmIndex, ScriptRecord};

use crate::rpg::{QuestProgress, RpgState, Skill};

pub const PLAYER_REF_ID: u32 = 0x0000_0014;
pub const CAPS_FORM_ID: u32 = 0x0000_000F;

// Control-flow opcodes
const OP_BEGIN: u16 = 0x0010;
const OP_END: u16 = 0x0011;
const OP_SET: u16 = 0x0015;
const OP_IF: u16 = 0x0016;
const OP_ELSE: u16 = 0x0017;
const OP_ELSEIF: u16 = 0x0018;
const OP_ENDIF: u16 = 0x0019;
const OP_REF: u16 = 0x001C;
const OP_SCRIPT_NAME: u16 = 0x001D;
const OP_RETURN: u16 = 0x001E;
const OP_SCRIPT_EFFECT_FINISH: u16 = 0x001F;

// Verified Fallout: New Vegas `Begin <block>` type IDs (confirmed against `FalloutNV.esm`)
pub const BLOCK_GAME_MODE: u16 = 0x0000;
pub const BLOCK_MENU_MODE: u16 = 0x0001;
pub const BLOCK_ON_ACTIVATE: u16 = 0x0002;
pub const BLOCK_ON_ADD: u16 = 0x0003;
pub const BLOCK_ON_EQUIP: u16 = 0x0004;
pub const BLOCK_ON_UNEQUIP: u16 = 0x0005;
pub const BLOCK_ON_DROP: u16 = 0x0006;
pub const BLOCK_SAY_TO_DONE: u16 = 0x0007;
pub const BLOCK_ON_HIT: u16 = 0x0008;
pub const BLOCK_ON_HIT_WITH: u16 = 0x0009;
pub const BLOCK_ON_DEATH: u16 = 0x000A;
pub const BLOCK_ON_COMBAT_END: u16 = 0x000C;
pub const BLOCK_ON_PACKAGE_START: u16 = 0x000F;
pub const BLOCK_ON_PACKAGE_END: u16 = 0x0010;
pub const BLOCK_SCRIPT_EFFECT_START: u16 = 0x0011;
pub const BLOCK_SCRIPT_EFFECT_FINISH: u16 = 0x0012;
pub const BLOCK_SCRIPT_EFFECT_UPDATE: u16 = 0x0013;
pub const BLOCK_ON_PACKAGE_CHANGE: u16 = 0x0014;
pub const BLOCK_ON_LOAD: u16 = 0x0015;
pub const BLOCK_ON_MAGIC_EFFECT_HIT: u16 = 0x0016;
pub const BLOCK_ON_TRIGGER: u16 = 0x0018;
pub const BLOCK_ON_START_COMBAT: u16 = 0x0019;
pub const BLOCK_ON_TRIGGER_ENTER: u16 = 0x001A;
pub const BLOCK_ON_TRIGGER_LEAVE: u16 = 0x001B;
pub const BLOCK_ON_ACTOR_EQUIP: u16 = 0x001C;
pub const BLOCK_ON_RESET: u16 = 0x001E;
pub const BLOCK_ON_OPEN: u16 = 0x001F;
pub const BLOCK_ON_CLOSE: u16 = 0x0020;
pub const BLOCK_ON_GRAB: u16 = 0x0021;
pub const BLOCK_ON_RELEASE: u16 = 0x0022;
pub const BLOCK_ON_DESTRUCTION_STAGE_CHANGE: u16 = 0x0023;
pub const BLOCK_ON_FIRE: u16 = 0x0024;

// Verified Fallout: New Vegas built-in function opcodes (130+ opcodes verified against `FalloutNV.esm`)
pub const FN_GET_DISTANCE: u16 = 0x1001;
pub const FN_ADD_ITEM: u16 = 0x1002;
pub const FN_SET_ESSENTIAL: u16 = 0x1003;
pub const FN_GET_LOCKED: u16 = 0x1005;
pub const FN_GET_POS: u16 = 0x1006;
pub const FN_SET_POS: u16 = 0x1007;
pub const FN_GET_ANGLE: u16 = 0x1008;
pub const FN_SET_ANGLE: u16 = 0x1009;
pub const FN_GET_SECONDS_PASSED: u16 = 0x100C;
pub const FN_ACTIVATE: u16 = 0x100D;
pub const FN_GET_ACTOR_VALUE: u16 = 0x100E;
pub const FN_SET_ACTOR_VALUE: u16 = 0x100F;
pub const FN_MOD_ACTOR_VALUE: u16 = 0x1010;
pub const FN_GET_CURRENT_TIME: u16 = 0x1012;
pub const FN_PLAY_GROUP: u16 = 0x1013;
pub const FN_START_COMBAT: u16 = 0x1016;
pub const FN_STOP_COMBAT: u16 = 0x1017;
pub const FN_GET_SCALE: u16 = 0x1018;
pub const FN_ADD_SPELL: u16 = 0x101C;
pub const FN_REMOVE_SPELL: u16 = 0x101D;
pub const FN_GET_BUTTON_PRESSED: u16 = 0x101F;
pub const FN_ENABLE: u16 = 0x1021;
pub const FN_DISABLE: u16 = 0x1022;
pub const FN_GET_DISABLED: u16 = 0x1023;
pub const FN_PLACE_AT_ME: u16 = 0x1025;
pub const FN_PLAY_SOUND: u16 = 0x1026;
pub const FN_GET_DEAD: u16 = 0x102E;
pub const FN_GET_ITEM_COUNT: u16 = 0x102F;
pub const FN_SAY: u16 = 0x1033;
pub const FN_SAY_TO: u16 = 0x1034;
pub const FN_START_QUEST: u16 = 0x1036;
pub const FN_STOP_QUEST: u16 = 0x1037;
pub const FN_GET_QUEST_RUNNING: u16 = 0x1038;
pub const FN_SET_STAGE: u16 = 0x1039;
pub const FN_GET_STAGE: u16 = 0x103A;
pub const FN_GET_STAGE_DONE: u16 = 0x103B;
pub const FN_GET_SHOULD_ATTACK: u16 = 0x1042;
pub const FN_GET_IN_CELL: u16 = 0x1043;
pub const FN_GET_IS_SEX: u16 = 0x1046;
pub const FN_GET_IN_FACTION: u16 = 0x1047;
pub const FN_GET_IS_ID: u16 = 0x1048;
pub const FN_GET_GLOBAL_VALUE: u16 = 0x104A;
pub const FN_GET_RANDOM_PERCENT: u16 = 0x104D;
pub const FN_GET_LEVEL: u16 = 0x1050;
pub const FN_REMOVE_ITEM: u16 = 0x1052;
pub const FN_GET_DEAD_COUNT: u16 = 0x1054;
pub const FN_START_CONVERSATION: u16 = 0x1056;
pub const FN_ADD_TOPIC: u16 = 0x1058;
pub const FN_SHOW_MESSAGE: u16 = 0x1059;
pub const FN_SET_ALERT: u16 = 0x105A;
pub const FN_GET_IS_ALERTED: u16 = 0x105B;
pub const FN_LOOK: u16 = 0x105C;
pub const FN_STOP_LOOK: u16 = 0x105D;
pub const FN_EVALUATE_PACKAGE: u16 = 0x105E;
pub const FN_ENABLE_PLAYER_CONTROLS: u16 = 0x1060;
pub const FN_DISABLE_PLAYER_CONTROLS: u16 = 0x1061;
pub const FN_GET_PLAYER_CONTROLS_DISABLED: u16 = 0x1062;
pub const FN_GET_HEADING_ANGLE: u16 = 0x1063;
pub const FN_IS_ACTION_REF: u16 = 0x1069;
pub const FN_GET_KNOCKED_STATE: u16 = 0x106B;
pub const FN_GET_WEAPON_ANIM_TYPE: u16 = 0x106C;
pub const FN_GET_CURRENT_AI_PACKAGE: u16 = 0x106E;
pub const FN_COMPLETE_QUEST: u16 = 0x1071;
pub const FN_LOCK: u16 = 0x1072;
pub const FN_UNLOCK: u16 = 0x1073;
pub const FN_SET_ENEMY: u16 = 0x1078;
pub const FN_SET_ALLY: u16 = 0x1079;
pub const FN_GET_IS_REFERENCE: u16 = 0x1088;
pub const FN_SET_FACTION_RANK: u16 = 0x1089;
pub const FN_KILL: u16 = 0x108B;
pub const FN_RESURRECT: u16 = 0x108C;
pub const FN_IS_TALKING: u16 = 0x108D;
pub const FN_GET_CURRENT_AI_PROCEDURE: u16 = 0x108F;
pub const FN_ADD_SCRIPT_PACKAGE: u16 = 0x1097;
pub const FN_REMOVE_SCRIPT_PACKAGE: u16 = 0x1098;
pub const FN_GET_OPEN_STATE: u16 = 0x109D;
pub const FN_MOVE_TO: u16 = 0x109E;
pub const FN_GET_SITTING: u16 = 0x109F;
pub const FN_GET_FURNITURE_MARKER_ID: u16 = 0x10A0;
pub const FN_GET_IS_CURRENT_PACKAGE: u16 = 0x10A1;
pub const FN_IS_CURRENT_FURNITURE_REF: u16 = 0x10A2;
pub const FN_REMOVE_ALL_ITEMS: u16 = 0x10AD;
pub const FN_SET_COMBAT_STYLE: u16 = 0x10B1;
pub const FN_PLAY_SOUND_3D: u16 = 0x10B2;
pub const FN_GET_EQUIPPED: u16 = 0x10B6;
pub const FN_SET_FACTION_REACTION: u16 = 0x10BA;
pub const FN_GET_DESTROYED: u16 = 0x10CB;
pub const FN_SET_DESTROYED: u16 = 0x10CC;
pub const FN_GET_ACTION_REF: u16 = 0x10CD;
pub const FN_GET_SELF: u16 = 0x10CE;
pub const FN_GET_CONTAINER: u16 = 0x10CF;
pub const FN_SHOW_RACE_MENU: u16 = 0x10DA;
pub const FN_SET_OPEN_STATE: u16 = 0x10DD;
pub const FN_GET_COMBAT_TARGET: u16 = 0x10E8;
pub const FN_SET_GHOST: u16 = 0x10EC;
pub const FN_EQUIP_ITEM: u16 = 0x10EE;
pub const FN_UNEQUIP_ITEM: u16 = 0x10EF;
pub const FN_SET_UNCONSCIOUS: u16 = 0x10F1;
pub const FN_GET_UNCONSCIOUS: u16 = 0x10F2;
pub const FN_SET_RESTRAINED: u16 = 0x10F3;
pub const FN_GET_RESTRAINED: u16 = 0x10F4;
pub const FN_FORCE_ACTOR_VALUE: u16 = 0x110E;
pub const FN_GET_BASE_ACTOR_VALUE: u16 = 0x1115;
pub const FN_SET_OWNERSHIP: u16 = 0x1117;
pub const FN_IS_IN_COMBAT: u16 = 0x1121;
pub const FN_GET_IN_WORLDSPACE: u16 = 0x1136;
pub const FN_GET_PC_MISC_STAT: u16 = 0x1138;
pub const FN_SET_SCALE: u16 = 0x113C;
pub const FN_RESET_3D_STATE: u16 = 0x1146;
pub const FN_ADD_ACHIEVEMENT: u16 = 0x114A;
pub const FN_RESET_HEALTH: u16 = 0x1150;
pub const FN_SET_ALL_REACHABLE: u16 = 0x1159;
pub const FN_SET_ALL_VISIBLE: u16 = 0x115A;
pub const FN_AUTOSAVE: u16 = 0x115E;
pub const FN_GET_LINKED_REF: u16 = 0x116B;
pub const FN_SHOW_BARTER_MENU: u16 = 0x1173;
pub const FN_ADD_PERK: u16 = 0x1176;
pub const FN_REWARD_XP: u16 = 0x1177;
pub const FN_SHOW_REPAIR_MENU: u16 = 0x117A;
pub const FN_ADD_NOTE: u16 = 0x117C;
pub const FN_REMOVE_NOTE: u16 = 0x117D;
pub const FN_GET_HAS_NOTE: u16 = 0x117E;
pub const FN_ADD_TO_FACTION: u16 = 0x117F;
pub const FN_REMOVE_FROM_FACTION: u16 = 0x1180;
pub const FN_DAMAGE_ACTOR_VALUE: u16 = 0x1181;
pub const FN_RESTORE_ACTOR_VALUE: u16 = 0x1182;
pub const FN_SET_DISPOSITION: u16 = 0x1184;
pub const FN_CLEAR_OWNERSHIP: u16 = 0x118C;
pub const FN_PLAY_IDLE: u16 = 0x1190;
pub const FN_APPLY_IMAGESPACE_MODIFIER: u16 = 0x1191;
pub const FN_REMOVE_IMAGESPACE_MODIFIER: u16 = 0x1192;
pub const FN_SET_OBJECTIVE_COMPLETED: u16 = 0x11A2;
pub const FN_SET_OBJECTIVE_DISPLAYED: u16 = 0x11A3;
pub const FN_GET_OBJECTIVE_COMPLETED: u16 = 0x11A4;
pub const FN_GET_OBJECTIVE_DISPLAYED: u16 = 0x11A5;
pub const FN_PIPBOY_RADIO: u16 = 0x11A7;
pub const FN_REMOVE_PERK: u16 = 0x11A8;
pub const FN_GET_HEALTH_PERCENTAGE: u16 = 0x11AF;
pub const FN_MARK_FOR_DELETE: u16 = 0x11BB;
pub const FN_ADD_ITEM_HEALTH_PERCENT: u16 = 0x11BC;
pub const FN_HAS_PERK: u16 = 0x11C1;
pub const FN_SET_PLAYER_TEAMMATE: u16 = 0x11C5;
pub const FN_GET_PLAYER_TEAMMATE: u16 = 0x11C6;
pub const FN_SET_PLAYER_TAG_SKILL: u16 = 0x11CD;
pub const FN_IS_PLAYER_TAG_SKILL: u16 = 0x11CE;
pub const FN_CAST_IMMEDIATE_ON_SELF: u16 = 0x11D9;
pub const FN_SHOW_TUTORIAL_MENU: u16 = 0x11E3;
pub const FN_SHOW_BARBER_MENU: u16 = 0x11F1;
pub const FN_RESET_AI: u16 = 0x11FA;
pub const FN_REWARD_KARMA: u16 = 0x1204;
pub const FN_GET_QUEST_COMPLETED: u16 = 0x1222;
pub const FN_PIPBOY_RADIO_OFF: u16 = 0x1224;
pub const FN_IS_IMAGESPACE_ACTIVE: u16 = 0x1232;
pub const FN_SET_REPUTATION: u16 = 0x1238;
pub const FN_ADD_REPUTATION: u16 = 0x1239;
pub const FN_REMOVE_REPUTATION: u16 = 0x123A;
pub const FN_ADD_REPUTATION_EXACT: u16 = 0x123B;
pub const FN_GET_REPUTATION: u16 = 0x123D;
pub const FN_GET_REPUTATION_THRESHOLD: u16 = 0x123F;
pub const FN_SET_HARDCORE: u16 = 0x124B;
pub const FN_SHOW_TRAIT_MENU: u16 = 0x1268;

/// Multi-NPC spoken dialogue request emitted by `Say`, `SayTo`, or `StartConversation`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SayKind {
    Say,
    SayTo,
    StartConversation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SayRequest {
    pub kind: SayKind,
    pub speaker_ref_id: u32,
    pub target_ref_id: Option<u32>,
    pub topic_id: u32,
}

/// Faction reputation delta emitted by `AddReputation` / `RemoveReputation` / `SetReputation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReputationDelta {
    pub rep_id: u32,
    pub is_positive: bool,
    pub delta_points: f32,
    pub old_fame: f32,
    pub old_infamy: f32,
    pub new_fame: f32,
    pub new_infamy: f32,
}

/// Compute authentic Fallout: New Vegas 0..=3 reputation tier for a fame or infamy score
/// against a `REPU` record's scale value (`DATA`, e.g. `15.0` for Goodsprings, `30.0` for Powder Gangers).
pub fn reputation_tier_for_score(score: f32, threshold_scale: f32) -> u8 {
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

/// Convert Fallout: New Vegas `AddReputation` / `RemoveReputation` scale argument (`1..=5`) into points,
/// passing through larger direct values untouched.
pub fn reputation_scale_to_points(raw_amt: f32) -> f32 {
    if raw_amt <= 0.0 {
        return 0.0;
    }
    if raw_amt <= 5.5 && (raw_amt - raw_amt.round()).abs() < 0.05 {
        match raw_amt.round() as i32 {
            1 => 1.0,
            2 => 3.0,
            3 => 5.0,
            4 => 10.0,
            5 => 15.0,
            _ => raw_amt,
        }
    } else {
        raw_amt
    }
}

/// Read a named quest script variable via `QUST::SCRI` -> `SCPT::SLSD`/`SCVR`.
pub fn get_quest_var(esm: &EsmIndex, rpg: &RpgState, quest_id: u32, var_name: &str) -> Option<f32> {
    let q = esm.quests.get(&quest_id)?;
    let sc = esm.scripts.get(&q.script_id?)?;
    let idx = sc.find_var_index(var_name)?;
    Some(*rpg.script_locals.get(&(quest_id, idx)).unwrap_or(&0.0))
}

/// Write a named quest script variable via `QUST::SCRI` -> `SCPT::SLSD`/`SCVR`.
pub fn set_quest_var(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    quest_id: u32,
    var_name: &str,
    val: f32,
) -> bool {
    let Some(q) = esm.quests.get(&quest_id) else {
        return false;
    };
    let Some(sc) = q.script_id.and_then(|sid| esm.scripts.get(&sid)) else {
        return false;
    };
    let Some(idx) = sc.find_var_index(var_name) else {
        return false;
    };
    rpg.script_locals.insert((quest_id, idx), val);
    true
}

/// Runtime context supplied to `ScriptVm::execute`.
#[derive(Clone, Debug)]
pub struct ScriptContext {
    /// Owning quest/object instance FormID used to namespace local variables.
    pub owner_id: u32,
    /// Calling/speaking actor or object reference FormID.
    pub self_ref_id: u32,
    /// Base NPC/CREA/ACTI FormID of `self_ref_id` when known (used for `GetIsID`).
    pub self_base_id: u32,
    /// Active cell FormID (used for `GetInCell`).
    pub current_cell_id: Option<u32>,
    /// Active worldspace FormID (used for `GetInWorldspace`).
    pub current_worldspace_id: Option<u32>,
    /// Current in-game hour `0.0..24.0` (used for `GetCurrentTime`).
    pub current_hour: f32,
    /// Optional `Begin` block type filter (`None` executes top-level `INFO`/`QUST` result scripts directly).
    pub block_filter: Option<u16>,
    /// Optional event parameter matched against `Begin <block> <param>` (e.g. triggering actor or topic FormID).
    pub event_param_id: Option<u32>,
    /// Optional base FormID for `event_param_id` when a block filters by base form.
    pub event_param_base_id: Option<u32>,
    /// Triggering/activating actor FormID for `GetActionRef` / `IsActionRef`.
    pub action_ref_id: u32,
    /// Elapsed simulation delta since previous script tick for `GetSecondsPassed`.
    pub seconds_passed: f32,
    /// Pending `MESG` modal clicked button index for `GetButtonPressed` (`None` -> `-1`).
    pub last_button_pressed: Option<i32>,
    /// World position of `self_ref_id` for `GetPos` / `GetDistance`.
    pub self_pos: [f32; 3],
    /// Player foot position for `GetDistance` / `GetPos` on `PLAYER_REF_ID`.
    pub player_pos: [f32; 3],
    /// Known world positions `(ref_id, pos)` of active scene actors/markers.
    pub actor_positions: Vec<(u32, [f32; 3])>,
    /// Currently talking actor reference FormIDs for `IsTalking`.
    pub talking_refs: Vec<u32>,
    /// Currently in-combat pairs `(actor_ref_id, target_ref_id)` for `IsInCombat` / `GetCombatTarget`.
    pub combat_refs: Vec<(u32, u32)>,
    /// Currently alerted actor reference FormIDs for `GetIsAlerted`.
    pub alerted_refs: Vec<u32>,
    /// Currently active `IMAD` image space modifier FormIDs for `IsImageSpaceActive`.
    pub active_imods: Vec<u32>,
    /// Whether player controls are currently disabled (`GetPlayerControlsDisabled`).
    pub controls_disabled: bool,
    /// Deterministic RNG seed for `GetRandomPercent`.
    pub rng_seed: u32,
    /// Internal recursion guard for `SetStage` executing `QUST` stage result scripts.
    pub stage_recursion_depth: u8,
}

impl Default for ScriptContext {
    fn default() -> Self {
        Self {
            owner_id: 0,
            self_ref_id: PLAYER_REF_ID,
            self_base_id: 0,
            current_cell_id: None,
            current_worldspace_id: None,
            current_hour: 15.5,
            block_filter: None,
            event_param_id: None,
            event_param_base_id: None,
            action_ref_id: PLAYER_REF_ID,
            seconds_passed: 0.25,
            last_button_pressed: None,
            self_pos: [0.0; 3],
            player_pos: [0.0; 3],
            actor_positions: Vec::new(),
            talking_refs: Vec::new(),
            combat_refs: Vec::new(),
            alerted_refs: Vec::new(),
            active_imods: Vec::new(),
            controls_disabled: false,
            rng_seed: 0x5EED_0042,
            stage_recursion_depth: 0,
        }
    }
}

/// Aggregated side effects and execution trace from running one or more `SCDA` scripts.
#[derive(Clone, Debug, Default)]
pub struct ScriptExecReport {
    pub instructions_executed: usize,
    pub blocks_entered: usize,
    pub opcodes_called: Vec<u16>,
    pub unknown_opcodes: Vec<u16>,
    pub open_barter_discount: Option<i32>,
    pub open_repair_menu: bool,
    pub messages: Vec<String>,
    pub queued_messages: Vec<u32>,
    pub consumed_button_press: bool,
    pub sounds: Vec<String>,
    pub unlocked_refs: Vec<u32>,
    pub locked_refs: Vec<(u32, u8)>,
    pub enabled_refs: Vec<u32>,
    pub disabled_refs: Vec<u32>,
    pub moved_refs: Vec<(u32, u32)>,
    pub set_positions: Vec<(u32, u8, f32)>,
    pub added_topics: Vec<u32>,
    pub script_packages: Vec<(u32, Option<u32>)>,
    pub evaluate_package_refs: Vec<u32>,
    pub play_idles: Vec<(u32, String)>,
    pub say_requests: Vec<SayRequest>,
    pub reputation_changes: Vec<ReputationDelta>,
    pub faction_reactions: Vec<(u32, u32, bool)>,
    pub faction_memberships: Vec<(u32, u32, Option<i8>)>,
    pub combat_starts: Vec<(u32, u32)>,
    pub combat_stops: Vec<u32>,
    pub controls_disabled: Option<bool>,
    pub imod_events: Vec<(u32, bool)>,
    pub spawned_objects: Vec<(u32, u32, u32)>,
    pub destroyed_refs: Vec<(u32, bool)>,
    pub xp_awarded: u32,
    pub healed_hp: f32,
    pub caps_delta: i32,
}

impl ScriptExecReport {
    pub fn merge(&mut self, other: ScriptExecReport) {
        self.instructions_executed += other.instructions_executed;
        self.blocks_entered += other.blocks_entered;
        self.opcodes_called.extend(other.opcodes_called);
        self.unknown_opcodes.extend(other.unknown_opcodes);
        if other.open_barter_discount.is_some() {
            self.open_barter_discount = other.open_barter_discount;
        }
        self.open_repair_menu |= other.open_repair_menu;
        self.messages.extend(other.messages);
        self.queued_messages.extend(other.queued_messages);
        self.consumed_button_press |= other.consumed_button_press;
        self.sounds.extend(other.sounds);
        self.unlocked_refs.extend(other.unlocked_refs);
        self.locked_refs.extend(other.locked_refs);
        self.enabled_refs.extend(other.enabled_refs);
        self.disabled_refs.extend(other.disabled_refs);
        self.moved_refs.extend(other.moved_refs);
        self.set_positions.extend(other.set_positions);
        self.added_topics.extend(other.added_topics);
        self.script_packages.extend(other.script_packages);
        self.evaluate_package_refs.extend(other.evaluate_package_refs);
        self.play_idles.extend(other.play_idles);
        self.say_requests.extend(other.say_requests);
        self.reputation_changes.extend(other.reputation_changes);
        self.faction_reactions.extend(other.faction_reactions);
        self.faction_memberships.extend(other.faction_memberships);
        self.combat_starts.extend(other.combat_starts);
        self.combat_stops.extend(other.combat_stops);
        if other.controls_disabled.is_some() {
            self.controls_disabled = other.controls_disabled;
        }
        self.imod_events.extend(other.imod_events);
        self.spawned_objects.extend(other.spawned_objects);
        self.destroyed_refs.extend(other.destroyed_refs);
        self.xp_awarded = self.xp_awarded.saturating_add(other.xp_awarded);
        self.healed_hp += other.healed_hp;
        self.caps_delta += other.caps_delta;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BranchState {
    /// Currently executing this branch body.
    Active,
    /// Condition failed so far; a subsequent `ElseIf` or `Else` may activate.
    Searching,
    /// A previous branch in this `If/ElseIf/Else` chain already ran; skip all remaining branches.
    Done,
}

#[derive(Clone, Debug)]
enum ArgVal {
    Form(u32),
    Num(f64),
    Axis(u8),
    Text(String),
}

impl ArgVal {
    fn as_u32(&self) -> u32 {
        match self {
            Self::Form(id) => *id,
            Self::Num(n) => n.max(0.0) as u32,
            Self::Axis(b) => *b as u32,
            Self::Text(_) => 0,
        }
    }

    fn as_i32(&self) -> i32 {
        match self {
            Self::Form(id) => *id as i32,
            Self::Num(n) => n.round() as i32,
            Self::Axis(b) => *b as i32,
            Self::Text(_) => 0,
        }
    }

    fn as_f32(&self) -> f32 {
        match self {
            Self::Form(id) => *id as f32,
            Self::Num(n) => *n as f32,
            Self::Axis(b) => *b as f32,
            Self::Text(_) => 0.0,
        }
    }

    fn as_axis(&self) -> u8 {
        match self {
            Self::Axis(b) => b.to_ascii_uppercase(),
            Self::Num(n) => (*n as u8).to_ascii_uppercase(),
            _ => b'Z',
        }
    }

    fn as_text(&self) -> &str {
        match self {
            Self::Text(s) => s.as_str(),
            _ => "",
        }
    }
}

/// Inspect all `Begin <block_type>` block IDs contained inside a compiled `SCDA` stream.
pub fn inspect_scda_blocks(bytecode: &[u8]) -> Vec<u16> {
    let mut blocks = Vec::new();
    let mut pc = 0usize;
    let len = bytecode.len();
    while pc + 2 <= len {
        let op = u16_le(bytecode, pc);
        pc += 2;
        if op == OP_REF {
            if pc + 2 > len {
                break;
            }
            pc += 2;
            continue;
        }
        if pc + 2 > len {
            break;
        }
        let slen = u16_le(bytecode, pc) as usize;
        pc += 2;
        if pc + slen > len {
            break;
        }
        if op == OP_BEGIN && slen >= 6 {
            let block_type = u16_le(bytecode, pc);
            blocks.push(block_type);
        }
        pc += slen;
    }
    blocks
}

/// Clean-room Gamebryo `SCDA` bytecode virtual machine.
pub struct ScriptVm;

impl ScriptVm {
    /// Execute a standalone `SCPT` record for the given `Begin` block type (e.g. `BLOCK_GAME_MODE`).
    pub fn execute_script_record(
        script: &ScriptRecord,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        mut ctx: ScriptContext,
    ) -> ScriptExecReport {
        if ctx.owner_id == 0 {
            ctx.owner_id = script.form_id;
        }
        Self::execute(&script.bytecode, &script.refs, esm, rpg, &ctx)
    }

    /// Execute an `INFO` or `QUST` stage result script block.
    pub fn execute_compiled(
        script: &CompiledScript,
        esm: &EsmIndex,
        rpg: &mut RpgState,
        ctx: &ScriptContext,
    ) -> ScriptExecReport {
        Self::execute(&script.bytecode, &script.refs, esm, rpg, ctx)
    }

    /// Execute raw `SCDA` bytecode against `(esm, rpg)` with bounded instruction budget.
    pub fn execute(
        bytecode: &[u8],
        refs: &[u32],
        esm: &EsmIndex,
        rpg: &mut RpgState,
        ctx: &ScriptContext,
    ) -> ScriptExecReport {
        let mut report = ScriptExecReport::default();
        if bytecode.is_empty() {
            return report;
        }

        let mut pc = 0usize;
        let len = bytecode.len();
        let mut if_stack: Vec<BranchState> = Vec::new();
        let mut pending_ref: Option<u32> = None;
        let mut rng_state = ctx.rng_seed.wrapping_add(0x9E37_79B9);
        const MAX_INSTRUCTIONS: usize = 2048;

        while pc + 2 <= len && report.instructions_executed < MAX_INSTRUCTIONS {
            let op = u16_le(bytecode, pc);
            pc += 2;
            report.instructions_executed += 1;

            let is_executing = if_stack.iter().all(|&b| b == BranchState::Active);

            match op {
                OP_SCRIPT_NAME => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                }
                OP_BEGIN => {
                    if pc + 2 > len {
                        break;
                    }
                    let hdr_len = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + hdr_len > len || hdr_len < 6 {
                        break;
                    }
                    let block_type = u16_le(bytecode, pc);
                    let body_size = u32_le(bytecode, pc + 2) as usize;
                    let extra = &bytecode[pc + 6..pc + hdr_len];
                    pc += hdr_len;
                    pending_ref = None;

                    let mut enter_block = match ctx.block_filter {
                        Some(wanted) => block_type == wanted,
                        None => true,
                    };

                    // Optional block parameter filter (e.g. `Begin OnTriggerEnter player`,
                    // `Begin SayToDone <topic>`, `Begin OnHitWith <weap>`):
                    // encoded as `num_args:u16 (==1), 'r':u8, scro_idx:u16`.
                    if enter_block && extra.len() >= 5 {
                        let num_args = u16_le(extra, 0);
                        if num_args >= 1 && extra[2] == b'r' {
                            let scro_idx = u16_le(extra, 3);
                            if let Some(req_id) = resolve_scro(refs, scro_idx) {
                                if let Some(ev_id) = ctx.event_param_id {
                                    let matches_base = ctx.event_param_base_id == Some(req_id);
                                    if ev_id != req_id && !matches_base {
                                        enter_block = false;
                                    }
                                }
                            }
                        }
                    }

                    if !enter_block {
                        pc = pc.saturating_add(body_size).min(len);
                    } else {
                        report.blocks_entered += 1;
                    }
                }
                OP_END => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                    if_stack.clear();
                }
                OP_RETURN => {
                    if pc + 2 <= len {
                        let slen = u16_le(bytecode, pc) as usize;
                        pc = (pc + 2 + slen).min(len);
                    }
                    if is_executing {
                        break;
                    }
                }
                OP_SCRIPT_EFFECT_FINISH => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                }
                OP_REF => {
                    if pc + 2 > len {
                        break;
                    }
                    let scro_idx = u16_le(bytecode, pc);
                    pc += 2;
                    pending_ref = resolve_scro(refs, scro_idx);
                }
                OP_IF => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + slen > len {
                        break;
                    }
                    let payload = &bytecode[pc..pc + slen];
                    pc += slen;
                    pending_ref = None;

                    if !is_executing {
                        if_stack.push(BranchState::Done);
                    } else if payload.len() >= 4 {
                        let expr_len = u16_le(payload, 2) as usize;
                        let expr_end = (4 + expr_len).min(payload.len());
                        let val = eval_rpn(
                            &payload[4..expr_end],
                            refs,
                            esm,
                            rpg,
                            ctx,
                            &mut report,
                            &mut rng_state,
                        );
                        if val.abs() > 1e-6 {
                            if_stack.push(BranchState::Active);
                        } else {
                            if_stack.push(BranchState::Searching);
                        }
                    } else {
                        if_stack.push(BranchState::Searching);
                    }
                }
                OP_ELSEIF => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + slen > len {
                        break;
                    }
                    let payload = &bytecode[pc..pc + slen];
                    pc += slen;
                    pending_ref = None;

                    let outer_active = if_stack
                        .len()
                        .checked_sub(1)
                        .map(|n| if_stack[..n].iter().all(|&b| b == BranchState::Active))
                        .unwrap_or(true);
                    if let Some(top) = if_stack.last_mut() {
                        match *top {
                            BranchState::Active => *top = BranchState::Done,
                            BranchState::Done => {}
                            BranchState::Searching if outer_active && payload.len() >= 4 => {
                                let expr_len = u16_le(payload, 2) as usize;
                                let expr_end = (4 + expr_len).min(payload.len());
                                let val = eval_rpn(
                                    &payload[4..expr_end],
                                    refs,
                                    esm,
                                    rpg,
                                    ctx,
                                    &mut report,
                                    &mut rng_state,
                                );
                                if val.abs() > 1e-6 {
                                    *top = BranchState::Active;
                                }
                            }
                            BranchState::Searching => {}
                        }
                    }
                }
                OP_ELSE => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                    let outer_active = if_stack
                        .len()
                        .checked_sub(1)
                        .map(|n| if_stack[..n].iter().all(|&b| b == BranchState::Active))
                        .unwrap_or(true);
                    if let Some(top) = if_stack.last_mut() {
                        match *top {
                            BranchState::Active => *top = BranchState::Done,
                            BranchState::Searching if outer_active => *top = BranchState::Active,
                            _ => {}
                        }
                    }
                }
                OP_ENDIF => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = None;
                    if_stack.pop();
                }
                OP_SET => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + slen > len {
                        break;
                    }
                    let payload = &bytecode[pc..pc + slen];
                    pc += slen;
                    let explicit_ref = pending_ref.take();

                    if is_executing && !payload.is_empty() {
                        exec_set_stmt(
                            payload,
                            explicit_ref,
                            refs,
                            esm,
                            rpg,
                            ctx,
                            &mut report,
                            &mut rng_state,
                        );
                    }
                }
                func_op if func_op >= 0x1000 => {
                    if pc + 2 > len {
                        break;
                    }
                    let param_len = u16_le(bytecode, pc) as usize;
                    pc += 2;
                    if pc + param_len > len {
                        break;
                    }
                    let params = &bytecode[pc..pc + param_len];
                    pc += param_len;
                    let target_ref = pending_ref.take();

                    if is_executing {
                        report.opcodes_called.push(func_op);
                        let _ = exec_builtin_call(
                            func_op,
                            params,
                            target_ref,
                            refs,
                            esm,
                            rpg,
                            ctx,
                            &mut report,
                            &mut rng_state,
                        );
                    }
                }
                _ => {
                    pending_ref = None;
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    if pc + 2 + slen > len {
                        break;
                    }
                    pc += 2 + slen;
                }
            }
        }

        report
    }
}

#[allow(clippy::too_many_arguments)]
fn exec_set_stmt(
    payload: &[u8],
    explicit_ref: Option<u32>,
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    rng_state: &mut u32,
) {
    let mut pos = 0usize;
    if pos >= payload.len() {
        return;
    }
    enum LhsTarget {
        Local { owner: u32, idx: u16 },
        Global(u32),
    }
    let target = match payload[pos] {
        b's' | b'f' if pos + 3 <= payload.len() => {
            let idx = u16_le(payload, pos + 1);
            pos += 3;
            LhsTarget::Local {
                owner: explicit_ref.unwrap_or(ctx.owner_id),
                idx,
            }
        }
        b'G' if pos + 3 <= payload.len() => {
            let scro_idx = u16_le(payload, pos + 1);
            pos += 3;
            let Some(gid) = resolve_scro(refs, scro_idx) else {
                return;
            };
            LhsTarget::Global(gid)
        }
        b'r' if pos + 6 <= payload.len() => {
            let scro_idx = u16_le(payload, pos + 1);
            let owner = resolve_scro(refs, scro_idx).unwrap_or(ctx.owner_id);
            pos += 3;
            let vtag = payload[pos];
            if vtag != b's' && vtag != b'f' {
                return;
            }
            let idx = u16_le(payload, pos + 1);
            pos += 3;
            LhsTarget::Local { owner, idx }
        }
        _ => return,
    };

    if pos + 2 > payload.len() {
        return;
    }
    let expr_len = u16_le(payload, pos) as usize;
    pos += 2;
    let expr_end = (pos + expr_len).min(payload.len());
    let val = eval_rpn(
        &payload[pos..expr_end],
        refs,
        esm,
        rpg,
        ctx,
        report,
        rng_state,
    ) as f32;

    match target {
        LhsTarget::Local { owner, idx } => {
            rpg.script_locals.insert((owner, idx), val);
        }
        LhsTarget::Global(gid) => {
            rpg.globals.insert(gid, val);
        }
    }
}

/// Evaluate a Gamebryo space-delimited RPN expression (`0x20`-separated tokens).
#[allow(clippy::too_many_arguments)]
fn eval_rpn(
    expr: &[u8],
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    rng_state: &mut u32,
) -> f64 {
    let mut stack: Vec<f64> = Vec::with_capacity(8);
    let mut pos = 0usize;
    let n = expr.len();

    while pos < n {
        if expr[pos] == b' ' {
            pos += 1;
            continue;
        }
        match expr[pos] {
            b's' | b'f' if pos + 3 <= n => {
                let idx = u16_le(expr, pos + 1);
                pos += 3;
                let v = *rpg.script_locals.get(&(ctx.owner_id, idx)).unwrap_or(&0.0) as f64;
                stack.push(v);
            }
            b'G' if pos + 3 <= n => {
                let scro_idx = u16_le(expr, pos + 1);
                pos += 3;
                let v = resolve_scro(refs, scro_idx)
                    .map(|gid| rpg.get_global(esm, gid) as f64)
                    .unwrap_or(0.0);
                stack.push(v);
            }
            b'r' if pos + 3 <= n => {
                let scro_idx = u16_le(expr, pos + 1);
                let ref_id = resolve_scro(refs, scro_idx);
                pos += 3;
                if pos < n && expr[pos] == b'X' && pos + 5 <= n {
                    let fop = u16_le(expr, pos + 1);
                    let plen = u16_le(expr, pos + 3) as usize;
                    pos += 5;
                    let pend = (pos + plen).min(n);
                    let pslice = &expr[pos..pend];
                    pos = pend;
                    report.opcodes_called.push(fop);
                    let res = exec_builtin_call(
                        fop,
                        pslice,
                        ref_id,
                        refs,
                        esm,
                        rpg,
                        ctx,
                        report,
                        rng_state,
                    );
                    stack.push(res);
                } else if pos + 3 <= n && (expr[pos] == b's' || expr[pos] == b'f') {
                    let var_idx = u16_le(expr, pos + 1);
                    pos += 3;
                    let owner = ref_id.unwrap_or(ctx.owner_id);
                    let v = *rpg.script_locals.get(&(owner, var_idx)).unwrap_or(&0.0) as f64;
                    stack.push(v);
                } else {
                    stack.push(ref_id.unwrap_or(0) as f64);
                }
            }
            b'X' if pos + 5 <= n => {
                let fop = u16_le(expr, pos + 1);
                let plen = u16_le(expr, pos + 3) as usize;
                pos += 5;
                let pend = (pos + plen).min(n);
                let pslice = &expr[pos..pend];
                pos = pend;
                report.opcodes_called.push(fop);
                let res = exec_builtin_call(
                    fop,
                    pslice,
                    None,
                    refs,
                    esm,
                    rpg,
                    ctx,
                    report,
                    rng_state,
                );
                stack.push(res);
            }
            b'~' => {
                pos += 1;
                if let Some(a) = stack.pop() {
                    stack.push(-a);
                }
            }
            b'!' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if (a - b).abs() >= 1e-4 { 1.0 } else { 0.0 });
            }
            b'!' => {
                pos += 1;
                let a = stack.pop().unwrap_or(0.0);
                stack.push(if a.abs() < 1e-6 { 1.0 } else { 0.0 });
            }
            b'=' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if (a - b).abs() < 1e-4 { 1.0 } else { 0.0 });
            }
            b'<' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a <= b + 1e-4 { 1.0 } else { 0.0 });
            }
            b'>' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a >= b - 1e-4 { 1.0 } else { 0.0 });
            }
            b'<' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(if a < b - 1e-6 { 1.0 } else { 0.0 });
            }
            b'>' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(if a > b + 1e-6 { 1.0 } else { 0.0 });
            }
            b'&' if pos + 1 < n && expr[pos + 1] == b'&' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a.abs() > 1e-6 && b.abs() > 1e-6 {
                    1.0
                } else {
                    0.0
                });
            }
            b'|' if pos + 1 < n && expr[pos + 1] == b'|' => {
                pos += 2;
                let (b, a) = pop2(&mut stack);
                stack.push(if a.abs() > 1e-6 || b.abs() > 1e-6 {
                    1.0
                } else {
                    0.0
                });
            }
            b'+' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(a + b);
            }
            b'-' => {
                if pos + 1 < n && expr[pos + 1].is_ascii_digit() {
                    let start = pos;
                    pos += 1;
                    while pos < n && (expr[pos].is_ascii_digit() || expr[pos] == b'.') {
                        pos += 1;
                    }
                    let num = std::str::from_utf8(&expr[start..pos])
                        .ok()
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    stack.push(num);
                } else {
                    pos += 1;
                    let (b, a) = pop2(&mut stack);
                    stack.push(a - b);
                }
            }
            b'*' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(a * b);
            }
            b'/' => {
                pos += 1;
                let (b, a) = pop2(&mut stack);
                stack.push(if b.abs() > 1e-9 { a / b } else { 0.0 });
            }
            b'0'..=b'9' | b'.' => {
                let start = pos;
                while pos < n
                    && (expr[pos].is_ascii_digit()
                        || expr[pos] == b'.'
                        || expr[pos] == b'e'
                        || expr[pos] == b'E')
                {
                    pos += 1;
                }
                let num = std::str::from_utf8(&expr[start..pos])
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0);
                stack.push(num);
            }
            _ => {
                pos += 1;
            }
        }
    }

    stack.pop().unwrap_or(0.0)
}

fn pop2(stack: &mut Vec<f64>) -> (f64, f64) {
    let b = stack.pop().unwrap_or(0.0);
    let a = stack.pop().unwrap_or(0.0);
    (b, a)
}

fn takes_actor_value_first_arg(func_op: u16) -> bool {
    matches!(
        func_op,
        FN_GET_ACTOR_VALUE
            | FN_SET_ACTOR_VALUE
            | FN_MOD_ACTOR_VALUE
            | FN_FORCE_ACTOR_VALUE
            | FN_DAMAGE_ACTOR_VALUE
            | FN_RESTORE_ACTOR_VALUE
            | FN_GET_BASE_ACTOR_VALUE
            | FN_IS_PLAYER_TAG_SKILL
            | FN_SET_PLAYER_TAG_SKILL
    )
}

fn takes_axis_first_arg(func_op: u16) -> bool {
    matches!(func_op, FN_GET_POS | FN_SET_POS | FN_GET_ANGLE | FN_SET_ANGLE)
}

fn takes_string_first_arg(func_op: u16) -> bool {
    matches!(func_op, FN_PLAY_IDLE | FN_PIPBOY_RADIO)
}

fn takes_u16_first_arg(func_op: u16) -> bool {
    matches!(
        func_op,
        FN_PLAY_GROUP | FN_GET_IS_SEX | FN_GET_PC_MISC_STAT
    )
}

/// Decode the argument list of a compiled built-in function call (`params` slice).
fn parse_call_args(
    func_op: u16,
    params: &[u8],
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &RpgState,
    ctx: &ScriptContext,
) -> Vec<ArgVal> {
    if params.len() < 2 {
        return Vec::new();
    }
    let num_args = u16_le(params, 0) as usize;
    let mut out = Vec::with_capacity(num_args.min(8));
    let mut pos = 2usize;

    for arg_i in 0..num_args.min(8) {
        if pos >= params.len() {
            break;
        }
        if arg_i == 0 && takes_actor_value_first_arg(func_op) {
            if pos + 2 <= params.len() {
                let av = u16_le(params, pos);
                pos += 2;
                out.push(ArgVal::Num(av as f64));
                continue;
            } else {
                break;
            }
        }
        if arg_i == 0 && takes_axis_first_arg(func_op) {
            out.push(ArgVal::Axis(params[pos]));
            pos += 1;
            continue;
        }
        if arg_i == 0 && takes_string_first_arg(func_op) {
            if pos + 2 <= params.len() {
                let slen = u16_le(params, pos) as usize;
                pos += 2;
                let end = (pos + slen).min(params.len());
                let txt = String::from_utf8_lossy(&params[pos..end])
                    .trim_end_matches('\0')
                    .to_string();
                pos = end;
                out.push(ArgVal::Text(txt));
                continue;
            } else {
                break;
            }
        }
        if arg_i == 0 && takes_u16_first_arg(func_op) {
            if pos + 2 <= params.len() {
                let v = u16_le(params, pos);
                pos += 2;
                out.push(ArgVal::Num(v as f64));
                continue;
            } else {
                break;
            }
        }
        match params[pos] {
            b'r' if pos + 3 <= params.len() => {
                let scro_idx = u16_le(params, pos + 1);
                pos += 3;
                out.push(ArgVal::Form(resolve_scro(refs, scro_idx).unwrap_or(0)));
            }
            b'n' if pos + 5 <= params.len() => {
                let v = i32_le(params, pos + 1);
                pos += 5;
                out.push(ArgVal::Num(v as f64));
            }
            b'z' if pos + 9 <= params.len() => {
                let v = f64_le(params, pos + 1);
                pos += 9;
                out.push(ArgVal::Num(if v.is_finite() { v } else { 0.0 }));
            }
            b's' | b'f' if pos + 3 <= params.len() => {
                let var_idx = u16_le(params, pos + 1);
                pos += 3;
                let v = *rpg.script_locals.get(&(ctx.owner_id, var_idx)).unwrap_or(&0.0) as f64;
                out.push(ArgVal::Num(v));
            }
            b'G' if pos + 3 <= params.len() => {
                let scro_idx = u16_le(params, pos + 1);
                pos += 3;
                let v = resolve_scro(refs, scro_idx)
                    .map(|gid| rpg.get_global(esm, gid) as f64)
                    .unwrap_or(0.0);
                out.push(ArgVal::Num(v));
            }
            _ => {
                if pos + 2 <= params.len() {
                    let v = u16_le(params, pos);
                    pos += 2;
                    out.push(ArgVal::Num(v as f64));
                } else {
                    break;
                }
            }
        }
    }

    out
}

fn lookup_ref_pos(ref_id: u32, ctx: &ScriptContext) -> Option<[f32; 3]> {
    if ref_id == PLAYER_REF_ID {
        return Some(ctx.player_pos);
    }
    if ref_id == ctx.self_ref_id {
        return Some(ctx.self_pos);
    }
    ctx.actor_positions
        .iter()
        .find(|&&(id, _)| id == ref_id)
        .map(|&(_, p)| p)
}

#[allow(clippy::too_many_arguments)]
fn exec_builtin_call(
    func_op: u16,
    params: &[u8],
    target_ref: Option<u32>,
    refs: &[u32],
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    rng_state: &mut u32,
) -> f64 {
    let args = parse_call_args(func_op, params, refs, esm, rpg, ctx);
    let effective_target = target_ref.unwrap_or(ctx.self_ref_id);
    let is_player = target_ref == Some(PLAYER_REF_ID)
        || (target_ref.is_none() && ctx.self_ref_id == PLAYER_REF_ID);

    match func_op {
        // ---- Inventory & Items ----
        FN_ADD_ITEM | FN_ADD_ITEM_HEALTH_PERCENT => {
            if let (Some(item_arg), Some(cnt_arg)) = (args.first(), args.get(1)) {
                let item_id = item_arg.as_u32();
                let count = cnt_arg.as_i32().max(0) as u32;
                if is_player && item_id != 0 && count > 0 {
                    let caps_before = rpg.caps;
                    rpg.add_item(esm, item_id, count);
                    let caps_diff = rpg.caps as i32 - caps_before as i32;
                    report.caps_delta += caps_diff;
                    let name = if item_id == CAPS_FORM_ID {
                        "Caps".to_string()
                    } else {
                        esm.item_display_name(item_id)
                    };
                    report.messages.push(format!("Added {name} ({count})"));
                }
            }
            0.0
        }
        FN_REMOVE_ITEM => {
            if let (Some(item_arg), Some(cnt_arg)) = (args.first(), args.get(1)) {
                let item_id = item_arg.as_u32();
                let count = cnt_arg.as_i32().max(0) as u32;
                if is_player && item_id != 0 && count > 0 {
                    if item_id == CAPS_FORM_ID {
                        let spent = rpg.caps.min(count);
                        rpg.caps -= spent;
                        report.caps_delta -= spent as i32;
                        if spent > 0 {
                            report.messages.push(format!("Removed {spent} Caps"));
                        }
                    } else if rpg.remove_item(item_id, count) {
                        let name = esm.item_display_name(item_id);
                        report.messages.push(format!("Removed {name} ({count})"));
                    }
                }
            }
            0.0
        }
        FN_REMOVE_ALL_ITEMS => {
            if is_player {
                rpg.inventory.clear();
                rpg.equipped_weapon = None;
                rpg.equipped_armor = None;
            }
            0.0
        }
        FN_GET_ITEM_COUNT => {
            let item_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player {
                rpg.item_count(item_id) as f64
            } else {
                0.0
            }
        }
        FN_GET_EQUIPPED => {
            let item_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player
                && (rpg.equipped_weapon == Some(item_id) || rpg.equipped_armor == Some(item_id))
            {
                1.0
            } else {
                0.0
            }
        }
        FN_EQUIP_ITEM => {
            if is_player {
                if let Some(fid) = args.first().map(|a| a.as_u32()) {
                    let _ = rpg.equip_or_use(esm, fid);
                }
            }
            0.0
        }
        FN_UNEQUIP_ITEM => {
            if is_player {
                if let Some(fid) = args.first().map(|a| a.as_u32()) {
                    if rpg.equipped_weapon == Some(fid) {
                        rpg.equipped_weapon = None;
                    }
                    if rpg.equipped_armor == Some(fid) {
                        rpg.equipped_armor = None;
                    }
                }
            }
            0.0
        }

        // ---- Timing, UI, Messages & Menus ----
        FN_GET_SECONDS_PASSED => ctx.seconds_passed.max(0.0) as f64,
        FN_GET_BUTTON_PRESSED => {
            if let Some(btn) = ctx.last_button_pressed {
                report.consumed_button_press = true;
                btn as f64
            } else {
                -1.0
            }
        }
        FN_SHOW_MESSAGE => {
            if let Some(mid) = args.first().map(|a| a.as_u32()) {
                if mid != 0 {
                    report.queued_messages.push(mid);
                }
                let label = esm
                    .messages
                    .get(&mid)
                    .map(|m| {
                        let t = m.title.trim();
                        if !t.is_empty() {
                            t.to_string()
                        } else {
                            let d = m.cleaned_desc();
                            if !d.is_empty() { d } else { m.edid.clone() }
                        }
                    })
                    .or_else(|| {
                        esm.base_objects.get(&mid).map(|b| {
                            if !b.full_name.is_empty() {
                                b.full_name.clone()
                            } else {
                                b.edid.clone()
                            }
                        })
                    })
                    .unwrap_or_else(|| format!("Message 0x{mid:08x}"));
                report.messages.push(label);
            }
            0.0
        }
        FN_APPLY_IMAGESPACE_MODIFIER => {
            if let Some(imod_id) = args.first().map(|a| a.as_u32()) {
                if imod_id != 0 {
                    report.imod_events.push((imod_id, true));
                }
            }
            0.0
        }
        FN_REMOVE_IMAGESPACE_MODIFIER => {
            if let Some(imod_id) = args.first().map(|a| a.as_u32()) {
                if imod_id != 0 {
                    report.imod_events.push((imod_id, false));
                }
            }
            0.0
        }
        FN_IS_IMAGESPACE_ACTIVE => {
            let imod_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if ctx.active_imods.contains(&imod_id) {
                1.0
            } else {
                0.0
            }
        }
        FN_ENABLE_PLAYER_CONTROLS => {
            report.controls_disabled = Some(false);
            0.0
        }
        FN_DISABLE_PLAYER_CONTROLS => {
            report.controls_disabled = Some(true);
            0.0
        }
        FN_GET_PLAYER_CONTROLS_DISABLED => {
            if ctx.controls_disabled { 1.0 } else { 0.0 }
        }
        FN_SHOW_BARTER_MENU => {
            let discount = args.first().map(|a| a.as_i32()).unwrap_or(0);
            report.open_barter_discount = Some(discount);
            0.0
        }
        FN_SHOW_REPAIR_MENU => {
            report.open_repair_menu = true;
            0.0
        }
        FN_SHOW_TUTORIAL_MENU => {
            if let Some(mid) = args.first().map(|a| a.as_u32()) {
                if mid != 0 {
                    report.queued_messages.push(mid);
                }
            }
            0.0
        }

        // ---- AI / Package Director ----
        FN_ADD_SCRIPT_PACKAGE => {
            if let Some(pkg_id) = args.first().map(|a| a.as_u32()) {
                if pkg_id != 0 {
                    rpg.script_locals.insert((effective_target, 0xFF10), pkg_id as f32);
                    report.script_packages.push((effective_target, Some(pkg_id)));
                }
            }
            0.0
        }
        FN_REMOVE_SCRIPT_PACKAGE => {
            rpg.script_locals.remove(&(effective_target, 0xFF10));
            report.script_packages.push((effective_target, None));
            0.0
        }
        FN_EVALUATE_PACKAGE | FN_RESET_AI => {
            report.evaluate_package_refs.push(effective_target);
            0.0
        }
        FN_GET_IS_CURRENT_PACKAGE => {
            let pkg_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let active = rpg
                .script_locals
                .get(&(effective_target, 0xFF10))
                .map(|&v| v as u32)
                .unwrap_or(0);
            if pkg_id != 0 && active == pkg_id { 1.0 } else { 0.0 }
        }
        FN_GET_CURRENT_AI_PACKAGE => rpg
            .script_locals
            .get(&(effective_target, 0xFF10))
            .copied()
            .unwrap_or(0.0) as f64,
        FN_GET_CURRENT_AI_PROCEDURE => 0.0,
        FN_PLAY_IDLE => {
            if let Some(arg) = args.first() {
                let idle = arg.as_text();
                if !idle.is_empty() {
                    report.play_idles.push((effective_target, idle.to_string()));
                }
            }
            0.0
        }
        FN_IS_CURRENT_FURNITURE_REF => {
            let furn_ref = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let cur = rpg
                .script_locals
                .get(&(effective_target, 0xFF12))
                .map(|&v| v as u32)
                .unwrap_or(0);
            if furn_ref != 0 && cur == furn_ref { 1.0 } else { 0.0 }
        }
        FN_GET_FURNITURE_MARKER_ID => rpg
            .script_locals
            .get(&(effective_target, 0xFF13))
            .copied()
            .unwrap_or(-1.0) as f64,
        FN_GET_SITTING => {
            let sitting = rpg
                .script_locals
                .get(&(effective_target, 0xFF12))
                .map(|&v| v != 0.0)
                .unwrap_or(false);
            if sitting { 3.0 } else { 0.0 }
        }
        FN_SET_ALERT => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF14), v as f32);
            0.0
        }
        FN_GET_IS_ALERTED => {
            let flagged = rpg
                .script_locals
                .get(&(effective_target, 0xFF14))
                .map(|&v| v.abs() > 0.5)
                .unwrap_or(false);
            if flagged || ctx.alerted_refs.contains(&effective_target) {
                1.0
            } else {
                0.0
            }
        }
        FN_SET_UNCONSCIOUS => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF15), v as f32);
            0.0
        }
        FN_GET_UNCONSCIOUS => *rpg.script_locals.get(&(effective_target, 0xFF15)).unwrap_or(&0.0) as f64,
        FN_SET_RESTRAINED => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF16), v as f32);
            0.0
        }
        FN_GET_RESTRAINED => *rpg.script_locals.get(&(effective_target, 0xFF16)).unwrap_or(&0.0) as f64,
        FN_SET_PLAYER_TEAMMATE => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF17), v as f32);
            0.0
        }
        FN_GET_PLAYER_TEAMMATE => *rpg.script_locals.get(&(effective_target, 0xFF17)).unwrap_or(&0.0) as f64,

        // ---- Dialogue / Multi-NPC Scenes ----
        FN_START_CONVERSATION => {
            let conv_target = args.first().map(|a| a.as_u32()).filter(|&id| id != 0);
            let topic_id = args.get(1).map(|a| a.as_u32()).unwrap_or(0);
            if topic_id != 0 {
                report.say_requests.push(SayRequest {
                    kind: SayKind::StartConversation,
                    speaker_ref_id: effective_target,
                    target_ref_id: conv_target,
                    topic_id,
                });
            }
            0.0
        }
        FN_SAY => {
            let topic_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if topic_id != 0 {
                report.say_requests.push(SayRequest {
                    kind: SayKind::Say,
                    speaker_ref_id: effective_target,
                    target_ref_id: None,
                    topic_id,
                });
            }
            0.0
        }
        FN_SAY_TO => {
            let target_id = args.first().map(|a| a.as_u32()).filter(|&id| id != 0);
            let topic_id = args.get(1).map(|a| a.as_u32()).unwrap_or(0);
            if topic_id != 0 {
                report.say_requests.push(SayRequest {
                    kind: SayKind::SayTo,
                    speaker_ref_id: effective_target,
                    target_ref_id: target_id,
                    topic_id,
                });
            }
            0.0
        }
        FN_IS_TALKING => {
            if ctx.talking_refs.contains(&effective_target) {
                1.0
            } else {
                0.0
            }
        }
        FN_ADD_TOPIC => {
            if let Some(tid) = args.first().map(|a| a.as_u32()) {
                report.added_topics.push(tid);
            }
            0.0
        }

        // ---- Combat, Factions, Reputation & Karma ----
        FN_IS_IN_COMBAT => {
            if ctx.combat_refs.iter().any(|&(a, _)| a == effective_target) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_COMBAT_TARGET => ctx
            .combat_refs
            .iter()
            .find(|&&(a, _)| a == effective_target)
            .map(|&(_, tgt)| tgt as f64)
            .unwrap_or(0.0),
        FN_GET_SHOULD_ATTACK => {
            let other = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            if ctx
                .combat_refs
                .iter()
                .any(|&(a, t)| a == effective_target && t == other)
            {
                1.0
            } else {
                0.0
            }
        }
        FN_START_COMBAT => {
            let target = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(PLAYER_REF_ID);
            report.combat_starts.push((effective_target, target));
            0.0
        }
        FN_STOP_COMBAT => {
            report.combat_stops.push(effective_target);
            0.0
        }
        FN_ADD_TO_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let rank = args.get(1).map(|a| a.as_i32().clamp(-128, 127) as i8).unwrap_or(0);
            if fac_id != 0 {
                rpg.script_locals
                    .insert((effective_target, 0xC000 | (fac_id as u16 & 0x3FFF)), (rank as f32) + 1.0);
                report
                    .faction_memberships
                    .push((effective_target, fac_id, Some(rank)));
            }
            0.0
        }
        FN_REMOVE_FROM_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if fac_id != 0 {
                rpg.script_locals
                    .remove(&(effective_target, 0xC000 | (fac_id as u16 & 0x3FFF)));
                report
                    .faction_memberships
                    .push((effective_target, fac_id, None));
            }
            0.0
        }
        FN_GET_IN_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if fac_id == 0 {
                return 0.0;
            }
            let in_runtime = rpg
                .script_locals
                .contains_key(&(effective_target, 0xC000 | (fac_id as u16 & 0x3FFF)));
            let in_base = esm
                .npcs
                .get(&ctx.self_base_id)
                .map(|n| n.factions.iter().any(|&(f, _)| f == fac_id))
                .unwrap_or(false);
            if in_runtime || in_base { 1.0 } else { 0.0 }
        }
        FN_SET_FACTION_RANK => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let rank = args.get(1).map(|a| a.as_i32().clamp(-128, 127) as i8).unwrap_or(0);
            if fac_id != 0 {
                if rank < 0 {
                    rpg.script_locals
                        .remove(&(effective_target, 0xC000 | (fac_id as u16 & 0x3FFF)));
                    report
                        .faction_memberships
                        .push((effective_target, fac_id, None));
                } else {
                    rpg.script_locals
                        .insert((effective_target, 0xC000 | (fac_id as u16 & 0x3FFF)), (rank as f32) + 1.0);
                    report
                        .faction_memberships
                        .push((effective_target, fac_id, Some(rank)));
                }
            }
            0.0
        }
        FN_SET_ENEMY => {
            if let (Some(fa), Some(fb)) = (args.first(), args.get(1)) {
                report.faction_reactions.push((fa.as_u32(), fb.as_u32(), true));
            }
            0.0
        }
        FN_SET_ALLY => {
            if let (Some(fa), Some(fb)) = (args.first(), args.get(1)) {
                report.faction_reactions.push((fa.as_u32(), fb.as_u32(), false));
            }
            0.0
        }
        FN_SET_FACTION_REACTION => {
            if let (Some(fa), Some(fb), Some(val)) = (args.first(), args.get(1), args.get(2)) {
                report
                    .faction_reactions
                    .push((fa.as_u32(), fb.as_u32(), val.as_i32() <= 1));
            }
            0.0
        }
        FN_ADD_REPUTATION | FN_ADD_REPUTATION_EXACT => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_positive = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            let raw_amt = args.get(2).map(|a| a.as_f32()).unwrap_or(1.0);
            let pts = if func_op == FN_ADD_REPUTATION_EXACT {
                raw_amt.max(0.0)
            } else {
                reputation_scale_to_points(raw_amt)
            };
            if rep_id != 0 && pts > 0.0 {
                let scale = esm
                    .reputations
                    .get(&rep_id)
                    .map(|r| r.positive_threshold.max(10.0))
                    .unwrap_or(30.0);
                let entry = rpg.reputations.entry(rep_id).or_insert((0.0, 0.0));
                let (old_fame, old_infamy) = *entry;
                if is_positive {
                    entry.0 = (entry.0 + pts).min(scale);
                } else {
                    entry.1 = (entry.1 + pts).min(scale);
                }
                let (new_fame, new_infamy) = *entry;
                report.reputation_changes.push(ReputationDelta {
                    rep_id,
                    is_positive,
                    delta_points: pts,
                    old_fame,
                    old_infamy,
                    new_fame,
                    new_infamy,
                });
            }
            0.0
        }
        FN_REMOVE_REPUTATION => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_positive = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            let raw_amt = args.get(2).map(|a| a.as_f32()).unwrap_or(1.0);
            let pts = reputation_scale_to_points(raw_amt);
            if rep_id != 0 && pts > 0.0 {
                let entry = rpg.reputations.entry(rep_id).or_insert((0.0, 0.0));
                let (old_fame, old_infamy) = *entry;
                if is_positive {
                    entry.0 = (entry.0 - pts).max(0.0);
                } else {
                    entry.1 = (entry.1 - pts).max(0.0);
                }
                let (new_fame, new_infamy) = *entry;
                report.reputation_changes.push(ReputationDelta {
                    rep_id,
                    is_positive,
                    delta_points: -pts,
                    old_fame,
                    old_infamy,
                    new_fame,
                    new_infamy,
                });
            }
            0.0
        }
        FN_SET_REPUTATION => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_positive = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            let val = args.get(2).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if rep_id != 0 {
                let entry = rpg.reputations.entry(rep_id).or_insert((0.0, 0.0));
                let (old_fame, old_infamy) = *entry;
                if is_positive {
                    entry.0 = val;
                } else {
                    entry.1 = val;
                }
                let (new_fame, new_infamy) = *entry;
                report.reputation_changes.push(ReputationDelta {
                    rep_id,
                    is_positive,
                    delta_points: if is_positive { new_fame - old_fame } else { new_infamy - old_infamy },
                    old_fame,
                    old_infamy,
                    new_fame,
                    new_infamy,
                });
            }
            0.0
        }
        FN_GET_REPUTATION => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_fame = args.get(1).map(|a| a.as_i32()).unwrap_or(0) == 0;
            let (fame, infamy) = rpg.reputations.get(&rep_id).copied().unwrap_or((0.0, 0.0));
            if is_fame { fame as f64 } else { infamy as f64 }
        }
        FN_GET_REPUTATION_THRESHOLD => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let is_fame = args.get(1).map(|a| a.as_i32()).unwrap_or(0) == 0;
            let (fame, infamy) = rpg.reputations.get(&rep_id).copied().unwrap_or((0.0, 0.0));
            let score = if is_fame { fame } else { infamy };
            let scale = esm
                .reputations
                .get(&rep_id)
                .map(|r| {
                    if is_fame {
                        r.positive_threshold
                    } else {
                        r.negative_threshold
                    }
                })
                .unwrap_or(30.0);
            reputation_tier_for_score(score, scale) as f64
        }
        FN_REWARD_KARMA => {
            let delta = args.first().map(|a| a.as_f32()).unwrap_or(0.0);
            let key = (PLAYER_REF_ID, 0xFF20);
            let cur = *rpg.script_locals.get(&key).unwrap_or(&0.0);
            rpg.script_locals.insert(key, (cur + delta).clamp(-1000.0, 1000.0));
            0.0
        }
        FN_SET_DESTROYED => {
            let val = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            rpg.script_locals
                .insert((effective_target, 0xFF02), if val { 1.0 } else { 0.0 });
            report.destroyed_refs.push((effective_target, val));
            0.0
        }
        FN_GET_DESTROYED => {
            if *rpg.script_locals.get(&(effective_target, 0xFF02)).unwrap_or(&0.0) > 0.5 {
                1.0
            } else {
                0.0
            }
        }
        FN_SET_ESSENTIAL => {
            let actor_id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let flag = args.get(1).map(|a| a.as_i32()).unwrap_or(1);
            rpg.script_locals.insert((actor_id, 0xFF03), flag as f32);
            0.0
        }

        // ---- Quests & Stages (with real QUST stage result script execution!) ----
        FN_REWARD_XP => {
            let amount = args.first().map(|a| a.as_i32().max(0) as u32).unwrap_or(0);
            if amount > 0 {
                report.xp_awarded = report.xp_awarded.saturating_add(amount);
                if let Some(lvl_msg) = rpg.award_xp(amount) {
                    report.messages.push(lvl_msg);
                } else {
                    report.messages.push(format!("+{amount} XP"));
                }
            }
            0.0
        }
        FN_START_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                ensure_quest_entry(esm, rpg, qid);
            }
            0.0
        }
        FN_STOP_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                if let Some(q) = rpg.quests.iter_mut().find(|q| q.quest_id == qid) {
                    q.completed = true;
                }
            }
            0.0
        }
        FN_COMPLETE_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                let q = ensure_quest_entry(esm, rpg, qid);
                if !q.completed {
                    q.completed = true;
                    report.messages.push(format!("Quest Completed: {}", q.title));
                }
            }
            0.0
        }
        FN_GET_QUEST_RUNNING => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.quests.iter().any(|q| q.quest_id == qid && !q.completed) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_QUEST_COMPLETED => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.quests.iter().any(|q| q.quest_id == qid && q.completed) {
                1.0
            } else {
                0.0
            }
        }
        FN_SET_STAGE => {
            if let (Some(qid), Some(stage)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_i32() as i16),
            ) {
                let already_done = rpg.completed_stages.contains(&(qid, stage));
                let q = ensure_quest_entry(esm, rpg, qid);
                q.stage = stage;
                let stage_scripts: Vec<CompiledScript> =
                    if let Some(qrec) = esm.quests.get(&qid) {
                        if let Some(st) = qrec.stages.iter().find(|s| s.index == stage) {
                            if !st.log_entry.is_empty() {
                                q.objective = st.log_entry.clone();
                            }
                            st.result_scripts.clone()
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
                let title = q.title.clone();
                rpg.completed_stages.insert((qid, stage));
                if !already_done {
                    report.messages.push(format!("Quest Updated: {title}"));
                    // Execute authentic `QUST` stage result `SCDA` scripts!
                    if !stage_scripts.is_empty() && ctx.stage_recursion_depth < 4 {
                        let mut sub_ctx = ctx.clone();
                        sub_ctx.owner_id = qid;
                        sub_ctx.block_filter = None;
                        sub_ctx.stage_recursion_depth = ctx.stage_recursion_depth + 1;
                        for rs in &stage_scripts {
                            let sub_rep = ScriptVm::execute_compiled(rs, esm, rpg, &sub_ctx);
                            report.merge(sub_rep);
                        }
                    }
                }
            }
            0.0
        }
        FN_GET_STAGE => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            rpg.quests
                .iter()
                .find(|q| q.quest_id == qid)
                .map(|q| q.stage as f64)
                .unwrap_or(0.0)
        }
        FN_GET_STAGE_DONE => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let st = args.get(1).map(|a| a.as_i32() as i16).unwrap_or(0);
            let done = rpg.completed_stages.contains(&(qid, st))
                || rpg.quests.iter().any(|q| q.quest_id == qid && q.stage >= st);
            if done { 1.0 } else { 0.0 }
        }
        FN_SET_OBJECTIVE_DISPLAYED => {
            if let (Some(qid), Some(oidx), Some(val)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_i32()),
                args.get(2).map(|a| a.as_i32()),
            ) {
                if val != 0 {
                    rpg.displayed_objectives.insert((qid, oidx));
                    let q = ensure_quest_entry(esm, rpg, qid);
                    if let Some(qrec) = esm.quests.get(&qid) {
                        if let Some(obj) = qrec.objectives.iter().find(|o| o.index == oidx) {
                            q.objective = obj.text.clone();
                            report.messages.push(format!("Objective: {}", obj.text));
                        }
                    }
                } else {
                    rpg.displayed_objectives.remove(&(qid, oidx));
                }
            }
            0.0
        }
        FN_SET_OBJECTIVE_COMPLETED => {
            if let (Some(qid), Some(oidx), Some(val)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_i32()),
                args.get(2).map(|a| a.as_i32()),
            ) {
                if val != 0 {
                    rpg.completed_objectives.insert((qid, oidx));
                    if let Some(qrec) = esm.quests.get(&qid) {
                        if let Some(obj) = qrec.objectives.iter().find(|o| o.index == oidx) {
                            report.messages.push(format!("Completed: {}", obj.text));
                        }
                    }
                } else {
                    rpg.completed_objectives.remove(&(qid, oidx));
                }
            }
            0.0
        }
        FN_GET_OBJECTIVE_DISPLAYED => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let oidx = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            if rpg.displayed_objectives.contains(&(qid, oidx)) { 1.0 } else { 0.0 }
        }
        FN_GET_OBJECTIVE_COMPLETED => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let oidx = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            if rpg.completed_objectives.contains(&(qid, oidx)) { 1.0 } else { 0.0 }
        }

        // ---- Actor Values, Skills, Perks, Health ----
        FN_RESTORE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let amt = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if av == 16 && is_player {
                let before = rpg.hp;
                rpg.hp = (rpg.hp + amt).min(rpg.max_hp);
                let healed = (rpg.hp - before).max(0.0);
                report.healed_hp += healed;
                if healed > 0.0 {
                    report.messages.push(format!("Restored +{:.0} HP", healed));
                }
            } else if av == 17 && is_player {
                rpg.ap = (rpg.ap + amt).min(rpg.max_ap);
            }
            0.0
        }
        FN_DAMAGE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let amt = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if av == 16 && is_player {
                rpg.hp = (rpg.hp - amt).max(1.0);
            } else if av == 17 && is_player {
                rpg.ap = (rpg.ap - amt).max(0.0);
            }
            0.0
        }
        FN_RESET_HEALTH => {
            if is_player {
                let before = rpg.hp;
                rpg.hp = rpg.max_hp;
                let healed = (rpg.hp - before).max(0.0);
                report.healed_hp += healed;
                if healed > 0.0 {
                    report.messages.push(format!("Health Restored (+{:.0} HP)", healed));
                }
            }
            0.0
        }
        FN_GET_ACTOR_VALUE | FN_GET_BASE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            if is_player {
                player_actor_value(rpg, av) as f64
            } else {
                *rpg.script_locals
                    .get(&(effective_target, 0x8000 | (av as u16 & 0x7FFF)))
                    .unwrap_or(&0.0) as f64
            }
        }
        FN_GET_HEALTH_PERCENTAGE => {
            if is_player {
                (rpg.hp / rpg.max_hp.max(1.0)) as f64
            } else if rpg.dead_actors.contains(&effective_target) {
                0.0
            } else {
                1.0
            }
        }
        FN_SET_ACTOR_VALUE | FN_FORCE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let val = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            if is_player {
                set_player_actor_value(rpg, av, val);
            } else {
                rpg.script_locals
                    .insert((effective_target, 0x8000 | (av as u16 & 0x7FFF)), val);
                if av == 62 && (val - 1.0).abs() < 0.01 {
                    let before = rpg.hp;
                    rpg.hp = rpg.max_hp;
                    let healed = (rpg.hp - before).max(0.0);
                    report.healed_hp += healed;
                    report.messages.push(if healed > 0.0 {
                        format!("Patched up! Restored +{:.0} HP", healed)
                    } else {
                        "Patched up to full health!".to_string()
                    });
                }
            }
            0.0
        }
        FN_MOD_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let delta = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            if is_player {
                let cur = player_actor_value(rpg, av);
                set_player_actor_value(rpg, av, cur + delta);
            } else {
                let key = (effective_target, 0x8000 | (av as u16 & 0x7FFF));
                let cur = *rpg.script_locals.get(&key).unwrap_or(&0.0);
                rpg.script_locals.insert(key, cur + delta);
            }
            0.0
        }
        FN_IS_PLAYER_TAG_SKILL => {
            let av = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if let Some(sk) = Skill::from_av_index(av) {
                if rpg.tag_skills[sk.index()] { 1.0 } else { 0.0 }
            } else {
                0.0
            }
        }
        FN_SET_PLAYER_TAG_SKILL => {
            let av = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let flag = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            if let Some(sk) = Skill::from_av_index(av) {
                rpg.tag_skills[sk.index()] = flag;
            }
            0.0
        }
        FN_ADD_PERK => {
            let perk_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if perk_id != 0 {
                rpg.script_locals
                    .insert((PLAYER_REF_ID, 0xB000 | (perk_id as u16 & 0x0FFF)), 1.0);
            }
            0.0
        }
        FN_REMOVE_PERK => {
            let perk_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if perk_id != 0 {
                rpg.script_locals
                    .remove(&(PLAYER_REF_ID, 0xB000 | (perk_id as u16 & 0x0FFF)));
            }
            0.0
        }
        FN_HAS_PERK => {
            let perk_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if perk_id != 0
                && rpg
                    .script_locals
                    .contains_key(&(PLAYER_REF_ID, 0xB000 | (perk_id as u16 & 0x0FFF)))
            {
                1.0
            } else {
                0.0
            }
        }

        // ---- World, Refs, Positions, Locks & Doors ----
        FN_ENABLE => {
            rpg.disabled_refs.remove(&effective_target);
            report.enabled_refs.push(effective_target);
            0.0
        }
        FN_DISABLE | FN_MARK_FOR_DELETE => {
            rpg.disabled_refs.insert(effective_target);
            report.disabled_refs.push(effective_target);
            0.0
        }
        FN_GET_DISABLED => {
            if rpg.disabled_refs.contains(&effective_target) { 1.0 } else { 0.0 }
        }
        FN_UNLOCK => {
            rpg.unlocked_refs.insert(effective_target);
            report.unlocked_refs.push(effective_target);
            report.messages.push("Unlocked!".to_string());
            0.0
        }
        FN_LOCK => {
            let lvl = args.first().map(|a| a.as_i32().clamp(1, 255) as u8).unwrap_or(50);
            rpg.unlocked_refs.remove(&effective_target);
            report.locked_refs.push((effective_target, lvl));
            0.0
        }
        FN_GET_LOCKED => {
            if rpg.unlocked_refs.contains(&effective_target) { 0.0 } else { 1.0 }
        }
        FN_SET_OPEN_STATE => {
            let open = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF01), open as f32);
            0.0
        }
        FN_GET_OPEN_STATE => *rpg.script_locals.get(&(effective_target, 0xFF01)).unwrap_or(&0.0) as f64,
        FN_MOVE_TO => {
            if let Some(dest) = args.first().map(|a| a.as_u32()) {
                if dest != 0 {
                    report.moved_refs.push((effective_target, dest));
                }
            }
            0.0
        }
        FN_PLACE_AT_ME => {
            let base_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let count = args.get(1).map(|a| a.as_i32().max(1) as u32).unwrap_or(1);
            if base_id != 0 {
                report.spawned_objects.push((effective_target, base_id, count));
            }
            0.0
        }
        FN_GET_POS => {
            let axis = args.first().map(|a| a.as_axis()).unwrap_or(b'Z');
            let p = lookup_ref_pos(effective_target, ctx).unwrap_or(ctx.self_pos);
            match axis {
                b'X' => p[0] as f64,
                b'Y' => p[1] as f64,
                _ => p[2] as f64,
            }
        }
        FN_SET_POS => {
            let axis = args.first().map(|a| a.as_axis()).unwrap_or(b'Z');
            let val = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            report.set_positions.push((effective_target, axis, val));
            0.0
        }
        FN_GET_ANGLE | FN_GET_HEADING_ANGLE => 0.0,
        FN_GET_DISTANCE => {
            let other = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            if let (Some(a), Some(b)) = (
                lookup_ref_pos(effective_target, ctx),
                lookup_ref_pos(other, ctx),
            ) {
                let dx = a[0] - b[0];
                let dy = a[1] - b[1];
                let dz = a[2] - b[2];
                ((dx * dx + dy * dy + dz * dz) as f64).sqrt()
            } else {
                256.0
            }
        }
        FN_GET_ACTION_REF => ctx.action_ref_id as f64,
        FN_IS_ACTION_REF => {
            let q = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if q != 0 && q == ctx.action_ref_id { 1.0 } else { 0.0 }
        }
        FN_GET_SELF => ctx.self_ref_id as f64,
        FN_GET_CONTAINER | FN_GET_LINKED_REF => 0.0,
        FN_GET_IS_REFERENCE => {
            let id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if id != 0 && id == effective_target { 1.0 } else { 0.0 }
        }
        FN_GET_IS_ID => {
            let id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if id != 0 && (id == ctx.self_base_id || id == effective_target) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_IN_CELL => {
            let cid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if ctx.current_cell_id == Some(cid) { 1.0 } else { 0.0 }
        }
        FN_GET_IN_WORLDSPACE => {
            let wid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if ctx.current_worldspace_id == Some(wid) { 1.0 } else { 0.0 }
        }
        FN_GET_WEAPON_ANIM_TYPE => {
            if is_player {
                rpg.equipped_weapon
                    .and_then(|wid| esm.weapons.get(&wid))
                    .map(|w| w.anim_type as f64)
                    .unwrap_or(0.0)
            } else {
                3.0
            }
        }

        // ---- Sound, Notes, Globals, Misc ----
        FN_PLAY_SOUND | FN_PLAY_SOUND_3D => {
            if let Some(sid) = args.first().map(|a| a.as_u32()) {
                if let Some(soun) = esm.sounds.get(&sid) {
                    report.sounds.push(soun.filename.clone());
                }
            }
            0.0
        }
        FN_GET_GLOBAL_VALUE => {
            let gid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            rpg.get_global(esm, gid) as f64
        }
        FN_GET_CURRENT_TIME => ctx.current_hour as f64,
        FN_GET_DEAD => {
            let id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            if rpg.dead_actors.contains(&id) { 1.0 } else { 0.0 }
        }
        FN_GET_DEAD_COUNT => {
            let base_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.dead_actors.contains(&base_id) { 1.0 } else { 0.0 }
        }
        FN_KILL => {
            let victim = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            if victim != PLAYER_REF_ID {
                rpg.dead_actors.insert(victim);
            }
            0.0
        }
        FN_RESURRECT => {
            rpg.dead_actors.remove(&effective_target);
            0.0
        }
        FN_GET_RANDOM_PERCENT => {
            *rng_state = rng_state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((*rng_state >> 16) % 100) as f64
        }
        FN_GET_LEVEL => rpg.level as f64,
        FN_GET_IS_SEX => 0.0,
        FN_GET_SCALE => 1.0,
        FN_GET_KNOCKED_STATE => 0.0,
        FN_GET_PC_MISC_STAT => 0.0,
        FN_SET_HARDCORE => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((PLAYER_REF_ID, 0xFF21), v as f32);
            0.0
        }
        FN_ADD_NOTE => {
            if let Some(nid) = args.first().map(|a| a.as_u32()) {
                rpg.notes.insert(nid);
            }
            0.0
        }
        FN_REMOVE_NOTE => {
            if let Some(nid) = args.first().map(|a| a.as_u32()) {
                rpg.notes.remove(&nid);
            }
            0.0
        }
        FN_GET_HAS_NOTE => {
            let nid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.notes.contains(&nid) { 1.0 } else { 0.0 }
        }

        // ---- Benign recognized FNV opcodes (cleanly accounted for, zero diagnostic noise) ----
        FN_ACTIVATE
        | FN_ADD_SPELL
        | FN_REMOVE_SPELL
        | FN_CAST_IMMEDIATE_ON_SELF
        | FN_SET_ANGLE
        | FN_PLAY_GROUP
        | FN_LOOK
        | FN_STOP_LOOK
        | FN_SET_COMBAT_STYLE
        | FN_SHOW_RACE_MENU
        | FN_SHOW_TRAIT_MENU
        | FN_SHOW_BARBER_MENU
        | FN_SET_GHOST
        | FN_SET_OWNERSHIP
        | FN_CLEAR_OWNERSHIP
        | FN_SET_SCALE
        | FN_RESET_3D_STATE
        | FN_ADD_ACHIEVEMENT
        | FN_SET_ALL_REACHABLE
        | FN_SET_ALL_VISIBLE
        | FN_AUTOSAVE
        | FN_SET_DISPOSITION
        | FN_PIPBOY_RADIO
        | FN_PIPBOY_RADIO_OFF => 0.0,

        // Unknown / long-tail opcode: record non-fatal diagnostic counter and continue safely.
        other => {
            report.unknown_opcodes.push(other);
            0.0
        }
    }
}

fn ensure_quest_entry<'a>(esm: &EsmIndex, rpg: &'a mut RpgState, qid: u32) -> &'a mut QuestProgress {
    if let Some(pos) = rpg.quests.iter().position(|q| q.quest_id == qid) {
        return &mut rpg.quests[pos];
    }
    let (edid, title, objective) = if let Some(qrec) = esm.quests.get(&qid) {
        let t = if !qrec.full_name.is_empty() {
            qrec.full_name.clone()
        } else {
            qrec.edid.clone()
        };
        let obj = qrec
            .objectives
            .first()
            .map(|o| o.text.clone())
            .unwrap_or_default();
        (qrec.edid.clone(), t, obj)
    } else {
        (format!("Quest_{qid:08x}"), format!("Quest 0x{qid:08x}"), String::new())
    };
    rpg.quests.push(QuestProgress {
        quest_id: qid,
        edid,
        title,
        stage: 0,
        completed: false,
        objective,
    });
    rpg.quests.last_mut().unwrap()
}

fn player_actor_value(rpg: &RpgState, av: i32) -> f32 {
    if av >= 0 {
        if let Some(v) = rpg.actor_value(av as u32) {
            return v as f32;
        }
    }
    match av {
        16 => rpg.hp,
        17 => rpg.ap,
        _ => 0.0,
    }
}

fn set_player_actor_value(rpg: &mut RpgState, av: i32, val: f32) {
    match av {
        5..=11 => rpg.special[(av - 5) as usize] = val.round().clamp(1.0, 10.0) as u8,
        16 => rpg.hp = val.clamp(1.0, rpg.max_hp),
        17 => rpg.ap = val.clamp(0.0, rpg.max_ap),
        _ => {}
    }
}

#[inline]
fn resolve_scro(refs: &[u32], scro_idx: u16) -> Option<u32> {
    if scro_idx == 0 {
        return None;
    }
    refs.get((scro_idx - 1) as usize).copied()
}

#[inline]
fn u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn i32_le(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn f64_le(b: &[u8], off: usize) -> f64 {
    f64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{QuestRecord, QuestStage, ReputationRecord, ScriptVar};
    use std::collections::HashMap;
    use std::path::PathBuf;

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

    fn hex_bytes(s: &str) -> Vec<u8> {
        let clean: String = s.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        (0..clean.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&clean[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn scda_vm_runs_real_night_quest_global_branching_script() {
        let scda = hex_bytes(
            "1d000000 10000600 0000 48000000 \
             16002000 0100 1c00 205812100000 203231 203e3d 205812100000 20342e3330 203c 207c7c \
             15000700 470100 0200 2031 \
             17000200 0100 \
             15000700 470100 0200 2030 \
             19000000 11000000",
        );
        let refs = vec![0x0017_6537];
        let esm = empty_esm();
        let mut rpg = RpgState::default();

        let ctx_day = ScriptContext {
            current_hour: 15.5,
            block_filter: Some(BLOCK_GAME_MODE),
            ..Default::default()
        };
        let rep_day = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx_day);
        assert!(rep_day.instructions_executed >= 5);
        assert_eq!(rpg.get_global(&esm, 0x0017_6537), 0.0);

        let ctx_night = ScriptContext {
            current_hour: 22.5,
            block_filter: Some(BLOCK_GAME_MODE),
            ..Default::default()
        };
        let _ = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx_night);
        assert_eq!(rpg.get_global(&esm, 0x0017_6537), 1.0);
    }

    #[test]
    fn scda_vm_runs_real_barter_xp_additem_restoreav_and_unlock_scripts() {
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        rpg.hp = 45.0;
        rpg.caps = 50;

        let chet_scda = hex_bytes(
            "16001800 0100 1400 20583f120a0002007201006e00000000 2032 203e \
             73110700 0100 6e4b000000 \
             18001400 0100 1000 20583b100a0002007202006e64000000 \
             73110700 0100 6e32000000 \
             17000200 0100 \
             73110200 0000 \
             19000000",
        );
        let rep = ScriptVm::execute(
            &chet_scda,
            &[0x0010_4c22, 0x0015_ec5b],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert_eq!(rep.open_barter_discount, Some(0));

        let trudy_scda = hex_bytes(
            "77110700 0100 6e19000000 \
             1c00 0100 02100a00 0200 720200 6e19000000",
        );
        let rep2 = ScriptVm::execute(
            &trudy_scda,
            &[PLAYER_REF_ID, CAPS_FORM_ID],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert_eq!(rep2.xp_awarded, 25);
        assert_eq!(rpg.xp, 25);
        assert_eq!(rpg.caps, 75);

        let heal_scda = hex_bytes(
            "1c00 0100 52100a00 0200 720200 6e0a000000 \
             1c00 0100 82110d00 0200 1000 7a0000000000005940",
        );
        let rep3 = ScriptVm::execute(
            &heal_scda,
            &[PLAYER_REF_ID, CAPS_FORM_ID],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert_eq!(rpg.caps, 65);
        assert!((rpg.hp - rpg.max_hp).abs() < 1e-3);
        assert!(rep3.healed_hp > 70.0);

        let unlock_scda = hex_bytes("1c00 0100 73100200 0000");
        let rep4 = ScriptVm::execute(
            &unlock_scda,
            &[0x0010_873f],
            &esm,
            &mut rpg,
            &ScriptContext::default(),
        );
        assert!(rpg.unlocked_refs.contains(&0x0010_873f));
        assert_eq!(rep4.unlocked_refs, vec![0x0010_873f]);
    }

    #[test]
    fn scda_vm_dispatches_trigger_enter_start_conversation_and_cross_quest_vars() {
        // Authentic `Begin OnTriggerEnter player` bytecode structure:
        // checks local[1]==0 && r1.GetShouldAttack(player)==0 -> sets local[1]=1,
        // calls r1.StartConversation(r3, r4), sets r5.var[10]=1, disables self!
        let scda = hex_bytes(
            "1d000000 \
             10000b00 1a00 72000000 0100 720200 \
             16002300 0500 1f00 207301002030203d3d20720100584210050001007202002030203d3d202626 \
             15000700 730100 0200 2031 \
             1c000100 56101800 0600 720300 720400 720100 720300 6e00000000 6e00000000 \
             15000a00 720500 730a00 0200 2031 \
             22100200 0000 \
             bb110000 \
             19000000 \
             11000000",
        );
        let refs = vec![
            0x0010_4C68, // JoeCobbRef
            PLAYER_REF_ID,
            0x0010_4C6D, // TrudyRef
            0x0010_4DE7, // GSJoeCobbIntro DIAL
            0x0010_4EAE, // VMS16 QUST
        ];
        let mut scripts = HashMap::new();
        scripts.insert(
            0x0010_5D4E,
            ScriptRecord {
                form_id: 0x0010_5D4E,
                edid: "VMS16QuestScript".into(),
                script_type: 1,
                ref_count: 0,
                compiled_size: 0,
                var_count: 10,
                bytecode: Vec::new(),
                vars: vec![ScriptVar {
                    index: 10,
                    var_type: 1,
                    name: "bMetJoeCobb".into(),
                }],
                refs: Vec::new(),
            },
        );
        let mut quests = HashMap::new();
        quests.insert(
            0x0010_4EAE,
            QuestRecord {
                form_id: 0x0010_4EAE,
                edid: "VMS16".into(),
                full_name: "Ghost Town Gunfight".into(),
                script_id: Some(0x0010_5D4E),
                stages: Vec::new(),
                objectives: Vec::new(),
            },
        );
        let mut esm = empty_esm();
        esm.scripts = scripts;
        esm.quests = quests;
        let mut rpg = RpgState::default();

        // Wrong actor entering trigger must be filtered out by `Begin OnTriggerEnter player`!
        let ctx_npc = ScriptContext {
            owner_id: 0x0010_521E,
            self_ref_id: 0x0010_521E,
            block_filter: Some(BLOCK_ON_TRIGGER_ENTER),
            event_param_id: Some(0x0010_4E85), // SunnyRef, not player
            ..Default::default()
        };
        let rep_npc = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx_npc);
        assert_eq!(rep_npc.blocks_entered, 0);
        assert!(rep_npc.say_requests.is_empty());

        // Player entering trigger executes StartConversation + cross-quest var write!
        let ctx_player = ScriptContext {
            owner_id: 0x0010_521E,
            self_ref_id: 0x0010_521E,
            block_filter: Some(BLOCK_ON_TRIGGER_ENTER),
            event_param_id: Some(PLAYER_REF_ID),
            ..Default::default()
        };
        let rep_player = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx_player);
        assert_eq!(rep_player.blocks_entered, 1);
        assert_eq!(rep_player.say_requests.len(), 1);
        assert_eq!(rep_player.say_requests[0].kind, SayKind::StartConversation);
        assert_eq!(rep_player.say_requests[0].speaker_ref_id, 0x0010_4C68);
        assert_eq!(rep_player.say_requests[0].target_ref_id, Some(0x0010_4C6D));
        assert_eq!(rep_player.say_requests[0].topic_id, 0x0010_4DE7);
        assert_eq!(get_quest_var(&esm, &rpg, 0x0010_4EAE, "bMetJoeCobb"), Some(1.0));
        assert!(rpg.disabled_refs.contains(&0x0010_521E));
    }

    #[test]
    fn scda_vm_runs_setstage_result_scripts_reputation_packages_button_and_unknown_opcode() {
        let mut esm = empty_esm().with_reputations(HashMap::from([(
            0x0010_4C22,
            ReputationRecord {
                form_id: 0x0010_4C22,
                edid: "RepNVGoodsprings".into(),
                full_name: "Goodsprings".into(),
                icon: String::new(),
                positive_threshold: 15.0,
                negative_threshold: 15.0,
            },
        )]));

        // Stage 100 result script adds Goodsprings Fame 5 (+15 pts -> Tier 3 Idolized!) + AddScriptPackage + evp
        let stage100_scda = hex_bytes(
            "3912 0f00 0300 720100 6e01000000 6e05000000 \
             1c00 0200 9710 0500 0100 720300 \
             1c00 0200 5e10 0000",
        );
        esm.quests.insert(
            0x0010_4EAE,
            QuestRecord {
                form_id: 0x0010_4EAE,
                edid: "VMS16".into(),
                full_name: "Ghost Town Gunfight".into(),
                script_id: None,
                stages: vec![QuestStage {
                    index: 100,
                    log_entry: "Defended Goodsprings!".into(),
                    result_scripts: vec![CompiledScript {
                        bytecode: stage100_scda,
                        refs: vec![0x0010_4C22, 0x0010_4C68, 0x0016_ADDC],
                    }],
                }],
                objectives: Vec::new(),
            },
        );

        let mut rpg = RpgState::default();
        // Script calls SetStage VMS16 100, ShowMessage 0x9871a, Set local[1] to GetButtonPressed, and an unknown opcode 0x1FFF
        let caller_scda = hex_bytes(
            "3910 0a00 0200 720100 6e64000000 \
             5910 0500 0100 720200 \
             1500 0b00 730100 0600 20581f100000 \
             ff1f 0200 0000",
        );
        let ctx = ScriptContext {
            owner_id: 0x9999,
            last_button_pressed: Some(2),
            ..Default::default()
        };
        let rep = ScriptVm::execute(
            &caller_scda,
            &[0x0010_4EAE, 0x0009_871A],
            &esm,
            &mut rpg,
            &ctx,
        );

        assert_eq!(rep.queued_messages, vec![0x0009_871A]);
        assert!(rep.consumed_button_press);
        assert_eq!(rpg.script_locals.get(&(0x9999, 1)), Some(&2.0));
        assert_eq!(rep.reputation_changes.len(), 1);
        assert_eq!(rep.reputation_changes[0].new_fame, 15.0);
        assert_eq!(
            reputation_tier_for_score(rep.reputation_changes[0].new_fame, 15.0),
            3
        );
        assert_eq!(rep.script_packages, vec![(0x0010_4C68, Some(0x0016_ADDC))]);
        assert_eq!(rep.evaluate_package_refs, vec![0x0010_4C68]);
        assert_eq!(rep.unknown_opcodes, vec![0x1FFF]);
    }
}
