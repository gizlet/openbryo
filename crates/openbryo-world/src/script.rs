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

use crate::rpg::{DetectionNoiseEvent, QuestProgress, RpgState, Skill};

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
/// In Bethesda GECK / Fallout: New Vegas `SCDA`, `Begin OnPackageDone` compiles to `0x0010`
/// (same block type ID as `OnPackageEnd`; verified against `FalloutNV.esm`).
pub const BLOCK_ON_PACKAGE_DONE: u16 = 0x0010;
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
pub const FN_MENU_MODE: u16 = 0x1024;
pub const FN_PLACE_AT_ME: u16 = 0x1025;
pub const FN_PLAY_SOUND: u16 = 0x1026;
pub const FN_GET_DEAD: u16 = 0x102E;
pub const FN_GET_ITEM_COUNT: u16 = 0x102F;
pub const FN_SAY: u16 = 0x1033;
pub const FN_SAY_TO: u16 = 0x1034;
pub const FN_GET_SCRIPT_VARIABLE: u16 = 0x1035;
pub const FN_START_QUEST: u16 = 0x1036;
pub const FN_STOP_QUEST: u16 = 0x1037;
pub const FN_GET_QUEST_RUNNING: u16 = 0x1038;
pub const FN_SET_STAGE: u16 = 0x1039;
pub const FN_GET_STAGE: u16 = 0x103A;
pub const FN_GET_STAGE_DONE: u16 = 0x103B;
pub const FN_GET_SHOULD_ATTACK: u16 = 0x1042;
pub const FN_GET_IN_CELL: u16 = 0x1043;
pub const FN_GET_IN_CELL_PARAM: u16 = 0x10E6;
pub const FN_IS_WATER_OBJECT: u16 = 0x1130;
pub const FN_GET_IS_SEX: u16 = 0x1046;
pub const FN_GET_IN_FACTION: u16 = 0x1047;
pub const FN_GET_IS_CLASS: u16 = 0x1044;
pub const FN_GET_IS_ID: u16 = 0x1048;
pub const FN_GET_GLOBAL_VALUE: u16 = 0x104A;
pub const FN_GET_RANDOM_PERCENT: u16 = 0x104D;
pub const FN_GET_LEVEL: u16 = 0x1050;
pub const FN_REMOVE_ITEM: u16 = 0x1052;
pub const FN_GET_DEAD_COUNT: u16 = 0x1054;
pub const FN_SHOW_MAP: u16 = 0x1055;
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
pub const FN_IS_WEAPON_OUT: u16 = 0x1065;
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
pub(crate) const RESTRAINED_SLOT: u16 = 0xFF16;
pub const FN_SET_RESTRAINED: u16 = 0x10F3;
pub const FN_GET_RESTRAINED: u16 = 0x10F4;
pub const FN_FORCE_ACTOR_VALUE: u16 = 0x110E;
pub const FN_PLAY_BINK: u16 = 0x1114;
pub const FN_GET_BASE_ACTOR_VALUE: u16 = 0x1115;
pub const FN_SET_OWNERSHIP: u16 = 0x1117;
pub const FN_SET_CELL_PUBLIC_FLAG: u16 = 0x1119;
pub const FN_IS_SNEAKING: u16 = 0x111E;
pub const FN_IS_IN_COMBAT: u16 = 0x1121;
pub const FN_FORCE_WEATHER: u16 = 0x112D;
pub const FN_SET_LEVEL: u16 = 0x1133;
pub const FN_IS_IN_INTERIOR: u16 = 0x1135;
pub const FN_GET_IN_WORLDSPACE: u16 = 0x1136;
pub const FN_GET_PC_MISC_STAT: u16 = 0x1138;
pub const FN_SET_SCALE: u16 = 0x113C;
pub const FN_RESET_3D_STATE: u16 = 0x1146;
pub const FN_ADD_ACHIEVEMENT: u16 = 0x114A;
pub const FN_RESET_HEALTH: u16 = 0x1150;
pub const FN_RELEASE_WEATHER_OVERRIDE: u16 = 0x1158;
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
pub const FN_SET_GLOBAL_TIME_MULTIPLIER: u16 = 0x1186;
pub const FN_CLEAR_OWNERSHIP: u16 = 0x118C;
pub const FN_PLAY_IDLE: u16 = 0x1190;
pub const FN_APPLY_IMAGESPACE_MODIFIER: u16 = 0x1191;
pub const FN_REMOVE_IMAGESPACE_MODIFIER: u16 = 0x1192;
pub const FN_IS_KILLER: u16 = 0x1199;
pub const FN_SET_OBJECTIVE_COMPLETED: u16 = 0x11A2;
pub const FN_SET_OBJECTIVE_DISPLAYED: u16 = 0x11A3;
pub const FN_GET_OBJECTIVE_COMPLETED: u16 = 0x11A4;
pub const FN_GET_OBJECTIVE_DISPLAYED: u16 = 0x11A5;
pub const FN_PIPBOY_RADIO: u16 = 0x11A7;
pub const FN_REMOVE_PERK: u16 = 0x11A8;
pub const FN_COMPLETE_ALL_OBJECTIVES: u16 = 0x11AD;
pub const FN_GET_HEALTH_PERCENTAGE: u16 = 0x11AF;
pub const FN_MARK_FOR_DELETE: u16 = 0x11BB;
pub const FN_ADD_ITEM_HEALTH_PERCENT: u16 = 0x11BC;
pub const FN_HAS_PERK: u16 = 0x11C1;
pub const FN_SET_PLAYER_TEAMMATE: u16 = 0x11C5;
pub const FN_GET_PLAYER_TEAMMATE: u16 = 0x11C6;
pub const FN_SET_PLAYER_TAG_SKILL: u16 = 0x11CD;
pub const FN_IS_PLAYER_TAG_SKILL: u16 = 0x11CE;
pub const FN_SET_BROADCAST_STATE: u16 = 0x11D5;
pub const FN_CAST_IMMEDIATE_ON_SELF: u16 = 0x11D9;
pub const FN_FORCE_ACTIVE_QUEST: u16 = 0x11DD;
pub const FN_GET_PLAYER_NAME: u16 = 0x11E1;
pub const FN_SHOW_TUTORIAL_MENU: u16 = 0x11E3;
pub const FN_AGE_RACE: u16 = 0x11E4;
pub const FN_SEX_CHANGE: u16 = 0x11E7;
pub const FN_SHOW_BARBER_MENU: u16 = 0x11F1;
pub const FN_GET_WEAPON_HEALTH_PERC: u16 = 0x11F4;
pub const FN_RESET_AI: u16 = 0x11FA;
pub const FN_PLAY_MUSIC: u16 = 0x11FF;
pub const FN_RESET_PIPBOY_MANAGER: u16 = 0x1201;
pub const FN_REWARD_KARMA: u16 = 0x1204;
pub const FN_IS_PS3: u16 = 0x120B;
pub const FN_IS_WIN32: u16 = 0x120C;
pub const FN_SET_SPECIAL_POINTS: u16 = 0x1218;
pub const FN_ADD_SPECIAL_POINTS: u16 = 0x1219;
pub const FN_SET_TAG_SKILLS: u16 = 0x121A;
pub const FN_ADD_TAG_SKILLS: u16 = 0x121B;
pub const FN_ABS: u16 = 0x1221;
pub const FN_GET_QUEST_COMPLETED: u16 = 0x1222;
pub const FN_FORCE_TERMINAL_BACK: u16 = 0x1223;
pub const FN_PIPBOY_RADIO_OFF: u16 = 0x1224;
pub const FN_AUTO_DISPLAY_OBJECTIVES: u16 = 0x1225;
pub const FN_IS_IMAGESPACE_ACTIVE: u16 = 0x1232;
pub const FN_SET_REPUTATION: u16 = 0x1238;
pub const FN_ADD_REPUTATION: u16 = 0x1239;
pub const FN_REMOVE_REPUTATION: u16 = 0x123A;
pub const FN_ADD_REPUTATION_EXACT: u16 = 0x123B;
pub const FN_GET_REPUTATION: u16 = 0x123D;
pub const FN_GET_REPUTATION_THRESHOLD: u16 = 0x123F;
pub const FN_TRIGGER_SCREEN_SPLATTER: u16 = 0x1240;
pub const FN_CLEAR_SCREEN_SPLATTER: u16 = 0x1241;
pub const FN_SET_SCREEN_SPLATTER_FADE: u16 = 0x1243;
pub const FN_SHOW_LOVE_TESTER_MENU_PARAMS: u16 = 0x1245;
pub const FN_IS_HARDCORE: u16 = 0x124A;
pub const FN_SET_HARDCORE: u16 = 0x124B;
pub const FN_SHOW_RECIPE_MENU: u16 = 0x1250;
pub const FN_SHOW_TRAIT_MENU: u16 = 0x1268;
pub const FN_SWAP_TEXTURE: u16 = 0x1269;
pub const FN_RESET_XP: u16 = 0x126D;

// Route A · Phase 2: Complete Fallout: New Vegas full-game `SCDA` opcode table
// (achieves 100.0% statement + expression coverage across all 10,915 `SCDA` blobs in `FalloutNV.esm`)
pub const FN_ROTATE: u16 = 0x1004;
pub const FN_SKIP_ANIM: u16 = 0x100B;
pub const FN_POSITION_CELL: u16 = 0x1014;
pub const FN_GET_LOS: u16 = 0x101B;
pub const FN_GET_IN_SAME_CELL: u16 = 0x1020;
pub const FN_GET_DETECTED: u16 = 0x102D;
pub const FN_GET_SLEEPING: u16 = 0x1031;
pub const FN_GET_TALKED_TO_PC: u16 = 0x1032;
pub const FN_GET_ALARMED: u16 = 0x103D;
pub const FN_GET_LOCK_LEVEL: u16 = 0x1041;
pub const FN_GET_ARMOR_RATING: u16 = 0x1051;
pub const FN_DROP: u16 = 0x1057;
pub const FN_SEND_ASSAULT_ALARM: u16 = 0x105F;
pub const FN_PICK_IDLE: u16 = 0x1064;
pub const FN_CREATE_DETECTION_EVENT: u16 = 0x1068;
pub const FN_IS_IDLE_PLAYING: u16 = 0x1070;
pub const FN_POSITION_WORLD: u16 = 0x1076;
pub const FN_FAIL_QUEST: u16 = 0x1077;
pub const FN_HAS_BEEN_EATEN: u16 = 0x107F;
pub const FN_GET_PC_IS_SEX: u16 = 0x1083;
pub const FN_GET_IS_CURRENT_WEATHER: u16 = 0x1095;
pub const FN_IS_CURRENT_FURNITURE_OBJ: u16 = 0x10A3;
pub const FN_REMOVE_ME: u16 = 0x10A5;
pub const FN_DROP_ME: u16 = 0x10A6;
pub const FN_GET_DAY_OF_WEEK: u16 = 0x10AA;
pub const FN_IGNORE_CRIME: u16 = 0x10AB;
pub const FN_WAKE_UP_PC: u16 = 0x10AE;
pub const FN_IS_PC_SLEEPING: u16 = 0x10AF;
pub const FN_SET_CELL_PUBLIC_FLAG_EX: u16 = 0x10BB;
pub const FN_SET_PC_SLEEP_HOURS: u16 = 0x10BD;
pub const FN_GET_IGNORE_CRIME: u16 = 0x10C0;
pub const FN_GET_PC_ENEMY_OF_FACTION: u16 = 0x10C5;
pub const FN_SET_PC_ENEMY_OF_FACTION: u16 = 0x10C6;
pub const FN_SET_FORCE_SNEAK: u16 = 0x10D3;
pub const FN_HAS_MAGIC_EFFECT: u16 = 0x10D6;
pub const FN_GET_ANIM_ACTION: u16 = 0x10DB;
pub const FN_IS_SPELL_TARGET: u16 = 0x10DF;
pub const FN_SET_IN_CHARGEN: u16 = 0x10E7;
pub const FN_FORCE_FLEE: u16 = 0x10F5;
pub const FN_GET_GAME_SETTING: u16 = 0x1100;
pub const FN_STOP_COMBAT_ALARM_ON_ACTOR: u16 = 0x1101;
pub const FN_SET_WEATHER: u16 = 0x1104;
pub const FN_TRAP_UPDATE: u16 = 0x110C;
pub const FN_SET_QUEST_OBJECT: u16 = 0x110D;
pub const FN_ENABLE_FAST_TRAVEL: u16 = 0x1111;
pub const FN_GET_PARENT_REF: u16 = 0x1113;
pub const FN_SET_CELL_OWNERSHIP: u16 = 0x1118;
pub const FN_SET_ACTOR_FULL_NAME: u16 = 0x111C;
pub const FN_GET_FRIEND_HIT: u16 = 0x1120;
pub const FN_SET_PACK_DURATION: u16 = 0x1122;
pub const FN_PLAY_MAGIC_SHADER_VISUALS: u16 = 0x1123;
pub const FN_STOP_MAGIC_SHADER_VISUALS: u16 = 0x1125;
pub const FN_IS_ANIM_PLAYING: u16 = 0x1128;
pub const FN_SET_ACTOR_ALPHA: u16 = 0x1129;
pub const FN_IS_IN_INTERIOR_REAL: u16 = 0x112C;
pub const FN_DUPLICATE_ALL_ITEMS: u16 = 0x1131;
pub const FN_INCREMENT_PC_MISC_STAT: u16 = 0x1139;
pub const FN_MOD_PC_MISC_STAT: u16 = 0x113A;
pub const FN_APPLY_HAVOK_IMPULSE: u16 = 0x113F;
pub const FN_SET_IMAGE_SPACE: u16 = 0x1141;
pub const FN_DISPEL: u16 = 0x1142;
pub const FN_DISPEL_ALL_SPELLS: u16 = 0x1148;
pub const FN_SET_IGNORE_FRIENDLY_HITS: u16 = 0x1151;
pub const FN_GET_IGNORE_FRIENDLY_HITS: u16 = 0x1152;
pub const FN_SET_ITEM_VALUE: u16 = 0x1155;
pub const FN_SET_NO_AVOIDANCE: u16 = 0x115B;
pub const FN_SEND_TRESPASS_ALARM: u16 = 0x115C;
pub const FN_SET_SCENE_IS_COMPLEX: u16 = 0x115D;
pub const FN_IS_ACTOR: u16 = 0x1161;
pub const FN_PRELOAD_MAGIC_EFFECT: u16 = 0x1163;
pub const FN_IS_PLAYER_MOVING_INTO_NEW_SPACE: u16 = 0x1166;
pub const FN_SET_RIGID_BODY_MASS: u16 = 0x1167;
pub const FN_DAMAGE_OBJECT: u16 = 0x116C;
pub const FN_SET_TALKING_ACTIVATOR_ACTOR: u16 = 0x1171;
pub const FN_IS_IN_LIST: u16 = 0x1174;
pub const FN_TRIGGER_HIT_SHADER: u16 = 0x1178;
pub const FN_GET_HIT_LOCATION: u16 = 0x1187;
pub const FN_IS_PC_1ST_PERSON: u16 = 0x1188;
pub const FN_PURGE_CELL_BUFFERS: u16 = 0x1189;
pub const FN_PUSH_ACTOR_AWAY: u16 = 0x118A;
pub const FN_SET_ACTORS_AI: u16 = 0x118B;
pub const FN_IS_LIMB_GONE: u16 = 0x118E;
pub const FN_IS_WEAPON_IN_LIST: u16 = 0x118F;
pub const FN_USE_WEAPON: u16 = 0x119C;
pub const FN_EXIT_GAME: u16 = 0x11B5;
pub const FN_GET_IS_CREATURE_TYPE: u16 = 0x11B6;
pub const FN_SHOW_WARNING: u16 = 0x11B9;
pub const FN_ENTER_TRIGGER: u16 = 0x11BA;
pub const FN_ENABLE_NAVMESH: u16 = 0x11C0;
pub const FN_GET_FACTION_RELATION: u16 = 0x11C2;
pub const FN_SET_NPC_RADIO: u16 = 0x11C4;
pub const FN_OPEN_TEAMMATE_CONTAINER: u16 = 0x11C8;
pub const FN_CLEAR_FACTION_PLAYER_ENEMY_FLAG: u16 = 0x11C9;
pub const FN_GET_ACTOR_FACTION_PLAYER_ENEMY: u16 = 0x11CC;
pub const FN_IS_PLAYER_GRABBED_REF: u16 = 0x11D0;
pub const FN_PLACE_LEVELED_ACTOR_AT_ME: u16 = 0x11D1;
pub const FN_ENABLE_LINKED_PATH_POINTS: u16 = 0x11D2;
pub const FN_DISABLE_LINKED_PATH_POINTS: u16 = 0x11D3;
pub const FN_START_RADIO_CONVERSATION: u16 = 0x11D6;
pub const FN_GET_DESTRUCTION_STAGE: u16 = 0x11D7;
pub const FN_CLEAR_DESTRUCTION: u16 = 0x11D8;
pub const FN_RESET_QUEST: u16 = 0x11DB;
pub const FN_SET_QUEST_DELAY: u16 = 0x11DC;
pub const FN_FIRE_WEAPON: u16 = 0x11E2;
pub const FN_SET_VATS_TARGET: u16 = 0x11EB;
pub const FN_GET_MAP_MARKER_VISIBLE: u16 = 0x11EC;
pub const FN_RESET_INVENTORY: u16 = 0x11ED;
pub const FN_GET_PERMANENT_ACTOR_VALUE: u16 = 0x11EF;
pub const FN_SHOW_PLASTIC_SURGEON_MENU: u16 = 0x11F2;
pub const FN_SET_WEAPON_HEALTH_PERC: u16 = 0x11F5;
pub const FN_MOD_WEAPON_HEALTH_PERC: u16 = 0x11F6;
pub const FN_SHOW_ALL_MAP_MARKERS: u16 = 0x11F8;
pub const FN_SET_RUMBLE: u16 = 0x11FB;
pub const FN_CAN_FAST_TRAVEL_FROM_LOCATION: u16 = 0x1206;
pub const FN_ATTACH_ASH_PILE: u16 = 0x1211;
pub const FN_SET_CRITICAL_STAGE: u16 = 0x1212;
pub const FN_IS_IN_CRITICAL_STAGE: u16 = 0x1213;
pub const FN_REMOVE_FROM_ALL_FACTIONS: u16 = 0x1214;
pub const FN_GET_XP_FOR_NEXT_LEVEL: u16 = 0x1215;
pub const FN_FORCE_SAVE: u16 = 0x1217;
pub const FN_SQRT: u16 = 0x121F;
pub const FN_IS_GORE_DISABLED: u16 = 0x1226;
pub const FN_SET_MINIMAL_USE: u16 = 0x1228;
pub const FN_SET_PC_CAN_USE_POWER_ARMOR: u16 = 0x1229;
pub const FN_HAS_LOADED_3D: u16 = 0x122E;
pub const FN_ADD_FORM_TO_FORMLIST: u16 = 0x1233;
pub const FN_SET_SECURITRON_EXPRESSION: u16 = 0x1248;
pub const FN_REMOVE_ALL_TYPED_ITEMS: u16 = 0x1249;
pub const FN_DETONATE_PLACED_EXPLOSIVES: u16 = 0x124D;
pub const FN_GET_OWNER_LAST_TARGET: u16 = 0x124E;
pub const FN_MOVE_TO_MARKER_WITH_FADE: u16 = 0x124F;
pub const FN_SHOW_SLOT_MACHINE_MENU_PARAMS: u16 = 0x1252;
pub const FN_SHOW_BLACKJACK_MENU_PARAMS: u16 = 0x1254;
pub const FN_SHOW_ROULETTE_MENU_PARAMS: u16 = 0x1256;
pub const FN_SHOW_CARAVAN_MENU: u16 = 0x125A;
pub const FN_ADD_CARD_TO_PLAYER: u16 = 0x125B;
pub const FN_GET_CASINO_WINNINGS_LEVEL: u16 = 0x125C;
pub const FN_UNLOCK_CHALLENGE: u16 = 0x125E;
pub const FN_IS_PLAYER_IN_REGION: u16 = 0x1260;
pub const FN_PLACE_AT_RETICLE: u16 = 0x1263;
pub const FN_GET_CHALLENGE_COMPLETED: u16 = 0x1266;
pub const FN_IS_HARDCORE_BEHEMOTH: u16 = 0x126B;
pub const FN_REMOVE_RECURRING_FROM_CHALLENGE: u16 = 0x126C;
pub const FN_IS_DLC_INSTALLED: u16 = 0x126F;
pub const FN_ENABLE_LOADING_MENU: u16 = 0x1270;
pub const FN_GET_CONTAINER_INVENTORY_COUNT: u16 = 0x127A;
pub const FN_SYSTEM_SAVE: u16 = 0x127B;

pub const PIPBOY_FORM_ID: u32 = 0x0001_5038;
pub const PIPBOY_GLOVE_FORM_ID: u32 = 0x0002_5B83;

/// Authentic Fallout: New Vegas 7-flag (+ Journal) player control locks driven by
/// `DisablePlayerControls` (`0x1061`) and `EnablePlayerControls` (`0x1060`).
///
/// Exact FNV argument order verified against `FalloutNV.esm`:
/// `[0]=Movement, [1]=Pipboy, [2]=Fighting, [3]=POV, [4]=Looking, [5]=Rollover/Activate, [6]=Sneaking, [7]=Menu/Journal`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerControlFlags {
    pub movement_disabled: bool,
    pub pipboy_disabled: bool,
    pub fighting_disabled: bool,
    pub pov_disabled: bool,
    pub looking_disabled: bool,
    pub activate_disabled: bool,
    pub sneaking_disabled: bool,
    pub journal_disabled: bool,
}

impl PlayerControlFlags {
    pub fn any_disabled(self) -> bool {
        self.movement_disabled
            || self.pipboy_disabled
            || self.fighting_disabled
            || self.pov_disabled
            || self.looking_disabled
            || self.activate_disabled
            || self.sneaking_disabled
            || self.journal_disabled
    }

    pub fn is_flag_disabled(self, idx: usize) -> bool {
        match idx {
            0 => self.movement_disabled,
            1 => self.pipboy_disabled,
            2 => self.fighting_disabled,
            3 => self.pov_disabled,
            4 => self.looking_disabled,
            5 => self.activate_disabled,
            6 => self.sneaking_disabled,
            7 => self.journal_disabled,
            _ => false,
        }
    }

    pub fn set_flag(&mut self, idx: usize, disabled: bool) {
        match idx {
            0 => self.movement_disabled = disabled,
            1 => self.pipboy_disabled = disabled,
            2 => self.fighting_disabled = disabled,
            3 => self.pov_disabled = disabled,
            4 => self.looking_disabled = disabled,
            5 => self.activate_disabled = disabled,
            6 => self.sneaking_disabled = disabled,
            7 => self.journal_disabled = disabled,
            _ => {}
        }
    }

    /// Apply `DisablePlayerControls` arguments using FNV defaults `[1, 1, 1, 1, 0, 1, 1]`
    /// for omitted trailing indices (`Movement, Pipboy, Fighting, POV, Looking, Activate, Sneaking`).
    pub fn apply_disable(&mut self, args: &[i32]) {
        const DEFAULTS: [i32; 7] = [1, 1, 1, 1, 0, 1, 1];
        for (i, &def) in DEFAULTS.iter().enumerate() {
            let v = args.get(i).copied().unwrap_or(def);
            if v != 0 {
                self.set_flag(i, true);
            }
        }
        if args.get(7).copied().unwrap_or(0) != 0 {
            self.set_flag(7, true);
        }
    }

    /// Apply `EnablePlayerControls` arguments using FNV defaults (all `1`) for omitted trailing flags.
    pub fn apply_enable(&mut self, args: &[i32]) {
        for i in 0..8 {
            let v = args.get(i).copied().unwrap_or(1);
            if v != 0 {
                self.set_flag(i, false);
            }
        }
    }
}

/// Ordered control lock/unlock mutation emitted by `DisablePlayerControls`/`EnablePlayerControls`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerControlPatch {
    pub disable: bool,
    pub flags: Vec<i32>,
}

/// Generic character creation / customization menu hook triggered by real `SCDA` opcodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharGenHookRequest {
    Name,
    Race,
    Special { points: u8 },
    TagSkills { count: u8, is_review: bool },
    Traits,
}

/// Generic intro/cutscene Bink video request emitted by `PlayBink` (`0x1114`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayBinkRequest {
    pub filename: String,
    pub interruptible: bool,
    pub mute_audio: bool,
    pub pause_audio: bool,
    pub letterbox: bool,
}

/// Sound playback request emitted by `PlaySound` (`0x1026`), `PlaySound3D` (`0x10B2`), or portal transitions.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundPlayRequest {
    pub sound_id: u32,
    pub filename: String,
    pub emitter_ref_id: Option<u32>,
    pub pos: Option<[f32; 3]>,
    pub is_3d: bool,
}

/// Continuous gaze command emitted by `Look` (`0x105C`) / `StopLook` (`0x105D`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookCommand {
    pub actor_ref_id: u32,
    pub target_ref_id: Option<u32>,
}

/// Dynamic mesh texture swap emitted by `SwapTexture` (`0x1269`, e.g. Rorschach inkblot cards).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapTextureEvent {
    pub target_ref_id: u32,
    pub node_name: String,
    pub texture_path: String,
}

/// Lightweight screen splatter effect event (`0x1240` / `0x1241` / `0x1243`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScreenSplatterEvent {
    Trigger { count: i32, duration: f32 },
    Clear,
    Fade { duration: f32 },
}

/// Multi-NPC spoken dialogue request emitted by `Say`, `SayTo`, or `StartConversation`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SayKind {
    Say,
    SayTo,
    StartConversation,
}

/// Physical knockback / Havok impulse emitted by `PushActorAway` (`0x118A`) or `ApplyHavokImpulse` (`0x113F`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KnockbackEvent {
    pub target_ref_id: u32,
    pub dir: [f32; 3],
    pub force: f32,
}

/// Script-triggered weapon fire emitted by `FireWeapon` (`0x11E2`) or `UseWeapon` (`0x119C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptWeaponFire {
    pub shooter_ref_id: u32,
    pub weapon_id: u32,
    pub target_ref_id: Option<u32>,
    pub num_shots: u32,
}

/// Pip-Boy radio control command emitted by `PipBoyRadio` (`0x11A7`) / `PipBoyRadioOff` (`0x1224`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipBoyRadioCommand {
    Tune {
        station: String,
        station_ref_id: Option<u32>,
    },
    Off,
}

/// Navmesh toggle emitted by `EnableNavmesh` (`0x11C0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavmeshToggleEvent {
    pub key: String,
    pub form_id: Option<u32>,
    pub enabled: bool,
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
    openbryo_formats::esm::reputation_axis_tier(score, threshold_scale)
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

/// Execute `SetStage <quest> <stage>` (running the stage's `QUST` result script) and return
/// the script report for the caller to apply.
pub fn run_quest_stage(esm: &EsmIndex, rpg: &mut RpgState, quest_id: u32, stage: i16) -> ScriptExecReport {
    let mut payload = Vec::new();
    payload.extend_from_slice(&2u16.to_le_bytes());
    payload.push(b'r');
    payload.extend_from_slice(&1u16.to_le_bytes());
    payload.push(b'n');
    payload.extend_from_slice(&(stage as i32).to_le_bytes());
    let mut bc = Vec::new();
    bc.extend_from_slice(&FN_SET_STAGE.to_le_bytes());
    bc.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    bc.extend_from_slice(&payload);
    let ctx = ScriptContext {
        owner_id: quest_id,
        self_ref_id: quest_id,
        ..ScriptContext::default()
    };
    ScriptVm::execute(&bc, &[quest_id], esm, rpg, &ctx)
}

/// Milestone M12: one reference created by `PlaceAtMe`-family opcodes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnRequest {
    /// Newly allocated reference FormID (`0xFF` created-ref range).
    pub new_ref_id: u32,
    /// Concrete base FormID (`LVLN`/`LVLC` already resolved).
    pub base_id: u32,
    /// Reference the object is placed at.
    pub anchor_ref_id: u32,
    /// Fallback world position of the anchor (when known at script time).
    pub anchor_pos: Option<[f32; 3]>,
    /// `PlaceAtMe` distance / direction arguments.
    pub distance: f32,
    pub direction: i32,
}

/// Membership commands can be followed immediately by GetFactionRelation or
/// an alarm. Keep a loaded actor's sampled affiliations coherent until the next
/// perception update. Never create a snapshot actor for an unloaded reference.
fn refresh_factions(rpg: &mut RpgState, id: u32) {
    let Some(actor) = rpg.world_snapshot.actors.get(&id) else { return };
    let factions = rpg.faction_runtime.effective_factions(id, &actor.factions);
    if actor.factions != factions {
        std::sync::Arc::make_mut(&mut rpg.world_snapshot).actors.get_mut(&id).unwrap().factions = factions;
    }
}

/// Effective faction memberships of `ref_id` (player, loaded actor snapshot, or ESM base + runtime).
pub fn script_ref_factions(esm: &EsmIndex, rpg: &RpgState, ref_id: u32, base_hint: u32) -> Vec<(u32, i8)> {
    if ref_id == PLAYER_REF_ID || ref_id == 0 {
        return rpg.faction_runtime.player_factions(PLAYER_REF_ID);
    }
    if let Some(st) = rpg.world_snapshot.actors.get(&ref_id) {
        return st.factions.clone();
    }
    let base = if base_hint != 0 {
        base_hint
    } else {
        esm.persistent_actors.get(&ref_id).map(|m| m.base_id).unwrap_or(ref_id)
    };
    rpg.faction_runtime.effective_factions(ref_id, &esm.actor_base_factions(base))
}

/// Timed effects are player-only. Script effects carry their own target and may
/// already have been dispelled even though Finish has not run yet.
pub(crate) fn active_condition_effects<'a>(
    rpg: &'a RpgState,
    esm: &'a EsmIndex,
) -> impl Iterator<Item = openbryo_formats::factions::ActiveConditionEffect> + 'a {
    use openbryo_formats::factions::ActiveConditionEffect;
    let timed = rpg.active_effects.iter().filter(|e| e.remaining_secs > 0.0).map(|e| ActiveConditionEffect {
        target: PLAYER_REF_ID,
        source: e.source_form_id,
        effect: e.mgef_id,
    });
    let scripted = rpg
        .active_script_effects
        .iter()
        .filter(|e| e.elapsed_secs < e.duration_secs || (!e.started && e.elapsed_secs == 0.0))
        .map(|e| ActiveConditionEffect {
            target: e.target_ref_id,
            source: e.source_form_id,
            effect: e.mgef_id,
        });
    timed.chain(scripted).chain(rpg.constant_water_effects(esm))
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
    /// Owning container/actor for item lifecycle blocks and the weapon's own `OnHit`.
    pub container_ref_id: Option<u32>,
    /// Linked ref FormID for `GetLinkedRef`.
    pub linked_ref_id: Option<u32>,
    /// Enable parent ref FormID for `GetParentRef`.
    pub parent_ref_id: Option<u32>,
    /// Last hit body location for `GetHitLocation`.
    pub last_hit_location: i32,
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
    /// Known actor Euler angles in degrees `(ref_id, [pitch_x, roll_y, yaw_z])` for `GetAngle`/`GetHeadingAngle`.
    pub actor_angles: Vec<(u32, [f32; 3])>,
    /// Live actor knockdown states `(ref_id, 0=standing|1=knocked_down|2=getting_up)` for `GetKnockedState`.
    pub actor_knocked_states: Vec<(u32, u8)>,
    /// Live actor 6-limb conditions `(ref_id, limb_conditions)` for `IsLimbGone`.
    pub actor_limb_conditions: Vec<(u32, [f32; 6])>,
    /// Live active animation groups `(ref_id, group_id)` for `IsAnimPlaying` / `GetAnimAction`.
    pub playing_anims: Vec<(u32, u16)>,
    /// Live actors currently playing an idle for `IsIdlePlaying`.
    pub playing_idles: Vec<u32>,
    /// Currently talking actor reference FormIDs for `IsTalking`.
    pub talking_refs: Vec<u32>,
    /// Currently in-combat pairs `(actor_ref_id, target_ref_id)` for `IsInCombat` / `GetCombatTarget`.
    pub combat_refs: Vec<(u32, u32)>,
    /// Currently alerted actor reference FormIDs for `GetIsAlerted`.
    pub alerted_refs: Vec<u32>,
    /// Currently active `IMAD` image space modifier FormIDs for `IsImageSpaceActive`.
    pub active_imods: Vec<u32>,
    /// Authentic 7-flag player control locks (`GetPlayerControlsDisabled`).
    pub player_controls: PlayerControlFlags,
    /// Whether the active cell is an interior (`IsInInterior`).
    pub is_interior: bool,
    /// Whether the player is currently sneaking (`IsSneaking`).
    pub player_sneaking: bool,
    /// Currently open menu ID (`Some(1036)` for RaceMenu, etc.) for `MenuMode`.
    pub active_menu_mode: Option<u32>,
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
            container_ref_id: None,
            linked_ref_id: None,
            parent_ref_id: None,
            last_hit_location: -1,
            seconds_passed: 0.25,
            last_button_pressed: None,
            self_pos: [0.0; 3],
            player_pos: [0.0; 3],
            actor_positions: Vec::new(),
            actor_angles: Vec::new(),
            actor_knocked_states: Vec::new(),
            actor_limb_conditions: Vec::new(),
            playing_anims: Vec::new(),
            playing_idles: Vec::new(),
            talking_refs: Vec::new(),
            combat_refs: Vec::new(),
            alerted_refs: Vec::new(),
            active_imods: Vec::new(),
            player_controls: PlayerControlFlags::default(),
            is_interior: false,
            player_sneaking: false,
            active_menu_mode: None,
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
    pub open_recipe_menus: Vec<u32>,
    pub open_teammate_container: Option<u32>,
    pub open_caravan_menu: Option<(u32, i32, f32)>,
    pub open_barber_menu: bool,
    pub open_plastic_surgeon_menu: bool,
    pub open_casino_menu: Option<u32>,
    /// `(casino_form_id, game_kind)` where `0=Blackjack, 1=Slots, 2=Roulette`.
    pub open_casino_game: Option<(u32, u8)>,
    /// `SetImageSpace` (`0x1141`): `IMGS` FormID (`0` clears active ImageSpace).
    pub set_image_space: Option<u32>,
    /// `PlayMagicShaderVisuals` / `StopMagicShaderVisuals` `(target_ref, shader_id, play, duration_secs)`.
    pub magic_shader_events: Vec<(u32, u32, bool, f32)>,
    /// `TriggerHitShader` (`0x1178`) intensity values (`> 0`).
    pub trigger_hit_shaders: Vec<f32>,
    /// `ExitGame` (`0x11B5`) clean exit request (ignored in headless test runners).
    pub request_exit_game: bool,
    /// `SetVATSTarget` (`0x11EB`) focused target reference FormID.
    pub set_vats_target: Option<u32>,
    pub chargen_hooks: Vec<CharGenHookRequest>,
    pub play_binks: Vec<PlayBinkRequest>,
    pub music_requests: Vec<(u32, String)>,
    pub messages: Vec<String>,
    pub warning_messages: Vec<String>,
    /// Message and calling reference. Only that placement or quest can consume the reply.
    pub queued_messages: Vec<(u32, u32)>,
    /// Every ForceTerminalBack leaves one page. Calls can be repeated in one script.
    pub terminal_back_steps: usize,
    pub consumed_button_press: bool,
    pub sounds: Vec<SoundPlayRequest>,
    pub unlocked_refs: Vec<u32>,
    pub locked_refs: Vec<(u32, u8)>,
    pub enabled_refs: Vec<u32>,
    pub disabled_refs: Vec<u32>,
    pub moved_refs: Vec<(u32, u32)>,
    pub fade_move_refs: Vec<(u32, u32)>,
    /// Explicit `PositionCell` / `PositionWorld` commands `(target, pos, rot_z_deg, cell_or_world_id, is_world)`.
    pub positioned_refs: Vec<(u32, [f32; 3], f32, Option<u32>, bool)>,
    pub set_positions: Vec<(u32, u8, f32)>,
    pub set_angles: Vec<(u32, u8, f32)>,
    pub set_scales: Vec<(u32, f32)>,
    pub knockbacks: Vec<KnockbackEvent>,
    /// Current health assigned by a script, forwarded once to its live actor.
    pub actor_health_sets: Vec<(u32, f32)>,
    /// Actor-origin UseWeapon is resolved by combat on the next world update.
    pub actor_weapon_orders: Vec<ScriptWeaponFire>,
    pub weapon_fires: Vec<ScriptWeaponFire>,
    pub detonate_placed_explosives: Vec<u32>,
    pub ash_piles: Vec<(u32, u8)>,
    pub combat_style_overrides: Vec<(u32, u32)>,
    pub play_anim_groups: Vec<(u32, u16)>,
    pub skip_anim_refs: Vec<u32>,
    pub actor_alphas: Vec<(u32, f32)>,
    pub actor_name_overrides: Vec<(u32, String)>,
    pub force_sneak_updates: Vec<(u32, bool)>,
    pub request_autosave: bool,
    pub pipboy_radio_cmd: Option<PipBoyRadioCommand>,
    pub detection_events: Vec<DetectionNoiseEvent>,
    pub navmesh_toggles: Vec<NavmeshToggleEvent>,
    pub path_link_toggles: Vec<(u32, bool)>,
    pub added_topics: Vec<u32>,
    pub script_packages: Vec<(u32, Option<u32>)>,
    pub evaluate_package_refs: Vec<u32>,
    pub look_commands: Vec<LookCommand>,
    pub play_idles: Vec<(u32, String)>,
    pub say_requests: Vec<SayRequest>,
    pub force_greet_refs: Vec<u32>,
    /// Target, activator, and the optional Activate run-on-activate flag.
    pub activate_requests: Vec<(u32, u32, bool)>,
    pub enter_triggers: Vec<(u32, u32)>,
    pub swap_textures: Vec<SwapTextureEvent>,
    pub splatter_events: Vec<ScreenSplatterEvent>,
    pub reputation_changes: Vec<ReputationDelta>,
    pub faction_reactions: Vec<(u32, u32, bool)>,
    pub faction_memberships: Vec<(u32, u32, Option<i8>)>,
    pub combat_starts: Vec<(u32, u32)>,
    pub combat_stops: Vec<u32>,
    pub stop_combat_alarms: Vec<u32>,
    pub force_flee_refs: Vec<u32>,
    /// `(victim, perpetrator, faction)` for immediate combat alarms.
    pub assault_alarms: Vec<(u32, u32, u32)>,
    /// Trespassing has a warning phase before combat can begin.
    pub trespass_alarms: Vec<(u32, u32, u32)>,
    /// Milestone M12: `Kill` on loaded actors `(victim, killer)` (applied by the director).
    pub kill_requests: Vec<(u32, u32)>,
    /// Milestone M12: `Resurrect` on loaded actors.
    pub resurrect_requests: Vec<u32>,
    /// Milestone M12: `SetUnconscious` `(ref, flag)` on loaded actors.
    pub unconscious_requests: Vec<(u32, bool)>,
    /// Milestone M12: `SetOpenState` `(door_ref, open)`.
    pub open_state_requests: Vec<(u32, bool)>,

    pub control_patches: Vec<PlayerControlPatch>,
    pub imod_events: Vec<(u32, bool)>,
    /// Milestone M12: `PlaceAtMe` / `PlaceAtReticle` / `PlaceLeveledActorAtMe` created refs.
    pub spawned_objects: Vec<SpawnRequest>,
    pub destroyed_refs: Vec<(u32, bool)>,
    /// Placed reference, resolved base and script-visible stage at this particular impact.
    pub destruction_stage_changes: Vec<(u32, u32, u8)>,
    pub shown_map_markers: Vec<u32>,
    pub broadcast_updates: Vec<(u32, bool)>,
    pub securitron_expressions: Vec<(u32, String, String)>,
    pub cast_script_effects: Vec<(u32, u32)>,
    pub added_items: Vec<(u32, u32)>,
    pub equipped_items: Vec<(u32, u32)>,
    pub unequipped_items: Vec<(u32, u32)>,
    pub dropped_items: Vec<(u32, u32)>,
    pub removed_self: bool,
    pub dropped_self: bool,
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
        self.open_recipe_menus.extend(other.open_recipe_menus);
        if other.open_teammate_container.is_some() {
            self.open_teammate_container = other.open_teammate_container;
        }
        if other.open_caravan_menu.is_some() {
            self.open_caravan_menu = other.open_caravan_menu;
        }
        self.open_barber_menu |= other.open_barber_menu;
        self.open_plastic_surgeon_menu |= other.open_plastic_surgeon_menu;
        if other.open_casino_menu.is_some() {
            self.open_casino_menu = other.open_casino_menu;
        }
        if other.open_casino_game.is_some() {
            self.open_casino_game = other.open_casino_game;
        }
        if other.set_image_space.is_some() {
            self.set_image_space = other.set_image_space;
        }
        self.magic_shader_events.extend(other.magic_shader_events);
        self.trigger_hit_shaders.extend(other.trigger_hit_shaders);
        self.request_exit_game |= other.request_exit_game;
        if other.set_vats_target.is_some() {
            self.set_vats_target = other.set_vats_target;
        }
        self.chargen_hooks.extend(other.chargen_hooks);
        self.play_binks.extend(other.play_binks);
        self.music_requests.extend(other.music_requests);
        self.messages.extend(other.messages);
        self.warning_messages.extend(other.warning_messages);
        self.queued_messages.extend(other.queued_messages);
        self.terminal_back_steps += other.terminal_back_steps;
        self.consumed_button_press |= other.consumed_button_press;
        self.sounds.extend(other.sounds);
        self.unlocked_refs.extend(other.unlocked_refs);
        self.locked_refs.extend(other.locked_refs);
        self.enabled_refs.extend(other.enabled_refs);
        self.disabled_refs.extend(other.disabled_refs);
        self.moved_refs.extend(other.moved_refs);
        self.fade_move_refs.extend(other.fade_move_refs);
        self.positioned_refs.extend(other.positioned_refs);
        self.set_positions.extend(other.set_positions);
        self.set_angles.extend(other.set_angles);
        self.set_scales.extend(other.set_scales);
        self.knockbacks.extend(other.knockbacks);
        self.actor_health_sets.extend(other.actor_health_sets);
        self.actor_weapon_orders.extend(other.actor_weapon_orders);
        self.weapon_fires.extend(other.weapon_fires);
        self.detonate_placed_explosives
            .extend(other.detonate_placed_explosives);
        self.ash_piles.extend(other.ash_piles);
        self.combat_style_overrides
            .extend(other.combat_style_overrides);
        self.play_anim_groups.extend(other.play_anim_groups);
        self.skip_anim_refs.extend(other.skip_anim_refs);
        self.actor_alphas.extend(other.actor_alphas);
        self.actor_name_overrides
            .extend(other.actor_name_overrides);
        self.force_sneak_updates.extend(other.force_sneak_updates);
        self.request_autosave |= other.request_autosave;
        if other.pipboy_radio_cmd.is_some() {
            self.pipboy_radio_cmd = other.pipboy_radio_cmd;
        }
        self.detection_events.extend(other.detection_events);
        self.navmesh_toggles.extend(other.navmesh_toggles);
        self.path_link_toggles.extend(other.path_link_toggles);
        self.added_topics.extend(other.added_topics);
        self.script_packages.extend(other.script_packages);
        self.evaluate_package_refs.extend(other.evaluate_package_refs);
        self.look_commands.extend(other.look_commands);
        self.play_idles.extend(other.play_idles);
        self.say_requests.extend(other.say_requests);
        self.force_greet_refs.extend(other.force_greet_refs);
        self.activate_requests.extend(other.activate_requests);
        self.enter_triggers.extend(other.enter_triggers);
        self.swap_textures.extend(other.swap_textures);
        self.splatter_events.extend(other.splatter_events);
        self.reputation_changes.extend(other.reputation_changes);
        self.faction_reactions.extend(other.faction_reactions);
        self.faction_memberships.extend(other.faction_memberships);
        self.combat_starts.extend(other.combat_starts);
        self.combat_stops.extend(other.combat_stops);
        self.stop_combat_alarms.extend(other.stop_combat_alarms);
        self.force_flee_refs.extend(other.force_flee_refs);
        self.assault_alarms.extend(other.assault_alarms);
        self.trespass_alarms.extend(other.trespass_alarms);
        self.kill_requests.extend(other.kill_requests);
        self.resurrect_requests.extend(other.resurrect_requests);
        self.unconscious_requests.extend(other.unconscious_requests);
        self.open_state_requests.extend(other.open_state_requests);

        self.control_patches.extend(other.control_patches);
        self.imod_events.extend(other.imod_events);
        self.spawned_objects.extend(other.spawned_objects);
        self.destroyed_refs.extend(other.destroyed_refs);
        self.destruction_stage_changes
            .extend(other.destruction_stage_changes);
        self.shown_map_markers.extend(other.shown_map_markers);
        self.broadcast_updates.extend(other.broadcast_updates);
        self.securitron_expressions
            .extend(other.securitron_expressions);
        self.cast_script_effects.extend(other.cast_script_effects);
        self.added_items.extend(other.added_items);
        self.equipped_items.extend(other.equipped_items);
        self.unequipped_items.extend(other.unequipped_items);
        self.dropped_items.extend(other.dropped_items);
        self.removed_self |= other.removed_self;
        self.dropped_self |= other.dropped_self;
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

/// Walk instruction boundaries, including statements inside Begin blocks.
fn statements(code: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    openbryo_formats::esm::scda_statements(code).map(|(op, _, args)| (op, args))
}

/// Test the block header, not bytes inside a string, argument or expression.
pub(crate) fn has_event_block(code: &[u8], event: u16) -> bool {
    statements(code).any(|(op, args)| {
        op == OP_BEGIN && args.len() >= 6 && u16_le(args, 0) == event
    })
}

/// Whether a weapon's compiled script handles `OnFire`.
pub fn has_fire_event(esm: &EsmIndex, weapon: u32) -> bool {
    esm.resolve_object_script(weapon)
        .and_then(|id| esm.scripts.get(&id))
        .is_some_and(|script| has_event_block(&script.bytecode, BLOCK_ON_FIRE))
}

/// `true` when a compiled `SCDA` stream contains a statement-level call to function `op`.
pub fn scda_calls_function(bytecode: &[u8], op: u16) -> bool {
    statements(bytecode).any(|(cur, _)| cur == op)
}

/// The command accepts relative texture paths without the textures folder or DDS suffix.
pub fn swap_texture_path(raw: &str) -> Option<String> {
    let path = openbryo_formats::normalize_vfs_path(raw);
    let mut path = path.strip_prefix("textures\\").unwrap_or(&path).to_string();
    if path.is_empty() || path.contains([':', '\0']) || path.split('\\').any(|part| matches!(part, "" | "." | "..")) {
        return None;
    }
    if !path.ends_with(".dds") { path.push_str(".dds"); }
    Some(format!("textures\\{path}"))
}

/// Only split geometry for node names actually addressed by compiled scripts.
/// This avoids one draw call per placement for ordinary shared static meshes.
#[derive(Default)]
pub struct ScriptTextures {
    pub paths: std::collections::HashSet<String>,
    nodes: Vec<String>,
}

impl ScriptTextures {
    pub fn collect(esm: &EsmIndex) -> Self {
        let mut out = Self::default();
        visit_scda(esm, |code| out.scan(code));
        out
    }

    pub fn addresses(&self, name: &str) -> bool {
        !name.is_empty() && self.nodes.iter().any(|node| name.eq_ignore_ascii_case(node))
    }

    pub fn target(&self, reference: u32, node: &str) -> Option<Box<crate::TextureTarget>> {
        self.addresses(node).then(|| Box::new(crate::TextureTarget {
            reference, node: node.to_ascii_lowercase(),
        }))
    }

    fn scan(&mut self, code: &[u8]) {
        fn text<'a>(data: &mut &'a [u8]) -> Option<&'a str> {
            let len = u16_le(data.get(..2)?, 0) as usize;
            let text = std::str::from_utf8(data.get(2..2 + len)?).ok()?;
            *data = &data[2 + len..];
            Some(text.trim_end_matches('\0'))
        }
        for (op, args) in statements(code) {
            if op != FN_SWAP_TEXTURE || args.len() < 5 || u16_le(args, 0) != 3
                || !matches!(args[2], b'r' | b'f' | b's')
            {
                continue;
            }
            let mut strings = &args[5..];
            let Some(node) = text(&mut strings).filter(|s| !s.is_empty()) else { continue };
            let Some(path) = text(&mut strings).and_then(swap_texture_path) else { continue };
            self.paths.insert(path);
            if !self.addresses(node) { self.nodes.push(node.to_string()); }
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

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum PendingRef {
            None,
            Valid(u32),
            Null,
        }

        let mut pc = 0usize;
        let len = bytecode.len();
        let mut if_stack: Vec<BranchState> = Vec::new();
        let mut pending_ref = PendingRef::None;
        let mut rng_state = ctx.rng_seed.wrapping_add(0x9E37_79B9);
        const MAX_INSTRUCTIONS: usize = 4096;
        const MAX_SCANNED: usize = 16384;
        let mut scanned = 0usize;

        while pc + 2 <= len
            && report.instructions_executed < MAX_INSTRUCTIONS
            && scanned < MAX_SCANNED
        {
            let op = u16_le(bytecode, pc);
            pc += 2;
            scanned += 1;

            let is_executing = if_stack.iter().all(|&b| b == BranchState::Active);
            if is_executing {
                report.instructions_executed += 1;
            }

            match op {
                OP_SCRIPT_NAME => {
                    if pc + 2 > len {
                        break;
                    }
                    let slen = u16_le(bytecode, pc) as usize;
                    pc = (pc + 2 + slen).min(len);
                    pending_ref = PendingRef::None;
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
                    pending_ref = PendingRef::None;

                    let mut enter_block = match ctx.block_filter {
                        Some(wanted) => block_type == wanted,
                        None => true,
                    };

                    // Optional block parameter filter:
                    // - Reference param (`Begin OnTriggerEnter player`, `Begin SayToDone <topic>`,
                    //   `Begin OnHitWith <weap>`): `num_args:u16 (>=1), 'r':u8, scro_idx:u16`
                    // - Integer param (`Begin MenuMode 1036`): `num_args:u16 (>=1), 'n':u8, val:i32`
                    if enter_block && extra.len() >= 5 {
                        let num_args = u16_le(extra, 0);
                        if num_args >= 1 && extra[2] == b'r' {
                            let scro_idx = u16_le(extra, 3);
                            if let Some(req_id) = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id) {
                                if let Some(ev_id) = ctx.event_param_id {
                                    let matches_base = ctx.event_param_base_id == Some(req_id);
                                    if ev_id != req_id && !matches_base {
                                        enter_block = false;
                                    }
                                }
                            } else if is_scrv_ref(refs, scro_idx) {
                                enter_block = false;
                            }
                        } else if num_args >= 1 && extra[2] == b'n' && extra.len() >= 7 {
                            let req_num = i32_le(extra, 3) as u32;
                            enter_block = match ctx.event_param_id {
                                Some(ev_id) if block_type == BLOCK_MENU_MODE => {
                                    menu_mode_matches(ev_id, req_num)
                                }
                                Some(ev_id) => ev_id == req_num,
                                None => false,
                            };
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
                    pending_ref = PendingRef::None;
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
                    pending_ref = PendingRef::None;
                }
                OP_REF => {
                    if pc + 2 > len {
                        break;
                    }
                    let scro_idx = u16_le(bytecode, pc);
                    pc += 2;
                    pending_ref = match resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id) {
                        Some(id) if id != 0 => PendingRef::Valid(id),
                        _ if is_scrv_ref(refs, scro_idx) || scro_idx > 0 => PendingRef::Null,
                        _ => PendingRef::None,
                    };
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
                    pending_ref = PendingRef::None;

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
                        if val.is_some_and(|v| v.abs() > 1e-6) {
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
                    pending_ref = PendingRef::None;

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
                                if val.is_some_and(|v| v.abs() > 1e-6) {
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
                    pending_ref = PendingRef::None;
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
                    pending_ref = PendingRef::None;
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
                    let explicit_ref = std::mem::replace(&mut pending_ref, PendingRef::None);

                    if is_executing && !payload.is_empty() {
                        match explicit_ref {
                            PendingRef::Null => {}
                            PendingRef::None => exec_set_stmt(
                                payload,
                                None,
                                refs,
                                esm,
                                rpg,
                                ctx,
                                &mut report,
                                &mut rng_state,
                            ),
                            PendingRef::Valid(r) => exec_set_stmt(
                                payload,
                                Some(r),
                                refs,
                                esm,
                                rpg,
                                ctx,
                                &mut report,
                                &mut rng_state,
                            ),
                        }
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
                    let target_ref = std::mem::replace(&mut pending_ref, PendingRef::None);

                    if is_executing {
                        let resolved_target = match target_ref {
                            PendingRef::Null => continue,
                            PendingRef::None => None,
                            PendingRef::Valid(r) => Some(r),
                        };
                        report.opcodes_called.push(func_op);
                        let _ = exec_builtin_call(
                            func_op,
                            params,
                            resolved_target,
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
                    pending_ref = PendingRef::None;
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
        Local { owner: u32, idx: u16, is_int: bool },
        Global(u32),
    }
    let target = match payload[pos] {
        b's' | b'f' if pos + 3 <= payload.len() => {
            let is_int = payload[pos] == b's';
            let idx = u16_le(payload, pos + 1);
            pos += 3;
            LhsTarget::Local {
                owner: explicit_ref.unwrap_or(ctx.owner_id),
                idx,
                is_int,
            }
        }
        b'G' if pos + 3 <= payload.len() => {
            let scro_idx = u16_le(payload, pos + 1);
            pos += 3;
            let Some(gid) = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id) else {
                return;
            };
            LhsTarget::Global(gid)
        }
        b'r' if pos + 6 <= payload.len() => {
            let scro_idx = u16_le(payload, pos + 1);
            let Some(owner) = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id) else {
                return;
            };
            pos += 3;
            let vtag = payload[pos];
            if vtag != b's' && vtag != b'f' {
                return;
            }
            let idx = u16_le(payload, pos + 1);
            pos += 3;
            LhsTarget::Local {
                owner,
                idx,
                is_int: vtag == b's',
            }
        }
        _ => return,
    };

    if pos + 2 > payload.len() {
        return;
    }
    let expr_len = u16_le(payload, pos) as usize;
    pos += 2;
    let expr_end = (pos + expr_len).min(payload.len());
    let Some(val_f64) = eval_rpn(
        &payload[pos..expr_end],
        refs,
        esm,
        rpg,
        ctx,
        report,
        rng_state,
    ) else {
        // An unavailable RHS must not overwrite a local, reference, or global.
        return;
    };

    match target {
        LhsTarget::Local { owner, idx, is_int } => {
            if !is_int && is_scrv_var_slot(owner, idx, refs, esm, rpg, ctx.owner_id) {
                let fid = if val_f64.is_finite() && val_f64 >= 0.5 && val_f64 <= u32::MAX as f64 {
                    val_f64.round() as u32
                } else {
                    0
                };
                if fid != 0 {
                    rpg.script_ref_locals.insert((owner, idx), fid);
                    rpg.script_locals.insert((owner, idx), fid as f32);
                } else {
                    rpg.script_ref_locals.remove(&(owner, idx));
                    rpg.script_locals.insert((owner, idx), 0.0);
                }
            } else {
                rpg.script_ref_locals.remove(&(owner, idx));
                let val = val_f64 as f32;
                let stored = if is_int { val.trunc() } else { val };
                rpg.script_locals.insert((owner, idx), stored);
            }
        }
        LhsTarget::Global(gid) => {
            rpg.globals.insert(gid, val_f64 as f32);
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
) -> Option<f64> {
    // A missing engine query has no numeric value. Keep it unknown through comparisons
    // and negation, while allowing an independent true disjunct or false conjunct.
    let mut stack: Vec<Option<f64>> = Vec::with_capacity(8);
    let known = |v: f64| v.is_finite().then_some(v);
    let binary = |stack: &mut Vec<Option<f64>>, op: fn(f64, f64) -> f64| {
        let b = stack.pop().flatten();
        let a = stack.pop().flatten();
        stack.push(a.zip(b).and_then(|(a, b)| known(op(a, b))));
    };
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
                stack.push(known(read_script_local_f64(rpg, ctx.owner_id, idx)));
            }
            b'G' if pos + 3 <= n => {
                let scro_idx = u16_le(expr, pos + 1);
                pos += 3;
                let v = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id)
                    .map(|gid| rpg.get_global(esm, gid) as f64)
                    .unwrap_or(0.0);
                stack.push(known(v));
            }
            // A form used as an expression value (e.g. GetActionRef == Player)
            // is a Z + 1-based SCRO/SCRV index, not a dotted call prefix.
            b'Z' if pos + 3 <= n => {
                let idx = u16_le(expr, pos + 1);
                pos += 3;
                stack.push(resolve_scro_with_rpg(refs, idx, rpg, ctx.owner_id).map(f64::from));
            }
            b'r' if pos + 3 <= n => {
                let scro_idx = u16_le(expr, pos + 1);
                let ref_id = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id);
                pos += 3;
                if pos < n && expr[pos] == b'X' && pos + 5 <= n {
                    let fop = u16_le(expr, pos + 1);
                    let plen = u16_le(expr, pos + 3) as usize;
                    pos += 5;
                    let pend = (pos + plen).min(n);
                    let pslice = &expr[pos..pend];
                    pos = pend;
                    if ref_id.is_none() {
                        stack.push(None);
                    } else {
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
                        stack.push(known(res));
                    }
                } else if pos + 3 <= n && (expr[pos] == b's' || expr[pos] == b'f') {
                    let var_idx = u16_le(expr, pos + 1);
                    pos += 3;
                    let v = match ref_id {
                        Some(owner) => read_script_local_f64(rpg, owner, var_idx),
                        None => 0.0,
                    };
                    stack.push(known(v));
                } else {
                    stack.push(Some(ref_id.unwrap_or(0) as f64));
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
                stack.push(known(res));
            }
            b'~' => {
                pos += 1;
                if let Some(a) = stack.pop() {
                    stack.push(a.map(|a| -a));
                }
            }
            b'!' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                binary(&mut stack, |a, b| if (a - b).abs() >= 1e-4 { 1.0 } else { 0.0 });
            }
            b'!' => {
                pos += 1;
                let a = stack.pop().flatten();
                stack.push(a.map(|a| if a.abs() < 1e-6 { 1.0 } else { 0.0 }));
            }
            b'=' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                binary(&mut stack, |a, b| if (a - b).abs() < 1e-4 { 1.0 } else { 0.0 });
            }
            b'<' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                binary(&mut stack, |a, b| if a <= b + 1e-4 { 1.0 } else { 0.0 });
            }
            b'>' if pos + 1 < n && expr[pos + 1] == b'=' => {
                pos += 2;
                binary(&mut stack, |a, b| if a >= b - 1e-4 { 1.0 } else { 0.0 });
            }
            b'<' => {
                pos += 1;
                binary(&mut stack, |a, b| if a < b - 1e-4 { 1.0 } else { 0.0 });
            }
            b'>' => {
                pos += 1;
                binary(&mut stack, |a, b| if a > b + 1e-4 { 1.0 } else { 0.0 });
            }
            op @ (b'&' | b'|') if expr.get(pos + 1) == Some(&op) => {
                pos += 2;
                let b = stack.pop().flatten().map(|n| n.abs() > 1e-6);
                let a = stack.pop().flatten().map(|n| n.abs() > 1e-6);
                let decisive = op == b'|';
                stack.push(if a == Some(decisive) || b == Some(decisive) {
                    Some(decisive as u8 as f64)
                } else {
                    a.zip(b).map(|_| !decisive as u8 as f64)
                });
            }
            b'+' => {
                pos += 1;
                binary(&mut stack, |a, b| a + b);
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
                    stack.push(known(num));
                } else {
                    pos += 1;
                    binary(&mut stack, |a, b| a - b);
                }
            }
            b'*' => {
                pos += 1;
                binary(&mut stack, |a, b| a * b);
            }
            b'/' => {
                pos += 1;
                binary(&mut stack, |a, b| if b.abs() > 1e-9 { a / b } else { 0.0 });
            }
            b'0'..=b'9' | b'.' => {
                let start = pos;
                while pos < n {
                    let c = expr[pos];
                    if c.is_ascii_digit() || c == b'.' {
                        pos += 1;
                    } else if (c == b'e' || c == b'E') && pos > start {
                        pos += 1;
                        if pos < n && (expr[pos] == b'+' || expr[pos] == b'-') {
                            pos += 1;
                        }
                    } else {
                        break;
                    }
                }
                let num = std::str::from_utf8(&expr[start..pos])
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0);
                stack.push(known(num));
            }
            _ => {
                pos += 1;
            }
        }
    }

    stack.pop().flatten()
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
            | FN_GET_PERMANENT_ACTOR_VALUE
            | FN_IS_PLAYER_TAG_SKILL
            | FN_SET_PLAYER_TAG_SKILL
    )
}

fn takes_axis_first_arg(func_op: u16) -> bool {
    matches!(
        func_op,
        FN_GET_POS | FN_SET_POS | FN_GET_ANGLE | FN_SET_ANGLE | FN_ROTATE
    )
}

fn takes_string_first_arg(func_op: u16) -> bool {
    matches!(
        func_op,
        FN_PLAY_IDLE
            | FN_PIPBOY_RADIO
            | FN_PLAY_BINK
            | FN_GET_GAME_SETTING
            | FN_SHOW_WARNING
            | FN_IS_DLC_INSTALLED
            | FN_ENABLE_NAVMESH
    )
}

fn takes_u16_first_arg(func_op: u16) -> bool {
    matches!(
        func_op,
        FN_GET_SCRIPT_VARIABLE
            | FN_PLAY_GROUP
            | FN_GET_IS_SEX
            | FN_GET_PC_IS_SEX
            | FN_GET_PC_MISC_STAT
            | FN_INCREMENT_PC_MISC_STAT
            | FN_MOD_PC_MISC_STAT
            | FN_SEX_CHANGE
            | FN_IS_ANIM_PLAYING
            | FN_SET_CRITICAL_STAGE
            | FN_IS_IN_CRITICAL_STAGE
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
    let capped_args = num_args.min(16);
    let mut out = Vec::with_capacity(capped_args);
    let mut pos = 2usize;

    fn can_split_tagged_args(params: &[u8], pos: usize, rem: usize) -> bool {
        if rem == 0 {
            return pos == params.len();
        }
        if pos >= params.len() {
            return false;
        }
        match params[pos] {
            b'r' if pos + 3 <= params.len() => {
                if pos + 6 <= params.len()
                    && matches!(params[pos + 3], b's' | b'f')
                    && can_split_tagged_args(params, pos + 6, rem - 1)
                {
                    return true;
                }
                can_split_tagged_args(params, pos + 3, rem - 1)
            }
            b'n' if pos + 5 <= params.len() => can_split_tagged_args(params, pos + 5, rem - 1),
            b'z' if pos + 9 <= params.len() => can_split_tagged_args(params, pos + 9, rem - 1),
            b's' | b'f' | b'G' if pos + 3 <= params.len() => {
                can_split_tagged_args(params, pos + 3, rem - 1)
            }
            _ if pos + 2 <= params.len() => can_split_tagged_args(params, pos + 2, rem - 1),
            _ => false,
        }
    }

    for arg_i in 0..capped_args {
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
        if (arg_i == 0 && takes_string_first_arg(func_op))
            || ((func_op == FN_SWAP_TEXTURE || func_op == FN_SET_SECURITRON_EXPRESSION)
                && arg_i >= 1)
        {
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
                let rem_after = num_args.saturating_sub(arg_i + 1);
                // Detect 6-byte remote variable argument `r <scro:u16> s|f <var:u16>`
                // (e.g. `Player.AddItem Caps001 VMS38.iReward`) when exact byte-length requires it.
                if pos + 6 <= params.len()
                    && matches!(params[pos + 3], b's' | b'f')
                    && can_split_tagged_args(params, pos + 6, rem_after)
                    && !can_split_tagged_args(params, pos + 3, rem_after)
                {
                    let var_idx = u16_le(params, pos + 4);
                    pos += 6;
                    let v = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id)
                        .map(|owner| read_script_local_f64(rpg, owner, var_idx))
                        .unwrap_or(0.0);
                    out.push(ArgVal::Num(v));
                } else {
                    pos += 3;
                    out.push(ArgVal::Form(
                        resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id).unwrap_or(0),
                    ));
                }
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
                out.push(ArgVal::Num(read_script_local_f64(rpg, ctx.owner_id, var_idx)));
            }
            b'G' if pos + 3 <= params.len() => {
                let scro_idx = u16_le(params, pos + 1);
                pos += 3;
                let v = resolve_scro_with_rpg(refs, scro_idx, rpg, ctx.owner_id)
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

/// Never use a previous scene's actor snapshot in an OnLoad or OnTriggerEnter
/// block. The director supplies the live slots for this invocation.
fn script_location(
    id: u32, ctx: &ScriptContext, esm: &EsmIndex, rpg: &RpgState,
) -> Option<openbryo_formats::location::ReferenceLocation> {
    use openbryo_formats::location::ReferenceLocation;
    if id == 0 { return None; }
    let current = |position| ReferenceLocation::at(Some(esm), ctx.current_cell_id,
        ctx.current_worldspace_id, Some(position));
    if id == PLAYER_REF_ID || id == crate::polish::PLAYER_BASE_ID {
        return Some(current(ctx.player_pos));
    }
    if let Some(&(_, pos)) = ctx.actor_positions.iter().find(|(rid, _)| *rid == id) {
        return Some(current(pos));
    }
    if let Some(p) = rpg.world_actors.get(id) {
        return Some(ReferenceLocation::recorded(esm, p.cell_id, &p.world_edid, p.pos));
    }
    if id == ctx.self_ref_id && ctx.block_filter.is_some() && !esm.quests.contains_key(&id) {
        return Some(current(ctx.self_pos));
    }
    ReferenceLocation::authored(esm, id).or_else(|| {
        (id == ctx.self_ref_id && ctx.current_cell_id.is_some()).then(|| current(ctx.self_pos))
    })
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

    let target_base_id = if target_ref.is_none() || effective_target == ctx.self_ref_id {
        if ctx.self_base_id != 0 {
            ctx.self_base_id
        } else if effective_target == PLAYER_REF_ID {
            0x0000_0007
        } else {
            esm.persistent_actors
                .get(&effective_target)
                .map(|m| m.base_id)
                .unwrap_or(0)
        }
    } else if effective_target == PLAYER_REF_ID {
        0x0000_0007
    } else {
        esm.persistent_actors
            .get(&effective_target)
            .map(|m| m.base_id)
            .unwrap_or(0)
    };

    let state = rpg.world_snapshot.actors.get(&effective_target);
    let frame = rpg.world_snapshot.condition_frame();
    let activity = frame.and_then(|f| f.actors.get(&effective_target));
    let furniture = || {
        if is_player {
            rpg.player_furniture_ref_id
        } else {
            rpg.script_locals
                .get(&(effective_target, 0xFF12))
                .map(|&v| v as u32)
                .or_else(|| activity?.furniture_ref)
        }
    };
    let equipped_weapon = || {
        if is_player {
            rpg.equipped_weapon
        } else {
            rpg.actor_equipped
                .get(&effective_target)
                .or_else(|| state.map(|s| &s.equipped))?
                .iter()
                .copied()
                .find(|id| esm.weapons.contains_key(id))
        }
    };
    match func_op {
        // ---- Inventory & Items ----
        FN_ADD_ITEM | FN_ADD_ITEM_HEALTH_PERCENT => {
            if let (Some(item_arg), Some(cnt_arg)) = (args.first(), args.get(1)) {
                let raw_item_id = item_arg.as_u32();
                let count = cnt_arg.as_i32().max(0) as u32;
                if is_player && raw_item_id != 0 && count > 0 {
                    // Resolve `LVLI` leveled items (e.g. Doc Mitchell's `CondNV9mmPistolLoot`,
                    // `Ammo9mm75`, Sunny's `CondNVVarmintRifleLoot`) into real inventory items!
                    let concrete_id = esm.resolve_leveled_item(raw_item_id, 4).unwrap_or(raw_item_id);
                    grant_player_script_item(esm, rpg, report, concrete_id, count);
                } else if raw_item_id != 0 && count > 0 && effective_target != 0 {
                    // NPC / creature / container inventory (`LVLI` rolled with counts).
                    let mut rolled = Vec::new();
                    let mut rng = effective_target ^ raw_item_id.wrapping_mul(0x9E37_79B1) ^ rpg.next_spawn_ref_id;
                    let lvl = rpg.level.max(1);
                    esm.roll_leveled_items(raw_item_id, count, lvl, &mut rng, &mut rolled);
                    if let Some(inv) = rpg.ref_inventory_mut(esm, effective_target) {
                        for (fid, c) in rolled {
                            if let Some(it) = inv.iter_mut().find(|it| it.form_id == fid) {
                                it.count = it.count.saturating_add(c);
                            } else {
                                inv.push(crate::rpg::InventoryItem::new(fid, c));
                            }
                            report.added_items.push((effective_target, fid));
                        }
                    }
                }
            }
            0.0
        }
        FN_REMOVE_ITEM => {
            if let (Some(item_arg), Some(cnt_arg)) = (args.first(), args.get(1)) {
                let item_id = item_arg.as_u32();
                let count = cnt_arg.as_i32().max(0) as u32;
                if !is_player && item_id != 0 && count > 0 && effective_target != 0 {
                    let list: Vec<u32> = esm
                        .form_lists
                        .get(&item_id)
                        .map(|fl| fl.entries.clone())
                        .unwrap_or_else(|| vec![item_id]);
                    if let Some(inv) = rpg.ref_inventory_mut(esm, effective_target) {
                        let mut remaining = count;
                        for it in inv.iter_mut() {
                            if remaining == 0 {
                                break;
                            }
                            if list.contains(&it.form_id) {
                                let take = it.count.min(remaining);
                                it.count -= take;
                                remaining -= take;
                            }
                        }
                        inv.retain(|it| it.count > 0);
                    }
                    // Unequip anything no longer carried.
                    let held: Vec<u32> = rpg
                        .ref_inventory_mut(esm, effective_target)
                        .map(|inv| inv.iter().map(|it| it.form_id).collect())
                        .unwrap_or_default();
                    if let Some(eq) = rpg.actor_equipped.get_mut(&effective_target) {
                        eq.retain(|e| !list.contains(e) || held.contains(e));
                    }
                }
                if is_player && item_id != 0 && count > 0 {
                    if item_id == PIPBOY_FORM_ID {
                        rpg.has_pipboy = false;
                    }
                    if item_id == CAPS_FORM_ID {
                        let spent = rpg.caps.min(count);
                        rpg.caps -= spent;
                        report.caps_delta -= spent as i32;
                        if spent > 0 {
                            report.messages.push(format!("Removed {spent} Caps"));
                        }
                    } else if let Some(fl) = esm.form_lists.get(&item_id) {
                        let mut remaining = count;
                        for &eid in &fl.entries {
                            if remaining == 0 {
                                break;
                            }
                            remaining -= rpg.remove_item_up_to(eid, remaining);
                        }
                        let removed = count - remaining;
                        if removed > 0 {
                            let name = esm.item_display_name(item_id);
                            report.messages.push(format!("Removed {name} ({removed})"));
                        }
                    } else {
                        let removed = rpg.remove_item_up_to(item_id, count);
                        if removed > 0 {
                            let name = esm.item_display_name(item_id);
                            report.messages.push(format!("Removed {name} ({removed})"));
                        }
                    }
                }
            }
            0.0
        }
        FN_REMOVE_ALL_ITEMS | FN_REMOVE_ALL_TYPED_ITEMS => {
            transfer_script_items(esm, rpg, report, effective_target, &args);
            0.0
        }
        FN_GET_ITEM_COUNT => {
            let item_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player {
                let direct = rpg.item_count(item_id);
                if direct > 0 {
                    direct as f64
                } else if let Some(fl) = esm.form_lists.get(&item_id) {
                    fl.entries.iter().map(|&eid| rpg.item_count(eid)).sum::<u32>() as f64
                } else {
                    0.0
                }
            } else if effective_target != 0 {
                rpg.ref_item_count(esm, effective_target, item_id) as f64
            } else {
                0.0
            }
        }
        FN_GET_EQUIPPED => {
            let item_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player {
                let eq = |id: u32| rpg.equipped_weapon == Some(id) || rpg.equipped_armor == Some(id);
                let matched = eq(item_id)
                    || esm
                        .form_lists
                        .get(&item_id)
                        .map(|fl| fl.entries.iter().any(|&id| eq(id)))
                        .unwrap_or(false);
                if matched { 1.0 } else { 0.0 }
            } else {
                let eq = rpg.ref_equipped(effective_target);
                let matched = eq.contains(&item_id)
                    || esm
                        .form_lists
                        .get(&item_id)
                        .map(|fl| fl.entries.iter().any(|id| eq.contains(id)))
                        .unwrap_or(false);
                if matched { 1.0 } else { 0.0 }
            }
        }
        FN_EQUIP_ITEM => {
            if is_player {
                if let Some(fid) = args.first().map(|a| a.as_u32()) {
                    if fid == PIPBOY_FORM_ID || fid == PIPBOY_GLOVE_FORM_ID {
                        if fid == PIPBOY_FORM_ID {
                            rpg.has_pipboy = true;
                        }
                    } else {
                        // GECK `EquipItem` is idempotent — never toggle OFF if already equipped.
                        let already =
                            rpg.equipped_weapon == Some(fid) || rpg.equipped_armor == Some(fid);
                        if !already {
                            let _ = rpg.equip_or_use(esm, fid);
                        }
                    }
                    if fid != 0 {
                        report.equipped_items.push((PLAYER_REF_ID, fid));
                    }
                }
            } else if let Some(fid) = args.first().map(|a| a.as_u32()).filter(|&f| f != 0) {
                // NPC `EquipItem`: one weapon slot (replaces the current weapon), armor stacks.
                let mut eq = rpg.ref_equipped(effective_target);
                if esm.weapons.contains_key(&fid) {
                    eq.retain(|e| !esm.weapons.contains_key(e));
                }
                if !eq.contains(&fid) {
                    eq.push(fid);
                }
                if rpg.ref_item_count(esm, effective_target, fid) == 0 {
                    if let Some(inv) = rpg.ref_inventory_mut(esm, effective_target) {
                        inv.push(crate::rpg::InventoryItem::new(fid, 1));
                    }
                }
                rpg.actor_equipped.insert(effective_target, eq);
                report.equipped_items.push((effective_target, fid));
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
                        let _ = rpg.sync_armor_disguise(esm);
                    }
                    if fid != 0 {
                        report.unequipped_items.push((PLAYER_REF_ID, fid));
                    }
                }
            } else if let Some(fid) = args.first().map(|a| a.as_u32()).filter(|&f| f != 0) {
                let mut eq = rpg.ref_equipped(effective_target);
                eq.retain(|&e| e != fid);
                rpg.actor_equipped.insert(effective_target, eq);
                report.unequipped_items.push((effective_target, fid));
            }
            0.0
        }
        FN_REMOVE_ME => {
            report.removed_self = true;
            if ctx.container_ref_id == Some(PLAYER_REF_ID) && ctx.self_base_id != 0 {
                rpg.remove_item(ctx.self_base_id, 1);
            } else if effective_target != 0 && effective_target != PLAYER_REF_ID {
                rpg.disabled_refs.insert(effective_target);
                report.disabled_refs.push(effective_target);
            }
            0.0
        }
        FN_DROP_ME => {
            report.dropped_self = true;
            let drop_id = if ctx.self_base_id != 0 {
                ctx.self_base_id
            } else {
                effective_target
            };
            if ctx.container_ref_id == Some(PLAYER_REF_ID) && drop_id != 0 {
                rpg.remove_item(drop_id, 1);
                report.dropped_items.push((PLAYER_REF_ID, drop_id));
            }
            0.0
        }
        FN_DROP => {
            let item_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let count = args.get(1).map(|a| a.as_i32().max(1) as u32).unwrap_or(1);
            if item_id != 0 {
                if is_player {
                    rpg.remove_item(item_id, count);
                }
                report.dropped_items.push((effective_target, item_id));
            }
            0.0
        }
        FN_DUPLICATE_ALL_ITEMS => {
            let dest_cont = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player && dest_cont != 0 {
                let cloned = rpg.inventory.clone();
                rpg.container_contents
                    .entry(dest_cont)
                    .or_default()
                    .extend(cloned);
            }
            0.0
        }
        FN_RESET_INVENTORY => {
            if effective_target != 0 && effective_target != PLAYER_REF_ID {
                rpg.container_contents.remove(&effective_target);
                rpg.actor_loot.remove(&effective_target);
            }
            0.0
        }
        FN_GET_CONTAINER_INVENTORY_COUNT => {
            if is_player {
                rpg.inventory.iter().map(|i| i.count).sum::<u32>() as f64
            } else {
                rpg.container_contents
                    .get(&effective_target)
                    .map(|v| v.iter().map(|i| i.count).sum::<u32>() as f64)
                    .unwrap_or(0.0)
            }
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
        FN_FORCE_TERMINAL_BACK => {
            report.terminal_back_steps += 1;
            0.0
        }
        FN_SHOW_MESSAGE => {
            if let Some(mid) = args.first().map(|a| a.as_u32()) {
                if mid != 0 {
                    report.queued_messages.push((mid, ctx.self_ref_id));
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
            let flags: Vec<i32> = args.iter().map(|a| a.as_i32()).collect();
            report.control_patches.push(PlayerControlPatch {
                disable: false,
                flags,
            });
            0.0
        }
        FN_DISABLE_PLAYER_CONTROLS => {
            let flags: Vec<i32> = args.iter().map(|a| a.as_i32()).collect();
            report.control_patches.push(PlayerControlPatch {
                disable: true,
                flags,
            });
            0.0
        }
        FN_GET_PLAYER_CONTROLS_DISABLED => {
            if args.is_empty() {
                if ctx.player_controls.any_disabled() { 1.0 } else { 0.0 }
            } else {
                let mut any = false;
                for (i, a) in args.iter().enumerate() {
                    if a.as_i32() != 0 && ctx.player_controls.is_flag_disabled(i) {
                        any = true;
                        break;
                    }
                }
                if any { 1.0 } else { 0.0 }
            }
        }
        FN_MENU_MODE => {
            let req = args.first().map(|a| a.as_i32()).unwrap_or(0).max(0) as u32;
            match ctx.active_menu_mode {
                Some(active) if menu_mode_matches(active, req) => 1.0,
                _ => 0.0,
            }
        }
        FN_PLAY_BINK => {
            if let Some(fname) = args.first().map(|a| a.as_text()).filter(|s| !s.is_empty()) {
                let interruptible = args.get(1).map(|a| a.as_i32() != 0).unwrap_or(true);
                let mute_audio = args.get(2).map(|a| a.as_i32() != 0).unwrap_or(false);
                let pause_audio = args.get(3).map(|a| a.as_i32() != 0).unwrap_or(true);
                let letterbox = args.get(4).map(|a| a.as_i32() != 0).unwrap_or(true);
                report.play_binks.push(PlayBinkRequest {
                    filename: fname.to_string(),
                    interruptible,
                    mute_audio,
                    pause_audio,
                    letterbox,
                });
            }
            0.0
        }
        FN_PLAY_MUSIC => {
            if let Some(mid) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                let fname = esm
                    .musics
                    .get(&mid)
                    .map(|m| m.filename.clone())
                    .unwrap_or_default();
                report.music_requests.push((mid, fname));
            }
            0.0
        }
        FN_GET_PLAYER_NAME => {
            report.chargen_hooks.push(CharGenHookRequest::Name);
            0.0
        }
        FN_SHOW_RACE_MENU => {
            report.chargen_hooks.push(CharGenHookRequest::Race);
            0.0
        }
        FN_SHOW_LOVE_TESTER_MENU_PARAMS | FN_SET_SPECIAL_POINTS | FN_ADD_SPECIAL_POINTS => {
            let pts = args
                .first()
                .map(|a| a.as_i32().clamp(1, 70) as u8)
                .unwrap_or(40);
            report
                .chargen_hooks
                .push(CharGenHookRequest::Special { points: pts });
            0.0
        }
        FN_SET_TAG_SKILLS | FN_ADD_TAG_SKILLS => {
            let count = args
                .first()
                .map(|a| a.as_i32().clamp(1, 13) as u8)
                .unwrap_or(3);
            let is_review = args.get(1).map(|a| a.as_i32() != 0).unwrap_or(false);
            report
                .chargen_hooks
                .push(CharGenHookRequest::TagSkills { count, is_review });
            0.0
        }
        FN_SHOW_TRAIT_MENU => {
            report.chargen_hooks.push(CharGenHookRequest::Traits);
            0.0
        }
        FN_SHOW_RECIPE_MENU => {
            let flst = args.first().map(|a| a.as_u32()).unwrap_or(0);
            report.open_recipe_menus.push(flst);
            0.0
        }
        FN_SEX_CHANGE => {
            let sex = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.player_is_female = sex != 0;
            0.0
        }
        FN_SWAP_TEXTURE => {
            let target = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let node = args.get(1).map(|a| a.as_text()).unwrap_or("").to_string();
            let tex = args.get(2).map(|a| a.as_text()).unwrap_or("").to_string();
            if !tex.is_empty() {
                report.swap_textures.push(SwapTextureEvent {
                    target_ref_id: target,
                    node_name: node,
                    texture_path: tex,
                });
            }
            0.0
        }
        FN_TRIGGER_SCREEN_SPLATTER => {
            let count = args.first().map(|a| a.as_i32()).unwrap_or(1);
            let dur = args.get(2).map(|a| a.as_f32()).unwrap_or(2.0);
            report.splatter_events.push(ScreenSplatterEvent::Trigger {
                count,
                duration: dur.max(0.2),
            });
            0.0
        }
        FN_CLEAR_SCREEN_SPLATTER => {
            report.splatter_events.push(ScreenSplatterEvent::Clear);
            0.0
        }
        FN_SET_SCREEN_SPLATTER_FADE => {
            let dur = args.first().map(|a| a.as_f32()).unwrap_or(1.5);
            report.splatter_events.push(ScreenSplatterEvent::Fade {
                duration: dur.max(0.1),
            });
            0.0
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
                    report.queued_messages.push((mid, ctx.self_ref_id));
                }
            }
            0.0
        }

        // ---- AI / Package Director ----
        FN_ADD_SCRIPT_PACKAGE => {
            if let Some(pkg_id) = args.first().map(|a| a.as_u32()) {
                if pkg_id != 0 {
                    rpg.script_locals.insert((effective_target, crate::radiant::SCRIPT_PACKAGE_SLOT), pkg_id as f32);
                    if let Some(pl) = rpg.world_actors.placements.get_mut(&effective_target) {
                        pl.active_pack_id = Some(pkg_id);
                    }
                    report.script_packages.push((effective_target, Some(pkg_id)));
                }
            }
            0.0
        }
        FN_REMOVE_SCRIPT_PACKAGE => {
            rpg.script_locals.remove(&(effective_target, crate::radiant::SCRIPT_PACKAGE_SLOT));
            if let Some(pl) = rpg.world_actors.placements.get_mut(&effective_target) {
                pl.active_pack_id = None;
            }
            report.script_packages.push((effective_target, None));
            0.0
        }
        FN_EVALUATE_PACKAGE | FN_RESET_AI => {
            report.evaluate_package_refs.push(effective_target);
            0.0
        }
        FN_GET_IS_CURRENT_PACKAGE => {
            let pkg_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            // Package Radiant AI actually selected (snapshot), else the `AddScriptPackage` override.
            let active = rpg
                .world_snapshot
                .actors
                .get(&effective_target)
                .map(|s| s.current_package)
                .filter(|&p| p != 0)
                .or_else(|| crate::radiant::script_package(rpg, effective_target))
                .unwrap_or(0);
            if pkg_id != 0 && active == pkg_id { 1.0 } else { 0.0 }
        }
        FN_GET_CURRENT_AI_PACKAGE => {
            let pkg_id = rpg
                .world_snapshot
                .actors
                .get(&effective_target)
                .map(|s| s.current_package)
                .filter(|&p| p != 0)
                .or_else(|| crate::radiant::script_package(rpg, effective_target))
                .unwrap_or(0);
            if pkg_id == 0 {
                -1.0
            } else {
                esm.packages
                    .get(&pkg_id)
                    .map(|p| p.package_type as f64)
                    .unwrap_or(-1.0)
            }
        }
        FN_GET_CURRENT_AI_PROCEDURE => {
            let talking = ctx.talking_refs.contains(&effective_target)
                || rpg.world_snapshot.talking.is_talking(effective_target);
            state.and_then(|s| s.ai_procedure(talking, activity)).map_or(f64::NAN, f64::from)
        }
        FN_PLAY_IDLE => {
            if let Some(arg) = args.first() {
                let idle = arg.as_text();
                if !idle.is_empty() {
                    rpg.actor_playing_idles
                        .insert(effective_target, idle.to_string());
                    report.play_idles.push((effective_target, idle.to_string()));
                }
            }
            0.0
        }
        FN_LOOK => {
            let look_target = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(PLAYER_REF_ID);
            report.look_commands.push(LookCommand {
                actor_ref_id: effective_target,
                target_ref_id: Some(look_target),
            });
            0.0
        }
        FN_STOP_LOOK => {
            report.look_commands.push(LookCommand {
                actor_ref_id: effective_target,
                target_ref_id: None,
            });
            0.0
        }
        FN_ACTIVATE => {
            let activator = args.first().map(|a| a.as_u32()).unwrap_or(ctx.action_ref_id);
            let scripted = args.get(1).is_some_and(|arg| arg.as_i32() != 0);
            if effective_target != 0 && effective_target != PLAYER_REF_ID && activator != 0 {
                report.activate_requests.push((effective_target, activator, scripted));
            }
            0.0
        }
        FN_IS_CURRENT_FURNITURE_REF => {
            let requested = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if requested != 0 && furniture() == Some(requested) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_FURNITURE_MARKER_ID => {
            let Some(fid) = furniture() else {
                return -1.0;
            };
            activity
                .filter(|a| a.furniture_ref == Some(fid))
                .and_then(|a| a.furniture_marker)
                .map(f64::from)
                .or_else(|| rpg.script_locals.get(&(effective_target, 0xFF13)).map(|&v| f64::from(v)))
                .unwrap_or(f64::NAN)
        }
        FN_GET_SITTING => {
            let sitting = furniture().is_some() && !state.is_some_and(|s| s.sleeping);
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
            report.unconscious_requests.push((effective_target, v != 0));
            0.0
        }
        FN_GET_UNCONSCIOUS => *rpg.script_locals.get(&(effective_target, 0xFF15)).unwrap_or(&0.0) as f64,
        FN_SET_RESTRAINED => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, RESTRAINED_SLOT), v as f32);
            0.0
        }
        FN_GET_RESTRAINED => *rpg.script_locals.get(&(effective_target, RESTRAINED_SLOT)).unwrap_or(&0.0) as f64,
        FN_SET_PLAYER_TEAMMATE => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF17), v as f32);
            if let Some(pl) = rpg.world_actors.placements.get_mut(&effective_target) {
                pl.is_following_player = v != 0;
            }
            if v != 0 {
                rpg.player_teammates.insert(effective_target);
                if effective_target != 0 && effective_target != PLAYER_REF_ID {
                    let _ = rpg.companions.recruit_from_esm_ref(esm, effective_target);
                }
            } else {
                rpg.player_teammates.remove(&effective_target);
                rpg.companions.active.retain(|c| c.ref_id != effective_target);
            }
            0.0
        }
        FN_GET_PLAYER_TEAMMATE => {
            if rpg.companions.is_companion(effective_target)
                || rpg.player_teammates.contains(&effective_target)
                || *rpg.script_locals.get(&(effective_target, 0xFF17)).unwrap_or(&0.0) > 0.5
            {
                1.0
            } else {
                0.0
            }
        }
        FN_OPEN_TEAMMATE_CONTAINER => {
            if effective_target != 0 && effective_target != PLAYER_REF_ID {
                report.open_teammate_container = Some(effective_target);
            }
            0.0
        }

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
            } else if conv_target == Some(PLAYER_REF_ID) || conv_target.is_none() {
                // `Actor.StartConversation Player` with no topic opens interactive GREETING dialogue!
                if effective_target != 0 && effective_target != PLAYER_REF_ID {
                    report.force_greet_refs.push(effective_target);
                }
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
            if ctx.talking_refs.contains(&effective_target) || rpg.world_snapshot.talking.is_talking(effective_target) {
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
            if ctx.combat_refs.iter().any(|&(a, _)| a == effective_target)
                || state.is_some_and(|s| s.in_combat)
                || (is_player && rpg.world_snapshot.player_in_combat)
            {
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
            .or_else(|| state.map(|s| f64::from(s.combat_target)))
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
        FN_STOP_COMBAT_ALARM_ON_ACTOR => {
            report.combat_stops.push(effective_target);
            report.stop_combat_alarms.push(effective_target);
            0.0
        }
        FN_FORCE_FLEE => {
            report.force_flee_refs.push(effective_target);
            0.0
        }
        FN_SEND_ASSAULT_ALARM | FN_SEND_TRESPASS_ALARM => {
            let perp = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            let fac = args.get(1).map(|a| a.as_u32()).unwrap_or(0);
            if func_op == FN_SEND_TRESPASS_ALARM {
                report.trespass_alarms.push((effective_target, perp, fac));
                return 0.0;
            }
            report.assault_alarms.push((effective_target, perp, fac));
            if fac != 0 && perp == PLAYER_REF_ID {
                rpg.pc_enemy_factions.insert(fac);
            }
            0.0
        }
        FN_SET_PC_ENEMY_OF_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let hostile = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            if fac_id != 0 {
                if hostile {
                    rpg.pc_enemy_factions.insert(fac_id);
                } else {
                    rpg.pc_enemy_factions.remove(&fac_id);
                }
                report.faction_reactions.push((fac_id, PLAYER_REF_ID, hostile));
            }
            0.0
        }
        FN_CLEAR_FACTION_PLAYER_ENEMY_FLAG => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if fac_id != 0 {
                rpg.pc_enemy_factions.remove(&fac_id);
                report.faction_reactions.push((fac_id, PLAYER_REF_ID, false));
            }
            0.0
        }
        FN_GET_PC_ENEMY_OF_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if fac_id != 0 && rpg.pc_enemy_factions.contains(&fac_id) {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_ACTOR_FACTION_PLAYER_ENEMY => {
            let base_id = esm
                .persistent_actors
                .get(&effective_target)
                .map(|m| m.base_id)
                .unwrap_or(ctx.self_base_id);
            let is_enemy = esm
                .npcs
                .get(&base_id)
                .map(|n| n.factions.iter().any(|&(f, _)| rpg.pc_enemy_factions.contains(&f)))
                .unwrap_or(false);
            if is_enemy { 1.0 } else { 0.0 }
        }
        FN_GET_FACTION_RELATION => {
            // `0 = Neutral, 1 = Enemy, 2 = Ally, 3 = Friend` between the calling actor and `other`.
            let other = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            let a_f = script_ref_factions(esm, rpg, effective_target, target_base_id);
            let b_f = script_ref_factions(esm, rpg, other, 0);
            let mut r = rpg.faction_runtime.reaction_between(Some(esm), &a_f, &b_f);
            if other == PLAYER_REF_ID && a_f.iter().any(|(f, _)| rpg.pc_enemy_factions.contains(f)) {
                r = openbryo_formats::factions::REACTION_ENEMY;
            }
            r as f64
        }
        FN_REMOVE_FROM_ALL_FACTIONS => {
            rpg.faction_runtime.clear_all(effective_target);
            refresh_factions(rpg, effective_target);
            // Only clear faction range `0xC000..=0xFEFF`; never touch `0xFF00..=0xFFFF` synthetic flags.
            rpg.script_locals.retain(|&(owner, slot), _| {
                !(owner == effective_target && (0xC000..=0xFEFF).contains(&slot))
            });
            rpg.script_locals.insert(
                (effective_target, openbryo_formats::esm::FACTION_CLEARED_SLOT),
                1.0,
            );
            0.0
        }
        FN_SET_IGNORE_FRIENDLY_HITS => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(1);
            rpg.script_locals.insert((effective_target, 0xFF24), v as f32);
            0.0
        }
        FN_GET_IGNORE_FRIENDLY_HITS => {
            *rpg.script_locals.get(&(effective_target, 0xFF24)).unwrap_or(&0.0) as f64
        }
        FN_IGNORE_CRIME => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(1);
            rpg.script_locals.insert((effective_target, 0xFF22), v as f32);
            0.0
        }
        FN_GET_IGNORE_CRIME => {
            *rpg.script_locals.get(&(effective_target, 0xFF22)).unwrap_or(&0.0) as f64
        }
        FN_ADD_TO_FACTION | FN_SET_FACTION_RANK => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let rank = args.get(1).map(|a| a.as_i32().clamp(-128, 127) as i8).unwrap_or(0);
            if fac_id != 0 {
                let slot = openbryo_formats::esm::faction_local_slot(fac_id);
                rpg.faction_runtime
                    .set_membership(effective_target, fac_id, (rank >= 0).then_some(rank));
                refresh_factions(rpg, effective_target);
                if rank < 0 {
                    rpg.script_locals.insert((effective_target, slot), -1.0);
                    report
                        .faction_memberships
                        .push((effective_target, fac_id, None));
                } else {
                    rpg.script_locals
                        .insert((effective_target, slot), (rank as f32) + 1.0);
                    report
                        .faction_memberships
                        .push((effective_target, fac_id, Some(rank)));
                }
            }
            0.0
        }
        FN_REMOVE_FROM_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if fac_id != 0 {
                // Store `-1.0` tombstone so static ESM base factions are also hidden.
                let slot = openbryo_formats::esm::faction_local_slot(fac_id);
                rpg.faction_runtime.set_membership(effective_target, fac_id, None);
                refresh_factions(rpg, effective_target);
                rpg.script_locals.insert((effective_target, slot), -1.0);
                report
                    .faction_memberships
                    .push((effective_target, fac_id, None));
            }
            0.0
        }
        FN_GET_IN_FACTION => {
            let fac_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if effective_target == 0 {
                return f64::NAN;
            }
            let actor = if effective_target == crate::polish::PLAYER_BASE_ID { PLAYER_REF_ID } else { effective_target };
            let memberships = script_ref_factions(esm, rpg, actor, target_base_id);
            let rank = rpg.faction_runtime.rank_for_query(actor, fac_id, &rpg.script_locals, &memberships);
            if rank >= 0 { 1.0 } else { 0.0 }
        }
        FN_SET_ENEMY => {
            // `SetEnemy Faction1 Faction2 [F1toF2] [F2toF1]` (`0 = Enemy`, `1 = Neutral`).
            if let (Some(fa), Some(fb)) = (args.first(), args.get(1)) {
                let a_flag = args.get(2).map(|a| a.as_i32()).unwrap_or(0) != 0;
                let b_flag = args.get(3).map(|a| a.as_i32()).unwrap_or(0) != 0;
                rpg.faction_runtime.set_enemy(fa.as_u32(), fb.as_u32(), a_flag, b_flag);
                report.faction_reactions.push((fa.as_u32(), fb.as_u32(), true));
            }
            0.0
        }
        FN_SET_ALLY => {
            // `SetAlly Faction1 Faction2 [F1toF2] [F2toF1]` (`0 = Ally`, `1 = Friend`).
            if let (Some(fa), Some(fb)) = (args.first(), args.get(1)) {
                let a_flag = args.get(2).map(|a| a.as_i32()).unwrap_or(0) != 0;
                let b_flag = args.get(3).map(|a| a.as_i32()).unwrap_or(0) != 0;
                rpg.faction_runtime.set_ally(fa.as_u32(), fb.as_u32(), a_flag, b_flag);
                report.faction_reactions.push((fa.as_u32(), fb.as_u32(), false));
            }
            0.0
        }
        FN_SET_FACTION_REACTION => {
            // `SetFactionReaction Faction1 Faction2 Modifier`: disposition modifier (not combat reaction).
            if let (Some(fa), Some(fb), Some(val)) = (args.first(), args.get(1), args.get(2)) {
                rpg.faction_runtime
                    .modifier_overrides
                    .insert((fa.as_u32(), fb.as_u32()), val.as_f32().round() as i32);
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
            // GECK spec: `0` = Infamy, `1` = Fame.
            let is_fame = args.get(1).map(|a| a.as_i32()).unwrap_or(0) != 0;
            let (fame, infamy) = rpg.reputations.get(&rep_id).copied().unwrap_or((0.0, 0.0));
            if is_fame { fame as f64 } else { infamy as f64 }
        }
        FN_GET_REPUTATION_THRESHOLD => {
            let rep_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            // GECK spec: `0` = Mixed, `1` = Good (Fame), `2` = Bad (Infamy); returns `0..=6`.
            let axis = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            let (fame, infamy) = rpg.reputations.get(&rep_id).copied().unwrap_or((0.0, 0.0));
            let (pos_scale, neg_scale) = esm
                .reputations
                .get(&rep_id)
                .map(|r| (r.positive_threshold, r.negative_threshold))
                .unwrap_or((30.0, 30.0));
            openbryo_formats::esm::reputation_threshold_value(
                fame, infamy, pos_scale, neg_scale, axis,
            ) as f64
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
            if val {
                rpg.destroyed_refs.insert(effective_target);
            } else {
                rpg.destroyed_refs.remove(&effective_target);
            }
            report.destroyed_refs.push((effective_target, val));
            0.0
        }
        FN_GET_DESTROYED => {
            if rpg.destroyed_refs.contains(&effective_target)
                || *rpg.script_locals.get(&(effective_target, 0xFF02)).unwrap_or(&0.0) > 0.5
            {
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
                let _ = ensure_quest_entry(esm, rpg, qid);
                rpg.stopped_quests.remove(&qid);
                rpg.failed_quests.remove(&qid);
            }
            0.0
        }
        FN_STOP_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                if qid != 0 {
                    let _ = ensure_quest_entry(esm, rpg, qid);
                    rpg.stopped_quests.insert(qid);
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
        FN_FAIL_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                let q = ensure_quest_entry(esm, rpg, qid);
                let title = q.title.clone();
                rpg.stopped_quests.insert(qid);
                if rpg.failed_quests.insert(qid) {
                    report.messages.push(format!("Quest Failed: {}", title));
                }
            }
            0.0
        }
        FN_RESET_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()) {
                if let Some(q) = rpg.quests.iter_mut().find(|q| q.quest_id == qid) {
                    q.stage = 0;
                    q.completed = false;
                }
                rpg.stopped_quests.remove(&qid);
                rpg.failed_quests.remove(&qid);
                rpg.completed_stages.retain(|&(q, _)| q != qid);
                rpg.displayed_objectives.retain(|&(q, _)| q != qid);
                rpg.completed_objectives.retain(|&(q, _)| q != qid);
            }
            0.0
        }
        FN_SET_QUEST_DELAY => {
            if let (Some(qid), Some(delay)) = (
                args.first().map(|a| a.as_u32()),
                args.get(1).map(|a| a.as_f32()),
            ) {
                if qid != 0 {
                    rpg.quest_delays.insert(qid, delay.max(0.05));
                }
            }
            0.0
        }
        FN_GET_QUEST_RUNNING => {
            let qid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let stopped = rpg.stopped_quests.contains(&qid) || rpg.failed_quests.contains(&qid);
            let tracked = rpg.quests.iter().any(|q| q.quest_id == qid);
            let start_enabled = esm
                .quests
                .get(&qid)
                .map(|q| (q.flags & 0x01) != 0)
                .unwrap_or(false);
            if !stopped && (tracked || start_enabled) {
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
                apply_quest_stage(esm, rpg, ctx, report, qid, stage);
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
            if rpg.completed_stages.contains(&(qid, st)) { 1.0 } else { 0.0 }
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
        FN_COMPLETE_ALL_OBJECTIVES => {
            if let Some(qid) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                let to_complete: Vec<i32> = rpg
                    .displayed_objectives
                    .iter()
                    .filter(|&&(q, _)| q == qid)
                    .map(|&(_, idx)| idx)
                    .collect();
                for oidx in to_complete {
                    rpg.completed_objectives.insert((qid, oidx));
                }
            }
            0.0
        }
        FN_FORCE_ACTIVE_QUEST => {
            if let Some(qid) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                let _ = ensure_quest_entry(esm, rpg, qid);
                rpg.tracked_quest_id = Some(qid);
            }
            0.0
        }
        FN_SHOW_MAP => {
            if let Some(marker_id) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                let can_travel = args.get(1).map(|a| a.as_i32()).unwrap_or(0) != 0;
                crate::worldmap::reveal_map_marker(esm, rpg, marker_id, can_travel);
                report.shown_map_markers.push(marker_id);
                let mut discovered_any = esm.find_map_marker_by_id(marker_id).is_some();
                if let Some(base) = esm.base_objects.get(&marker_id) {
                    if !base.full_name.is_empty() {
                        rpg.discover_location(&base.full_name);
                        discovered_any = true;
                    } else if !base.edid.is_empty() {
                        rpg.discover_location(&base.edid);
                        discovered_any = true;
                    }
                }
                if let Some(&pos) = esm.persistent_positions.get(&marker_id) {
                    if let Some(&owner) = esm.door_owners.get(&marker_id) {
                        let (_, cell_name, _) =
                            crate::portal::describe_owner_at_pos(esm, owner, pos);
                        if !cell_name.is_empty() {
                            rpg.discover_location(&cell_name);
                            discovered_any = true;
                        }
                    }
                }
                if !discovered_any {
                    rpg.discover_location(&format!("MapMarker_{marker_id:08x}"));
                }
            }
            0.0
        }
        FN_SHOW_ALL_MAP_MARKERS => {
            let reveal = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            let can_travel = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            if reveal {
                crate::worldmap::reveal_all_map_markers(esm, rpg, can_travel);
                rpg.script_locals.insert((PLAYER_REF_ID, 0xFF29), 1.0);
            }
            0.0
        }
        FN_GET_MAP_MARKER_VISIBLE => {
            if rpg.discovered_map_markers.contains(&effective_target) {
                2.0
            } else if rpg.visible_map_markers.contains(&effective_target)
                || rpg.shown_map_markers.contains(&effective_target)
                || esm.find_map_marker_by_id(effective_target).is_some_and(|m| {
                    m.is_initially_visible()
                        || (!m.is_show_all_hidden()
                            && rpg.script_locals.get(&(PLAYER_REF_ID, 0xFF29)).is_some_and(|v| *v > 0.5))
                })
            {
                1.0
            } else {
                0.0
            }
        }
        FN_ENABLE_FAST_TRAVEL => {
            let enable = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            let keep_on_cell_change = !enable && args.get(2).is_some_and(|a| a.as_i32() != 0);
            rpg.fast_travel_enabled = enable;
            rpg.fast_travel_persist_cell_change = keep_on_cell_change;
            0.0
        }
        FN_CAN_FAST_TRAVEL_FROM_LOCATION => {
            if rpg.fast_travel_enabled && !ctx.is_interior {
                1.0
            } else {
                0.0
            }
        }

        // ---- Actor Values, Skills, Perks, Health ----
        FN_RESTORE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let amt = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if is_player {
                match av {
                    12 => rpg.ap = (rpg.ap + amt).min(rpg.max_ap),
                    16 => {
                        let before = rpg.hp;
                        rpg.hp = (rpg.hp + amt).min(rpg.max_hp);
                        let healed = (rpg.hp - before).max(0.0);
                        report.healed_hp += healed;
                        if healed > 0.0 {
                            report.messages.push(format!("Restored +{:.0} HP", healed));
                        }
                    }
                    25..=30 => {
                        let i = (av - 25) as usize;
                        rpg.limb_conditions[i] = (rpg.limb_conditions[i] + amt).min(100.0);
                    }
                    54 => rpg.rads = (rpg.rads - amt).max(0.0),
                    _ => {}
                }
            }
            0.0
        }
        FN_DAMAGE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let amt = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).max(0.0);
            if is_player {
                match av {
                    12 => rpg.ap = (rpg.ap - amt).max(0.0),
                    16 => rpg.hp = (rpg.hp - amt).max(0.0),
                    25..=30 => {
                        let i = (av - 25) as usize;
                        rpg.limb_conditions[i] = (rpg.limb_conditions[i] - amt).max(0.0);
                    }
                    54 => rpg.rads = (rpg.rads + amt).min(1000.0),
                    _ => {}
                }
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
        FN_GET_ACTOR_VALUE | FN_GET_BASE_ACTOR_VALUE | FN_GET_PERMANENT_ACTOR_VALUE => {
            let Some(av) = args.first().map(|arg| arg.as_i32()).filter(|av| *av >= 0) else {
                return f64::NAN;
            };
            if is_player && func_op == FN_GET_ACTOR_VALUE && av == crate::rpg::breath::WATER_BREATHING {
                u8::from(rpg.can_breathe_underwater(esm)) as f64
            } else if is_player {
                player_actor_value(rpg, av).map_or(f64::NAN, f64::from)
            } else if let Some(&v) = rpg.script_locals.get(&(effective_target, 0x8000 | (av as u16 & 0x7FFF))) {
                v as f64
            } else if let Some(st) = rpg.world_snapshot.actors.get(&effective_target) {
                let v = if func_op == FN_GET_ACTOR_VALUE {
                    st.actor_value(av.max(0) as u32)
                } else {
                    st.base_actor_value(av.max(0) as u32)
                };
                v.map_or(f64::NAN, f64::from)
            } else if let Some(p) = esm.actor_base_profile(target_base_id) {
                if av == 16 { return f64::NAN; }
                let st = openbryo_formats::esm::ActorConditionState {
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
                st.base_actor_value(av as u32).map_or(f64::NAN, f64::from)
            } else {
                f64::NAN
            }
        }
        FN_GET_HEALTH_PERCENTAGE => {
            if is_player {
                (rpg.hp / rpg.max_hp.max(1.0)).clamp(0.0, 1.0) as f64
            } else if rpg.dead_actors.contains(&effective_target) {
                0.0
            } else {
                state.and_then(|s| s.health_percentage()).map_or(f64::NAN, f64::from)
            }
        }
        FN_SET_ACTOR_VALUE | FN_FORCE_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let val = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            if is_player {
                set_player_actor_value(rpg, av, val);
            } else if av == 16 && func_op == FN_SET_ACTOR_VALUE {
                // Expose the assignment to subsequent GetAV/conditions in this
                // script. A persistent override would mask all subsequent hits.
                if effective_target != 0 && val.is_finite() && val > 0.0
                    && rpg.is_ref_enabled(esm, effective_target)
                    && !rpg.dead_actors.contains(&effective_target) && !rpg.destroyed_refs.contains(&effective_target)
                {
                    if let Some(st) = std::sync::Arc::make_mut(&mut rpg.world_snapshot).actors.get_mut(&effective_target) {
                        if st.dead { return 0.0; }
                        st.health = val.min(st.max_health);
                    }
                    report.actor_health_sets.push((effective_target, val));
                }
            } else {
                rpg.script_locals
                    .insert((effective_target, 0x8000 | (av as u16 & 0x7FFF)), val);
            }
            0.0
        }
        FN_MOD_ACTOR_VALUE => {
            let av = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let delta = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            if is_player {
                let Some(cur) = player_actor_value(rpg, av) else { return 0.0; };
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
            // Authentic FNV signature: `SetPlayerTagSkill <Skill> <SlotIndex 0..=2>`
            // (used by `VCG01TestSCRIPT` to assign the 3 recommended Tag Skills from Rorschach answers!).
            let av = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let slot = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            if let Some(sk) = Skill::from_av_index(av) {
                if (0..=2).contains(&slot) {
                    rpg.set_tag_skill_slot(slot as usize, sk);
                } else {
                    rpg.tag_skills[sk.index()] = true;
                }
            }
            0.0
        }
        FN_ADD_PERK => {
            let perk_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if perk_id != 0 {
                rpg.add_esm_perk(esm, perk_id);
                rpg.script_locals
                    .insert((PLAYER_REF_ID, 0xB000 | (perk_id as u16 & 0x0FFF)), 1.0);
            }
            0.0
        }
        FN_REMOVE_PERK => {
            let perk_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if perk_id != 0 {
                rpg.remove_esm_perk(esm, perk_id);
                rpg.script_locals
                    .remove(&(PLAYER_REF_ID, 0xB000 | (perk_id as u16 & 0x0FFF)));
            }
            0.0
        }
        FN_HAS_PERK => {
            let perk_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if perk_id != 0
                && (rpg.has_esm_perk(perk_id)
                    || rpg
                        .script_locals
                        .contains_key(&(PLAYER_REF_ID, 0xB000 | (perk_id as u16 & 0x0FFF))))
            {
                1.0
            } else {
                0.0
            }
        }

        // ---- World, Refs, Positions, Locks & Doors ----
        FN_ENABLE => {
            if rpg.set_ref_enabled(esm, effective_target, true) {
                report.enabled_refs.push(effective_target);
            }
            0.0
        }
        FN_DISABLE => {
            if rpg.set_ref_enabled(esm, effective_target, false) {
                report.disabled_refs.push(effective_target);
            }
            0.0
        }
        FN_MARK_FOR_DELETE => {
            rpg.enabled_refs.remove(&effective_target);
            if rpg.set_ref_enabled(esm, effective_target, false) {
                report.disabled_refs.push(effective_target);
            } else {
                rpg.disabled_refs.insert(effective_target);
                report.disabled_refs.push(effective_target);
            }
            0.0
        }
        FN_GET_DISABLED => {
            if rpg.is_ref_enabled(esm, effective_target) { 0.0 } else { 1.0 }
        }
        FN_UNLOCK => {
            rpg.unlocked_refs.insert(effective_target);
            rpg.script_locals.remove(&(effective_target, 0xFF04));
            report.unlocked_refs.push(effective_target);
            report.messages.push("Unlocked!".to_string());
            0.0
        }
        FN_LOCK => {
            let prior = rpg
                .script_locals
                .get(&(effective_target, 0xFF04))
                .map(|&v| (v - 1.0).clamp(0.0, 255.0) as u8)
                .filter(|&v| v > 0)
                .unwrap_or(100);
            let lvl = args
                .first()
                .map(|a| a.as_i32().clamp(0, 255) as u8)
                .unwrap_or(prior);
            rpg.unlocked_refs.remove(&effective_target);
            // Store `lvl + 1.0` so `Lock 0` (Very Easy) is distinct from absent (`0.0` unlocked).
            rpg.script_locals
                .insert((effective_target, 0xFF04), (lvl as f32) + 1.0);
            report.locked_refs.push((effective_target, lvl));
            0.0
        }
        FN_GET_LOCKED => {
            // `REFR::XLOC` + `Lock`/`Unlock`/lockpicking state of the loaded door/container.
            // Same-frame `Lock`/`Unlock` (runtime state) win over the per-tick snapshot.
            let runtime_lock = rpg.script_locals.get(&(effective_target, 0xFF04)).is_some_and(|&v| v >= 1.0);
            let locked = if rpg.unlocked_refs.contains(&effective_target) {
                false
            } else if runtime_lock {
                true
            } else {
                match rpg.world_snapshot.locks.get(&effective_target) {
                    Some(&(_, l)) => l,
                    None => rpg.lock_state(effective_target, None).1,
                }
            };
            if locked { 1.0 } else { 0.0 }
        }
        FN_SET_OPEN_STATE => {
            let open = args.first().map(|a| a.as_i32()).unwrap_or(0);
            // GECK `GetOpenState`: `1` = open, `3` = closed. The app animates the real door.
            rpg.remember_open_state(effective_target, open != 0);
            report.open_state_requests.push((effective_target, open != 0));
            0.0
        }
        FN_GET_OPEN_STATE => rpg
            .world_snapshot
            .open_states
            .get(&effective_target)
            .map(|&v| v as f64)
            .unwrap_or_else(|| match rpg.remembered_open_state(effective_target) {
                Some(true) => 1.0,
                _ => 3.0,
            }),
        FN_MOVE_TO => {
            if let Some(dest) = args.first().map(|a| a.as_u32()) {
                if dest != 0 {
                    report.moved_refs.push((effective_target, dest));
                }
            }
            0.0
        }
        FN_MOVE_TO_MARKER_WITH_FADE => {
            if let Some(dest) = args.first().map(|a| a.as_u32()) {
                if dest != 0 {
                    report.moved_refs.push((effective_target, dest));
                    report.fade_move_refs.push((effective_target, dest));
                }
            }
            0.0
        }
        FN_POSITION_CELL | FN_POSITION_WORLD => {
            if let (Some(x), Some(y), Some(z)) = (
                args.first().map(|a| a.as_f32()),
                args.get(1).map(|a| a.as_f32()),
                args.get(2).map(|a| a.as_f32()),
            ) {
                let rot_z_deg = args.get(3).map(|a| a.as_f32()).unwrap_or(0.0);
                let cell_or_world = args.get(4).map(|a| a.as_u32()).filter(|&id| id != 0);
                report.set_positions.push((effective_target, b'X', x));
                report.set_positions.push((effective_target, b'Y', y));
                report.set_positions.push((effective_target, b'Z', z));
                report.positioned_refs.push((
                    effective_target,
                    [x, y, z],
                    rot_z_deg,
                    cell_or_world,
                    func_op == FN_POSITION_WORLD,
                ));
            }
            0.0
        }
        FN_PLACE_AT_ME | FN_PLACE_AT_RETICLE | FN_PLACE_LEVELED_ACTOR_AT_ME => {
            // `PlaceAtMe Base [Count] [Distance] [Direction]` / `PlaceLeveledActorAtMe LVLC [Level]`:
            // allocate real created refs (resolved to concrete bases) and return the first one.
            let raw = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let count = if func_op == FN_PLACE_LEVELED_ACTOR_AT_ME {
                1
            } else {
                args.get(1).map(|a| a.as_i32().max(1) as u32).unwrap_or(1).min(64)
            };
            let distance = if func_op == FN_PLACE_LEVELED_ACTOR_AT_ME {
                0.0
            } else {
                args.get(2).map(|a| a.as_f32()).unwrap_or(0.0)
            };
            let direction = if func_op == FN_PLACE_LEVELED_ACTOR_AT_ME {
                0
            } else {
                args.get(3).map(|a| a.as_i32()).unwrap_or(0)
            };
            let anchor_pos = if effective_target == ctx.self_ref_id {
                Some(ctx.self_pos)
            } else if effective_target == PLAYER_REF_ID {
                Some(ctx.player_pos)
            } else {
                ctx.actor_positions
                    .iter()
                    .find(|(r, _)| *r == effective_target)
                    .map(|(_, p)| *p)
                    .or_else(|| esm.persistent_positions.get(&effective_target).copied())
            };
            let mut first = 0u32;
            if raw != 0 {
                for k in 0..count {
                    let seed = rpg.next_spawn_ref_id ^ k.wrapping_mul(0x9E37_79B1);
                    let lvl = rpg.level.max(1);
                    let base_id = if esm.leveled_npcs.contains_key(&raw) {
                        esm.resolve_leveled_npc(raw, lvl, seed, 6).unwrap_or(0)
                    } else if esm.leveled_creatures.contains_key(&raw) {
                        esm.resolve_leveled_creature_for_level(raw, lvl, seed, 6).unwrap_or(0)
                    } else {
                        raw
                    };
                    if base_id == 0 {
                        continue;
                    }
                    let new_ref_id = rpg.next_spawn_ref_id;
                    rpg.next_spawn_ref_id = rpg.next_spawn_ref_id.wrapping_add(1).max(0xFF00_0800);
                    rpg.spawned_refs.insert(new_ref_id, base_id);
                    if first == 0 {
                        first = new_ref_id;
                    }
                    report.spawned_objects.push(SpawnRequest {
                        new_ref_id,
                        base_id,
                        anchor_ref_id: effective_target,
                        anchor_pos,
                        distance,
                        direction,
                    });
                }
            }
            first as f64
        }
        FN_ENTER_TRIGGER => {
            let actor_ref = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(PLAYER_REF_ID);
            if effective_target != 0 {
                report.enter_triggers.push((effective_target, actor_ref));
            }
            0.0
        }
        FN_DAMAGE_OBJECT => {
            // A script has no proof of a temporary static's loaded collision.
            if esm.destruction_statics.contains_key(&effective_target) { return 0.0; }
            let Some(amount) = args.first().map(|v| v.as_f32()) else { return 0.0 };
            let base = esm.destruction_refs.get(&effective_target).map(|r| r.base_id)
                .or_else(|| rpg.spawned_refs.get(&effective_target).copied())
                .or_else(|| state.map(|a| a.base_id)).unwrap_or(target_base_id);
            if let Some(stage) = crate::director::destruction::damage(esm, rpg, effective_target, base, amount, false) {
                report.destruction_stage_changes.push((effective_target, base, stage));
            }
            0.0
        }
        FN_GET_DESTRUCTION_STAGE => {
            // Multiple DamageObject calls can be queued before the director
            // drains the report. Each callback observes its own transition.
            if ctx.block_filter == Some(BLOCK_ON_DESTRUCTION_STAGE_CHANGE) && effective_target == ctx.self_ref_id {
                if let Some(stage) = ctx.event_param_id { return f64::from(stage); }
            }
            if let Some(&(_, stage)) = rpg.destruction_stages.get(&effective_target) {
                return f64::from(stage);
            }
            let base = esm.destruction_refs.get(&effective_target).map(|r| r.base_id)
                .or_else(|| rpg.spawned_refs.get(&effective_target).copied())
                .or_else(|| state.map(|a| a.base_id)).unwrap_or(target_base_id);
            if esm.destruction_profile(base).is_some() { 0.0 } else { f64::NAN }
        }
        FN_CLEAR_DESTRUCTION => {
            if esm.destruction_statics.contains_key(&effective_target) { return 0.0; }
            let base = esm.destruction_refs.get(&effective_target).map_or(target_base_id, |r| r.base_id);
            if let Some((_, stage)) = rpg.destruction_stages.remove(&effective_target) {
                if stage.checked_sub(1).and_then(|i| esm.destruction_profile(base)?.stages.get(i as usize))
                    .is_some_and(|s| s.flags & openbryo_formats::esm::DestructionStage::DISABLE != 0) {
                    rpg.set_ref_enabled(esm, effective_target, true);
                }
                std::sync::Arc::make_mut(&mut rpg.world_snapshot).condition_frame_mut()
                    .destruction_stages.remove(&effective_target);
            }
            rpg.destroyed_refs.remove(&effective_target);
            rpg.script_locals.remove(&(effective_target, 0xFF02));
            0.0
        }
        FN_GET_POS => {
            let axis = args.first().map(|a| a.as_axis()).unwrap_or(b'Z');
            let Some(p) = script_location(effective_target, ctx, esm, rpg).and_then(|p| p.position) else {
                return f64::NAN;
            };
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
        FN_GET_ANGLE => {
            let axis = args.first().map(|a| a.as_axis()).unwrap_or(b'Z');
            let ang = rpg
                .ref_angles
                .get(&effective_target)
                .copied()
                .or_else(|| {
                    ctx.actor_angles
                        .iter()
                        .find(|&&(id, _)| id == effective_target)
                        .map(|&(_, a)| a)
                })
                .unwrap_or([0.0; 3]);
            match axis {
                b'X' => ang[0] as f64,
                b'Y' => ang[1] as f64,
                _ => ang[2] as f64,
            }
        }
        FN_GET_HEADING_ANGLE => {
            let other = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            if let (Some(a), Some(b)) = (
                lookup_ref_pos(effective_target, ctx),
                lookup_ref_pos(other, ctx),
            ) {
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let bearing = dx.atan2(dy).to_degrees().rem_euclid(360.0);
                let self_yaw = rpg
                    .ref_angles
                    .get(&effective_target)
                    .map(|ang| ang[2])
                    .or_else(|| {
                        ctx.actor_angles
                            .iter()
                            .find(|&&(id, _)| id == effective_target)
                            .map(|&(_, ang)| ang[2])
                    })
                    .unwrap_or(0.0);
                crate::rpg::wrap_angle_deg(bearing - self_yaw) as f64
            } else {
                0.0
            }
        }
        FN_GET_DISTANCE => {
            let other = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            script_location(effective_target, ctx, esm, rpg)
                .zip(script_location(other, ctx, esm, rpg))
                .and_then(|(a, b)| a.distance(b))
                .map_or(f64::NAN, f64::from)
        }
        FN_GET_ACTION_REF => ctx.action_ref_id as f64,
        FN_IS_ACTION_REF => {
            let q = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if q != 0 && q == ctx.action_ref_id { 1.0 } else { 0.0 }
        }
        FN_GET_SELF => ctx.self_ref_id as f64,
        FN_GET_OWNER_LAST_TARGET => {
            // The weapon's OnHit carries an exact reference. Combat targeting
            // and older hits do not establish whom this weapon actually struck.
            if ctx.block_filter != Some(BLOCK_ON_HIT) || effective_target != ctx.self_ref_id
                || !esm.weapons.contains_key(&ctx.self_base_id)
                || !ctx.container_ref_id.is_some_and(|id| id != 0 && id == ctx.action_ref_id)
            {
                return f64::NAN;
            }
            ctx.event_param_id.filter(|&id| id != 0).map_or(f64::NAN, f64::from)
        }
        FN_GET_CONTAINER => ctx.container_ref_id.unwrap_or(0) as f64,
        FN_GET_LINKED_REF => ctx.linked_ref_id.unwrap_or(0) as f64,
        FN_GET_PARENT_REF => ctx.parent_ref_id.unwrap_or(0) as f64,
        FN_GET_IN_SAME_CELL => {
            let other = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            let cell = |id| script_location(id, ctx, esm, rpg).and_then(|p| p.cell);
            cell(effective_target).zip(cell(other))
                .map_or(f64::NAN, |(a, b)| u8::from(a == b) as f64)
        }
        FN_IS_IN_INTERIOR_REAL => {
            if is_player || target_ref.is_none() {
                u8::from(ctx.is_interior) as f64
            } else {
                script_location(effective_target, ctx, esm, rpg).and_then(|p| p.is_interior())
                    .map_or(f64::NAN, |inside| u8::from(inside) as f64)
            }
        }
        FN_IS_IN_INTERIOR => {
            // `0x1135` (`CTDA 309`) is `IsXBox` (the PC build is never an Xbox).
            0.0
        }
        // The supplied SCDA uses 0x1260 for IsPlayerInRegion, versus CTDA 612.
        FN_IS_PLAYER_IN_REGION => {
            let region = args.first().map(|a| a.as_u32()).unwrap_or(0);
            openbryo_formats::esm::player_in_region(
                esm,
                region,
                ctx.is_interior,
                ctx.current_worldspace_id,
                ctx.player_pos,
            )
            .map_or(f64::NAN, |hit| u8::from(hit) as f64)
        }
        FN_GET_DETECTED | FN_GET_LOS => {
            // Collider line of sight + per-observer stealth from the perception snapshot.
            let other = args.first().map(|a| a.as_u32()).filter(|&r| r != 0).unwrap_or(PLAYER_REF_ID);
            let snap = &rpg.world_snapshot;
            let v = if effective_target == PLAYER_REF_ID {
                snap.actors.get(&other).map(|s| s.los_to_player).unwrap_or(false)
            } else if let Some(st) = snap.actors.get(&effective_target) {
                if other == PLAYER_REF_ID {
                    if func_op == FN_GET_DETECTED { st.detects_player } else { st.los_to_player }
                } else {
                    st.los_refs.contains(&other)
                }
            } else {
                false
            };
            if v { 1.0 } else { 0.0 }
        }
        FN_GET_TALKED_TO_PC => {
            if rpg.talked_to_npcs.contains(&effective_target)
                || (target_base_id != 0 && rpg.talked_to_npcs.contains(&target_base_id))
            {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_ALARMED => {
            if ctx.alerted_refs.contains(&effective_target)
                || ctx.combat_refs.iter().any(|&(a, _)| a == effective_target)
            {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_LOCK_LEVEL => match rpg.script_locals.get(&(effective_target, 0xFF04)) {
            Some(&v) if v >= 1.0 => (v - 1.0).round() as f64,
            _ => match rpg.world_snapshot.locks.get(&effective_target) {
                Some(&(lvl, _)) => lvl as f64,
                None => rpg.lock_state(effective_target, None).0 as f64,
            },
        },
        FN_GET_ARMOR_RATING => {
            if is_player {
                rpg.equipped_armor
                    .and_then(|aid| esm.armors.get(&aid))
                    .map(|a| a.ar as f64)
                    .unwrap_or(0.0)
            } else {
                0.0
            }
        }
        FN_GET_PC_IS_SEX => {
            let want_female = args.first().map(|a| a.as_i32() != 0).unwrap_or(false);
            if rpg.player_is_female == want_female { 1.0 } else { 0.0 }
        }
        FN_GET_GAME_SETTING => {
            let key = args
                .first()
                .map(|a| a.as_text())
                .unwrap_or("")
                .trim_matches('"');
            let key_low = key.to_ascii_lowercase();
            if let Some(g) = esm
                .gmsts
                .values()
                .find(|g| g.edid.eq_ignore_ascii_case(&key_low))
            {
                match g.value {
                    openbryo_formats::esm::GmstValue::Float(v) => v as f64,
                    openbryo_formats::esm::GmstValue::Int(v) => v as f64,
                    openbryo_formats::esm::GmstValue::Str(_) => 0.0,
                }
            } else {
                match key_low.as_str() {
                    "ilocklevelmaxveryeasy" => 25.0,
                    "ilocklevelmaxeasy" => 50.0,
                    "ilocklevelmaxaverage" => 75.0,
                    "ilocklevelmaxhard" => 100.0,
                    "ifriendhitcombatallowed" => 3.0,
                    "ifriendhitnoncombatallowed" => 3.0,
                    _ => 0.0,
                }
            }
        }
        FN_GET_DAY_OF_WEEK => {
            let days = esm
                .find_global_by_edid("GameDaysPassed")
                .map(|g| rpg.get_global(esm, g.form_id))
                .unwrap_or(0.0);
            ((days.max(0.0) as u32) % 7) as f64
        }
        FN_SQRT => args
            .first()
            .map(|a| a.as_f32().max(0.0).sqrt() as f64)
            .unwrap_or(0.0),
        FN_GET_XP_FOR_NEXT_LEVEL => rpg.xp_next.saturating_sub(rpg.xp) as f64,
        FN_IS_ACTOR => {
            if effective_target == PLAYER_REF_ID
                || esm.persistent_actors.contains_key(&effective_target)
                || esm.npcs.contains_key(&target_base_id)
                || esm.creatures.contains_key(&target_base_id)
            {
                1.0
            } else {
                0.0
            }
        }
        FN_IS_PC_1ST_PERSON => {
            frame.and_then(|f| f.first_person).map_or(f64::NAN, |first| u8::from(first) as f64)
        }
        FN_IS_HARDCORE_BEHEMOTH => {
            if rpg.is_hardcore { 1.0 } else { 0.0 }
        }
        FN_HAS_LOADED_3D => {
            // An activator may be present for OnLoad before its model is
            // enabled. Merely knowing its reference position is insufficient.
            if effective_target == PLAYER_REF_ID
                || (rpg.is_ref_enabled(esm, effective_target)
                    && !rpg.destroyed_refs.contains(&effective_target)
                    && ctx.actor_positions.iter().any(|&(id, _)| id == effective_target))
            {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_HIT_LOCATION => {
            if effective_target == ctx.self_ref_id && ctx.last_hit_location >= 0 {
                f64::from(ctx.last_hit_location)
            } else {
                activity.and_then(|a| a.hit_location).map_or(f64::NAN, f64::from)
            }
        }
        FN_IS_IN_LIST => {
            let flst_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let target_base = if target_base_id != 0 {
                target_base_id
            } else {
                effective_target
            };
            let in_esm = esm
                .form_lists
                .get(&flst_id)
                .map(|fl| fl.entries.contains(&target_base) || fl.entries.contains(&effective_target))
                .unwrap_or(false);
            let in_dyn = rpg
                .dynamic_form_lists
                .get(&flst_id)
                .map(|v| v.contains(&target_base) || v.contains(&effective_target))
                .unwrap_or(false);
            if in_esm || in_dyn { 1.0 } else { 0.0 }
        }
        FN_IS_WEAPON_IN_LIST => {
            let flst_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if !is_player && state.is_none() && !rpg.actor_equipped.contains_key(&effective_target) {
                return f64::NAN;
            }
            let wid = equipped_weapon().unwrap_or(0);
            if wid == 0 {
                return 0.0;
            }
            let in_esm = esm
                .form_lists
                .get(&flst_id)
                .map(|fl| fl.entries.contains(&wid))
                .unwrap_or(false);
            let in_dyn = rpg
                .dynamic_form_lists
                .get(&flst_id)
                .map(|v| v.contains(&wid))
                .unwrap_or(false);
            if in_esm || in_dyn { 1.0 } else { 0.0 }
        }
        FN_ADD_FORM_TO_FORMLIST => {
            let flst_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let form_id = args.get(1).map(|a| a.as_u32()).unwrap_or(0);
            if flst_id != 0 && form_id != 0 {
                let list = rpg.dynamic_form_lists.entry(flst_id).or_default();
                if !list.contains(&form_id) {
                    list.push(form_id);
                }
            }
            0.0
        }
        FN_HAS_MAGIC_EFFECT | FN_IS_SPELL_TARGET => {
            let requested = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if requested == 0 {
                return f64::NAN;
            }
            let matches = |e: openbryo_formats::factions::ActiveConditionEffect| {
                let id = if func_op == FN_HAS_MAGIC_EFFECT { e.effect } else { e.source };
                e.target == effective_target && id == requested
            };
            // The director temporarily drains scripted effects while running their callbacks.
            let in_callback =
                matches!(ctx.block_filter, Some(BLOCK_SCRIPT_EFFECT_START | BLOCK_SCRIPT_EFFECT_UPDATE));
            let has = active_condition_effects(rpg, esm).any(matches)
                || (in_callback && frame.is_some_and(|f| f.effects.iter().copied().any(matches)));
            u8::from(has) as f64
        }
        FN_DISPEL => {
            let spell_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player {
                rpg.remove_water_spell(esm, spell_id, true);
            }
            for eff in &mut rpg.active_script_effects {
                if eff.target_ref_id == effective_target
                    && (spell_id == 0 || eff.source_form_id == spell_id || eff.mgef_id == spell_id)
                {
                    eff.elapsed_secs = eff.duration_secs + 1.0;
                }
            }
            0.0
        }
        FN_DISPEL_ALL_SPELLS => {
            if is_player {
                rpg.remove_water_spell(esm, 0, true);
            }
            for eff in &mut rpg.active_script_effects {
                if eff.target_ref_id == effective_target {
                    eff.elapsed_secs = eff.duration_secs + 1.0;
                }
            }
            0.0
        }
        FN_CAST_IMMEDIATE_ON_SELF | FN_ADD_SPELL => {
            let spell_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if spell_id != 0 {
                if is_player {
                    if let Some(spell) = esm.spells.get(&spell_id) {
                        let owner = (func_op == FN_ADD_SPELL).then(|| {
                            if ctx.block_filter == Some(BLOCK_ON_EQUIP) && esm.armors.contains_key(&ctx.self_base_id) {
                                ctx.self_base_id
                            } else {
                                PLAYER_REF_ID
                            }
                        });
                        for effect in &spell.effects {
                            rpg.apply_water_effect(esm, spell_id, &spell.full_name, effect, owner);
                        }
                    }
                }
                report.cast_script_effects.push((effective_target, spell_id));
            }
            0.0
        }
        FN_REMOVE_SPELL => {
            let spell_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if is_player {
                rpg.remove_water_spell(esm, spell_id, false);
            }
            for eff in &mut rpg.active_script_effects {
                if eff.target_ref_id == effective_target && eff.source_form_id == spell_id {
                    eff.elapsed_secs = eff.duration_secs + 1.0;
                }
            }
            0.0
        }
        FN_SET_BROADCAST_STATE => {
            let on = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            if effective_target != 0 {
                rpg.broadcast_states.insert(effective_target, on);
                report.broadcast_updates.push((effective_target, on));
            }
            0.0
        }
        FN_SET_NPC_RADIO => {
            let on = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            let station = args
                .get(1)
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            rpg.broadcast_states.insert(station, on);
            report.broadcast_updates.push((station, on));
            0.0
        }
        FN_START_RADIO_CONVERSATION => {
            let topic_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if topic_id != 0 {
                report.say_requests.push(SayRequest {
                    kind: SayKind::Say,
                    speaker_ref_id: effective_target,
                    target_ref_id: Some(PLAYER_REF_ID),
                    topic_id,
                });
            }
            0.0
        }
        FN_SHOW_WARNING => {
            let msg = args.first().map(|a| a.as_text()).unwrap_or("");
            if !msg.is_empty() {
                report.warning_messages.push(msg.to_string());
            }
            0.0
        }
        FN_SHOW_CARAVAN_MENU => {
            let deck = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let flags = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            let mult = args.get(2).map(|a| a.as_f32()).unwrap_or(1.0);
            report.open_caravan_menu = Some((deck, flags, mult));
            0.0
        }
        FN_SHOW_BARBER_MENU => {
            report.open_barber_menu = true;
            0.0
        }
        FN_SHOW_PLASTIC_SURGEON_MENU => {
            report.open_plastic_surgeon_menu = true;
            0.0
        }
        FN_SHOW_SLOT_MACHINE_MENU_PARAMS
        | FN_SHOW_BLACKJACK_MENU_PARAMS
        | FN_SHOW_ROULETTE_MENU_PARAMS => {
            let casino = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let game_kind = match func_op {
                FN_SHOW_SLOT_MACHINE_MENU_PARAMS => 1u8,
                FN_SHOW_ROULETTE_MENU_PARAMS => 2u8,
                _ => 0u8,
            };
            report.open_casino_menu = Some(casino);
            report.open_casino_game = Some((casino, game_kind));
            0.0
        }
        FN_SET_SECURITRON_EXPRESSION => {
            let target = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let face_a = args.get(1).map(|a| a.as_text()).unwrap_or("").to_string();
            let face_b = args.get(2).map(|a| a.as_text()).unwrap_or("").to_string();
            report
                .securitron_expressions
                .push((target, face_a, face_b));
            0.0
        }
        FN_UNLOCK_CHALLENGE => {
            if let Some(cid) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                rpg.unlocked_challenges.insert(cid);
            }
            0.0
        }
        FN_GET_CHALLENGE_COMPLETED => {
            let cid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if cid != 0 && rpg.challenge_completed_count(cid) > 0 {
                1.0
            } else {
                0.0
            }
        }
        FN_REMOVE_RECURRING_FROM_CHALLENGE => {
            if let Some(cid) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                rpg.remove_recurring_from_challenge(cid);
            }
            0.0
        }
        FN_SET_PC_CAN_USE_POWER_ARMOR => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            rpg.pc_can_use_power_armor = v;
            0.0
        }
        FN_GET_PC_MISC_STAT => {
            let stat = args.first().map(|a| a.as_u32() as u16).unwrap_or(0);
            *rpg.pc_misc_stats.get(&stat).unwrap_or(&0) as f64
        }
        FN_INCREMENT_PC_MISC_STAT => {
            let stat = args.first().map(|a| a.as_u32() as u16).unwrap_or(0);
            let e = rpg.pc_misc_stats.entry(stat).or_insert(0);
            *e += 1;
            0.0
        }
        FN_MOD_PC_MISC_STAT => {
            let stat = args.first().map(|a| a.as_u32() as u16).unwrap_or(0);
            let delta = args.get(1).map(|a| a.as_i32()).unwrap_or(0);
            let e = rpg.pc_misc_stats.entry(stat).or_insert(0);
            *e += delta;
            0.0
        }
        FN_SET_CRITICAL_STAGE => {
            let st = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF27), st as f32);
            0.0
        }
        FN_IS_IN_CRITICAL_STAGE => {
            let st = args.first().map(|a| a.as_i32()).unwrap_or(0);
            let cur = *rpg.script_locals.get(&(effective_target, 0xFF27)).unwrap_or(&0.0) as i32;
            if cur == st { 1.0 } else { 0.0 }
        }
        FN_SET_WEAPON_HEALTH_PERC => {
            let v = args.first().map(|a| a.as_f32()).unwrap_or(100.0).clamp(0.0, 100.0);
            rpg.script_locals.insert((effective_target, 0xFF26), v);
            if is_player {
                if let Some(wid) = rpg.equipped_weapon {
                    rpg.set_item_condition(wid, v);
                }
            }
            0.0
        }
        FN_MOD_WEAPON_HEALTH_PERC => {
            let delta = args.first().map(|a| a.as_f32()).unwrap_or(0.0);
            let cur = if is_player {
                rpg.equipped_weapon_condition()
            } else {
                *rpg.script_locals.get(&(effective_target, 0xFF26)).unwrap_or(&100.0)
            };
            let next = (cur + delta).clamp(0.0, 100.0);
            rpg.script_locals.insert((effective_target, 0xFF26), next);
            if is_player {
                if let Some(wid) = rpg.equipped_weapon {
                    rpg.set_item_condition(wid, next);
                }
            }
            0.0
        }
        FN_SET_GHOST => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.script_locals.insert((effective_target, 0xFF18), v as f32);
            0.0
        }
        FN_SET_ACTORS_AI => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(1);
            rpg.script_locals.insert((effective_target, 0xFF25), v as f32);
            0.0
        }
        FN_SET_TALKING_ACTIVATOR_ACTOR => {
            let actor = args.first().map(|a| a.as_u32()).unwrap_or(0);
            rpg.set_talking_activator_actor(effective_target, actor);
            0.0
        }
        FN_SET_IN_CHARGEN => {
            let in_cg = args.first().map(|a| a.as_i32()).unwrap_or(0) != 0;
            rpg.char_created = !in_cg;
            0.0
        }
        FN_ADD_CARD_TO_PLAYER => {
            let key = (PLAYER_REF_ID, 0xFF2B);
            let cur = *rpg.script_locals.get(&key).unwrap_or(&0.0);
            rpg.script_locals.insert(key, cur + 1.0);
            0.0
        }
        FN_IS_CURRENT_FURNITURE_OBJ => {
            let requested = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let Some(fid) = furniture() else {
                return 0.0;
            };
            let Some(base) = activity.filter(|a| a.furniture_ref == Some(fid)).and_then(|a| a.furniture_base)
            else {
                return f64::NAN;
            };
            let matches = base == requested
                || esm.form_lists.get(&requested).is_some_and(|list| list.entries.contains(&base))
                || rpg.dynamic_form_lists.get(&requested).is_some_and(|list| list.contains(&base));
            u8::from(matches) as f64
        }
        FN_GET_IS_CURRENT_WEATHER => {
            let wid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let cur = rpg.forced_weather_id.unwrap_or_else(|| {
                *rpg.script_locals.get(&(PLAYER_REF_ID, 0xFF2C)).unwrap_or(&0.0) as u32
            });
            if wid != 0 && cur == wid { 1.0 } else { 0.0 }
        }
        FN_SET_WEATHER | FN_FORCE_WEATHER => {
            let wid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if wid != 0 {
                rpg.forced_weather_id = Some(wid);
                rpg.script_locals.insert((PLAYER_REF_ID, 0xFF2C), wid as f32);
            }
            0.0
        }
        FN_RELEASE_WEATHER_OVERRIDE => {
            rpg.forced_weather_id = None;
            rpg.script_locals.remove(&(PLAYER_REF_ID, 0xFF2C));
            0.0
        }
        FN_GET_SLEEPING => {
            if effective_target == PLAYER_REF_ID {
                let hrs = *rpg.script_locals.get(&(PLAYER_REF_ID, 0xFF2D)).unwrap_or(&0.0);
                if hrs > 0.0 { 3.0 } else { 0.0 }
            } else if rpg.world_snapshot.actors.get(&effective_target).map(|s| s.sleeping).unwrap_or(false) {
                3.0
            } else {
                0.0
            }
        }
        FN_IS_PC_SLEEPING => {
            let hrs = *rpg.script_locals.get(&(PLAYER_REF_ID, 0xFF2D)).unwrap_or(&0.0);
            if hrs > 0.0 { 1.0 } else { 0.0 }
        }
        FN_SET_PC_SLEEP_HOURS => {
            let hrs = args.first().map(|a| a.as_f32()).unwrap_or(0.0);
            rpg.script_locals.insert((PLAYER_REF_ID, 0xFF2D), hrs);
            0.0
        }
        FN_WAKE_UP_PC => {
            rpg.script_locals.insert((PLAYER_REF_ID, 0xFF2D), 0.0);
            0.0
        }
        FN_GET_IS_CREATURE_TYPE => {
            let Some(requested) = args.first().map(|a| a.as_u32()) else {
                return f64::NAN;
            };
            let kind = state.filter(|s| s.is_creature).map(|s| s.creature_type).or_else(|| {
                esm.actor_base_profile(target_base_id)
                    .filter(|p| p.is_creature)
                    .map(|p| p.stats.creature_type)
            });
            u8::from(kind.map(u32::from) == Some(requested)) as f64
        }
        FN_GET_IS_REFERENCE => {
            let id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if id != 0 && id == effective_target { 1.0 } else { 0.0 }
        }
        FN_GET_IS_CLASS => {
            let cid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if cid != 0
                && esm
                    .npcs
                    .get(&target_base_id)
                    .and_then(|n| n.class_id)
                    == Some(cid)
            {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_IS_ID => {
            let id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if id != 0 && id == target_base_id {
                1.0
            } else {
                0.0
            }
        }
        FN_IS_WATER_OBJECT => frame.and_then(|f| f.item_uses.get(&effective_target))
            .and_then(|event| esm.is_water_object(event, &rpg.enabled_refs, &rpg.disabled_refs, &rpg.destroyed_refs))
            .map_or(f64::NAN, |water| u8::from(water) as f64),
        FN_GET_IN_CELL | FN_GET_IN_CELL_PARAM | FN_GET_IN_WORLDSPACE => {
            let Some(id) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) else {
                return f64::NAN;
            };
            let who = if func_op == FN_GET_IN_CELL_PARAM {
                let Some(reference) = args.get(1) else { return f64::NAN };
                reference.as_u32()
            } else {
                effective_target
            };
            let result = script_location(who, ctx, esm, rpg).and_then(|p| match func_op {
                FN_GET_IN_CELL => p.in_cell(Some(esm), id),
                FN_GET_IN_CELL_PARAM => p.in_cell_param(Some(esm), id),
                _ => p.in_world(id),
            });
            result.map_or(f64::NAN, |hit| u8::from(hit) as f64)
        }
        FN_GET_WEAPON_ANIM_TYPE => {
            if is_player || rpg.actor_equipped.contains_key(&effective_target) {
                equipped_weapon().and_then(|wid| esm.weapons.get(&wid)).map_or(0.0, |w| w.anim_type as f64)
            } else {
                state.map_or(f64::NAN, |s| s.weapon_anim_type.max(0) as f64)
            }
        }

        // ---- Sound, Notes, Globals, Misc ----
        FN_PLAY_SOUND | FN_PLAY_SOUND_3D => {
            if let Some(sid) = args.first().map(|a| a.as_u32()) {
                if let Some(soun) = esm.sounds.get(&sid) {
                    let is_3d = func_op == FN_PLAY_SOUND_3D;
                    let emitter_ref_id = if is_3d && effective_target != 0 {
                        Some(effective_target)
                    } else if is_3d {
                        (ctx.owner_id != 0).then_some(ctx.owner_id)
                    } else {
                        None
                    };
                    report.sounds.push(SoundPlayRequest {
                        sound_id: sid,
                        filename: soun.filename.clone(),
                        emitter_ref_id,
                        pos: None,
                        is_3d,
                    });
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
            rpg.dead_count_for_base(esm, base_id) as f64
        }
        FN_KILL => {
            let arg0 = args.first().map(|a| a.as_u32()).filter(|&id| id != 0);
            let (victim, killer) = if target_ref.is_some() {
                (effective_target, arg0.unwrap_or(PLAYER_REF_ID))
            } else if let Some(a0) = arg0 {
                if effective_target == PLAYER_REF_ID && a0 != PLAYER_REF_ID {
                    (a0, PLAYER_REF_ID)
                } else {
                    (effective_target, a0)
                }
            } else {
                (effective_target, PLAYER_REF_ID)
            };
            if victim != PLAYER_REF_ID {
                // Optional GECK `Kill [Killer] [Limb] [Cause]` dismemberment argument.
                if !rpg.gore_disabled {
                    if let Some(limb_arg) = args.get(1).map(|a| a.as_i32()) {
                        if limb_arg >= 0 {
                            let bit =
                                openbryo_formats::esm::body_part_type_to_limb_bit(limb_arg as u32);
                            if bit != 0 {
                                rpg.dismembered_actors
                                    .entry(victim)
                                    .and_modify(|m| *m |= bit)
                                    .or_insert(bit);
                            }
                        }
                    }
                }
                if rpg.world_snapshot.actors.contains_key(&victim) {
                    // Loaded: the director runs the full death pipeline on the live runtime.
                    report.kill_requests.push((victim, killer));
                } else {
                    let victim_base = if victim == effective_target && target_base_id != 0 {
                        target_base_id
                    } else {
                        esm.persistent_actors.get(&victim).map(|m| m.base_id).unwrap_or(0)
                    };
                    crate::combat::kill_unloaded(esm, rpg, victim, victim_base, killer);
                }
            }
            0.0
        }
        FN_RESURRECT => {
            rpg.dead_actors.remove(&effective_target);
            rpg.dead_ref_bases.remove(&effective_target);
            rpg.actor_killers.remove(&effective_target);
            rpg.ash_piles.remove(&effective_target);
            rpg.dismembered_actors.remove(&effective_target);
            report.resurrect_requests.push(effective_target);
            0.0
        }
        FN_GET_RANDOM_PERCENT => {
            *rng_state = rng_state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((*rng_state >> 16) % 100) as f64
        }
        FN_GET_LEVEL => {
            if is_player {
                rpg.level as f64
            } else {
                // `ACBS` PC-level-mult aware (`level / 1000 x PC level`, clamped to calc min/max).
                esm.actor_base_profile(target_base_id)
                    .map(|p| p.effective_level(rpg.level.max(1)) as f64)
                    .unwrap_or(1.0)
            }
        }
        FN_SET_LEVEL => {
            if let Some(lvl) = args.first().map(|a| a.as_i32().max(1) as u32) {
                if is_player {
                    rpg.level = lvl;
                    rpg.recompute_derived_vitals();
                }
            }
            0.0
        }
        FN_RESET_XP => {
            rpg.xp = 0;
            0.0
        }
        FN_GET_IS_SEX => {
            let want_female = args.first().map(|a| a.as_i32() != 0).unwrap_or(false);
            let actual_female = if is_player {
                rpg.player_is_female
            } else {
                esm.npcs
                    .get(&target_base_id)
                    .map(|n| n.is_female)
                    .unwrap_or(false)
            };
            if actual_female == want_female { 1.0 } else { 0.0 }
        }
        FN_GET_SCRIPT_VARIABLE => {
            let var_idx = args.first().map(|a| a.as_u32() as u16).unwrap_or(0);
            *rpg.script_locals
                .get(&(effective_target, var_idx))
                .unwrap_or(&0.0) as f64
        }
        FN_ABS => args.first().map(|a| a.as_f32().abs() as f64).unwrap_or(0.0),
        FN_IS_SNEAKING => {
            let forced = rpg
                .actor_force_sneak
                .get(&effective_target)
                .copied()
                .unwrap_or(false);
            if forced || (is_player && (ctx.player_sneaking || rpg.player_sneaking))
                || state.is_some_and(|s| s.sneaking) {
                1.0
            } else {
                0.0
            }
        }
        FN_IS_WEAPON_OUT => {
            if is_player {
                u8::from(rpg.equipped_weapon.is_some() && !rpg.weapon_holstered) as f64
            } else {
                state.map_or(f64::NAN, |s| u8::from(s.weapon_out) as f64)
            }
        }
        FN_GET_WEAPON_HEALTH_PERC => {
            // Bethesda GECK `GetWeaponHealthPerc` returns `0..=100` (matching `SetWeaponHealthPerc`
            // and `VCGTutorialSCRIPT`'s `player.GetWeaponHealthPerc < 25` repair check), and `100`
            // when unarmed / no weapon is equipped.
            if is_player {
                let cond = rpg
                    .equipped_weapon
                    .map(|wid| rpg.item_condition(wid))
                    .unwrap_or(100.0);
                cond.clamp(0.0, 100.0) as f64
            } else {
                let raw = *rpg
                    .script_locals
                    .get(&(effective_target, 0xFF26))
                    .unwrap_or(&100.0);
                raw.clamp(0.0, 100.0) as f64
            }
        }
        FN_IS_KILLER => {
            let killer_query = args.first().map(|a| a.as_u32()).unwrap_or(PLAYER_REF_ID);
            let matched = rpg.actor_killers.get(&effective_target) == Some(&killer_query)
                || (ctx.self_base_id != 0
                    && rpg.actor_killers.get(&ctx.self_base_id) == Some(&killer_query));
            if matched { 1.0 } else { 0.0 }
        }
        FN_IS_PS3 => 0.0,
        FN_IS_WIN32 => 1.0,
        FN_IS_HARDCORE => {
            if rpg.is_hardcore { 1.0 } else { 0.0 }
        }
        FN_GET_SCALE => *rpg.ref_scales.get(&effective_target).unwrap_or(&1.0) as f64,
        FN_GET_KNOCKED_STATE => {
            let state = ctx
                .actor_knocked_states
                .iter()
                .find(|&&(id, _)| id == effective_target)
                .map(|&(_, s)| s)
                .or_else(|| rpg.actor_knocked_states.get(&effective_target).copied())
                .unwrap_or(0);
            state as f64
        }
        FN_IS_ANIM_PLAYING => {
            let req_group = args.first().map(|a| a.as_u32() as u16).unwrap_or(0);
            let active = ctx
                .playing_anims
                .iter()
                .find(|&&(id, _)| id == effective_target)
                .map(|&(_, g)| g)
                .or_else(|| rpg.actor_anim_groups.get(&effective_target).copied());
            match active {
                Some(g) if req_group == 0 || g == req_group => 1.0,
                _ => 0.0,
            }
        }
        FN_IS_IDLE_PLAYING => {
            if ctx.playing_idles.contains(&effective_target)
                || rpg.actor_playing_idles.contains_key(&effective_target)
            {
                1.0
            } else {
                0.0
            }
        }
        FN_GET_ANIM_ACTION => {
            // Respect a PlayGroup/SkipAnim in this same execution. Once the
            // scene is loaded, an old off-cell group cannot supply a live action.
            let changed = report.play_anim_groups.iter().any(|&(id, _)| id == effective_target)
                || report.skip_anim_refs.contains(&effective_target);
            let active = if changed {
                rpg.actor_anim_groups.get(&effective_target).copied()
            } else if let Some(&(_, group)) = ctx.playing_anims.iter().find(|&&(id, _)| id == effective_target) {
                Some(group)
            } else if !rpg.world_snapshot.loaded {
                rpg.actor_anim_groups.get(&effective_target).copied()
            } else {
                return activity.and_then(|a| a.anim_action).map_or(f64::NAN, f64::from);
            };
            active.and_then(crate::actors::anim_action_for_group).map_or(f64::NAN, f64::from)
        }
        FN_IS_LIMB_GONE => {
            let part = args.first().map(|a| a.as_i32()).unwrap_or(0);
            if part < 0 {
                0.0
            } else {
                let bit = openbryo_formats::esm::body_part_type_to_limb_bit(part as u32);
                let mask = rpg.dismembered_actors.get(&effective_target).copied().unwrap_or(0);
                if bit != 0 && (mask & bit) != 0 {
                    1.0
                } else {
                    0.0
                }
            }
        }
        FN_GET_CASINO_WINNINGS_LEVEL => {
            let casino_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            f64::from(rpg.casino_winnings_level(esm, casino_id))
        }
        FN_IS_GORE_DISABLED => {
            if rpg.gore_disabled { 1.0 } else { 0.0 }
        }
        FN_IS_DLC_INSTALLED => {
            let dlc_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if esm.is_dlc_installed(dlc_id) { 1.0 } else { 0.0 }
        }
        FN_IS_PLAYER_MOVING_INTO_NEW_SPACE => rpg.world_snapshot.player_moving_into_new_space()
            .map_or(f64::NAN, |active| f64::from(u8::from(active))),
        FN_GET_FRIEND_HIT => activity.map_or(f64::NAN, |a| f64::from(a.friend_hits)),
        op if UNAVAILABLE_QUERIES.contains(&op) => f64::NAN,
        FN_SET_HARDCORE => {
            let v = args.first().map(|a| a.as_i32()).unwrap_or(0);
            rpg.is_hardcore = v != 0;
            rpg.script_locals.insert((PLAYER_REF_ID, 0xFF21), v as f32);
            rpg.refresh_modifiers(esm);
            0.0
        }
        FN_SET_GLOBAL_TIME_MULTIPLIER => {
            let mult = args.first().map(|a| a.as_f32()).unwrap_or(1.0).clamp(0.05, 2.0);
            rpg.time_scale = mult;
            0.0
        }
        FN_RESET_PIPBOY_MANAGER => {
            if rpg.item_count(PIPBOY_FORM_ID) > 0 {
                rpg.has_pipboy = true;
            }
            0.0
        }
        FN_ADD_NOTE => {
            if let Some(nid) = args.first().map(|a| a.as_u32()).filter(|&id| id != 0) {
                rpg.notes.insert(nid);
            }
            0.0
        }
        FN_REMOVE_NOTE => {
            if let Some(nid) = args.first().map(|a| a.as_u32()) {
                rpg.remove_note(esm, nid);
            }
            0.0
        }
        FN_GET_HAS_NOTE => {
            let nid = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if rpg.has_note(esm, nid) { 1.0 } else { 0.0 }
        }

        // ---- Engine Stage 1: Real Transforms, Physics/Knockdown, Animation, Ownership, Persistence & Noise ----
        FN_SET_ANGLE => {
            let axis = args.first().map(|a| a.as_axis()).unwrap_or(b'Z');
            let deg = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0).rem_euclid(360.0);
            let entry = rpg.ref_angles.entry(effective_target).or_insert([0.0; 3]);
            match axis {
                b'X' => entry[0] = deg,
                b'Y' => entry[1] = deg,
                _ => entry[2] = deg,
            }
            report.set_angles.push((effective_target, axis, deg));
            0.0
        }
        FN_ROTATE => {
            let axis = args.first().map(|a| a.as_axis()).unwrap_or(b'Z');
            let speed = args.get(1).map(|a| a.as_f32()).unwrap_or(0.0);
            let dt = if ctx.seconds_passed > 0.0 {
                ctx.seconds_passed
            } else {
                1.0
            };
            let entry = rpg.ref_angles.entry(effective_target).or_insert([0.0; 3]);
            let next = match axis {
                b'X' => {
                    entry[0] = (entry[0] + speed * dt).rem_euclid(360.0);
                    entry[0]
                }
                b'Y' => {
                    entry[1] = (entry[1] + speed * dt).rem_euclid(360.0);
                    entry[1]
                }
                _ => {
                    entry[2] = (entry[2] + speed * dt).rem_euclid(360.0);
                    entry[2]
                }
            };
            report.set_angles.push((effective_target, axis, next));
            0.0
        }
        FN_SET_SCALE => {
            let sc = args.first().map(|a| a.as_f32()).unwrap_or(1.0).clamp(0.1, 10.0);
            rpg.ref_scales.insert(effective_target, sc);
            report.set_scales.push((effective_target, sc));
            0.0
        }
        FN_PUSH_ACTOR_AWAY => {
            let pushed_ref = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let force = args.get(1).map(|a| a.as_f32()).unwrap_or(10.0);
            let origin = lookup_ref_pos(effective_target, ctx).unwrap_or(ctx.self_pos);
            let dest = lookup_ref_pos(pushed_ref, ctx).unwrap_or(ctx.player_pos);
            let dx = dest[0] - origin[0];
            let dy = dest[1] - origin[1];
            let len = (dx * dx + dy * dy).sqrt();
            let dir = if len > 1e-3 {
                [dx / len, dy / len, 0.0]
            } else {
                [0.0, 1.0, 0.0]
            };
            if force.abs() >= 3.0 {
                rpg.actor_knocked_states.insert(pushed_ref, 1);
            }
            report.knockbacks.push(KnockbackEvent {
                target_ref_id: pushed_ref,
                dir,
                force,
            });
            0.0
        }
        FN_APPLY_HAVOK_IMPULSE => {
            let x = args.first().map(|a| a.as_f32()).unwrap_or(0.0);
            let y = args.get(1).map(|a| a.as_f32()).unwrap_or(1.0);
            let z = args.get(2).map(|a| a.as_f32()).unwrap_or(0.0);
            let mag = args.get(3).map(|a| a.as_f32()).unwrap_or(8.0);
            let len = (x * x + y * y + z * z).sqrt();
            let dir = if len > 1e-3 {
                [x / len, y / len, z / len]
            } else {
                [0.0, 1.0, 0.0]
            };
            if mag.abs() >= 3.0 {
                rpg.actor_knocked_states.insert(effective_target, 1);
            }
            report.knockbacks.push(KnockbackEvent {
                target_ref_id: effective_target,
                dir,
                force: mag,
            });
            0.0
        }
        FN_FIRE_WEAPON => {
            let weapon_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            report.weapon_fires.push(ScriptWeaponFire {
                shooter_ref_id: effective_target,
                weapon_id,
                target_ref_id: None,
                num_shots: 1,
            });
            let pos = lookup_ref_pos(effective_target, ctx).unwrap_or(ctx.self_pos);
            let ev = DetectionNoiseEvent {
                pos: openbryo_formats::math::Vec3::from_array(pos),
                owner_ref_id: effective_target,
                sound_level: 80.0,
                ttl_secs: 3.0,
            };
            rpg.push_noise_event(ev.pos, ev.owner_ref_id, ev.sound_level, ev.ttl_secs);
            report.detection_events.push(ev);
            0.0
        }
        FN_USE_WEAPON => {
            let [weapon, source, target, rest @ ..] = args.as_slice() else { return 0.0 };
            if args.len() != usize::from(u16_le(params, 0)) { return 0.0; }
            let (weapon_id, source, target) = (weapon.as_u32(), source.as_u32(), target.as_u32());
            let count = rest.first().map_or(1, ArgVal::as_i32);
            if count <= 0 || source == 0 || effective_target == 0 || target == 0
                || target == effective_target || !esm.weapons.contains_key(&weapon_id)
            {
                return 0.0;
            }
            let fire = ScriptWeaponFire {
                shooter_ref_id: effective_target, weapon_id, target_ref_id: Some(target),
                num_shots: count.min(12) as u32,
            };
            // The second operand can instead be a separate firing marker.
            // Keep those effects and non-actor artillery on their existing path.
            if source == effective_target && source != PLAYER_REF_ID && target != PLAYER_REF_ID
                && (esm.persistent_actors.contains_key(&source)
                    || rpg.world_snapshot.actors.contains_key(&source)
                    || ctx.actor_positions.iter().any(|(id, _)| *id == source))
            {
                report.actor_weapon_orders.push(fire);
                return 0.0;
            }
            report.weapon_fires.push(fire);
            let pos = lookup_ref_pos(effective_target, ctx).unwrap_or(ctx.self_pos);
            let ev = DetectionNoiseEvent {
                pos: openbryo_formats::math::Vec3::from_array(pos),
                owner_ref_id: effective_target,
                sound_level: 80.0,
                ttl_secs: 3.0,
            };
            rpg.push_noise_event(ev.pos, ev.owner_ref_id, ev.sound_level, ev.ttl_secs);
            report.detection_events.push(ev);
            0.0
        }
        FN_DETONATE_PLACED_EXPLOSIVES => {
            report.detonate_placed_explosives.push(effective_target);
            let pos = lookup_ref_pos(effective_target, ctx).unwrap_or(ctx.player_pos);
            let ev = DetectionNoiseEvent {
                pos: openbryo_formats::math::Vec3::from_array(pos),
                owner_ref_id: effective_target,
                sound_level: 100.0,
                ttl_secs: 4.0,
            };
            rpg.push_noise_event(ev.pos, ev.owner_ref_id, ev.sound_level, ev.ttl_secs);
            report.detection_events.push(ev);
            0.0
        }
        FN_ATTACH_ASH_PILE => {
            let kind = args
                .first()
                .map(|a| a.as_i32().clamp(1, 2) as u8)
                .unwrap_or(1);
            if effective_target != 0 && effective_target != PLAYER_REF_ID {
                let base = state.map(|actor| actor.base_id).unwrap_or(target_base_id);
                rpg.ash_piles.insert(effective_target, kind);
                rpg.record_actor_death(Some(esm), effective_target, base, None);
                report.ash_piles.push((effective_target, kind));
            }
            0.0
        }
        FN_SET_COMBAT_STYLE => {
            let csty_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if csty_id != 0 {
                rpg.actor_combat_styles.insert(effective_target, csty_id);
            } else {
                rpg.actor_combat_styles.remove(&effective_target);
            }
            report
                .combat_style_overrides
                .push((effective_target, csty_id));
            0.0
        }
        FN_PLAY_GROUP => {
            let group_id = args.first().map(|a| a.as_u32() as u16).unwrap_or(0);
            rpg.actor_anim_groups.insert(effective_target, group_id);
            report.play_anim_groups.push((effective_target, group_id));
            0.0
        }
        FN_PICK_IDLE => {
            let idle_name = args
                .first()
                .map(|a| a.as_text())
                .filter(|s| !s.is_empty())
                .unwrap_or("Idle")
                .to_string();
            rpg.actor_playing_idles
                .insert(effective_target, idle_name.clone());
            report.play_idles.push((effective_target, idle_name));
            0.0
        }
        FN_SKIP_ANIM => {
            rpg.actor_anim_groups.remove(&effective_target);
            rpg.actor_playing_idles.remove(&effective_target);
            report.skip_anim_refs.push(effective_target);
            0.0
        }
        FN_SET_ACTOR_ALPHA => {
            let alpha = args.first().map(|a| a.as_f32()).unwrap_or(1.0).clamp(0.0, 1.0);
            rpg.actor_alphas.insert(effective_target, alpha);
            report.actor_alphas.push((effective_target, alpha));
            0.0
        }
        FN_SET_ACTOR_FULL_NAME => {
            let new_name = if let Some(arg0) = args.first() {
                match arg0 {
                    ArgVal::Text(s) if !s.trim().is_empty() => s.trim().to_string(),
                    _ => {
                        let mid = arg0.as_u32();
                        esm.messages
                            .get(&mid)
                            .map(|m| {
                                if !m.title.trim().is_empty() {
                                    m.title.trim().to_string()
                                } else {
                                    m.desc.trim().to_string()
                                }
                            })
                            .or_else(|| {
                                esm.base_objects
                                    .get(&mid)
                                    .map(|b| b.full_name.trim().to_string())
                            })
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("Actor 0x{mid:08x}"))
                    }
                }
            } else {
                String::new()
            };
            if !new_name.is_empty() && effective_target != 0 {
                rpg.actor_full_names
                    .insert(effective_target, new_name.clone());
                report
                    .actor_name_overrides
                    .push((effective_target, new_name));
            }
            0.0
        }
        FN_SET_DISPOSITION => {
            let val = if args.len() >= 2 {
                args[1].as_i32()
            } else {
                args.first().map(|a| a.as_i32()).unwrap_or(50)
            }
            .clamp(0, 100);
            rpg.actor_dispositions.insert(effective_target, val);
            0.0
        }
        FN_SET_FORCE_SNEAK => {
            let sneak = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            rpg.actor_force_sneak.insert(effective_target, sneak);
            report.force_sneak_updates.push((effective_target, sneak));
            0.0
        }
        FN_SET_OWNERSHIP => {
            let owner_id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(PLAYER_REF_ID);
            if effective_target != 0 {
                rpg.ref_ownership_overrides
                    .insert(effective_target, Some(owner_id));
            }
            0.0
        }
        FN_CLEAR_OWNERSHIP => {
            if effective_target != 0 {
                rpg.ref_ownership_overrides.insert(effective_target, None);
            }
            0.0
        }
        FN_SET_CELL_OWNERSHIP => {
            let cell_id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .or(ctx.current_cell_id)
                .unwrap_or(0);
            let owner_id = args
                .get(1)
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(PLAYER_REF_ID);
            if cell_id != 0 {
                rpg.cell_ownership_overrides.insert(cell_id, Some(owner_id));
            }
            0.0
        }
        FN_SET_CELL_PUBLIC_FLAG | FN_SET_CELL_PUBLIC_FLAG_EX => {
            let cell_id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .or(ctx.current_cell_id)
                .unwrap_or(0);
            if cell_id != 0 {
                match args.get(1) {
                    // Authentic FNV `0x1119` (`SetCellOwnership` in some ESM scripts) passes a 2nd FormID ref!
                    Some(ArgVal::Form(owner_id)) => {
                        let oid = if *owner_id != 0 {
                            *owner_id
                        } else {
                            PLAYER_REF_ID
                        };
                        rpg.cell_ownership_overrides.insert(cell_id, Some(oid));
                    }
                    Some(flag_arg) => {
                        let is_public = flag_arg.as_i32() != 0;
                        rpg.cell_public_overrides.insert(cell_id, is_public);
                    }
                    None => {
                        if func_op == FN_SET_CELL_PUBLIC_FLAG {
                            rpg.cell_ownership_overrides
                                .insert(cell_id, Some(PLAYER_REF_ID));
                        } else {
                            rpg.cell_public_overrides.insert(cell_id, true);
                        }
                    }
                }
            }
            0.0
        }
        FN_SET_ALL_VISIBLE => {
            let vis = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            rpg.map_all_visible = vis;
            if vis {
                crate::worldmap::reveal_all_map_markers(esm, rpg, false);
            }
            0.0
        }
        FN_SET_ALL_REACHABLE => {
            let reach = args.first().map(|a| a.as_i32()).unwrap_or(1) != 0;
            rpg.map_all_reachable = reach;
            if reach {
                rpg.map_all_visible = true;
                crate::worldmap::reveal_all_map_markers(esm, rpg, true);
            }
            0.0
        }
        FN_SET_QUEST_OBJECT => {
            let obj_id = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let is_quest = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            if obj_id != 0 {
                rpg.quest_object_overrides.insert(obj_id, is_quest);
            }
            0.0
        }
        FN_SET_ITEM_VALUE => {
            let (item_id, val) = if args.len() >= 2 {
                (args[0].as_u32(), args[1].as_i32().max(0) as u32)
            } else {
                (
                    effective_target,
                    args.first().map(|a| a.as_i32().max(0) as u32).unwrap_or(0),
                )
            };
            if item_id != 0 {
                rpg.item_value_overrides.insert(item_id, val);
            }
            0.0
        }
        FN_SET_PACK_DURATION => {
            let dur = args
                .first()
                .map(|a| a.as_f32().round().clamp(0.0, 24.0) as i32)
                .unwrap_or(1);
            if effective_target != 0 {
                rpg.pack_duration_overrides.insert(effective_target, dur);
            }
            0.0
        }
        FN_AUTOSAVE | FN_FORCE_SAVE | FN_SYSTEM_SAVE => {
            report.request_autosave = true;
            0.0
        }
        FN_PIPBOY_RADIO => {
            let raw = args
                .first()
                .map(|a| a.as_text())
                .unwrap_or("1")
                .trim()
                .to_string();
            let low = raw.to_ascii_lowercase();
            let station_ref_id = args.get(1).map(|a| a.as_u32()).filter(|&id| id != 0);
            if low == "0" || low == "off" {
                report.pipboy_radio_cmd = Some(PipBoyRadioCommand::Off);
            } else {
                report.pipboy_radio_cmd = Some(PipBoyRadioCommand::Tune {
                    station: raw,
                    station_ref_id,
                });
            }
            0.0
        }
        FN_PIPBOY_RADIO_OFF => {
            report.pipboy_radio_cmd = Some(PipBoyRadioCommand::Off);
            0.0
        }
        FN_CREATE_DETECTION_EVENT => {
            let owner = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let sound_level = args
                .get(1)
                .map(|a| a.as_f32())
                .unwrap_or(100.0)
                .clamp(0.0, 100.0);
            let pos = lookup_ref_pos(effective_target, ctx)
                .or_else(|| lookup_ref_pos(owner, ctx))
                .unwrap_or(ctx.player_pos);
            let ev = DetectionNoiseEvent {
                pos: openbryo_formats::math::Vec3::from_array(pos),
                owner_ref_id: owner,
                sound_level,
                ttl_secs: 3.5,
            };
            rpg.push_noise_event(ev.pos, ev.owner_ref_id, ev.sound_level, ev.ttl_secs);
            report.detection_events.push(ev);
            0.0
        }
        FN_ENABLE_NAVMESH => {
            let key = args
                .first()
                .map(|a| match a {
                    ArgVal::Text(s) => s.trim().to_string(),
                    ArgVal::Form(id) => format!("{id:08X}"),
                    ArgVal::Num(n) => format!("{:08X}", n.max(0.0) as u32),
                    ArgVal::Axis(b) => (*b as char).to_string(),
                })
                .unwrap_or_default();
            let enabled = args.get(1).map(|a| a.as_i32()).unwrap_or(1) != 0;
            let parsed_id = u32::from_str_radix(key.trim_start_matches("0x").trim_start_matches("0X"), 16).ok();
            if !key.is_empty() {
                rpg.enabled_navmesh_keys.insert(key.clone(), enabled);
            }
            if let Some(fid) = parsed_id {
                if enabled {
                    rpg.disabled_navmeshes.remove(&fid);
                } else {
                    rpg.disabled_navmeshes.insert(fid);
                }
            }
            report.navmesh_toggles.push(NavmeshToggleEvent {
                key,
                form_id: parsed_id,
                enabled,
            });
            0.0
        }
        FN_ENABLE_LINKED_PATH_POINTS | FN_DISABLE_LINKED_PATH_POINTS => {
            let target = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            let enabled = func_op == FN_ENABLE_LINKED_PATH_POINTS;
            if target != 0 {
                if enabled {
                    rpg.disabled_path_links.remove(&target);
                } else {
                    rpg.disabled_path_links.insert(target);
                }
                report.path_link_toggles.push((target, enabled));
            }
            0.0
        }

        // ---- Engine Stage 4: promoted visual, V.A.T.S. & exit-flow opcodes ----
        FN_SET_IMAGE_SPACE => {
            let imgs_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            rpg.active_image_space = (imgs_id != 0).then_some(imgs_id);
            report.set_image_space = Some(imgs_id);
            0.0
        }
        FN_PLAY_MAGIC_SHADER_VISUALS => {
            let shader_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            let duration = args.get(1).map(|a| a.as_f32()).unwrap_or(-1.0);
            if shader_id != 0 {
                report
                    .magic_shader_events
                    .push((effective_target, shader_id, true, duration));
            }
            0.0
        }
        FN_STOP_MAGIC_SHADER_VISUALS => {
            let shader_id = args.first().map(|a| a.as_u32()).unwrap_or(0);
            if shader_id != 0 {
                report
                    .magic_shader_events
                    .push((effective_target, shader_id, false, 0.0));
            }
            0.0
        }
        FN_TRIGGER_HIT_SHADER => {
            let intensity = args.first().map(|a| a.as_f32()).unwrap_or(1.0);
            let clamped = if intensity.is_finite() && intensity > 0.0 {
                intensity.clamp(0.1, 2.0)
            } else {
                1.0
            };
            report.trigger_hit_shaders.push(clamped);
            0.0
        }
        FN_EXIT_GAME => {
            report.request_exit_game = true;
            0.0
        }
        FN_SET_VATS_TARGET => {
            let target = args
                .first()
                .map(|a| a.as_u32())
                .filter(|&id| id != 0)
                .unwrap_or(effective_target);
            if target != 0 {
                rpg.pending_vats_target = Some(target);
                report.set_vats_target = Some(target);
            }
            0.0
        }

        // ---- Benign recognized FNV decorative / Havok / platform opcodes (cleanly accounted for) ----
        FN_RESET_3D_STATE
        | FN_ADD_ACHIEVEMENT
        | FN_AGE_RACE
        | FN_AUTO_DISPLAY_OBJECTIVES
        | FN_TRAP_UPDATE
        | FN_SET_NO_AVOIDANCE
        | FN_SET_SCENE_IS_COMPLEX
        | FN_PRELOAD_MAGIC_EFFECT
        | FN_SET_RIGID_BODY_MASS
        | FN_PURGE_CELL_BUFFERS
        | FN_SET_RUMBLE
        | FN_SET_MINIMAL_USE
        | FN_ENABLE_LOADING_MENU => 0.0,

        // Unknown / long-tail opcode: record non-fatal diagnostic counter and continue safely.
        other => {
            report.unknown_opcodes.push(other);
            // `eval_rpn` converts nonfinite results to None before they enter the stack.
            f64::NAN
        }
    }
}

/// Both RemoveAll variants move existing stacks. Going through AddItem's
/// reward path would equip a returned gun and grant a full clip on every visit.
fn transfer_script_items(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    report: &mut ScriptExecReport,
    source: u32,
    args: &[ArgVal],
) {
    use crate::rpg::InventoryItem;

    // An omitted destination discards items. An unresolved reference must not.
    let destination = match args.first() {
        Some(ArgVal::Form(0)) => return,
        Some(arg) => arg.as_u32(),
        None => 0,
    };
    if source == 0 || source == destination {
        return;
    }
    let include_quest = args.get(2).is_some_and(|v| v.as_i32() != 0);
    let form_type = args.get(3).map_or(0, ArgVal::as_i32);
    let exceptions = args.get(4).map_or(0, ArgVal::as_u32);
    let source_items = if source == PLAYER_REF_ID {
        &mut rpg.inventory
    } else if let Some(items) = rpg.ref_inventory_mut(esm, source) {
        items
    } else {
        return;
    };
    let items = std::mem::take(source_items);
    let eligible = |it: &InventoryItem| {
        let id = it.form_id;
        let matches_type = match form_type {
            0 => true,
            24 | 26 => esm.armors.contains_key(&id),
            31 => esm.miscs.contains_key(&id),
            40 => esm.weapons.contains_key(&id),
            41 => esm.ammos.contains_key(&id),
            47 => esm.alchs.contains_key(&id),
            _ => false,
        };
        matches_type && !matches!(id, PIPBOY_FORM_ID | PIPBOY_GLOVE_FORM_ID)
            && (include_quest || !rpg.is_quest_item(id))
            && !esm.form_lists.get(&exceptions).is_some_and(|fl| fl.entries.contains(&id))
            && !rpg.dynamic_form_lists.get(&exceptions).is_some_and(|fl| fl.contains(&id))
    };
    let (moved, kept): (Vec<_>, Vec<_>) = items.into_iter().partition(eligible);
    let moved_id = |id: u32| moved.iter().any(|it| it.form_id == id);
    if source == PLAYER_REF_ID {
        rpg.inventory = kept;
        if let Some(id) = rpg.equipped_weapon.filter(|&id| moved_id(id)) {
            rpg.equipped_weapon = None;
            report.unequipped_items.push((source, id));
        }
        if let Some(id) = rpg.equipped_armor.filter(|&id| moved_id(id)) {
            rpg.equipped_armor = None;
            let _ = rpg.sync_armor_disguise(esm);
            report.unequipped_items.push((source, id));
        }
    } else {
        // Keep a materialized empty source so subsequent calls cannot re-roll CNTO.
        *rpg.ref_inventory_mut(esm, source).expect("source was materialized") = kept;
        let mut equipped = rpg.ref_equipped(source);
        if equipped.iter().copied().any(moved_id) {
            equipped.retain(|&id| {
                if moved_id(id) {
                    report.unequipped_items.push((source, id));
                    false
                } else {
                    true
                }
            });
            rpg.actor_equipped.insert(source, equipped);
        }
    }
    if moved.is_empty() || destination == 0 {
        return;
    }
    if destination == PLAYER_REF_ID {
        for it in moved {
            let id = it.form_id;
            let before = rpg.caps;
            let existing = rpg.item_count(id) != 0;
            rpg.add_item(esm, id, it.count);
            if rpg.caps != before {
                let delta = (rpg.caps - before).min(i32::MAX as u32) as i32;
                report.caps_delta = report.caps_delta.saturating_add(delta);
            } else if !existing {
                // Legacy container records store counts only. Preserve a player's
                // per-form wear across a save taken while the weapon was stored.
                let wear = rpg.item_conditions.get(&id).copied().unwrap_or(it.condition);
                if wear != 100.0 {
                    rpg.set_item_condition(id, wear);
                }
            }
            report.added_items.push((destination, id));
        }
    } else {
        // Resolve actor loot and existing chests before creating an unloaded locker.
        let target = if let Some(inv) = rpg.ref_inventory_mut(esm, destination) {
            inv
        } else {
            rpg.container_contents.entry(destination).or_default()
        };
        for it in moved {
            report.added_items.push((destination, it.form_id));
            if let Some(stack) = target.iter_mut().find(|stack| stack.form_id == it.form_id) {
                stack.count = stack.count.saturating_add(it.count);
            } else {
                target.push(it);
            }
        }
    }
}

fn grant_player_script_item(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    report: &mut ScriptExecReport,
    item_id: u32,
    count: u32,
) {
    if item_id == 0 || count == 0 {
        return;
    }
    let is_pipboy = item_id == PIPBOY_FORM_ID
        || esm
            .armors
            .get(&item_id)
            .map(|a| a.edid.eq_ignore_ascii_case("PipBoy"))
            .unwrap_or(false)
        || esm
            .base_objects
            .get(&item_id)
            .map(|b| b.edid.eq_ignore_ascii_case("PipBoy"))
            .unwrap_or(false);
    if is_pipboy {
        rpg.has_pipboy = true;
    }
    let caps_before = rpg.caps;
    rpg.add_item(esm, item_id, count);
    if let Some(weap) = esm.weapons.get(&item_id) {
        if !weap.is_melee() && !weap.is_explosive() {
            let clip = (weap.clip_size as u32).max(1);
            rpg.ammo_in_clip.entry(item_id).or_insert(clip);
        }
        if rpg.equipped_weapon.is_none() {
            rpg.equipped_weapon = Some(item_id);
        }
    } else if esm.armors.contains_key(&item_id)
        && item_id != PIPBOY_FORM_ID
        && item_id != PIPBOY_GLOVE_FORM_ID
        && rpg.equipped_armor.is_none()
    {
        rpg.equipped_armor = Some(item_id);
        let _ = rpg.sync_armor_disguise(esm);
    }
    let caps_diff = rpg.caps as i32 - caps_before as i32;
    report.caps_delta += caps_diff;
    report.added_items.push((PLAYER_REF_ID, item_id));
    let name = if item_id == CAPS_FORM_ID {
        "Caps".to_string()
    } else {
        esm.item_display_name(item_id)
    };
    report.messages.push(format!("Added {name} ({count})"));
}

// Recognized queries for which no subsystem currently provides an answer. Keep these
// visible in the static audit even though the VM knows how to consume the instruction.
const UNAVAILABLE_QUERIES: [u16; 2] = [FN_HAS_BEEN_EATEN, FN_IS_PLAYER_GRABBED_REF];

/// Static opcode dispatch coverage, including recognized but unavailable queries.
/// See `ScdaCoverageAudit::unavailable_queries` for the latter.
pub fn is_opcode_implemented(op: u16) -> bool {
    matches!(
        op,
        FN_GET_DISTANCE
            | FN_ADD_ITEM
            | FN_SET_ESSENTIAL
            | FN_ROTATE
            | FN_GET_LOCKED
            | FN_GET_POS
            | FN_SET_POS
            | FN_GET_ANGLE
            | FN_SET_ANGLE
            | FN_SKIP_ANIM
            | FN_GET_SECONDS_PASSED
            | FN_ACTIVATE
            | FN_GET_ACTOR_VALUE
            | FN_SET_ACTOR_VALUE
            | FN_MOD_ACTOR_VALUE
            | FN_GET_CURRENT_TIME
            | FN_PLAY_GROUP
            | FN_POSITION_CELL
            | FN_START_COMBAT
            | FN_STOP_COMBAT
            | FN_GET_SCALE
            | FN_GET_LOS
            | FN_ADD_SPELL
            | FN_REMOVE_SPELL
            | FN_GET_BUTTON_PRESSED
            | FN_GET_IN_SAME_CELL
            | FN_ENABLE
            | FN_DISABLE
            | FN_GET_DISABLED
            | FN_MENU_MODE
            | FN_PLACE_AT_ME
            | FN_PLAY_SOUND
            | FN_GET_DETECTED
            | FN_GET_DEAD
            | FN_GET_ITEM_COUNT
            | FN_GET_SLEEPING
            | FN_GET_TALKED_TO_PC
            | FN_SAY
            | FN_SAY_TO
            | FN_GET_SCRIPT_VARIABLE
            | FN_START_QUEST
            | FN_STOP_QUEST
            | FN_GET_QUEST_RUNNING
            | FN_SET_STAGE
            | FN_GET_STAGE
            | FN_GET_STAGE_DONE
            | FN_GET_ALARMED
            | FN_GET_LOCK_LEVEL
            | FN_GET_SHOULD_ATTACK
            | FN_GET_IN_CELL
            | FN_GET_IN_CELL_PARAM
            | FN_IS_WATER_OBJECT
            | FN_GET_IS_SEX
            | FN_GET_IN_FACTION
            | FN_GET_IS_CLASS
            | FN_GET_IS_ID
            | FN_GET_GLOBAL_VALUE
            | FN_GET_RANDOM_PERCENT
            | FN_GET_LEVEL
            | FN_GET_ARMOR_RATING
            | FN_REMOVE_ITEM
            | FN_GET_DEAD_COUNT
            | FN_SHOW_MAP
            | FN_START_CONVERSATION
            | FN_DROP
            | FN_ADD_TOPIC
            | FN_SHOW_MESSAGE
            | FN_SET_ALERT
            | FN_GET_IS_ALERTED
            | FN_LOOK
            | FN_STOP_LOOK
            | FN_EVALUATE_PACKAGE
            | FN_SEND_ASSAULT_ALARM
            | FN_ENABLE_PLAYER_CONTROLS
            | FN_DISABLE_PLAYER_CONTROLS
            | FN_GET_PLAYER_CONTROLS_DISABLED
            | FN_GET_HEADING_ANGLE
            | FN_PICK_IDLE
            | FN_IS_WEAPON_OUT
            | FN_CREATE_DETECTION_EVENT
            | FN_IS_ACTION_REF
            | FN_GET_KNOCKED_STATE
            | FN_GET_WEAPON_ANIM_TYPE
            | FN_GET_CURRENT_AI_PACKAGE
            | FN_IS_IDLE_PLAYING
            | FN_COMPLETE_QUEST
            | FN_LOCK
            | FN_UNLOCK
            | FN_POSITION_WORLD
            | FN_FAIL_QUEST
            | FN_SET_ENEMY
            | FN_SET_ALLY
            | FN_HAS_BEEN_EATEN
            | FN_GET_PC_IS_SEX
            | FN_GET_IS_REFERENCE
            | FN_SET_FACTION_RANK
            | FN_KILL
            | FN_RESURRECT
            | FN_IS_TALKING
            | FN_GET_CURRENT_AI_PROCEDURE
            | FN_GET_IS_CURRENT_WEATHER
            | FN_ADD_SCRIPT_PACKAGE
            | FN_REMOVE_SCRIPT_PACKAGE
            | FN_GET_OPEN_STATE
            | FN_MOVE_TO
            | FN_GET_SITTING
            | FN_GET_FURNITURE_MARKER_ID
            | FN_GET_IS_CURRENT_PACKAGE
            | FN_IS_CURRENT_FURNITURE_REF
            | FN_IS_CURRENT_FURNITURE_OBJ
            | FN_REMOVE_ME
            | FN_DROP_ME
            | FN_GET_DAY_OF_WEEK
            | FN_IGNORE_CRIME
            | FN_REMOVE_ALL_ITEMS
            | FN_WAKE_UP_PC
            | FN_IS_PC_SLEEPING
            | FN_SET_COMBAT_STYLE
            | FN_PLAY_SOUND_3D
            | FN_GET_EQUIPPED
            | FN_SET_FACTION_REACTION
            | FN_SET_CELL_PUBLIC_FLAG_EX
            | FN_SET_PC_SLEEP_HOURS
            | FN_GET_IGNORE_CRIME
            | FN_GET_PC_ENEMY_OF_FACTION
            | FN_SET_PC_ENEMY_OF_FACTION
            | FN_GET_DESTROYED
            | FN_SET_DESTROYED
            | FN_GET_ACTION_REF
            | FN_GET_SELF
            | FN_GET_CONTAINER
            | FN_SET_FORCE_SNEAK
            | FN_HAS_MAGIC_EFFECT
            | FN_SHOW_RACE_MENU
            | FN_GET_ANIM_ACTION
            | FN_SET_OPEN_STATE
            | FN_IS_SPELL_TARGET
            | FN_SET_IN_CHARGEN
            | FN_GET_COMBAT_TARGET
            | FN_SET_GHOST
            | FN_EQUIP_ITEM
            | FN_UNEQUIP_ITEM
            | FN_SET_UNCONSCIOUS
            | FN_GET_UNCONSCIOUS
            | FN_SET_RESTRAINED
            | FN_GET_RESTRAINED
            | FN_FORCE_FLEE
            | FN_GET_GAME_SETTING
            | FN_STOP_COMBAT_ALARM_ON_ACTOR
            | FN_SET_WEATHER
            | FN_TRAP_UPDATE
            | FN_SET_QUEST_OBJECT
            | FN_FORCE_ACTOR_VALUE
            | FN_ENABLE_FAST_TRAVEL
            | FN_GET_PARENT_REF
            | FN_PLAY_BINK
            | FN_GET_BASE_ACTOR_VALUE
            | FN_SET_OWNERSHIP
            | FN_SET_CELL_OWNERSHIP
            | FN_SET_CELL_PUBLIC_FLAG
            | FN_SET_ACTOR_FULL_NAME
            | FN_IS_SNEAKING
            | FN_GET_FRIEND_HIT
            | FN_IS_IN_COMBAT
            | FN_SET_PACK_DURATION
            | FN_PLAY_MAGIC_SHADER_VISUALS
            | FN_STOP_MAGIC_SHADER_VISUALS
            | FN_IS_ANIM_PLAYING
            | FN_SET_ACTOR_ALPHA
            | FN_IS_IN_INTERIOR_REAL
            | FN_FORCE_WEATHER
            | FN_DUPLICATE_ALL_ITEMS
            | FN_SET_LEVEL
            | FN_IS_IN_INTERIOR
            | FN_GET_IN_WORLDSPACE
            | FN_GET_PC_MISC_STAT
            | FN_INCREMENT_PC_MISC_STAT
            | FN_MOD_PC_MISC_STAT
            | FN_SET_SCALE
            | FN_APPLY_HAVOK_IMPULSE
            | FN_SET_IMAGE_SPACE
            | FN_DISPEL
            | FN_RESET_3D_STATE
            | FN_DISPEL_ALL_SPELLS
            | FN_ADD_ACHIEVEMENT
            | FN_RESET_HEALTH
            | FN_SET_IGNORE_FRIENDLY_HITS
            | FN_GET_IGNORE_FRIENDLY_HITS
            | FN_SET_ITEM_VALUE
            | FN_RELEASE_WEATHER_OVERRIDE
            | FN_SET_ALL_REACHABLE
            | FN_SET_ALL_VISIBLE
            | FN_SET_NO_AVOIDANCE
            | FN_SEND_TRESPASS_ALARM
            | FN_SET_SCENE_IS_COMPLEX
            | FN_AUTOSAVE
            | FN_IS_ACTOR
            | FN_PRELOAD_MAGIC_EFFECT
            | FN_IS_PLAYER_MOVING_INTO_NEW_SPACE
            | FN_SET_RIGID_BODY_MASS
            | FN_GET_LINKED_REF
            | FN_DAMAGE_OBJECT
            | FN_SET_TALKING_ACTIVATOR_ACTOR
            | FN_SHOW_BARTER_MENU
            | FN_IS_IN_LIST
            | FN_ADD_PERK
            | FN_REWARD_XP
            | FN_TRIGGER_HIT_SHADER
            | FN_SHOW_REPAIR_MENU
            | FN_ADD_NOTE
            | FN_REMOVE_NOTE
            | FN_GET_HAS_NOTE
            | FN_ADD_TO_FACTION
            | FN_REMOVE_FROM_FACTION
            | FN_DAMAGE_ACTOR_VALUE
            | FN_RESTORE_ACTOR_VALUE
            | FN_SET_DISPOSITION
            | FN_SET_GLOBAL_TIME_MULTIPLIER
            | FN_GET_HIT_LOCATION
            | FN_IS_PC_1ST_PERSON
            | FN_PURGE_CELL_BUFFERS
            | FN_PUSH_ACTOR_AWAY
            | FN_SET_ACTORS_AI
            | FN_CLEAR_OWNERSHIP
            | FN_IS_LIMB_GONE
            | FN_IS_WEAPON_IN_LIST
            | FN_PLAY_IDLE
            | FN_APPLY_IMAGESPACE_MODIFIER
            | FN_REMOVE_IMAGESPACE_MODIFIER
            | FN_IS_KILLER
            | FN_USE_WEAPON
            | FN_SET_OBJECTIVE_COMPLETED
            | FN_SET_OBJECTIVE_DISPLAYED
            | FN_GET_OBJECTIVE_COMPLETED
            | FN_GET_OBJECTIVE_DISPLAYED
            | FN_PIPBOY_RADIO
            | FN_REMOVE_PERK
            | FN_COMPLETE_ALL_OBJECTIVES
            | FN_GET_HEALTH_PERCENTAGE
            | FN_EXIT_GAME
            | FN_GET_IS_CREATURE_TYPE
            | FN_SHOW_WARNING
            | FN_ENTER_TRIGGER
            | FN_MARK_FOR_DELETE
            | FN_ADD_ITEM_HEALTH_PERCENT
            | FN_ENABLE_NAVMESH
            | FN_HAS_PERK
            | FN_GET_FACTION_RELATION
            | FN_SET_NPC_RADIO
            | FN_SET_PLAYER_TEAMMATE
            | FN_GET_PLAYER_TEAMMATE
            | FN_OPEN_TEAMMATE_CONTAINER
            | FN_CLEAR_FACTION_PLAYER_ENEMY_FLAG
            | FN_GET_ACTOR_FACTION_PLAYER_ENEMY
            | FN_SET_PLAYER_TAG_SKILL
            | FN_IS_PLAYER_TAG_SKILL
            | FN_IS_PLAYER_GRABBED_REF
            | FN_PLACE_LEVELED_ACTOR_AT_ME
            | FN_ENABLE_LINKED_PATH_POINTS
            | FN_DISABLE_LINKED_PATH_POINTS
            | FN_SET_BROADCAST_STATE
            | FN_START_RADIO_CONVERSATION
            | FN_GET_DESTRUCTION_STAGE
            | FN_CLEAR_DESTRUCTION
            | FN_CAST_IMMEDIATE_ON_SELF
            | FN_RESET_QUEST
            | FN_SET_QUEST_DELAY
            | FN_FORCE_ACTIVE_QUEST
            | FN_GET_PLAYER_NAME
            | FN_FIRE_WEAPON
            | FN_SHOW_TUTORIAL_MENU
            | FN_AGE_RACE
            | FN_SEX_CHANGE
            | FN_SET_VATS_TARGET
            | FN_GET_MAP_MARKER_VISIBLE
            | FN_RESET_INVENTORY
            | FN_GET_PERMANENT_ACTOR_VALUE
            | FN_SHOW_BARBER_MENU
            | FN_SHOW_PLASTIC_SURGEON_MENU
            | FN_GET_WEAPON_HEALTH_PERC
            | FN_SET_WEAPON_HEALTH_PERC
            | FN_MOD_WEAPON_HEALTH_PERC
            | FN_SHOW_ALL_MAP_MARKERS
            | FN_RESET_AI
            | FN_SET_RUMBLE
            | FN_PLAY_MUSIC
            | FN_RESET_PIPBOY_MANAGER
            | FN_REWARD_KARMA
            | FN_CAN_FAST_TRAVEL_FROM_LOCATION
            | FN_IS_PS3
            | FN_IS_WIN32
            | FN_ATTACH_ASH_PILE
            | FN_SET_CRITICAL_STAGE
            | FN_IS_IN_CRITICAL_STAGE
            | FN_REMOVE_FROM_ALL_FACTIONS
            | FN_GET_XP_FOR_NEXT_LEVEL
            | FN_FORCE_SAVE
            | FN_SET_SPECIAL_POINTS
            | FN_ADD_SPECIAL_POINTS
            | FN_SET_TAG_SKILLS
            | FN_ADD_TAG_SKILLS
            | FN_SQRT
            | FN_ABS
            | FN_GET_QUEST_COMPLETED
            | FN_FORCE_TERMINAL_BACK
            | FN_PIPBOY_RADIO_OFF
            | FN_AUTO_DISPLAY_OBJECTIVES
            | FN_IS_GORE_DISABLED
            | FN_SET_MINIMAL_USE
            | FN_SET_PC_CAN_USE_POWER_ARMOR
            | FN_HAS_LOADED_3D
            | FN_IS_IMAGESPACE_ACTIVE
            | FN_ADD_FORM_TO_FORMLIST
            | FN_SET_REPUTATION
            | FN_ADD_REPUTATION
            | FN_REMOVE_REPUTATION
            | FN_ADD_REPUTATION_EXACT
            | FN_GET_REPUTATION
            | FN_GET_REPUTATION_THRESHOLD
            | FN_TRIGGER_SCREEN_SPLATTER
            | FN_CLEAR_SCREEN_SPLATTER
            | FN_SET_SCREEN_SPLATTER_FADE
            | FN_SHOW_LOVE_TESTER_MENU_PARAMS
            | FN_SET_SECURITRON_EXPRESSION
            | FN_REMOVE_ALL_TYPED_ITEMS
            | FN_IS_HARDCORE
            | FN_SET_HARDCORE
            | FN_DETONATE_PLACED_EXPLOSIVES
            | FN_GET_OWNER_LAST_TARGET
            | FN_MOVE_TO_MARKER_WITH_FADE
            | FN_SHOW_RECIPE_MENU
            | FN_SHOW_SLOT_MACHINE_MENU_PARAMS
            | FN_SHOW_BLACKJACK_MENU_PARAMS
            | FN_SHOW_ROULETTE_MENU_PARAMS
            | FN_SHOW_CARAVAN_MENU
            | FN_ADD_CARD_TO_PLAYER
            | FN_GET_CASINO_WINNINGS_LEVEL
            | FN_UNLOCK_CHALLENGE
            | FN_IS_PLAYER_IN_REGION
            | FN_PLACE_AT_RETICLE
            | FN_GET_CHALLENGE_COMPLETED
            | FN_SHOW_TRAIT_MENU
            | FN_SWAP_TEXTURE
            | FN_IS_HARDCORE_BEHEMOTH
            | FN_REMOVE_RECURRING_FROM_CHALLENGE
            | FN_RESET_XP
            | FN_IS_DLC_INSTALLED
            | FN_ENABLE_LOADING_MENU
            | FN_GET_CONTAINER_INVENTORY_COUNT
            | FN_SYSTEM_SAVE
    )
}

/// Full-corpus `SCDA` bytecode coverage audit report returned by [`audit_esm_scda_coverage`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScdaCoverageAudit {
    pub total_blobs: usize,
    pub implemented_distinct: usize,
    pub total_distinct: usize,
    pub covered_calls: usize,
    pub total_calls: usize,
    pub coverage_pct: f64,
    pub stmt_covered_calls: usize,
    pub stmt_total_calls: usize,
    pub stmt_coverage_pct: f64,
    pub expr_covered_calls: usize,
    pub expr_total_calls: usize,
    pub expr_coverage_pct: f64,
    pub top_missing: Vec<(u16, usize)>,
    /// Recognized queries with no runtime value, by opcode and static call count.
    pub unavailable_queries: Vec<(u16, usize)>,
}

fn scan_rpn_for_audit(expr: &[u8], expr_counts: &mut std::collections::HashMap<u16, usize>) {
    let mut pos = 0usize;
    let n = expr.len();
    while pos < n {
        let c = expr[pos];
        if c == b' ' {
            pos += 1;
            continue;
        }
        match c {
            b's' | b'f' | b'G' if pos + 3 <= n => pos += 3,
            b'r' if pos + 3 <= n => {
                pos += 3;
                if pos < n && expr[pos] == b'X' && pos + 5 <= n {
                    let fop = u16_le(expr, pos + 1);
                    let plen = u16_le(expr, pos + 3) as usize;
                    pos = (pos + 5 + plen).min(n);
                    if fop >= 0x1000 {
                        *expr_counts.entry(fop).or_insert(0) += 1;
                    }
                } else if pos + 3 <= n && (expr[pos] == b's' || expr[pos] == b'f') {
                    pos += 3;
                }
            }
            b'X' if pos + 5 <= n => {
                let fop = u16_le(expr, pos + 1);
                let plen = u16_le(expr, pos + 3) as usize;
                pos = (pos + 5 + plen).min(n);
                if fop >= 0x1000 {
                    *expr_counts.entry(fop).or_insert(0) += 1;
                }
            }
            _ => pos += 1,
        }
    }
}

fn scan_scda_blob_for_audit(
    bytecode: &[u8],
    stmt_counts: &mut std::collections::HashMap<u16, usize>,
    expr_counts: &mut std::collections::HashMap<u16, usize>,
) {
    for (op, payload) in statements(bytecode) {
        let slen = payload.len();
        match op {
            OP_IF | OP_ELSEIF if slen >= 4 => {
                let expr_len = u16_le(payload, 2) as usize;
                let end = (4 + expr_len).min(slen);
                scan_rpn_for_audit(&payload[4..end], expr_counts);
            }
            OP_SET if slen >= 5 => {
                let p0 = match payload[0] {
                    b's' | b'f' | b'G' => 3,
                    b'r' => 6,
                    _ => slen,
                };
                if p0 + 2 <= slen {
                    let expr_len = u16_le(payload, p0) as usize;
                    let end = (p0 + 2 + expr_len).min(slen);
                    scan_rpn_for_audit(&payload[p0 + 2..end], expr_counts);
                }
            }
            func_op if func_op >= 0x1000 => {
                *stmt_counts.entry(func_op).or_insert(0) += 1;
            }
            _ => {}
        }
    }
}

fn visit_scda(esm: &EsmIndex, mut visit: impl FnMut(&[u8])) {
    for sc in esm.scripts.values() {
        visit(&sc.bytecode);
    }
    for q in esm.quests.values() {
        for st in &q.stages {
            for rs in st.result_scripts() {
                visit(&rs.bytecode);
            }
        }
    }
    for info in &esm.dialogue().infos {
        for rs in info.result_scripts.iter().chain(info.end_scripts.iter()) {
            visit(&rs.bytecode);
        }
    }
    for item in esm.terminals.values().flat_map(|term| &term.items) {
        visit(&item.result_script);
    }
    for sc in esm.patrol.actions.values().filter_map(|a| a.script.as_ref()) {
        visit(&sc.bytecode);
    }
    for pk in esm.packages.values() {
        for sc in [
            pk.on_begin_script.as_ref(),
            pk.on_end_script.as_ref(),
            pk.on_change_script.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            visit(&sc.bytecode);
        }
    }
}

/// Scan ALL compiled `SCDA` blobs across `SCPT`, `QUST` stage result scripts, `INFO` Begin/End
/// result scripts, `TERM` menu entries, `XPPA` patrol points and `PACK` lifecycle scripts. These counts describe static
/// dispatch, independent of runtime data availability or the branches actually executed.
pub fn audit_esm_scda_coverage(esm: &EsmIndex) -> ScdaCoverageAudit {
    let mut total_blobs = 0usize;
    let mut stmt_counts: std::collections::HashMap<u16, usize> = std::collections::HashMap::new();
    let mut expr_counts: std::collections::HashMap<u16, usize> = std::collections::HashMap::new();

    visit_scda(esm, |code| {
        if !code.is_empty() {
            total_blobs += 1;
            scan_scda_blob_for_audit(code, &mut stmt_counts, &mut expr_counts);
        }
    });

    let mut combined: std::collections::HashMap<u16, usize> = stmt_counts.clone();
    for (&op, &cnt) in &expr_counts {
        *combined.entry(op).or_insert(0) += cnt;
    }

    let stmt_total_calls: usize = stmt_counts.values().sum();
    let stmt_covered_calls: usize = stmt_counts
        .iter()
        .filter(|&(&op, _)| is_opcode_implemented(op))
        .map(|(_, &c)| c)
        .sum();
    let expr_total_calls: usize = expr_counts.values().sum();
    let expr_covered_calls: usize = expr_counts
        .iter()
        .filter(|&(&op, _)| is_opcode_implemented(op))
        .map(|(_, &c)| c)
        .sum();

    let total_calls = stmt_total_calls + expr_total_calls;
    let covered_calls = stmt_covered_calls + expr_covered_calls;
    let total_distinct = combined.len();
    let implemented_distinct = combined
        .keys()
        .filter(|&&op| is_opcode_implemented(op))
        .count();

    let unavailable_queries = UNAVAILABLE_QUERIES.iter()
        .filter_map(|&op| Some((op, *combined.get(&op)?)))
        .collect();
    let mut top_missing: Vec<(u16, usize)> = combined
        .into_iter()
        .filter(|&(op, _)| !is_opcode_implemented(op))
        .collect();
    top_missing.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_missing.truncate(20);

    let pct = |cov: usize, tot: usize| -> f64 {
        if tot == 0 {
            100.0
        } else {
            (cov as f64) * 100.0 / (tot as f64)
        }
    };

    ScdaCoverageAudit {
        total_blobs,
        implemented_distinct,
        total_distinct,
        covered_calls,
        total_calls,
        coverage_pct: pct(covered_calls, total_calls),
        stmt_covered_calls,
        stmt_total_calls,
        stmt_coverage_pct: pct(stmt_covered_calls, stmt_total_calls),
        expr_covered_calls,
        expr_total_calls,
        expr_coverage_pct: pct(expr_covered_calls, expr_total_calls),
        top_missing,
        unavailable_queries,
    }
}

/// Extract all `Begin <block_type> [optional_param]` headers from a compiled `ScriptRecord` using
/// the exact `ScriptVm` instruction decoder (correctly skipping `OP_REF`, `OP_IF`, `OP_SET`, etc.).
pub fn script_begin_blocks(script: &ScriptRecord) -> Vec<(u16, Option<u32>)> {
    let mut out = Vec::new();
    let bytecode = &script.bytecode;
    let refs = &script.refs;
    let len = bytecode.len();
    let mut pc = 0usize;
    while pc + 2 <= len {
        let op = u16_le(bytecode, pc);
        pc += 2;
        match op {
            OP_SCRIPT_NAME => {
                if pc + 2 > len {
                    break;
                }
                let slen = u16_le(bytecode, pc) as usize;
                pc = (pc + 2 + slen).min(len);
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
                let extra = &bytecode[pc + 6..pc + hdr_len];
                let param = if extra.len() >= 5 {
                    let num_args = u16_le(extra, 0);
                    if num_args >= 1 && extra[2] == b'r' {
                        resolve_scro(refs, u16_le(extra, 3))
                    } else if num_args >= 1 && extra[2] == b'n' && extra.len() >= 7 {
                        Some(i32_le(extra, 3) as u32)
                    } else {
                        None
                    }
                } else {
                    None
                };
                out.push((block_type, param));
                pc += hdr_len;
            }
            OP_REF => {
                if pc + 2 > len {
                    break;
                }
                pc += 2;
            }
            OP_END | OP_ELSE | OP_ENDIF | OP_RETURN => {
                if pc + 2 > len {
                    break;
                }
                let blen = u16_le(bytecode, pc) as usize;
                pc = (pc + 2 + blen).min(len);
            }
            OP_IF | OP_ELSEIF => {
                if pc + 4 > len {
                    break;
                }
                let expr_len = u16_le(bytecode, pc) as usize;
                pc = (pc + 2 + expr_len).min(len);
            }
            _ => {
                if pc + 2 > len {
                    break;
                }
                let arg_len = u16_le(bytecode, pc) as usize;
                pc = (pc + 2 + arg_len).min(len);
            }
        }
    }
    out
}

/// SetStage reaches the index even for marker stages and entries whose
/// conditions do not pass. Only selected rows supply journal text and effects.
pub(crate) fn apply_quest_stage(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    ctx: &ScriptContext,
    report: &mut ScriptExecReport,
    qid: u32,
    stage: i16,
) {
    use openbryo_formats::esm::{eval_conditions_with_esm, QUEST_STAGE_COMPLETE, QUEST_STAGE_FAIL};

    let record = esm.quests.get(&qid);
    let first = rpg.completed_stages.insert((qid, stage));
    ensure_quest_entry(esm, rpg, qid).stage = stage;
    if !first && !record.is_some_and(|q| q.flags & 0x10 != 0) {
        return;
    }
    let entries = record
        .and_then(|q| q.stages.iter().find(|s| s.index == stage))
        .map(|s| s.entries.as_slice())
        .unwrap_or_default();
    // Freeze the decision before dispatch. The first script may change a
    // variable used by a later row, or re-enter SetStage for this same index.
    let conditions = entries.iter().any(|row| !row.conditions.is_empty()).then(|| {
        let mut c = rpg.build_condition_context_for_actor(
            esm, crate::polish::PLAYER_BASE_ID, None, false, ctx.current_cell_id,
        );
        c.current_hour = Some(ctx.current_hour);
        c.current_worldspace_id = ctx.current_worldspace_id.or(c.current_worldspace_id);
        c
    });
    let selected: Vec<_> = entries.iter().filter(|row| {
        conditions.as_ref().is_none_or(|c| eval_conditions_with_esm(&row.conditions, c, esm))
    }).collect();
    let flags = selected.iter().fold(0, |flags, row| flags | row.flags);
    let q = ensure_quest_entry(esm, rpg, qid);
    if let Some(log) = selected.iter().rev().find(|row| !row.log_entry.is_empty()) {
        q.objective.clone_from(&log.log_entry);
    }
    let title = q.title.clone();
    if flags & QUEST_STAGE_FAIL != 0 {
        rpg.stopped_quests.insert(qid);
        if rpg.failed_quests.insert(qid) {
            report.messages.push(format!("Quest Failed: {title}"));
        }
    } else if flags & QUEST_STAGE_COMPLETE != 0 && !q.completed {
        q.completed = true;
        report.messages.push(format!("Quest Completed: {title}"));
    }
    if first && stage > 0 && record.is_some_and(|q| !q.full_name.trim().is_empty()) {
        report.messages.push(format!("Quest Updated: {title}"));
    }
    if ctx.stage_recursion_depth >= 6 || selected.iter().all(|row| row.result_scripts.is_empty()) {
        return;
    }
    let mut sub_ctx = ctx.clone();
    sub_ctx.owner_id = qid;
    sub_ctx.block_filter = None;
    sub_ctx.stage_recursion_depth += 1;
    for script in selected.iter().flat_map(|row| &row.result_scripts) {
        if report.consumed_button_press {
            sub_ctx.last_button_pressed = None;
        }
        let result = ScriptVm::execute_compiled(script, esm, rpg, &sub_ctx);
        report.merge(result);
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

fn player_actor_value(rpg: &RpgState, av: i32) -> Option<f32> {
    if av >= 0 {
        if let Some(v) = rpg.actor_value(av as u32) {
            return Some(v as f32);
        }
    }
    Some(match av {
        12 => rpg.ap,
        16 => rpg.hp,
        23 => *rpg.script_locals.get(&(PLAYER_REF_ID, 0xFF20)).unwrap_or(&0.0),
        25..=30 => rpg.limb_conditions[(av - 25) as usize],
        54 => rpg.rads,
        62..=71 => *rpg
            .script_locals
            .get(&(PLAYER_REF_ID, 0x8000 | (av as u16 & 0x7FFF)))
            .unwrap_or(&0.0),
        _ => return None,
    })
}

fn set_player_actor_value(rpg: &mut RpgState, av: i32, val: f32) {
    match av {
        5..=11 => {
            rpg.special[(av - 5) as usize] = val.round().clamp(1.0, 10.0) as u8;
            rpg.recompute_derived_vitals();
        }
        12 => rpg.ap = val.clamp(0.0, rpg.max_ap),
        16 => rpg.hp = val.clamp(0.0, rpg.max_hp),
        23 => {
            rpg.script_locals
                .insert((PLAYER_REF_ID, 0xFF20), val.clamp(-1000.0, 1000.0));
        }
        25..=30 => rpg.limb_conditions[(av - 25) as usize] = val.clamp(0.0, 100.0),
        54 => rpg.rads = val.clamp(0.0, 1000.0),
        62..=71 => {
            rpg.script_locals
                .insert((PLAYER_REF_ID, 0x8000 | (av as u16 & 0x7FFF)), val);
        }
        _ => {}
    }
}

pub use openbryo_formats::esm::menu_mode_matches;

#[inline]
fn is_scrv_ref(refs: &[u32], scro_idx: u16) -> bool {
    if scro_idx == 0 {
        return false;
    }
    refs.get((scro_idx - 1) as usize)
        .copied()
        .map(|raw| (raw & 0xFFFF_0000) == openbryo_formats::esm::SCRV_REF_TAG)
        .unwrap_or(false)
}

#[inline]
fn resolve_scro(refs: &[u32], scro_idx: u16) -> Option<u32> {
    if scro_idx == 0 {
        return None;
    }
    let raw = refs.get((scro_idx - 1) as usize).copied()?;
    if (raw & 0xFFFF_0000) == openbryo_formats::esm::SCRV_REF_TAG || raw == 0 {
        None
    } else {
        Some(raw)
    }
}

#[inline]
fn resolve_scro_with_rpg(refs: &[u32], scro_idx: u16, rpg: &RpgState, owner_id: u32) -> Option<u32> {
    if scro_idx == 0 {
        return None;
    }
    let raw = refs.get((scro_idx - 1) as usize).copied()?;
    if (raw & 0xFFFF_0000) == openbryo_formats::esm::SCRV_REF_TAG {
        let var_idx = (raw & 0xFFFF) as u16;
        let fid = rpg.script_ref_locals.get(&(owner_id, var_idx)).copied().unwrap_or(0);
        if fid != 0 { Some(fid) } else { None }
    } else if raw != 0 {
        Some(raw)
    } else {
        None
    }
}

#[inline]
fn read_script_local_f64(rpg: &RpgState, owner_id: u32, var_idx: u16) -> f64 {
    if let Some(&fid) = rpg.script_ref_locals.get(&(owner_id, var_idx)) {
        f64::from(fid)
    } else {
        *rpg.script_locals.get(&(owner_id, var_idx)).unwrap_or(&0.0) as f64
    }
}

fn is_scrv_var_slot(
    owner: u32,
    idx: u16,
    current_refs: &[u32],
    esm: &EsmIndex,
    rpg: &RpgState,
    current_owner_id: u32,
) -> bool {
    let tagged = openbryo_formats::esm::SCRV_REF_TAG | idx as u32;
    if owner == current_owner_id && current_refs.contains(&tagged) {
        return true;
    }
    if rpg.script_ref_locals.contains_key(&(owner, idx)) {
        return true;
    }
    let script_id = esm
        .quests
        .get(&owner)
        .and_then(|q| q.script_id)
        .or_else(|| {
            esm.persistent_actors
                .get(&owner)
                .and_then(|pa| esm.resolve_object_script(pa.base_id))
        })
        .or_else(|| esm.resolve_object_script(owner));
    if let Some(sid) = script_id {
        if let Some(sc) = esm.scripts.get(&sid) {
            if sc.refs.contains(&tagged) {
                return true;
            }
        }
    }
    false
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

    fn query(op: u16, params: &[u8]) -> Vec<u8> {
        let mut expr = vec![b' ', b'X'];
        expr.extend_from_slice(&op.to_le_bytes());
        expr.extend_from_slice(&(params.len() as u16).to_le_bytes());
        expr.extend_from_slice(params);
        expr
    }

    #[test]
    fn get_has_note_tracks_inventory_and_separate_grants_across_saves() {
        use crate::{rpg::InventoryItem, save::SaveData};
        use openbryo_formats::esm::{eval_condition_with_esm, Condition, NoteRecord, CTDA_GET_HAS_NOTE};

        let mut esm = empty_esm();
        let (note, other, unrelated, zero) = (101, 102, 103, 104);
        for form_id in [note, other, zero] {
            esm.notes.insert(form_id, NoteRecord { form_id, ..Default::default() });
        }
        let mut rpg = RpgState::default();
        let reload = |s: &RpgState| {
            let save = SaveData::from_runtime("Room", "World", [0.; 3], 0., 0., true, 12., s);
            SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(&esm)
        };
        let run = |s: &mut RpgState, op: u16, id, count: Option<u8>| {
            let mut args = vec![1, 0, b'r', 1, 0];
            if let Some(n) = count {
                args[0] = 2;
                args.extend_from_slice(&[b'n', n, 0, 0, 0]);
            }
            let mut cmd = op.to_le_bytes().to_vec();
            cmd.extend_from_slice(&(args.len() as u16).to_le_bytes());
            cmd.extend_from_slice(&args);
            ScriptVm::execute(&cmd, &[id], &esm, s, &ScriptContext::default());
        };
        let check = |s: &mut RpgState, id, held: bool| {
            // Like dialogue on an NPC, both predicates must inspect the player.
            let ctx = ScriptContext { self_ref_id: 31, self_base_id: 32, ..Default::default() };
            let expr = query(FN_GET_HAS_NOTE, &[1, 0, b'r', 1, 0]);
            assert_eq!(eval_rpn(&expr, &[id], &esm, s, &ctx, &mut ScriptExecReport::default(), &mut 0),
                Some(if held { 1. } else { 0. }));
            let mut frame = s.build_condition_context(32, None, false, None);
            frame.speaker_ref_id = 31;
            let cond = Condition { operator: 0, comp_val: 1., func_id: CTDA_GET_HAS_NOTE,
                param1: id, param2: 0, run_on: 0, reference: 0 };
            assert_eq!(eval_condition_with_esm(&cond, &frame, &esm), Some(held));
        };
        rpg.inventory.push(InventoryItem::new(zero, 0));
        rpg.add_item(&esm, unrelated, 1);
        run(&mut rpg, FN_REMOVE_NOTE, unrelated, None);
        assert_eq!(rpg.item_count(unrelated), 1);
        for id in [0, zero, unrelated, note] {
            check(&mut rpg, id, false);
        }
        run(&mut rpg, FN_ADD_ITEM, note, Some(2));
        run(&mut rpg, FN_ADD_NOTE, other, None);
        let mut rpg = reload(&rpg);
        assert_eq!(rpg.item_count(note), 2);
        assert!(!rpg.notes.contains(&note));
        check(&mut rpg, note, true);
        run(&mut rpg, FN_REMOVE_ITEM, note, Some(1));
        check(&mut rpg, note, true);
        run(&mut rpg, FN_REMOVE_ITEM, note, Some(1));
        check(&mut rpg, note, false);
        rpg.add_item(&esm, note, 1);
        assert_eq!(rpg.deposit_into_container(77, false, note, 1), 1);
        let mut rpg = reload(&rpg);
        check(&mut rpg, note, false);
        assert_eq!(rpg.container_contents[&77][0].form_id, note);

        run(&mut rpg, FN_ADD_NOTE, note, None);
        run(&mut rpg, FN_ADD_NOTE, note, None);
        assert_eq!(rpg.item_count(note), 0);
        rpg.add_item(&esm, note, 1);
        run(&mut rpg, FN_REMOVE_ITEM, note, Some(1));
        let mut rpg = reload(&rpg);
        check(&mut rpg, note, true);
        run(&mut rpg, FN_REMOVE_NOTE, note, None);
        check(&mut rpg, note, false);
        run(&mut rpg, FN_ADD_NOTE, note, None);
        rpg.add_item(&esm, note, 2);
        run(&mut rpg, FN_REMOVE_NOTE, note, None);
        let mut rpg = reload(&rpg);
        assert_eq!(rpg.item_count(note), 0);
        check(&mut rpg, note, false);
        check(&mut rpg, other, true);
        assert_eq!(rpg.item_count(unrelated), 1);
        assert_eq!(rpg.container_contents[&77][0].count, 1);
    }

    #[test]
    fn swap_texture_inventory_uses_only_complete_statement_operands() {
        let mut args = vec![3, 0, b'r', 1, 0];
        for text in ["Screen:0", "Interface/Panel"] {
            args.extend_from_slice(&(text.len() as u16).to_le_bytes());
            args.extend_from_slice(text.as_bytes());
        }
        let mut code = FN_SWAP_TEXTURE.to_le_bytes().to_vec();
        code.extend_from_slice(&(args.len() as u16).to_le_bytes());
        code.extend_from_slice(&args);
        let mut catalog = ScriptTextures::default();
        catalog.scan(&code[..code.len() - 1]);
        let mut nested = FN_SHOW_MESSAGE.to_le_bytes().to_vec();
        nested.extend_from_slice(&(code.len() as u16).to_le_bytes());
        nested.extend_from_slice(&code);
        catalog.scan(&nested);
        assert!(catalog.paths.is_empty());
        catalog.scan(&code);
        assert!(catalog.paths.contains(r"textures\interface\panel.dds"));
        assert!(catalog.addresses("screen:0"));
        assert!(!catalog.addresses("screen:1"));
        assert_eq!(swap_texture_path("Data/Textures/PANEL.DDS").as_deref(), Some(r"textures\panel.dds"));
        assert!(swap_texture_path("../other").is_none());
    }

    #[test]
    fn cell_prefix_tests_use_editor_ids_and_the_selected_references_actual_grid() {
        use openbryo_formats::esm::{eval_condition_with_esm, Condition, CTDA_GET_IN_CELL,
            CTDA_GET_IN_CELL_PARAM, CTDA_GET_IN_SAME_CELL};
        let mut esm = crate::portal::make_two_interior_esm();
        let cluster = esm.interior_cells[0].form_id;
        let hall = esm.interior_cells[1].form_id;
        esm.interior_cells[0].edid = "hAll".into();
        esm.interior_cells[0].full_name = "Other".into();
        esm.interior_cells[1].edid = "HallOffice".into();
        esm.interior_cells[1].full_name = "Second".into();
        let mut unrelated = esm.interior_cells[1].clone();
        unrelated.form_id = 998;
        unrelated.edid = "GreatHall".into();
        unrelated.full_name = "hAll".into();
        esm.interior_cells.push(unrelated);
        let w = &mut esm.worlds[0];
        let world = w.form_id;
        let tile = w.cells[0].form_id;
        w.cells[0].edid = "HALLgarden".into();
        let mut blank = w.cells[0].clone();
        blank.form_id = 988;
        blank.edid.clear();
        blank.grid = Some((-17, 0));
        w.grid_index.insert((-17, 0), w.cells.len());
        w.cells.push(blank);
        let (actor, unknown) = (111, 112);
        let mut rpg = RpgState::default();
        let mut ctx = ScriptContext { owner_id: actor, self_ref_id: actor, current_cell_id: Some(hall),
            is_interior: true, ..Default::default() };
        let run = |ctx: &ScriptContext, op, who, args: &[u8], refs: &[u32]| {
            exec_builtin_call(op, args, Some(who), refs, &esm, &mut RpgState::default(), ctx,
                &mut ScriptExecReport::default(), &mut 0)
        };
        let call = |ctx: &ScriptContext, who, id| run(ctx, FN_GET_IN_CELL, who, &[1,0,b'r',1,0], &[id]);
        assert_eq!(call(&ctx, PLAYER_REF_ID, cluster), 1.0);
        assert_eq!(call(&ctx, PLAYER_REF_ID, hall), 1.0);
        assert!(call(&ctx, PLAYER_REF_ID, 0).is_nan());
        assert!(call(&ctx, PLAYER_REF_ID, 999).is_nan());
        assert!(call(&ctx, unknown, cluster).is_nan());
        ctx.current_cell_id = Some(cluster);
        assert_eq!(call(&ctx, PLAYER_REF_ID, hall), 0.0, "prefix direction");
        ctx.current_cell_id = Some(998);
        assert_eq!(call(&ctx, PLAYER_REF_ID, cluster), 0.0, "FULL and substrings are irrelevant");
        ctx.is_interior = false;
        ctx.current_cell_id = Some(988);
        ctx.current_worldspace_id = Some(world);
        ctx.player_pos = [-72500.,100.,300.];
        ctx.actor_positions.push((actor, [-69000., 100., 300.]));
        assert_eq!(call(&ctx, PLAYER_REF_ID, cluster), 1.0);
        assert_eq!(call(&ctx, PLAYER_REF_ID, 988), 0.0, "blank prefix");
        assert_eq!(call(&ctx, actor, cluster), 0.0, "different actual tile");
        assert_eq!(call(&ctx, actor, 988), 1.0, "exact unnamed cell");
        let param = |id, other| run(&ctx, FN_GET_IN_CELL_PARAM, actor, &[2,0,b'r',1,0,b'r',2,0], &[id, other]);
        assert_eq!(param(cluster, PLAYER_REF_ID), 0.0);
        assert_eq!(param(tile, PLAYER_REF_ID), 1.0);
        assert_eq!(param(tile, actor), 0.0);
        assert!(param(tile, unknown).is_nan());
        assert!(param(tile, 0).is_nan());
        assert!(run(&ctx, FN_GET_IN_CELL_PARAM, actor, &[1,0,b'r',1,0], &[tile]).is_nan());
        let snapshot = std::sync::Arc::make_mut(&mut rpg.world_snapshot);
        snapshot.loaded = true;
        snapshot.player_pos = ctx.player_pos;
        snapshot.worldspace_id = Some(world);
        snapshot.actors.insert(actor, openbryo_formats::esm::ActorConditionState {
            base_id: 222, pos: ctx.actor_positions[0].1, ..Default::default()
        });
        let mut cond = rpg.build_condition_context(222, None, false, Some(988));
        cond.speaker_ref_id = actor;
        let check = |op, first, second, run_on, reference| {
            let c = Condition { operator: 0, comp_val: 1.0, func_id: op, param1: first, param2: second,
                run_on, reference };
            eval_condition_with_esm(&c, &cond, &esm)
        };
        assert_eq!(check(CTDA_GET_IN_CELL, cluster, 0, 0, 0), Some(false));
        assert_eq!(check(CTDA_GET_IN_CELL, cluster, 0, 1, 0), Some(true));
        assert_eq!(check(CTDA_GET_IN_CELL, cluster, 0, 2, PLAYER_REF_ID), Some(true));
        assert_eq!(check(CTDA_GET_IN_CELL_PARAM, cluster, 0, 2, PLAYER_REF_ID), Some(false));
        assert_eq!(check(CTDA_GET_IN_CELL_PARAM, tile, 0, 2, PLAYER_REF_ID), Some(true));
        assert_eq!(check(CTDA_GET_IN_CELL_PARAM, 988, actor, 2, PLAYER_REF_ID), Some(true));
        assert_eq!(check(CTDA_GET_IN_CELL_PARAM, tile, unknown, 2, PLAYER_REF_ID), None);
        assert_eq!(check(CTDA_GET_IN_SAME_CELL, PLAYER_REF_ID, 0, 0, 0), Some(false));
        for id in [0, 999, world] {
            assert_eq!(check(CTDA_GET_IN_CELL, id, 0, 1, 0), None);
            assert_eq!(check(CTDA_GET_IN_CELL_PARAM, id, actor, 1, 0), None);
        }
        ctx.player_pos = [1e5, 0.0, 0.0];
        assert!(call(&ctx, PLAYER_REF_ID, cluster).is_nan(), "missing grid is unavailable");
    }

    #[test]
    fn remote_cell_and_distance_queries_follow_real_placement() {
        use crate::portal::ActorWorldPlacement;
        use openbryo_formats::esm::{eval_condition_with_esm, Condition, DoorOwner, CTDA_GET_DISTANCE, CTDA_GET_IN_CELL};
        let mut esm = crate::portal::make_two_interior_esm();
        let here = esm.interior_cells[0].form_id;
        let away = esm.interior_cells[1].form_id;
        let (speaker, remote, activator) = (51, 52, 53);
        esm.door_owners.insert(remote, DoorOwner::Interior { cell_idx: 1 });
        esm.door_owners.insert(activator, DoorOwner::Interior { cell_idx: 0 });
        esm.persistent_positions.insert(remote, [3.0, 4.0, 0.0]);
        esm.persistent_positions.insert(activator, [3.0, 4.0, 12.0]);
        let mut rpg = RpgState::default();
        let mut ctx = ScriptContext {
            owner_id: speaker, self_ref_id: speaker, self_pos: [99.0; 3], current_cell_id: Some(here),
            is_interior: true, block_filter: Some(BLOCK_ON_TRIGGER_ENTER), ..Default::default()
        };
        let run = |ctx: &ScriptContext, rpg: &mut RpgState, who, op, arg| {
            exec_builtin_call(op, &[1, 0, b'r', 1, 0], Some(who), &[arg], &esm, rpg, ctx,
                &mut ScriptExecReport::default(), &mut 0)
        };
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_IN_CELL, here), 0.0);
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_IN_CELL, away), 1.0);
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_IN_SAME_CELL, PLAYER_REF_ID), 0.0);
        assert_eq!(run(&ctx, &mut rpg, activator, FN_GET_DISTANCE, PLAYER_REF_ID), 13.0);
        assert!(run(&ctx, &mut rpg, remote, FN_GET_DISTANCE, PLAYER_REF_ID) > 250.0);
        assert!(run(&ctx, &mut rpg, 999, FN_GET_IN_CELL, here).is_nan());
        assert!(run(&ctx, &mut rpg, 999, FN_GET_DISTANCE, PLAYER_REF_ID).is_nan());
        rpg.world_actors.record(ActorWorldPlacement {
            actor_ref_id: remote, base_id: 501, is_creature: false, edid: String::new(), cell_id: here,
            cell_name: String::new(), world_edid: String::new(), pos: [5.0, 12.0, 0.0], yaw_rad: 0.0,
            active_pack_id: None, is_following_player: false, is_dead: false, hp: 100.0,
        });
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_IN_CELL, here), 1.0);
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_IN_SAME_CELL, PLAYER_REF_ID), 1.0);
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_DISTANCE, PLAYER_REF_ID), 13.0);
        ctx.actor_positions.push((remote, [8.0, 15.0, 0.0]));
        assert_eq!(run(&ctx, &mut rpg, remote, FN_GET_DISTANCE, PLAYER_REF_ID), 17.0);
        let mut scene = crate::radiant::test_room_for_guards();
        scene.cell_form_id = Some(here);
        let ai = crate::radiant::RadiantAiState::new(&scene, &esm);
        crate::director::ScriptDirector::new().refresh_world_snapshot(
            &scene, &esm, &mut rpg, &ai, &[], openbryo_formats::math::Vec3::ZERO, false);
        let conditions = rpg.build_condition_context(speaker, None, false, Some(here));
        for (who, op, arg, expected) in [(remote, CTDA_GET_IN_CELL, here, 1.0),
            (remote, CTDA_GET_DISTANCE, PLAYER_REF_ID, 13.0), (activator, CTDA_GET_DISTANCE, PLAYER_REF_ID, 13.0)] {
            let c = Condition { operator: 0, comp_val: expected, func_id: op, param1: arg,
                param2: 0, run_on: 2, reference: who };
            assert_eq!(eval_condition_with_esm(&c, &conditions, &esm), Some(true));
            assert_eq!(eval_condition_with_esm(&Condition { reference: 999, ..c }, &conditions, &esm), None);
        }
        ctx.current_cell_id = None;
        ctx.current_worldspace_id = Some(esm.worlds[0].form_id);
        ctx.is_interior = false;
        ctx.player_pos = [-72500., 100., 300.];
        let tile = esm.worlds[0].cells[0].form_id;
        assert_eq!(run(&ctx, &mut rpg, PLAYER_REF_ID, FN_GET_IN_CELL, tile), 1.0);
        assert_eq!(run(&ctx, &mut rpg, activator, FN_GET_IN_WORLDSPACE, esm.worlds[0].form_id), 0.0);
        assert_eq!(run(&ctx, &mut rpg, activator, FN_IS_IN_INTERIOR_REAL, 0), 1.0);
        assert_eq!(run(&ctx, &mut rpg, PLAYER_REF_ID, FN_IS_IN_INTERIOR_REAL, 0), 0.0);
    }

    #[test]
    fn scripted_faction_edits_reach_actor_queries_before_the_next_world_snapshot() {
        use openbryo_formats::esm::{eval_condition_with_esm, ActorConditionState, Condition, CTDA_GET_FACTION_RELATION};
        use openbryo_formats::factions::{REACTION_ALLY, REACTION_ENEMY};
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        let world = std::sync::Arc::make_mut(&mut rpg.world_snapshot);
        world.loaded = true;
        for (id, factions) in [(91, vec![(10, 0), (30, 0)]), (92, vec![(20, 0), (30, 0)])] {
            world.actors.insert(id, ActorConditionState { base_id: id + 100, factions, ..Default::default() });
        }
        let old = rpg.world_snapshot.clone();
        let ctx = ScriptContext { owner_id: 91, self_ref_id: 91, self_base_id: 191, ..Default::default() };
        let refs = [92, 10, 20, 30];
        let call = |rpg: &mut RpgState, id, op, args: &[u8]| {
            exec_builtin_call(op, args, Some(id), &refs, &esm, rpg, &ctx, &mut ScriptExecReport::default(), &mut 0)
        };
        let verify = |rpg: &mut RpgState, reaction| {
            assert_eq!(call(rpg, 91, FN_GET_FACTION_RELATION, &[1,0,b'r',1,0]), reaction as f64);
            let cond = Condition { operator: 0, comp_val: reaction as f32, func_id: CTDA_GET_FACTION_RELATION,
                param1: 92, param2: 0, run_on: 2, reference: 91 };
            assert_eq!(eval_condition_with_esm(&cond, &rpg.build_condition_context(0, None, false, None), &esm), Some(true));
        };
        verify(&mut rpg, REACTION_ALLY);
        call(&mut rpg, 92, FN_REMOVE_FROM_FACTION, &[1,0,b'r',4,0]);
        call(&mut rpg, 91, FN_SET_ENEMY, &[2,0,b'r',2,0,b'r',3,0]);
        verify(&mut rpg, REACTION_ENEMY);
        assert_eq!(old.actors[&92].factions, [(20, 0), (30, 0)]);
        assert_eq!(rpg.world_snapshot.actors[&92].factions, [(20, 0)]);
        call(&mut rpg, 92, FN_REMOVE_FROM_ALL_FACTIONS, &[]);
        assert!(rpg.world_snapshot.actors[&92].factions.is_empty());
        call(&mut rpg, 92, FN_ADD_TO_FACTION, &[1,0,b'r',2,0]);
        verify(&mut rpg, REACTION_ALLY);
        call(&mut rpg, 92, FN_SET_FACTION_RANK, &[2,0,b'r',2,0,b'n',3,0,0,0]);
        assert_eq!(rpg.world_snapshot.actors[&92].factions, [(10, 3)]);
        call(&mut rpg, 93, FN_ADD_TO_FACTION, &[1,0,b'r',2,0]);
        assert!(!rpg.world_snapshot.actors.contains_key(&93));
    }

    #[test]
    fn faction_queries_from_trigger_references_match_condition_queries() {
        use openbryo_formats::esm::{eval_condition_with_esm, Condition, CTDA_GET_FACTION_RANK, CTDA_GET_IN_FACTION, SCRV_REF_TAG};
        use openbryo_formats::factions::PLAYER_FACTION_ID;
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        let owner = 92;
        let ctx = ScriptContext { owner_id: owner, self_ref_id: owner, ..Default::default() };
        // A trigger stores its entrant in a ref variable and calls entrant.GetInFaction.
        let refs = [SCRV_REF_TAG | 1, PLAYER_FACTION_ID];
        let mut expr = vec![b' ', b'r', 1, 0];
        expr.extend_from_slice(&query(FN_GET_IN_FACTION, &[1, 0, b'r', 2, 0])[1..]);
        let verify = |rpg: &mut RpgState, actor, rank: i8| {
            rpg.script_ref_locals.insert((owner, 1), actor);
            let member = if rank >= 0 { 1.0 } else { 0.0 };
            let mut report = ScriptExecReport::default();
            assert_eq!(eval_rpn(&expr, &refs, &esm, rpg, &ctx, &mut report, &mut 0), Some(member));
            let conditions = rpg.build_condition_context(owner, None, false, None);
            for (func_id, comp_val) in [(CTDA_GET_IN_FACTION, member as f32), (CTDA_GET_FACTION_RANK, rank as f32)] {
                let c = Condition { operator: 0, comp_val, func_id, param1: PLAYER_FACTION_ID,
                    param2: 0, run_on: 2, reference: actor };
                assert_eq!(eval_condition_with_esm(&c, &conditions, &esm), Some(true));
            }
        };
        verify(&mut rpg, PLAYER_REF_ID, 0);
        verify(&mut rpg, 93, -1);
        let old_slot = openbryo_formats::esm::faction_local_slot(PLAYER_FACTION_ID);
        rpg.script_locals.insert((93, old_slot), 2.0);
        verify(&mut rpg, 93, 1);
        rpg.faction_runtime.set_membership(93, PLAYER_FACTION_ID + 0x10000, Some(1));
        verify(&mut rpg, 93, -1);
        rpg.faction_runtime.set_membership(93, PLAYER_FACTION_ID, Some(2));
        verify(&mut rpg, 93, 2);
        rpg.faction_runtime.set_membership(PLAYER_REF_ID, PLAYER_FACTION_ID, None);
        verify(&mut rpg, PLAYER_REF_ID, -1);
        rpg.faction_runtime.clear_all(93);
        verify(&mut rpg, 93, -1);
        rpg.faction_runtime.set_membership(93, PLAYER_FACTION_ID, Some(3));
        verify(&mut rpg, 93, 3);
    }

    #[test]
    fn trespass_alarm_survives_report_merge_without_starting_an_assault() {
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        let mut rep = ScriptExecReport::default();
        let params = [2, 0, b'r', 1, 0, b'r', 2, 0];
        let refs = [PLAYER_REF_ID, 99];
        exec_builtin_call(FN_SEND_TRESPASS_ALARM, &params, Some(88), &refs, &esm,
            &mut rpg, &ScriptContext::default(), &mut rep, &mut 0);
        let mut merged = ScriptExecReport::default();
        merged.merge(rep);
        assert_eq!(merged.trespass_alarms, vec![(88, PLAYER_REF_ID, 99)]);
        assert!(merged.assault_alarms.is_empty());
        assert!(!rpg.pc_enemy_factions.contains(&99));
        exec_builtin_call(FN_SEND_ASSAULT_ALARM, &params, Some(88), &refs, &esm,
            &mut rpg, &ScriptContext::default(), &mut merged, &mut 0);
        assert_eq!(merged.assault_alarms, vec![(88, PLAYER_REF_ID, 99)]);
        assert!(rpg.pc_enemy_factions.contains(&99));
    }

    #[test]
    fn unsupported_script_comparisons_propagate_without_clobbering_set_targets() {
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        let ctx = ScriptContext::default();
        let mut report = ScriptExecReport::default();
        let unknown = query(0x1fff, &[]);
        let mut eval = |tail: &[u8]| {
            let mut expr = unknown.clone();
            expr.extend_from_slice(tail);
            eval_rpn(&expr, &[], &esm, &mut rpg, &ctx, &mut report, &mut 0)
        };
        assert_eq!(eval(b" 0 =="), None);
        assert_eq!(eval(b" 1 != !"), None);
        assert_eq!(eval(b" 0 == 0 ||"), None);
        assert_eq!(eval(b" 0 == 1 ||"), Some(1.0));
        assert_eq!(eval(b" 2 + 0 &&"), Some(0.0));
        assert_eq!(report.unknown_opcodes, vec![0x1fff; 5]);
        for op in UNAVAILABLE_QUERIES.into_iter().chain([FN_GET_OWNER_LAST_TARGET, FN_GET_ANIM_ACTION, FN_IS_WATER_OBJECT]) {
            let mut expr = query(op, &[]);
            expr.extend_from_slice(b" 0 ==");
            assert_eq!(eval_rpn(&expr, &[], &esm, &mut rpg, &ctx, &mut report, &mut 0), None);
        }
        let mut av = query(FN_GET_ACTOR_VALUE, &[1, 0, 0xff, 0x7f]);
        av.extend_from_slice(b" 0 ==");
        assert_eq!(eval_rpn(&av, &[], &esm, &mut rpg, &ctx, &mut report, &mut 0), None);
        let mut stmt = vec![b'f', 1, 0];
        stmt.extend_from_slice(&(unknown.len() as u16).to_le_bytes());
        stmt.extend(unknown);
        rpg.script_locals.insert((ctx.owner_id, 1), 8.0);
        exec_set_stmt(&stmt, None, &[], &esm, &mut rpg, &ctx, &mut report, &mut 0);
        assert_eq!(rpg.script_locals[&(ctx.owner_id, 1)], 8.0);
    }

    #[test]
    fn space_entry_query_preserves_missing_and_loaded_combat_only_states() {
        use openbryo_formats::esm::{eval_condition, Condition};
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        let mut report = ScriptExecReport::default();
        let mut expr = query(0x1166, &[]);
        expr.extend_from_slice(b" 0 ==");
        let idle = Condition { func_id: 358, operator: 0, comp_val: 0.0, param1: 0, param2: 0, run_on: 0, reference: 0 };
        for (loaded, entering, expected) in [(false, false, None), (true, false, Some(true)), (true, true, Some(false))] {
            let world = std::sync::Arc::make_mut(&mut rpg.world_snapshot);
            world.loaded = loaded;
            world.player_entering_space = entering;
            assert!(world.condition_frame().is_none());
            let ctx = rpg.build_condition_context(0, None, false, None);
            assert_eq!(eval_condition(&idle, &ctx), expected);
            let value = eval_rpn(&expr, &[], &esm, &mut rpg, &ScriptContext::default(), &mut report, &mut 0);
            assert_eq!(value, expected.map(|v| f64::from(u8::from(v))));
        }
        assert!(report.unknown_opcodes.is_empty());
        assert!(!UNAVAILABLE_QUERIES.contains(&0x1166));
    }

    #[test]
    fn ctda_and_scda_observe_the_same_subject_and_live_state() {
        use crate::combat::test_support::{esm_with, WEAP_PISTOL};
        use openbryo_formats::esm::{
            eval_condition_with_esm, ActorConditionState, Condition, FormListRecord, WorldSnapshot, AV_GUNS,
        };
        use openbryo_formats::factions::{ActorActivity, VatsConditionState};
        let mut esm = esm_with(vec![]);
        esm.form_lists
            .insert(70, FormListRecord { form_id: 70, edid: String::new(), entries: vec![60, WEAP_PISTOL] });
        let mut snap = WorldSnapshot { loaded: true, ..Default::default() };
        snap.actors.insert(
            31,
            ActorConditionState {
                base_id: 41,
                health: 18.0,
                max_health: 60.0,
                in_combat: true,
                weapon_out: true,
                weapon_anim_type: 3,
                equipped: vec![WEAP_PISTOL],
                is_creature: true,
                creature_type: 6,
                ..Default::default()
            },
        );
        let frame = snap.condition_frame_mut();
        frame.first_person = Some(false);
        frame.actors.insert(
            31,
            ActorActivity {
                moving: Some(true),
                anim_action: Some(7),
                hit_location: Some(7),
                friend_hits: 2,
                last_idle: Some(44),
                idle_playing: true,
                furniture_ref: Some(50),
                furniture_base: Some(60),
                furniture_marker: Some(26),
                ..Default::default()
            },
        );
        frame.vats = Some(VatsConditionState {
            weapon: Some(WEAP_PISTOL),
            distance: Some(240.0),
            fatal: Some(false),
            ..Default::default()
        });
        let mut rpg = RpgState::default();
        rpg.world_snapshot = std::sync::Arc::new(snap);
        rpg.rads = 20.0;
        rpg.destroyed_refs.insert(31);
        let sctx = ScriptContext { self_ref_id: 31, self_base_id: 41, ..Default::default() };
        let mut ctx = rpg.build_condition_context(41, None, true, None);
        ctx.speaker_ref_id = 31;
        let ctda = |func_id, param1, param2, run_on, comp_val| {
            eval_condition_with_esm(
                &Condition { operator: 0, comp_val, func_id, param1, param2, run_on, reference: 0 },
                &ctx,
                &esm,
            )
        };
        let mut report = ScriptExecReport::default();
        let mut vm = |expr: &[u8]| {
            eval_rpn(expr, &[50, 60, 70, PLAYER_REF_ID], &esm, &mut rpg, &sctx, &mut report, &mut 0)
        };
        for (id, op, expected) in [
            (431, FN_GET_HEALTH_PERCENTAGE, 0.3),
            (143, FN_GET_CURRENT_AI_PROCEDURE, 13.0),
            (391, FN_GET_HIT_LOCATION, 7.0),
            (392, FN_IS_PC_1ST_PERSON, 0.0),
            (288, FN_GET_FRIEND_HIT, 2.0),
            (160, FN_GET_FURNITURE_MARKER_ID, 26.0),
            (203, FN_GET_DESTROYED, 1.0),
            (108, FN_GET_WEAPON_ANIM_TYPE, 3.0),
            (101, FN_IS_WEAPON_OUT, 1.0),
            (219, FN_GET_ANIM_ACTION, 7.0),
        ] {
            assert_eq!(ctda(id, 0, 0, 0, expected), Some(true), "CTDA {id}");
            assert_eq!(vm(&query(op, &[])), Some(f64::from(expected)), "SCDA {op:X}");
        }
        for (id, op, arg, slot) in [
            (162, FN_IS_CURRENT_FURNITURE_REF, 50, 1),
            (163, FN_IS_CURRENT_FURNITURE_OBJ, 60, 2),
            (163, FN_IS_CURRENT_FURNITURE_OBJ, 70, 3),
            (399, FN_IS_WEAPON_IN_LIST, 70, 3),
        ] {
            assert_eq!(ctda(id, arg, 0, 0, 1.0), Some(true));
            assert_eq!(vm(&query(op, &[1, 0, b'r', slot, 0])), Some(1.0));
        }
        assert_eq!(vm(&query(FN_IS_CURRENT_FURNITURE_OBJ, &[1, 0, b'r', 1, 0])), Some(0.0));
        assert_eq!(vm(&query(FN_GET_IS_CREATURE_TYPE, &[1, 0, b'n', 6, 0, 0, 0])), Some(1.0));
        assert_eq!(vm(&query(FN_GET_IS_CREATURE_TYPE, &[1, 0, b'n', 2, 0, 0, 0])), Some(0.0));
        let mut remote = vec![b'r', 4, 0];
        remote.extend_from_slice(&query(FN_GET_HIT_LOCATION, &[])[1..]);
        assert_eq!(vm(&remote), None);
        assert_eq!(ctda(25, 0, 0, 0, 1.0), Some(true));
        assert_eq!(ctda(109, AV_GUNS, 0, 0, 1.0), Some(true));
        assert_eq!(ctda(451, 44, 0, 0, 1.0), Some(true));
        // RadiationRads is not the exposure queried by the two GetRadiationLevel conditions.
        assert_eq!(ctda(503, 0, 0, 1, 20.0), None);
        assert_eq!(ctda(430, 0, 0, 0, 0.0), Some(true));
        assert_eq!(ctda(408, 0, WEAP_PISTOL, 0, 1.0), Some(true));
        assert_eq!(ctda(408, 4, 0, 0, 240.0), Some(true));
        assert_eq!(ctda(408, 11, 0, 0, 0.0), Some(true));
        assert_eq!(ctda(408, 7, 0, 0, 0.0), None);
        assert_eq!(ctda(408, 99, 0, 0, 0.0), None);
        assert_eq!(ctda(525, 0, 0, 0, 0.0), None);
        assert!(report.unknown_opcodes.is_empty());
    }

    #[test]
    fn water_abilities_require_a_live_player_grant_and_timed_casts_expire() {
        use crate::save::SaveData;
        use openbryo_formats::esm::{MagicEffectRecord, SpellEffectEntry, SpellRecord};
        let mut esm = empty_esm();
        let (ability, timed, effect, npc) = (0x0200_2501, 0x0200_2502, 0x0200_2503, 0x0200_2504);
        esm.magic_effects.insert(effect, MagicEffectRecord {
            form_id: effect, edid: String::new(), full_name: String::new(), flags: 0,
            base_cost: 0.0, associated_item: 0, archetype: 0, actor_value: 53, script_id: None,
        });
        for (form_id, duration) in [(ability, 0), (timed, 1)] {
            esm.spells.insert(form_id, SpellRecord {
                form_id, edid: String::new(), full_name: String::new(),
                effects: vec![SpellEffectEntry {
                    mgef_id: effect, magnitude: 0.0, area: 0, duration, actor_value: -1,
                }],
            });
        }
        let mut rpg = RpgState::default();
        let call = |rpg: &mut RpgState, target, op, id| {
            let params: &[u8] = match op {
                FN_GET_ACTOR_VALUE => &[1, 0, 53, 0],
                FN_DISPEL_ALL_SPELLS => &[],
                _ => &[1, 0, b'r', 1, 0],
            };
            exec_builtin_call(op, params, Some(target), &[id], &esm, rpg,
                &ScriptContext::default(), &mut ScriptExecReport::default(), &mut 0)
        };
        call(&mut rpg, npc, FN_ADD_SPELL, ability);
        call(&mut rpg, PLAYER_REF_ID, FN_CAST_IMMEDIATE_ON_SELF, ability);
        assert!(!rpg.can_breathe_underwater(&esm));
        for _ in 0..2 { call(&mut rpg, PLAYER_REF_ID, FN_ADD_SPELL, ability); }
        assert_eq!(call(&mut rpg, PLAYER_REF_ID, FN_HAS_MAGIC_EFFECT, effect), 1.0);
        assert_eq!(call(&mut rpg, PLAYER_REF_ID, FN_IS_SPELL_TARGET, ability), 1.0);
        assert_eq!(call(&mut rpg, PLAYER_REF_ID, FN_GET_ACTOR_VALUE, 0), 1.0);
        assert_eq!(active_condition_effects(&rpg, &esm).count(), 1);
        call(&mut rpg, npc, FN_REMOVE_SPELL, ability);
        for _ in 0..8 { rpg.step_active_effects(0.25, &esm); }
        assert!(rpg.can_breathe_underwater(&esm));
        for _ in 0..2 { call(&mut rpg, PLAYER_REF_ID, FN_CAST_IMMEDIATE_ON_SELF, timed); }
        assert_eq!(rpg.active_effects.len(), 1);
        let save = SaveData::from_runtime("test", "", [0.0; 3], 0.0, 0.0, false, 12.0, &rpg);
        let mut rpg = SaveData::from_json(&save.to_json()).unwrap().into_rpg_state(&esm);
        assert_eq!(call(&mut rpg, PLAYER_REF_ID, FN_IS_SPELL_TARGET, ability), 1.0);
        call(&mut rpg, PLAYER_REF_ID, FN_REMOVE_SPELL, ability);
        assert_eq!(call(&mut rpg, PLAYER_REF_ID, FN_IS_SPELL_TARGET, ability), 0.0);
        for _ in 0..3 { rpg.step_active_effects(0.25, &esm); }
        assert!(rpg.can_breathe_underwater(&esm));
        rpg.step_active_effects(0.25, &esm);
        assert_eq!(call(&mut rpg, PLAYER_REF_ID, FN_GET_ACTOR_VALUE, 0), 0.0);
        assert!(!rpg.can_breathe_underwater(&esm));
        for (op, id) in [(FN_DISPEL, effect), (FN_DISPEL_ALL_SPELLS, 0)] {
            call(&mut rpg, PLAYER_REF_ID, FN_ADD_SPELL, ability);
            call(&mut rpg, PLAYER_REF_ID, FN_CAST_IMMEDIATE_ON_SELF, timed);
            call(&mut rpg, PLAYER_REF_ID, op, id);
            assert!(!rpg.can_breathe_underwater(&esm));
        }
    }

    #[test]
    fn effect_conditions_distinguish_sources_targets_and_expiration() {
        use openbryo_formats::esm::{eval_condition, Condition};
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        rpg.active_effects.push(crate::layer3::ActiveEffect {
            source_form_id: 21,
            mgef_id: 22,
            remaining_secs: 2.0,
            duration_secs: 10.0,
            actor_value: 16,
            magnitude: 1.0,
            is_restore_over_time: true,
            is_detrimental: false,
            source_name: String::new(),
            effect_name: String::new(),
        });
        rpg.active_script_effects.push(crate::rpg::ActiveScriptEffect {
            target_ref_id: 31,
            target_base_id: 32,
            source_form_id: 51,
            mgef_id: 52,
            script_id: 53,
            duration_secs: 10.0,
            elapsed_secs: 1.0,
            started: true,
        });
        let mut report = ScriptExecReport::default();
        let mut check = |rpg: &mut RpgState, target, id, op, arg, expected| {
            let mut ctx = rpg.build_condition_context(target, None, false, None);
            let frame = std::sync::Arc::make_mut(&mut ctx.world).condition_frame_mut();
            frame.effects.extend(active_condition_effects(rpg, &esm));
            let cond = Condition {
                func_id: id,
                param1: arg,
                param2: 0,
                comp_val: expected,
                run_on: 2,
                reference: target,
                operator: 0,
            };
            assert_eq!(eval_condition(&cond, &ctx), Some(true));
            let expr = query(op, &[1, 0, b'r', 1, 0]);
            let sctx = ScriptContext { self_ref_id: target, ..Default::default() };
            assert_eq!(
                eval_rpn(&expr, &[arg], &esm, rpg, &sctx, &mut report, &mut 0),
                Some(f64::from(expected))
            );
        };
        check(&mut rpg, PLAYER_REF_ID, 214, FN_HAS_MAGIC_EFFECT, 22, 1.0);
        check(&mut rpg, PLAYER_REF_ID, 223, FN_IS_SPELL_TARGET, 22, 0.0);
        check(&mut rpg, 31, 214, FN_HAS_MAGIC_EFFECT, 22, 0.0);
        check(&mut rpg, 31, 223, FN_IS_SPELL_TARGET, 51, 1.0);
        check(&mut rpg, 31, 214, FN_HAS_MAGIC_EFFECT, 52, 1.0);
        rpg.active_effects[0].remaining_secs = 0.0;
        rpg.active_script_effects[0].elapsed_secs = 11.0;
        check(&mut rpg, PLAYER_REF_ID, 214, FN_HAS_MAGIC_EFFECT, 22, 0.0);
        check(&mut rpg, 31, 223, FN_IS_SPELL_TARGET, 51, 0.0);
    }

    #[test]
    fn activation_reference_literal_compares_the_action_ref() {
        let esm = empty_esm();
        let mut rpg = RpgState::default();
        let mut expr = vec![b'X'];
        expr.extend_from_slice(&FN_GET_ACTION_REF.to_le_bytes());
        expr.extend_from_slice(&[0, 0, b' ', b'Z', 2, 0, b' ', b'=', b'=']);
        for (activator, expected) in [(PLAYER_REF_ID, 1.0), (123, 0.0)] {
            let ctx = ScriptContext { action_ref_id: activator, ..Default::default() };
            assert_eq!(
                eval_rpn(
                    &expr,
                    &[123, PLAYER_REF_ID],
                    &esm,
                    &mut rpg,
                    &ctx,
                    &mut ScriptExecReport::default(),
                    &mut 1
                ),
                Some(expected)
            );
        }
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
                conditions: Vec::new(),
                form_id: 0x0010_4EAE,
                edid: "VMS16".into(),
                full_name: "Ghost Town Gunfight".into(),
                flags: 0,
                priority: 55,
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
    fn quest_stage_filters_before_scripts_and_consumes_each_result_once() {
        use openbryo_formats::esm::{Condition, QuestStageEntry, CTDA_GET_QUEST_VARIABLE};
        let mut esm = empty_esm();
        let id = 0x0123_4567;
        let cond = |value| Condition {
            operator: 0, comp_val: value, func_id: CTDA_GET_QUEST_VARIABLE,
            param1: id, param2: 1, run_on: 0, reference: 0,
        };
        let message = |reference| CompiledScript {
            bytecode: hex_bytes("5910 0500 0100 720100"), refs: vec![reference],
        };
        let button = |slot: u8| CompiledScript {
            bytecode: hex_bytes(&format!("1500 0b00 73{slot:02x}00 0600 20581f100000")),
            refs: Vec::new(),
        };
        let rows = vec![
            QuestStageEntry {
                result_scripts: vec![message(10), button(1)],
                ..Default::default()
            },
            QuestStageEntry {
                flags: 1, conditions: vec![cond(1.0)], log_entry: "pass".into(),
                result_scripts: vec![message(11)],
            },
            QuestStageEntry {
                flags: 2, conditions: vec![cond(2.0)], log_entry: "fail".into(),
                result_scripts: vec![message(12)],
            },
            QuestStageEntry {
                flags: 1, conditions: vec![cond(0.0)], log_entry: "zero".into(),
                result_scripts: vec![message(13)],
            },
            QuestStageEntry {
                result_scripts: vec![button(2), message(14)],
                ..Default::default()
            },
        ];
        esm.quests.insert(id, QuestRecord {
            conditions: Vec::new(),
            form_id: id, edid: "test".into(), full_name: String::new(), flags: 0,
            priority: 0, script_id: None, objectives: Vec::new(),
            stages: vec![QuestStage { index: 10, entries: rows }],
        });
        let ctx = ScriptContext { owner_id: id, self_ref_id: id, last_button_pressed: Some(2), ..Default::default() };
        for (value, expected, complete, failed, log) in [
            (Some(1.0), vec![10, 11, 14], true, false, "pass"),
            (Some(2.0), vec![10, 12, 14], false, true, "fail"),
            (Some(0.0), vec![10, 13, 14], true, false, "zero"),
            (None, vec![10, 14], false, false, ""),
        ] {
            let mut rpg = RpgState::default();
            if let Some(v) = value { rpg.script_locals.insert((id, 1), v); }
            let mut report = ScriptExecReport::default();
            apply_quest_stage(&esm, &mut rpg, &ctx, &mut report, id, 10);
            assert_eq!(report.queued_messages.iter().map(|m| m.0).collect::<Vec<_>>(), expected);
            assert!(report.consumed_button_press);
            assert_eq!(rpg.script_locals[&(id, 1)], 2.0);
            assert_eq!(rpg.script_locals[&(id, 2)], -1.0);
            assert_eq!(rpg.quests[0].completed, complete);
            assert_eq!(rpg.quests[0].objective, log);
            assert_eq!(rpg.failed_quests.contains(&id), failed);
            assert!(run_quest_stage(&esm, &mut rpg, id, 10).queued_messages.is_empty());
            assert_eq!(rpg.quests[0].objective, log);
        }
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
                conditions: Vec::new(),
                form_id: 0x0010_4EAE,
                edid: "VMS16".into(),
                full_name: "Ghost Town Gunfight".into(),
                flags: 0,
                priority: 55,
                script_id: None,
                stages: vec![QuestStage {
                    index: 100,
                    entries: vec![openbryo_formats::esm::QuestStageEntry {
                        log_entry: "Defended Goodsprings!".into(),
                        result_scripts: vec![CompiledScript {
                            bytecode: stage100_scda,
                            refs: vec![0x0010_4C22, 0x0010_4C68, 0x0016_ADDC],
                        }],
                        ..Default::default()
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

        assert_eq!(rep.queued_messages, vec![(0x0009_871A, ctx.self_ref_id)]);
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

    #[test]
    fn route_a_phase1_vcg_opcodes_controls_chargen_look_idle_bink_music_tag_skills_and_scrv() {
        let mut esm = empty_esm();
        esm.musics.insert(
            0x0011_0001,
            openbryo_formats::esm::MuscRecord {
                form_id: 0x0011_0001,
                edid: "MUSGoodsprings".into(),
                filename: "Data\\Music\\Special\\MUS_NewVegas_Intro.mp3".into(),
            },
        );
        esm.quests.insert(
            0x0010_4C1C,
            QuestRecord {
                conditions: Vec::new(),
                form_id: 0x0010_4C1C,
                edid: "VCG01".into(),
                full_name: "Ain't That a Kick in the Head".into(),
                flags: 0x01, // Start Game Enabled
                priority: 80,
                script_id: None,
                stages: Vec::new(),
                objectives: Vec::new(),
            },
        );

        let mut rpg = RpgState::new_game(&esm);
        let mut controls = PlayerControlFlags::default();

        // Build clean synthetic bytecode exercising:
        // 1. DisablePlayerControls 1 1 0 0 1 1 1 (movement/fighting/menu/activate locked; looking=0 FREE!)
        // 2. ApplyImageSpaceModifier ref[1] (0x0012_0001)
        // 3. PlayBink "FNVIntro.bik" 1
        // 4. PlayMusic ref[2] (0x0011_0001)
        // 5. ref[3].Look ref[4] (Doc looks at Player)
        // 6. ref[3].PlayIdle "LooseDocMitchellSit"
        // 7. GetPlayerName + ShowRaceMenu + ShowLoveTesterMenuParams 40 + SetTagSkills 3 1 + ShowTraitMenu + ShowRecipeMenu ref[5] + SexChange 1
        // 8. SetPlayerTagSkill Guns(34) 0, Speech(43) 1, Survival(44) 2
        // 9. Set local[1] to abs(-7)
        // 10. StartQuest ref[7] (index 7 AFTER SCRV placeholder at index 6!)
        let mut scda = Vec::new();
        let push_stmt = |buf: &mut Vec<u8>, op: u16, params: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(params.len() as u16).to_le_bytes());
            buf.extend_from_slice(params);
        };
        let push_int_arg = |p: &mut Vec<u8>, v: i32| {
            p.push(b'n');
            p.extend_from_slice(&v.to_le_bytes());
        };
        let push_ref_arg = |p: &mut Vec<u8>, idx: u16| {
            p.push(b'r');
            p.extend_from_slice(&idx.to_le_bytes());
        };
        let push_str_arg = |p: &mut Vec<u8>, s: &str| {
            p.extend_from_slice(&(s.len() as u16).to_le_bytes());
            p.extend_from_slice(s.as_bytes());
        };

        // 1. DisablePlayerControls 1 1 1 0 0 1 1 (movement/pipboy/fighting/activate/sneaking locked; POV & looking FREE!)
        let mut p = 7u16.to_le_bytes().to_vec();
        for v in [1, 1, 1, 0, 0, 1, 1] {
            push_int_arg(&mut p, v);
        }
        push_stmt(&mut scda, FN_DISABLE_PLAYER_CONTROLS, &p);

        // 2. ApplyImageSpaceModifier ref[1]
        let mut p = 1u16.to_le_bytes().to_vec();
        push_ref_arg(&mut p, 1);
        push_stmt(&mut scda, FN_APPLY_IMAGESPACE_MODIFIER, &p);

        // 3. PlayBink "FNVIntro.bik" 1
        let mut p = 2u16.to_le_bytes().to_vec();
        push_str_arg(&mut p, "FNVIntro.bik");
        push_int_arg(&mut p, 1);
        push_stmt(&mut scda, FN_PLAY_BINK, &p);

        // 4. PlayMusic ref[2]
        let mut p = 1u16.to_le_bytes().to_vec();
        push_ref_arg(&mut p, 2);
        push_stmt(&mut scda, FN_PLAY_MUSIC, &p);

        // 5. ref[3].Look ref[4]
        scda.extend_from_slice(&OP_REF.to_le_bytes());
        scda.extend_from_slice(&3u16.to_le_bytes());
        let mut p = 1u16.to_le_bytes().to_vec();
        push_ref_arg(&mut p, 4);
        push_stmt(&mut scda, FN_LOOK, &p);

        // 6. ref[3].PlayIdle "LooseDocMitchellSit"
        scda.extend_from_slice(&OP_REF.to_le_bytes());
        scda.extend_from_slice(&3u16.to_le_bytes());
        let mut p = 1u16.to_le_bytes().to_vec();
        push_str_arg(&mut p, "LooseDocMitchellSit");
        push_stmt(&mut scda, FN_PLAY_IDLE, &p);

        // 7. CharGen + Recipe + SexChange hooks
        push_stmt(&mut scda, FN_GET_PLAYER_NAME, &0u16.to_le_bytes());
        push_stmt(&mut scda, FN_SHOW_RACE_MENU, &0u16.to_le_bytes());
        let mut p = 1u16.to_le_bytes().to_vec();
        push_int_arg(&mut p, 40);
        push_stmt(&mut scda, FN_SHOW_LOVE_TESTER_MENU_PARAMS, &p);
        let mut p = 2u16.to_le_bytes().to_vec();
        push_int_arg(&mut p, 3);
        push_int_arg(&mut p, 1);
        push_stmt(&mut scda, FN_SET_TAG_SKILLS, &p);
        push_stmt(&mut scda, FN_SHOW_TRAIT_MENU, &0u16.to_le_bytes());
        let mut p = 1u16.to_le_bytes().to_vec();
        push_ref_arg(&mut p, 5);
        push_stmt(&mut scda, FN_SHOW_RECIPE_MENU, &p);
        let mut p = 1u16.to_le_bytes().to_vec();
        push_int_arg(&mut p, 1);
        push_stmt(&mut scda, FN_SEX_CHANGE, &p);

        // 8. SetPlayerTagSkill Guns(41) 0, Speech(43) 1, Survival(44) 2 (ActorValue arg is raw u16!)
        for (av, slot) in [(41u16, 0i32), (43u16, 1i32), (44u16, 2i32)] {
            let mut p = 2u16.to_le_bytes().to_vec();
            p.extend_from_slice(&av.to_le_bytes());
            push_int_arg(&mut p, slot);
            push_stmt(&mut scda, FN_SET_PLAYER_TAG_SKILL, &p);
        }

        // 9. Set local[1] to abs(-7)
        let mut abs_params = 1u16.to_le_bytes().to_vec();
        abs_params.push(b'z');
        abs_params.extend_from_slice(&(-7.0f64).to_le_bytes());
        let mut expr = vec![b' ', b'X'];
        expr.extend_from_slice(&FN_ABS.to_le_bytes());
        expr.extend_from_slice(&(abs_params.len() as u16).to_le_bytes());
        expr.extend_from_slice(&abs_params);
        let mut set_payload = vec![b's'];
        set_payload.extend_from_slice(&1u16.to_le_bytes());
        set_payload.extend_from_slice(&(expr.len() as u16).to_le_bytes());
        set_payload.extend_from_slice(&expr);
        push_stmt(&mut scda, OP_SET, &set_payload);

        // 10. StartQuest ref[7] (index 6 is an SCRV sentinel — verifies SCRO alignment!)
        let mut p = 1u16.to_le_bytes().to_vec();
        push_ref_arg(&mut p, 7);
        push_stmt(&mut scda, FN_START_QUEST, &p);

        let refs = vec![
            0x0012_0001,                                // ref 1: IMAD
            0x0011_0001,                                // ref 2: MUSC
            0x0010_4C0F,                                // ref 3: DocMitchellREF
            PLAYER_REF_ID,                              // ref 4: Player
            0x0015_0001,                                // ref 5: Recipe FLST
            openbryo_formats::esm::SCRV_REF_TAG | 0x03, // ref 6: SCRV local ref var #3
            0x0010_4C1C,                                // ref 7: VCG01 QUST
        ];

        let ctx = ScriptContext {
            owner_id: 0x0010_4C1C,
            ..Default::default()
        };
        let rep = ScriptVm::execute(&scda, &refs, &esm, &mut rpg, &ctx);

        for patch in &rep.control_patches {
            if patch.disable {
                controls.apply_disable(&patch.flags);
            } else {
                controls.apply_enable(&patch.flags);
            }
        }
        assert!(controls.movement_disabled);
        assert!(controls.pipboy_disabled);
        assert!(controls.fighting_disabled);
        assert!(!controls.pov_disabled);
        assert!(!controls.looking_disabled, "looking must remain enabled during wake-up!");
        assert!(controls.activate_disabled);
        assert!(controls.sneaking_disabled);

        assert_eq!(rep.imod_events.len(), 1);
        assert_eq!(rep.play_binks.len(), 1);
        assert_eq!(rep.play_binks[0].filename, "FNVIntro.bik");
        assert_eq!(rep.music_requests.len(), 1);
        assert_eq!(rep.music_requests[0].0, 0x0011_0001);
        assert_eq!(rep.look_commands.len(), 1);
        assert_eq!(rep.look_commands[0].actor_ref_id, 0x0010_4C0F);
        assert_eq!(rep.look_commands[0].target_ref_id, Some(PLAYER_REF_ID));
        assert_eq!(rep.play_idles, vec![(0x0010_4C0F, "LooseDocMitchellSit".to_string())]);
        assert_eq!(rep.chargen_hooks.len(), 5);
        assert_eq!(rep.open_recipe_menus, vec![0x0015_0001]);
        assert!(rpg.player_is_female);
        assert_eq!(
            rpg.tag_skill_slots,
            [Some(Skill::Guns), Some(Skill::Speech), Some(Skill::Survival)]
        );
        assert_eq!(rpg.script_locals.get(&(0x0010_4C1C, 1)), Some(&7.0));
        assert!(
            rpg.quests.iter().any(|q| q.quest_id == 0x0010_4C1C && !q.completed),
            "SCRV entry at ref[6] must not shift SCRO ref[7] (VCG01)"
        );
    }

    #[test]
    fn phase2_opcodes_and_coverage_audit() {
        let mut esm = empty_esm();
        esm.quests.insert(
            0x0010_5000,
            QuestRecord {
                conditions: Vec::new(),
                form_id: 0x0010_5000,
                edid: "TestQuestP2".into(),
                full_name: "Phase 2 Quest".into(),
                flags: 1,
                priority: 50,
                script_id: None,
                stages: Vec::new(),
                objectives: vec![
                    openbryo_formats::esm::QuestObjective {
                        index: 10,
                        text: "Obj 10".into(),
                        target_refs: Vec::new(),
                        target_conditions: Vec::new(),
                    },
                    openbryo_formats::esm::QuestObjective {
                        index: 20,
                        text: "Obj 20".into(),
                        target_refs: Vec::new(),
                        target_conditions: Vec::new(),
                    },
                ],
            },
        );
        esm.persistent_positions
            .insert(0x0010_5001, [120.0, 240.0, 36.0]);

        let push_stmt = |buf: &mut Vec<u8>, op: u16, args: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(args.len() as u16).to_le_bytes());
            buf.extend_from_slice(args);
        };
        let mut bc = Vec::new();
        // 1. ShowMap ref#2 (0x0010_5001)
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&2u16.to_le_bytes());
        push_stmt(&mut bc, FN_SHOW_MAP, &a);

        // 2. EnableFastTravel 0
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'n');
        a.extend_from_slice(&0i32.to_le_bytes());
        push_stmt(&mut bc, FN_ENABLE_FAST_TRAVEL, &a);

        // 3. CompleteAllObjectives ref#1 (0x0010_5000)
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&1u16.to_le_bytes());
        push_stmt(&mut bc, FN_COMPLETE_ALL_OBJECTIVES, &a);

        // 4. SetPCEnemyOfFaction ref#3 (0x0010_5002), 1
        let mut a = Vec::new();
        a.extend_from_slice(&2u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&3u16.to_le_bytes());
        a.push(b'n');
        a.extend_from_slice(&1i32.to_le_bytes());
        push_stmt(&mut bc, FN_SET_PC_ENEMY_OF_FACTION, &a);

        // 5. OpenTeammateContainer 1
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'n');
        a.extend_from_slice(&1i32.to_le_bytes());
        push_stmt(&mut bc, FN_OPEN_TEAMMATE_CONTAINER, &a);

        // 6. SetBroadcastState 1
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'n');
        a.extend_from_slice(&1i32.to_le_bytes());
        push_stmt(&mut bc, FN_SET_BROADCAST_STATE, &a);

        // 7. MoveToMarkerWithFade ref#2 (0x0010_5001)
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&2u16.to_le_bytes());
        push_stmt(&mut bc, FN_MOVE_TO_MARKER_WITH_FADE, &a);

        // 8. ShowCaravanMenu ref#3
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&3u16.to_le_bytes());
        push_stmt(&mut bc, FN_SHOW_CARAVAN_MENU, &a);

        // 9. AddSpecialPoints 2
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'n');
        a.extend_from_slice(&2i32.to_le_bytes());
        push_stmt(&mut bc, FN_ADD_SPECIAL_POINTS, &a);

        // 10. EnterTrigger ref#2
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&2u16.to_le_bytes());
        push_stmt(&mut bc, FN_ENTER_TRIGGER, &a);

        // 11. SetSecuritronExpression ref#2 "Victor" "Happy"
        let mut a = Vec::new();
        a.extend_from_slice(&3u16.to_le_bytes());
        a.push(b'r');
        a.extend_from_slice(&2u16.to_le_bytes());
        let s = b"Victor";
        a.extend_from_slice(&(s.len() as u16).to_le_bytes());
        a.extend_from_slice(s);
        let m = b"Happy";
        a.extend_from_slice(&(m.len() as u16).to_le_bytes());
        a.extend_from_slice(m);
        push_stmt(&mut bc, FN_SET_SECURITRON_EXPRESSION, &a);

        // 12. ShowWarning "TestWarn"
        let mut a = Vec::new();
        a.extend_from_slice(&1u16.to_le_bytes());
        let w = b"TestWarn";
        a.extend_from_slice(&(w.len() as u16).to_le_bytes());
        a.extend_from_slice(w);
        push_stmt(&mut bc, FN_SHOW_WARNING, &a);

        esm.scripts.insert(
            0x0010_5099,
            ScriptRecord {
                form_id: 0x0010_5099,
                edid: "Phase2AuditScript".into(),
                script_type: 0,
                ref_count: 3,
                compiled_size: bc.len() as u32,
                var_count: 0,
                bytecode: bc.clone(),
                refs: vec![0x0010_5000, 0x0010_5001, 0x0010_5002],
                vars: Vec::new(),
            },
        );

        let mut rpg = RpgState::new_game(&esm);
        // GECK `CompleteAllObjectives` only completes currently displayed objectives.
        rpg.displayed_objectives.insert((0x0010_5000, 10));
        rpg.displayed_objectives.insert((0x0010_5000, 20));
        let ctx = ScriptContext {
            owner_id: 0x0010_5000,
            self_ref_id: 0x0010_5010,
            ..ScriptContext::default()
        };
        let rep = ScriptVm::execute(
            &bc,
            &[0x0010_5000, 0x0010_5001, 0x0010_5002],
            &esm,
            &mut rpg,
            &ctx,
        );
        assert!(rep.unknown_opcodes.is_empty(), "unknown={:?}", rep.unknown_opcodes);
        assert!(rpg.shown_map_markers.contains(&0x0010_5001));
        assert!(!rpg.fast_travel_enabled);
        assert!(rpg.completed_objectives.contains(&(0x0010_5000, 10)));
        assert!(rpg.completed_objectives.contains(&(0x0010_5000, 20)));
        assert!(rpg.pc_enemy_factions.contains(&0x0010_5002));
        assert_eq!(rep.open_teammate_container, Some(0x0010_5010));
        assert_eq!(rpg.broadcast_states.get(&0x0010_5010), Some(&true));
        assert_eq!(rep.fade_move_refs.len(), 1);
        assert!(rep.open_caravan_menu.is_some());
        assert_eq!(rep.enter_triggers, vec![(0x0010_5010, 0x0010_5001)]);
        assert_eq!(
            rep.securitron_expressions,
            vec![(0x0010_5001, "Victor".to_string(), "Happy".to_string())]
        );
        assert_eq!(rep.warning_messages, vec!["TestWarn".to_string()]);

        let audit = audit_esm_scda_coverage(&esm);
        assert_eq!(audit.total_blobs, 1);
        assert_eq!(audit.stmt_total_calls, 12);
        assert_eq!(audit.stmt_covered_calls, 12);
        assert!((audit.stmt_coverage_pct - 100.0).abs() < 1e-6);
        assert!(audit.top_missing.is_empty());
    }

    #[test]
    fn stage1_promoted_opcodes_real_side_effects() {
        let mut esm = empty_esm();
        esm.messages.insert(
            0x0010_7001,
            openbryo_formats::esm::MessageRecord {
                form_id: 0x0010_7001,
                edid: "RenamedActorMsg".into(),
                title: "Masked Stranger".into(),
                desc: "Renamed".into(),
                flags: 0,
                display_time: 0,
                icon_id: None,
                buttons: Vec::new(),
                button_conditions: Vec::new(),
            },
        );
        let mut rpg = RpgState::default();
        rpg.add_item(&esm, 0x0000_433F, 1);
        rpg.equipped_weapon = Some(0x0000_433F);
        rpg.set_item_condition(0x0000_433F, 40.0);
        rpg.limb_conditions[0] = 0.0; // Head crippled

        let mut bc = Vec::new();
        let push_call = |buf: &mut Vec<u8>, op: u16, payload: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
            buf.extend_from_slice(payload);
        };
        let push_set_from = |buf: &mut Vec<u8>, var_idx: u16, op: u16, params: &[u8]| {
            let mut expr = Vec::new();
            expr.push(b' ');
            expr.push(b'X');
            expr.extend_from_slice(&op.to_le_bytes());
            expr.extend_from_slice(&(params.len() as u16).to_le_bytes());
            expr.extend_from_slice(params);
            let mut pl = Vec::new();
            pl.push(b'f');
            pl.extend_from_slice(&var_idx.to_le_bytes());
            pl.extend_from_slice(&(expr.len() as u16).to_le_bytes());
            pl.extend_from_slice(&expr);
            push_call(buf, OP_SET, &pl);
        };

        // SetAngle Z 60, Rotate Z 30 (dt=1 -> 90), SetScale 1.5, GetScale, GetAngle Z
        let mut p_ang = vec![2, 0, b'Z', b'z'];
        p_ang.extend_from_slice(&60.0f64.to_le_bytes());
        push_call(&mut bc, FN_SET_ANGLE, &p_ang);
        let mut p_rot = vec![2, 0, b'Z', b'z'];
        p_rot.extend_from_slice(&30.0f64.to_le_bytes());
        push_call(&mut bc, FN_ROTATE, &p_rot);
        let mut p_sc = vec![1, 0, b'z'];
        p_sc.extend_from_slice(&1.5f64.to_le_bytes());
        push_call(&mut bc, FN_SET_SCALE, &p_sc);
        push_set_from(&mut bc, 1, FN_GET_SCALE, &[0, 0]);
        push_set_from(&mut bc, 2, FN_GET_ANGLE, &[1, 0, b'Z']);

        // PushActorAway ref1 10 -> GetKnockedState == 1
        let mut p_push = vec![2, 0, b'r', 1, 0, b'n'];
        p_push.extend_from_slice(&10i32.to_le_bytes());
        push_call(&mut bc, FN_PUSH_ACTOR_AWAY, &p_push);
        push_set_from(&mut bc, 3, FN_GET_KNOCKED_STATE, &[0, 0]);

        // PlayGroup 26 -> IsAnimPlaying == 1, GetAnimAction == 2; PickIdle -> IsIdlePlaying == 1; SkipAnim -> 0
        let mut p_pg = vec![1, 0];
        p_pg.extend_from_slice(&26u16.to_le_bytes());
        push_call(&mut bc, FN_PLAY_GROUP, &p_pg);
        push_set_from(&mut bc, 4, FN_IS_ANIM_PLAYING, &[0, 0]);
        push_set_from(&mut bc, 5, FN_GET_ANIM_ACTION, &[0, 0]);
        push_call(&mut bc, FN_PICK_IDLE, &[0, 0]);
        push_set_from(&mut bc, 6, FN_IS_IDLE_PLAYING, &[0, 0]);
        push_call(&mut bc, FN_SKIP_ANIM, &[0, 0]);
        push_set_from(&mut bc, 7, FN_IS_ANIM_PLAYING, &[0, 0]);

        // SetActorFullName, SetActorAlpha, SetCombatStyle, SetDisposition, SetForceSneak, AttachAshPile
        push_call(&mut bc, FN_SET_ACTOR_FULL_NAME, &[1, 0, b'r', 2, 0]);
        let mut p_al = vec![1, 0, b'z'];
        p_al.extend_from_slice(&0.35f64.to_le_bytes());
        push_call(&mut bc, FN_SET_ACTOR_ALPHA, &p_al);
        push_call(&mut bc, FN_SET_COMBAT_STYLE, &[1, 0, b'r', 3, 0]);
        let mut p_disp = vec![1, 0, b'n'];
        p_disp.extend_from_slice(&88i32.to_le_bytes());
        push_call(&mut bc, FN_SET_DISPOSITION, &p_disp);
        let mut p_fs = vec![1, 0, b'n'];
        p_fs.extend_from_slice(&1i32.to_le_bytes());
        push_call(&mut bc, FN_SET_FORCE_SNEAK, &p_fs);
        let mut p_ash = vec![1, 0, b'n'];
        p_ash.extend_from_slice(&1i32.to_le_bytes());
        push_call(&mut bc, FN_ATTACH_ASH_PILE, &p_ash);

        // Ownership, Autosave, PipBoyRadio, CreateDetectionEvent, EnableNavmesh, DetonatePlacedExplosives
        push_call(&mut bc, FN_CLEAR_OWNERSHIP, &[0, 0]);
        push_call(&mut bc, FN_AUTOSAVE, &[0, 0]);
        let mut p_rad = vec![1, 0];
        p_rad.extend_from_slice(&1u16.to_le_bytes());
        p_rad.push(b'1');
        push_call(&mut bc, FN_PIPBOY_RADIO, &p_rad);
        let mut p_det = vec![2, 0, b'r', 1, 0, b'n'];
        p_det.extend_from_slice(&90i32.to_le_bytes());
        push_call(&mut bc, FN_CREATE_DETECTION_EVENT, &p_det);
        let mut p_nav = vec![2, 0];
        p_nav.extend_from_slice(&5u16.to_le_bytes());
        p_nav.extend_from_slice(b"BE880");
        p_nav.push(b'n');
        p_nav.extend_from_slice(&0i32.to_le_bytes());
        push_call(&mut bc, FN_ENABLE_NAVMESH, &p_nav);
        push_call(&mut bc, FN_DETONATE_PLACED_EXPLOSIVES, &[0, 0]);

        let actor_ref = 0x0010_8801;
        let ctx = ScriptContext {
            owner_id: 0x0010_9900,
            self_ref_id: actor_ref,
            seconds_passed: 1.0,
            ..ScriptContext::default()
        };
        let rep = ScriptVm::execute(
            &bc,
            &[actor_ref, 0x0010_7001, 0x0002_A110],
            &esm,
            &mut rpg,
            &ctx,
        );
        assert!(rep.unknown_opcodes.is_empty());
        assert!((rpg.script_locals[&(0x0010_9900, 1)] - 1.5).abs() < 1e-3);
        assert!((rpg.script_locals[&(0x0010_9900, 2)] - 90.0).abs() < 1e-2);
        assert!((rpg.script_locals[&(0x0010_9900, 3)] - 1.0).abs() < 1e-3);
        assert!((rpg.script_locals[&(0x0010_9900, 4)] - 1.0).abs() < 1e-3);
        assert!((rpg.script_locals[&(0x0010_9900, 5)] - 2.0).abs() < 1e-3);
        assert!((rpg.script_locals[&(0x0010_9900, 6)] - 1.0).abs() < 1e-3);
        assert!(rpg.script_locals[&(0x0010_9900, 7)].abs() < 1e-3);
        assert_eq!(
            rpg.actor_full_names.get(&actor_ref).map(String::as_str),
            Some("Masked Stranger")
        );
        assert!((rpg.actor_alphas[&actor_ref] - 0.35).abs() < 1e-3);
        assert_eq!(rpg.actor_combat_styles.get(&actor_ref), Some(&0x0002_A110));
        assert_eq!(rpg.actor_dispositions.get(&actor_ref), Some(&88));
        assert_eq!(rpg.actor_force_sneak.get(&actor_ref), Some(&true));
        assert_eq!(rpg.ash_piles.get(&actor_ref), Some(&1));
        assert_eq!(rpg.ref_ownership_overrides.get(&actor_ref), Some(&None));
        assert!(rep.request_autosave);
        assert!(matches!(rep.pipboy_radio_cmd, Some(PipBoyRadioCommand::Tune { .. })));
        assert_eq!(rpg.active_noise_events.len(), 2); // CreateDetectionEvent + DetonatePlacedExplosives
        assert!(rpg.disabled_navmeshes.contains(&0x000B_E880));
        assert_eq!(rep.detonate_placed_explosives, vec![actor_ref]);

        // Verify player GetWeaponHealthPerc (40.0 out of 100.0) and IsLimbGone(1=Head):
        // Crippled-but-intact head must return 0.0 (preserving Three-Card Bounty intact-head checks),
        // while a truly dismembered head in `dismembered_actors` returns 1.0!
        let mut p_bc = Vec::new();
        push_set_from(&mut p_bc, 10, FN_GET_WEAPON_HEALTH_PERC, &[0, 0]);
        let mut lp = vec![1, 0, b'n'];
        lp.extend_from_slice(&1i32.to_le_bytes());
        push_set_from(&mut p_bc, 11, FN_IS_LIMB_GONE, &lp);
        let p_ctx = ScriptContext {
            owner_id: 0x0010_9901,
            self_ref_id: PLAYER_REF_ID,
            ..ScriptContext::default()
        };
        let _ = ScriptVm::execute(&p_bc, &[], &esm, &mut rpg, &p_ctx);
        assert!((rpg.script_locals[&(0x0010_9901, 10)] - 40.0).abs() < 1e-2);
        assert!(rpg.script_locals[&(0x0010_9901, 11)].abs() < 1e-3);
        rpg.dismembered_actors
            .insert(PLAYER_REF_ID, openbryo_formats::esm::LIMB_MASK_HEAD);
        let _ = ScriptVm::execute(&p_bc, &[], &esm, &mut rpg, &p_ctx);
        assert!((rpg.script_locals[&(0x0010_9901, 11)] - 1.0).abs() < 1e-3);
        // Unarmed player must return 100.0 so `GetWeaponHealthPerc < 25` does not false-trigger.
        rpg.equipped_weapon = None;
        let _ = ScriptVm::execute(&p_bc, &[], &esm, &mut rpg, &p_ctx);
        assert!((rpg.script_locals[&(0x0010_9901, 10)] - 100.0).abs() < 1e-2);
    }

    #[test]
    fn stage4_promoted_opcodes_and_casino_winnings_level() {
        let mut esm = empty_esm();
        let push_stmt = |buf: &mut Vec<u8>, op: u16, args: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(args.len() as u16).to_le_bytes());
            buf.extend_from_slice(args);
        };
        let push_set_from = |buf: &mut Vec<u8>, var_idx: u16, op: u16, params: &[u8]| {
            let mut expr = Vec::new();
            expr.push(b' ');
            expr.push(b'X');
            expr.extend_from_slice(&op.to_le_bytes());
            expr.extend_from_slice(&(params.len() as u16).to_le_bytes());
            expr.extend_from_slice(params);
            let mut pl = Vec::new();
            pl.push(b'f');
            pl.extend_from_slice(&var_idx.to_le_bytes());
            pl.extend_from_slice(&(expr.len() as u16).to_le_bytes());
            pl.extend_from_slice(&expr);
            push_stmt(buf, OP_SET, &pl);
        };
        esm.casinos.insert(
            0x0014_4C41,
            openbryo_formats::esm::CsnoRecord {
                form_id: 0x0014_4C41,
                edid: "VikkiVanceCasinoData".into(),
                full_name: "Vikki & Vance".into(),
                decks_shuffle_percent: 0.25,
                blackjack_payout_ratio: 1.5,
                slot_reel_stops: [2; 7],
                number_of_decks: 2,
                max_winnings: 1000,
                chip_form_id: None,
                winnings_quest_id: None,
                flags: 0,
            },
        );
        let mut rpg = RpgState::new_game(&esm);
        let actor_ref = 0x0010_4C79u32;
        let refs = vec![0x0014_4C41u32, 0x000A_0001u32, 0x000B_0002u32, actor_ref];

        let ref_arg = |idx1: u16| -> Vec<u8> {
            let mut v = vec![1, 0, b'r'];
            v.extend_from_slice(&idx1.to_le_bytes());
            v
        };
        let push_stmt = |buf: &mut Vec<u8>, op: u16, args: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(args.len() as u16).to_le_bytes());
            buf.extend_from_slice(args);
        };
        let mut bc = Vec::new();
        // SetImageSpace(ref 2 = 0x000A0001)
        push_stmt(&mut bc, FN_SET_IMAGE_SPACE, &ref_arg(2));
        // PlayMagicShaderVisuals(ref 3 = 0x000B0002)
        push_stmt(&mut bc, FN_PLAY_MAGIC_SHADER_VISUALS, &ref_arg(3));
        // StopMagicShaderVisuals(ref 3)
        push_stmt(&mut bc, FN_STOP_MAGIC_SHADER_VISUALS, &ref_arg(3));
        // TriggerHitShader()
        push_stmt(&mut bc, FN_TRIGGER_HIT_SHADER, &[0, 0]);
        // SetVATSTarget(ref 4 = actor_ref)
        push_stmt(&mut bc, FN_SET_VATS_TARGET, &ref_arg(4));
        // ExitGame()
        push_stmt(&mut bc, FN_EXIT_GAME, &[0, 0]);

        let ctx = ScriptContext {
            owner_id: 0x0010_9910,
            self_ref_id: actor_ref,
            ..ScriptContext::default()
        };
        let rep = ScriptVm::execute(&bc, &refs, &esm, &mut rpg, &ctx);
        assert!(rep.unknown_opcodes.is_empty());
        assert_eq!(rep.set_image_space, Some(0x000A_0001));
        assert_eq!(rpg.active_image_space, Some(0x000A_0001));
        assert_eq!(rep.magic_shader_events.len(), 2);
        assert_eq!(rep.magic_shader_events[0].2, true);
        assert_eq!(rep.magic_shader_events[1].2, false);
        assert_eq!(rep.trigger_hit_shaders.len(), 1);
        assert_eq!(rep.set_vats_target, Some(actor_ref));
        assert_eq!(rpg.pending_vats_target, Some(actor_ref));
        assert!(rep.request_exit_game);

        // GetCasinoWinningsLevel transitions 0 -> 4
        rpg.casino_standings.insert(
            0x0014_4C41,
            crate::minigames::CasinoStanding {
                chips: 500,
                net_winnings: 1000,
                highest_comp_tier: 4,
                banned: true,
            },
        );
        let mut q_bc = Vec::new();
        push_set_from(&mut q_bc, 1, FN_GET_CASINO_WINNINGS_LEVEL, &ref_arg(1));
        let _ = ScriptVm::execute(&q_bc, &refs, &esm, &mut rpg, &ctx);
        assert!((rpg.script_locals[&(0x0010_9910, 1)] - 4.0).abs() < 1e-3);
    }

    #[test]
    fn position_world_and_position_cell_record_target_id() {
        let esm = empty_esm();
        let mut rpg = RpgState::new_game(&esm);
        let refs = vec![0x0013_B308u32, 0x0010_6185u32];
        let push_stmt = |buf: &mut Vec<u8>, op: u16, args: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(args.len() as u16).to_le_bytes());
            buf.extend_from_slice(args);
        };
        let mut bc = Vec::new();
        let mut a = Vec::new();
        a.extend_from_slice(&5u16.to_le_bytes());
        for v in [1004i32, 5120, 1024, 90] {
            a.push(b'n');
            a.extend_from_slice(&v.to_le_bytes());
        }
        a.push(b'r');
        a.extend_from_slice(&1u16.to_le_bytes());
        push_stmt(&mut bc, FN_POSITION_WORLD, &a);

        let mut b = Vec::new();
        b.extend_from_slice(&5u16.to_le_bytes());
        for v in [100i32, 200, 300, 180] {
            b.push(b'n');
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.push(b'r');
        b.extend_from_slice(&2u16.to_le_bytes());
        push_stmt(&mut bc, FN_POSITION_CELL, &b);

        let ctx = ScriptContext {
            self_ref_id: PLAYER_REF_ID,
            ..ScriptContext::default()
        };
        let rep = ScriptVm::execute(&bc, &refs, &esm, &mut rpg, &ctx);
        assert_eq!(rep.positioned_refs.len(), 2);
        assert_eq!(rep.positioned_refs[0].3, Some(0x0013_B308));
        assert!(rep.positioned_refs[0].4);
        assert_eq!(rep.positioned_refs[1].3, Some(0x0010_6185));
        assert!(!rep.positioned_refs[1].4);
    }

    #[test]
    fn m6_geck_semantic_fixes() {
        use openbryo_formats::esm::{
            eval_condition_with_esm, Condition, ConditionContext, GlobalRecord, ReputationRecord,
            CTDA_GET_DEAD, CTDA_GET_GLOBAL_VALUE, CTDA_GET_REPUTATION_THRESHOLD,
        };
        let mut esm = empty_esm();
        esm.reputations.insert(
            0x000F_43DD,
            ReputationRecord {
                form_id: 0x000F_43DD,
                edid: "RepNVGoodsprings".into(),
                full_name: "Goodsprings".into(),
                icon: String::new(),
                positive_threshold: 20.0,
                negative_threshold: 20.0,
            },
        );
        esm.globals.insert(
            0x0000_003A,
            GlobalRecord {
                form_id: 0x0000_003A,
                edid: "TimeScale".into(),
                value_type: b'f',
                value: 30.0,
            },
        );
        esm.globals.insert(
            0x0000_003B,
            GlobalRecord {
                form_id: 0x0000_003B,
                edid: "ThreshGlob".into(),
                value_type: b'f',
                value: 30.0,
            },
        );
        let mut rpg = RpgState::new_game(&esm);
        rpg.reputations.insert(0x000F_43DD, (18.0, 0.0)); // 90% fame -> Idolized (Good axis 6)
        rpg.dead_actors.insert(0x0010_0001);
        rpg.dead_ref_bases.insert(0x0010_0001, 0x0010_B001);
        rpg.dead_actors.insert(0x0010_0002);
        rpg.dead_ref_bases.insert(0x0010_0002, 0x0010_B001);
        assert_eq!(rpg.dead_count_for_base(&esm, 0x0010_B001), 2);

        // CTDA run_on == 2 `reference`, `USE_GLOBAL` (0x04), and ESM default global fallback
        let ctx = rpg.build_condition_context_for_actor(&esm, 0x0010_C001, None, false, None);
        let c_dead_other = Condition {
            operator: 0,
            comp_val: 1.0,
            func_id: CTDA_GET_DEAD,
            param1: 0,
            param2: 0,
            run_on: 2,
            reference: 0x0010_0001,
        };
        let c_alive_other = Condition {
            reference: 0x0010_9999,
            ..c_dead_other
        };
        assert_eq!(eval_condition_with_esm(&c_dead_other, &ctx, &esm), Some(true));
        assert_eq!(eval_condition_with_esm(&c_alive_other, &ctx, &esm), Some(false));
        let c_glob = Condition {
            operator: 0x04, // == with USE_GLOBAL
            comp_val: f32::from_bits(0x0000_003B),
            func_id: CTDA_GET_GLOBAL_VALUE,
            param1: 0x0000_003A,
            param2: 0,
            run_on: 0,
            reference: 0,
        };
        assert_eq!(eval_condition_with_esm(&c_glob, &ctx, &esm), Some(true));
        let c_rep_good = Condition {
            operator: 0,
            comp_val: 6.0,
            func_id: CTDA_GET_REPUTATION_THRESHOLD,
            param1: 0x000F_43DD,
            param2: 1, // Good axis
            run_on: 0,
            reference: 0,
        };
        let c_rep_bad = Condition { param2: 2, comp_val: 0.0, ..c_rep_good };
        assert_eq!(eval_condition_with_esm(&c_rep_good, &ctx, &esm), Some(true));
        assert_eq!(eval_condition_with_esm(&c_rep_bad, &ctx, &esm), Some(true));

        // PlayerControlFlags partial EnablePlayerControls defaults trailing omitted flags to 1
        let mut pcf = PlayerControlFlags::default();
        pcf.apply_disable(&[]);
        assert!(pcf.movement_disabled && pcf.activate_disabled && !pcf.looking_disabled);
        pcf.apply_enable(&[1, 1, 1, 1]);
        assert!(!pcf.any_disabled());

        // Neutral reputation returns 1 on all 3 axes
        let ctx_neu = ConditionContext::default();
        for axis in 0..=2 {
            let cn = Condition {
                operator: 0,
                comp_val: 1.0,
                func_id: CTDA_GET_REPUTATION_THRESHOLD,
                param1: 0x000F_43DD,
                param2: axis,
                run_on: 0,
                reference: 0,
            };
            assert_eq!(eval_condition_with_esm(&cn, &ctx_neu, &esm), Some(true));
        }

        // RemoveFromAllFactions preserves 0xFFxx synthetic flags; SetOpenState uses 1/3; Lock 0 works;
        // `b's'` truncates integer division while `b'f'` preserves float; scientific notation parses;
        // remote-var 6-byte call arg `r s` parses without splitting; GetReputation 0=infamy, 1=fame.
        let npc_ref = 0x0010_7777;
        rpg.script_locals.insert((npc_ref, 0xFF17), 1.0); // teammate
        rpg.script_locals.insert(
            (npc_ref, openbryo_formats::esm::faction_local_slot(0x000A_0001)),
            1.0,
        );
        rpg.script_locals.insert((0x0010_A000, 5), 42.0); // remote quest var
        let mut bc = Vec::new();
        let emit = |buf: &mut Vec<u8>, op: u16, payload: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
            buf.extend_from_slice(payload);
        };
        emit(&mut bc, FN_REMOVE_FROM_ALL_FACTIONS, &[0, 0]);
        emit(&mut bc, FN_SET_OPEN_STATE, &[1, 0, b'n', 1, 0, 0, 0]);
        emit(&mut bc, FN_LOCK, &[1, 0, b'n', 0, 0, 0, 0]);
        // set short[1] to 3 2 /  -> 1.0
        let mut ps = vec![b's', 1, 0];
        let es = b" 3 2 /";
        ps.extend_from_slice(&(es.len() as u16).to_le_bytes());
        ps.extend_from_slice(es);
        emit(&mut bc, OP_SET, &ps);
        // set float[2] to 3 2 / -> 1.5
        let mut pf = vec![b'f', 2, 0];
        pf.extend_from_slice(&(es.len() as u16).to_le_bytes());
        pf.extend_from_slice(es);
        emit(&mut bc, OP_SET, &pf);
        // set float[3] to 1.5e-2 -> 0.015
        let mut pe = vec![b'f', 3, 0];
        let ee = b" 1.5e-2";
        pe.extend_from_slice(&(ee.len() as u16).to_le_bytes());
        pe.extend_from_slice(ee);
        emit(&mut bc, OP_SET, &pe);
        // Player.AddItem Caps001 remote_quest.var[5] (6-byte r+s arg)
        bc.extend_from_slice(&OP_REF.to_le_bytes());
        bc.extend_from_slice(&1u16.to_le_bytes());
        emit(&mut bc, FN_ADD_ITEM, &[2, 0, b'r', 2, 0, b'r', 3, 0, b's', 5, 0]);
        // GetReputation 1 (fame=18)
        let mut pr = vec![b'f', 4, 0];
        let er: &[u8] = &[b' ', b'X', 0x3D, 0x12, 10, 0, 2, 0, b'r', 4, 0, b'n', 1, 0, 0, 0];
        pr.extend_from_slice(&(er.len() as u16).to_le_bytes());
        pr.extend_from_slice(er);
        emit(&mut bc, OP_SET, &pr);

        let sctx = ScriptContext {
            owner_id: npc_ref,
            self_ref_id: npc_ref,
            ..ScriptContext::default()
        };
        let _ = ScriptVm::execute(
            &bc,
            &[PLAYER_REF_ID, CAPS_FORM_ID, 0x0010_A000, 0x000F_43DD],
            &esm,
            &mut rpg,
            &sctx,
        );
        assert_eq!(rpg.script_locals.get(&(npc_ref, 0xFF17)), Some(&1.0));
        assert_eq!(rpg.script_locals.get(&(npc_ref, 0xFF01)), Some(&1.0));
        assert_eq!(rpg.script_locals.get(&(npc_ref, 0xFF04)), Some(&1.0));
        assert_eq!(rpg.script_locals.get(&(npc_ref, 1)), Some(&1.0));
        assert!((rpg.script_locals[&(npc_ref, 2)] - 1.5).abs() < 1e-5);
        assert!((rpg.script_locals[&(npc_ref, 3)] - 0.015).abs() < 1e-5);
        assert_eq!(rpg.caps, 42);
        assert!((rpg.script_locals[&(npc_ref, 4)] - 18.0).abs() < 1e-5);

        // StopQuest / CompleteQuest / FailQuest independence
        let mut qbc = Vec::new();
        emit(&mut qbc, FN_START_QUEST, &[1, 0, b'r', 1, 0]);
        emit(&mut qbc, FN_COMPLETE_QUEST, &[1, 0, b'r', 1, 0]);
        let _ = ScriptVm::execute(&qbc, &[0x0010_B001], &esm, &mut rpg, &sctx);
        assert!(!rpg.stopped_quests.contains(&0x0010_B001));
        assert!(rpg.quests.iter().any(|q| q.quest_id == 0x0010_B001 && q.completed));
        let mut qbc2 = Vec::new();
        emit(&mut qbc2, FN_STOP_QUEST, &[1, 0, b'r', 2, 0]);
        let _ = ScriptVm::execute(&qbc2, &[0x0010_B001, 0x0010_B002], &esm, &mut rpg, &sctx);
        assert!(rpg.stopped_quests.contains(&0x0010_B002));
        assert!(!rpg.quests.iter().any(|q| q.quest_id == 0x0010_B002 && q.completed));

        // RemoveAllItems transfers to destination container and keeps Pip-Boy
        rpg.add_item(&esm, PIPBOY_FORM_ID, 1);
        rpg.add_item(&esm, 0x0000_433F, 1);
        let mut ibc = Vec::new();
        ibc.extend_from_slice(&OP_REF.to_le_bytes());
        ibc.extend_from_slice(&1u16.to_le_bytes());
        emit(&mut ibc, FN_REMOVE_ALL_ITEMS, &[1, 0, b'r', 2, 0]);
        let _ = ScriptVm::execute(&ibc, &[PLAYER_REF_ID, 0x0010_C099], &esm, &mut rpg, &sctx);
        assert_eq!(rpg.item_count(PIPBOY_FORM_ID), 1);
        assert_eq!(rpg.item_count(0x0000_433F), 0);
        assert_eq!(rpg.container_contents[&0x0010_C099].len(), 1);
    }

    #[test]
    fn transfers_keep_exclusions_and_move_existing_stacks_without_regranting_them() {
        use crate::rpg::InventoryItem;
        let esm = empty_esm();
        let mut state = RpgState::default();
        let (actor, locker, gear, task, exempt, list) = (301, 302, 400, 401, 402, 501);
        state.actor_loot.insert(actor, vec![
            InventoryItem { form_id: gear, count: 2, condition: 36.0 },
            InventoryItem::new(task, 1), InventoryItem::new(exempt, 1),
        ]);
        state.actor_equipped.insert(actor, vec![gear, exempt]);
        state.quest_object_overrides.insert(task, true);
        state.dynamic_form_lists.entry(list).or_default().push(exempt);
        state.container_contents.insert(locker, vec![InventoryItem::new(CAPS_FORM_ID, 3)]);
        let mut report = ScriptExecReport::default();
        for to in [actor, 0] {
            transfer_script_items(&esm, &mut state, &mut report, actor, &[ArgVal::Form(to)]);
        }
        assert_eq!(state.ref_item_count(&esm, actor, gear), 2);
        assert!(report.added_items.is_empty());
        let args = [ArgVal::Form(locker), ArgVal::Num(1.0), ArgVal::Num(0.0),
            ArgVal::Num(0.0), ArgVal::Form(list)];
        transfer_script_items(&esm, &mut state, &mut report, actor, &args);
        assert_eq!(state.ref_item_count(&esm, actor, gear), 0);
        assert_eq!(state.ref_item_count(&esm, actor, task), 1);
        assert_eq!(state.ref_item_count(&esm, actor, exempt), 1);
        assert_eq!(state.ref_equipped(actor), vec![exempt]);
        assert_eq!(report.unequipped_items, [(actor, gear)]);
        assert_eq!(report.added_items, [(locker, gear)]);
        let back = [ArgVal::Form(PLAYER_REF_ID)];
        let before = state.caps;
        for _ in 0..2 {
            transfer_script_items(&esm, &mut state, &mut report, locker, &back);
        }
        assert!(state.container_contents[&locker].is_empty());
        assert_eq!(state.item_count(gear), 2);
        assert_eq!(state.item_condition(gear), 36.0);
        assert_eq!(state.caps, before + 3);
        assert_eq!(report.caps_delta, 3);
        assert_eq!(report.added_items.len(), 3);
        assert_eq!(state.equipped_weapon, None);
        state.add_item(&esm, PIPBOY_FORM_ID, 1);
        state.add_item(&esm, exempt, 2);
        transfer_script_items(&esm, &mut state, &mut report, PLAYER_REF_ID, &[ArgVal::Form(actor)]);
        assert_eq!(state.ref_item_count(&esm, actor, exempt), 3);
        assert_eq!(state.ref_item_count(&esm, actor, gear), 2);
        assert_eq!(state.item_count(PIPBOY_FORM_ID), 1);
        assert!(!state.container_contents.contains_key(&actor));
        transfer_script_items(&esm, &mut state, &mut report, actor, &[]);
        assert_eq!(state.actor_loot[&actor], [InventoryItem::new(task, 1)]);
    }

    /// M12: NPC/container inventory, NPC `EquipItem`/`GetEquipped`, `REFR::XLOC` lock opcodes
    /// and `PlaceAtMe` created references all act on real runtime state.
    #[test]
    fn m12_npc_inventory_locks_and_place_at_me_change_runtime_state() {
        use openbryo_formats::esm::{ActorConditionState, WorldSnapshot};
        const NPC_REF: u32 = 0x0010_E001;
        const DOOR_REF: u32 = 0x0010_E002;
        const STIM: u32 = 0x0001_5169;
        const WEAP: u32 = 0x0010_E0AA;
        const SPAWN_BASE: u32 = 0x0010_E0BB;
        const OWNER: u32 = 0x0010_E0FF;
        let mut esm = empty_esm();
        // Real item bases so `LVLI`-aware AddItem rolling recognizes them as concrete items.
        esm.miscs.insert(
            STIM,
            openbryo_formats::esm::MiscRecord {
                form_id: STIM,
                edid: "TestMedkit".into(),
                full_name: "Medkit".into(),
                model: None,
                value: 10,
                weight: 0.0,
            },
        );
        let mut rpg = RpgState::default();
        let mut snap = WorldSnapshot { loaded: true, ..Default::default() };
        snap.actors.insert(
            NPC_REF,
            ActorConditionState { base_id: 0x0010_E101, items: vec![(STIM, 2)], ..Default::default() },
        );
        snap.locks.insert(DOOR_REF, (25, true));
        rpg.world_snapshot = std::sync::Arc::new(snap);

        let push_call = |buf: &mut Vec<u8>, op: u16, payload: &[u8]| {
            buf.extend_from_slice(&op.to_le_bytes());
            buf.extend_from_slice(&(payload.len() as u16).to_le_bytes());
            buf.extend_from_slice(payload);
        };
        let push_set_from = |buf: &mut Vec<u8>, var_idx: u16, op: u16, params: &[u8]| {
            let mut expr = vec![b' ', b'X'];
            expr.extend_from_slice(&op.to_le_bytes());
            expr.extend_from_slice(&(params.len() as u16).to_le_bytes());
            expr.extend_from_slice(params);
            let mut pl = vec![b'f'];
            pl.extend_from_slice(&var_idx.to_le_bytes());
            pl.extend_from_slice(&(expr.len() as u16).to_le_bytes());
            pl.extend_from_slice(&expr);
            push_call(buf, OP_SET, &pl);
        };
        let ref_and_count = |r: u8, n: i32| {
            let mut v = vec![2, 0, b'r', r, 0, b'n'];
            v.extend_from_slice(&n.to_le_bytes());
            v
        };
        // refs: 1 = Stimpak, 2 = weapon, 3 = spawn base
        let refs = [STIM, WEAP, SPAWN_BASE];

        // --- NPC inventory (self = NPC_REF) ---
        let mut bc = Vec::new();
        push_call(&mut bc, FN_ADD_ITEM, &ref_and_count(1, 3));
        push_set_from(&mut bc, 1, FN_GET_ITEM_COUNT, &[1, 0, b'r', 1, 0]);
        push_call(&mut bc, FN_REMOVE_ITEM, &ref_and_count(1, 4));
        push_set_from(&mut bc, 2, FN_GET_ITEM_COUNT, &[1, 0, b'r', 1, 0]);
        push_call(&mut bc, FN_EQUIP_ITEM, &[1, 0, b'r', 2, 0]);
        push_set_from(&mut bc, 3, FN_GET_EQUIPPED, &[1, 0, b'r', 2, 0]);
        push_call(&mut bc, FN_PLACE_AT_ME, &ref_and_count(3, 2));
        let ctx = ScriptContext { owner_id: OWNER, self_ref_id: NPC_REF, ..ScriptContext::default() };
        let next0 = rpg.next_spawn_ref_id;
        let rep = ScriptVm::execute(&bc, &refs, &esm, &mut rpg, &ctx);
        assert!((rpg.script_locals[&(OWNER, 1)] - 5.0).abs() < 1e-3, "2 (CNTO) + 3 (AddItem)");
        assert!((rpg.script_locals[&(OWNER, 2)] - 1.0).abs() < 1e-3, "RemoveItem 4 leaves 1");
        assert!((rpg.script_locals[&(OWNER, 3)] - 1.0).abs() < 1e-3, "NPC GetEquipped after EquipItem");
        assert_eq!(rpg.ref_equipped(NPC_REF), vec![WEAP]);
        assert!(rep.equipped_items.contains(&(NPC_REF, WEAP)));
        // PlaceAtMe 2: two created refs with fresh ids, recorded for the app to instantiate.
        assert_eq!(rep.spawned_objects.len(), 2);
        assert_eq!(rep.spawned_objects[0].new_ref_id, next0);
        assert_eq!(rep.spawned_objects[1].new_ref_id, next0 + 1);
        assert!(rep.spawned_objects.iter().all(|s| s.base_id == SPAWN_BASE && s.anchor_ref_id == NPC_REF));
        assert_eq!(rpg.spawned_refs.get(&next0), Some(&SPAWN_BASE));
        assert!(rpg.next_spawn_ref_id >= 0xFF00_0800);

        // --- XLOC lock state (self = DOOR_REF) ---
        let mut lb = Vec::new();
        push_set_from(&mut lb, 1, FN_GET_LOCKED, &[0, 0]);
        push_set_from(&mut lb, 2, FN_GET_LOCK_LEVEL, &[0, 0]);
        push_call(&mut lb, FN_UNLOCK, &[0, 0]);
        push_set_from(&mut lb, 3, FN_GET_LOCKED, &[0, 0]);
        let mut lock75 = vec![1, 0, b'n'];
        lock75.extend_from_slice(&75i32.to_le_bytes());
        push_call(&mut lb, FN_LOCK, &lock75);
        push_set_from(&mut lb, 4, FN_GET_LOCKED, &[0, 0]);
        push_set_from(&mut lb, 5, FN_GET_LOCK_LEVEL, &[0, 0]);
        let dctx = ScriptContext { owner_id: OWNER + 1, self_ref_id: DOOR_REF, ..ScriptContext::default() };
        let _ = ScriptVm::execute(&lb, &[], &esm, &mut rpg, &dctx);
        let v = |i: u16| rpg.script_locals[&(OWNER + 1, i)];
        assert_eq!(v(1), 1.0, "XLOC locked");
        assert_eq!(v(2), 25.0, "XLOC level");
        assert_eq!(v(3), 0.0, "Unlock takes effect in the same frame");
        assert_eq!(v(4), 1.0, "Lock re-locks");
        assert_eq!(v(5), 75.0, "Lock level argument");
        assert!(rpg.effective_lock(DOOR_REF, None).is_some());
    }
}
