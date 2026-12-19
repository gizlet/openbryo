//! Crisp 2D Fallout-amber HUD & RPG overlay renderer (single draw call via dynamic TTF/CJK
//! `FontAtlas` with automatic embedded 8x8 bitmap fallback).
//! Supports in-game HUD (HP/AP/Ammo/Compass/Enemy Bar/Crosshair/Hitmarker/Damage Flash),
//! Dialogue Close-Up Overlay with Skill Checks, Vit-o-matic Vigor Tester (`CharGen`),
//! Level-Up & Perks, Pip-Boy 3000 (`STATS`/`ITEMS`/`DATA` + Radio Tuner), Loot, V.A.T.S.,
//! Barter, Lockpick, Pause/Controls, and Loading Splash — in English and Simplified Chinese,
//! scaled cleanly for both 640x480 handhelds and 1280x720+ desktops.

use std::mem::size_of;

use game_kit_gfx::{
    impl_gfx_pod, slice_as_bytes, upload_font_atlas_dirty, Bindings, BlendState, BufferDesc,
    BufferId, BufferKind, BufferUsage, CullMode, DepthState, GfxDevice, Pass, PipelineDesc,
    PipelineId, SamplerDesc, ShaderId, TextureDesc, TextureFormat, TextureId, TextureMip,
    VertexAttr, VertexBufferLayout, VertexFormat, VertexStep,
};
use openbryo_formats::lip::LipPose;

use crate::font::{FontAtlas, FontConfig};
use crate::i18n::UiLang;
use crate::shader::{self, HudUniforms};

const COL_BG: [u8; 4] = [16, 12, 8, 214];
const COL_BG_MODAL: [u8; 4] = [14, 10, 6, 238];
const COL_BG_DIALOGUE: [u8; 4] = [14, 10, 6, 224];
const COL_DIM: [u8; 4] = [6, 5, 4, 155];
const COL_AMBER: [u8; 4] = [255, 184, 64, 240];
const COL_AMBER_BRIGHT: [u8; 4] = [255, 226, 138, 255];
const COL_AMBER_DIM: [u8; 4] = [180, 130, 50, 224];
const COL_BAR_TRACK: [u8; 4] = [44, 32, 16, 220];
const COL_RED: [u8; 4] = [235, 72, 58, 245];
const COL_RED_BRIGHT: [u8; 4] = [255, 118, 102, 255];
const COL_GREEN: [u8; 4] = [120, 255, 148, 250];
const COL_GREEN_TEXT: [u8; 4] = [176, 255, 192, 255];
const COL_TERM_BG: [u8; 4] = [6, 18, 9, 244];
const COL_TERM_PANEL: [u8; 4] = [10, 28, 14, 232];
const COL_TERM_GREEN: [u8; 4] = [78, 255, 128, 250];
const COL_TERM_BRIGHT: [u8; 4] = [182, 255, 198, 255];
const COL_TERM_DIM: [u8; 4] = [44, 142, 72, 224];
const COL_TERM_DARK: [u8; 4] = [8, 26, 12, 255];
const COL_SHADOW: [u8; 4] = [8, 6, 3, 235];
const COL_DARK_TEXT: [u8; 4] = [18, 12, 6, 255];
const COL_CYAN: [u8; 4] = [72, 214, 240, 245];
const COL_CYAN_BRIGHT: [u8; 4] = [152, 242, 255, 255];
const COL_CYAN_DIM: [u8; 4] = [44, 138, 162, 224];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrosshairTarget {
    None,
    Door,
    Actor,
    Hostile,
    Item,
    Container,
    /// Owned item, owned container, or owned bed -> authentic Fallout Crimson Red steal/forbidden prompt.
    Steal,
}

#[derive(Clone, Debug)]
pub struct EnemyBarState {
    pub name: String,
    pub hp: f32,
    pub max_hp: f32,
    pub hostile: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StealthHudState {
    Hidden,
    Detected,
    Caution,
    Danger,
}

#[derive(Clone, Debug)]
pub struct HitMarkerState {
    pub label: String,
    pub headshot: bool,
    pub sneak_crit: bool,
    pub alpha: f32,
}

#[derive(Clone, Debug)]
pub struct DialogueUiState {
    pub speaker: String,
    pub text: String,
    pub page_label: Option<String>,
    pub has_more_pages: bool,
    /// Whether pressing `B` / `Esc` is allowed to abort/close this dialogue immediately
    /// (false during multi-page lines, mandatory `TCFU`/linked chains without Goodbye, or locked controls).
    pub can_back_exit: bool,
    pub choices: Vec<String>,
    /// Optional per-choice skill-check indicator (`Some(true)` = passable, `Some(false)` = below req).
    pub choice_skill_pass: Vec<Option<bool>>,
    pub selected: usize,
    pub voice_playing: bool,
    /// Optional live `.lip` facial/viseme pose for rendering a subtle voice cadence waveform.
    pub active_lip_pose: Option<LipPose>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipBoyTab {
    Stats,
    Items,
    Data,
    Map,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PipBoyMapMode {
    #[default]
    Local,
    World,
}

#[derive(Clone, Debug)]
pub struct WorldMapMarkerUi {
    pub form_id: u32,
    pub name: String,
    pub category_label: String,
    pub marker_type: u16,
    pub world_xy: [f32; 2],
    pub grid: (i32, i32),
    pub discovered: bool,
    pub can_travel: bool,
    pub is_quest_target: bool,
    pub distance_meters: f32,
}

#[derive(Clone, Debug)]
pub struct PipBoyWorldMapUi {
    pub bounds_min: [f32; 2],
    pub bounds_max: [f32; 2],
    pub player_xy: [f32; 2],
    pub player_yaw_deg: f32,
    pub markers: Vec<WorldMapMarkerUi>,
    pub selected: usize,
    pub total_world_markers: usize,
    pub discovered_count: usize,
    pub quest_target_xy: Option<[f32; 2]>,
    pub fast_travel_block_msg: Option<String>,
    /// Named Mojave highway waypoints `(world_xy, short_label)` used to draw Highway 15 / 95 silhouette.
    pub highway_polyline: Vec<[f32; 2]>,
    pub clock_text: String,
}

#[derive(Clone, Debug)]
pub struct CompanionWheelUiState {
    pub companion_name: String,
    pub is_non_humanoid: bool,
    pub hp: f32,
    pub max_hp: f32,
    pub stance_wait: bool,
    pub prefer_melee: bool,
    pub aggressive: bool,
    pub follow_close: bool,
    pub is_unconscious: bool,
    pub equipped_weapon_name: String,
    pub stimpak_count: u32,
    /// 8 localized action labels ordered clockwise from North (`0=N .. 7=NW`).
    pub slot_labels: [String; 8],
    pub selected_slot: usize,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct CompanionTransferItemRow {
    pub form_id: u32,
    pub name: String,
    pub count: u32,
    pub condition: Option<f32>,
    pub equipped: bool,
    pub weight: f32,
    pub value: i32,
}

#[derive(Clone, Debug)]
pub struct CompanionTransferUiState {
    pub companion_name: String,
    pub player_items: Vec<CompanionTransferItemRow>,
    pub companion_items: Vec<CompanionTransferItemRow>,
    /// `0` = Courier pane (Give), `1` = Companion pane (Take).
    pub active_pane: u8,
    pub player_selected: usize,
    pub companion_selected: usize,
    pub status_line: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalMapNpcKindUi {
    Friendly,
    Hostile,
    QuestTarget,
}

#[derive(Clone, Debug)]
pub struct PipBoyLocalMapDoorUi {
    pub x: f32,
    pub y: f32,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct PipBoyLocalMapNpcUi {
    pub x: f32,
    pub y: f32,
    pub name: String,
    pub kind: LocalMapNpcKindUi,
}

#[derive(Clone, Debug)]
pub struct PipBoyLocalMapUi {
    pub location_name: String,
    pub is_interior: bool,
    pub clock_text: String,
    pub nav_tris: Vec<[[f32; 2]; 3]>,
    pub border_edges: Vec<[f32; 4]>,
    pub buildings: Vec<[f32; 4]>,
    pub doors: Vec<PipBoyLocalMapDoorUi>,
    pub npcs: Vec<PipBoyLocalMapNpcUi>,
    pub beds: Vec<[f32; 2]>,
    pub player_xy: [f32; 2],
    pub player_yaw_deg: f32,
    pub quest_xy: Option<[f32; 2]>,
    pub bounds: [f32; 4],
    pub zoom: f32,
    pub pan: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct SleepWaitUiState {
    pub is_sleep: bool,
    pub title: String,
    pub location: String,
    pub hours: u8,
    pub current_clock: String,
    pub target_clock: String,
    pub target_period: String,
}

#[derive(Clone, Debug)]
pub struct PipBoyItemRow {
    pub name: String,
    pub count: u32,
    pub equipped: bool,
    pub condition: Option<f32>,
    pub stats_short: String,
    pub detail_lines: Vec<String>,
    pub action_hint: String,
}

#[derive(Clone, Debug)]
pub struct PipBoyQuestRow {
    pub quest_id: u32,
    pub title: String,
    pub objective: String,
    pub completed: bool,
    pub tracked: bool,
}

#[derive(Clone, Debug)]
pub struct PipBoyReputationRow {
    pub faction_name: String,
    pub title: String,
    pub is_positive: bool,
    pub is_negative: bool,
}

/// Authentic Fallout: New Vegas top-left Reputation Gained/Lost banner.
#[derive(Clone, Debug)]
pub struct ReputationBannerUi {
    pub faction_name: String,
    pub delta_label: String,
    pub standing_title: String,
    pub is_positive: bool,
    pub alpha: f32,
}

/// Authentic Fallout `MESG` modal message box (Pip-Boy received, V.A.T.S. tip, quest intro, etc.).
#[derive(Clone, Debug)]
pub struct MessageBoxUiState {
    pub title: String,
    pub body: String,
    pub buttons: Vec<String>,
    pub selected: usize,
    /// Optional resolved `MICN::ICON` VFS texture path (`textures\...`) from `MESG::INAM`.
    pub icon_path: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PipBoyUiState {
    pub tab: PipBoyTab,
    pub courier_name: String,
    pub traits: Vec<u8>,
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub xp: u32,
    pub xp_next: u32,
    pub caps: u32,
    pub dt: f32,
    pub weight: f32,
    pub max_weight: f32,
    pub special: [u8; 7],
    pub skills: [u8; 13],
    pub tag_skills: [bool; 13],
    pub perks: Vec<u8>,
    pub pending_level_up: bool,
    pub item_category_idx: usize,
    pub items: Vec<PipBoyItemRow>,
    pub item_selected: usize,
    pub quests: Vec<PipBoyQuestRow>,
    pub data_actions: Vec<String>,
    pub data_selected: usize,
    pub reputations: Vec<PipBoyReputationRow>,
    pub radio_station: u8,
    pub radio_track: Option<String>,
    pub local_map: Option<PipBoyLocalMapUi>,
    /// Route A Phase 4: Dual Local Map ↔ Mojave World Map toggle & world map data.
    pub map_mode: PipBoyMapMode,
    pub world_map: Option<PipBoyWorldMapUi>,
    /// Route A Phase 3: Radiation (`0..=1000`), Radiation Sickness tier label, 6-limb health (`0..=100`),
    /// active `MGEF` timed buffs `(label, remaining_secs)`, and real ESM `PERK` names.
    pub rads: f32,
    pub rad_stage_label: String,
    pub limb_conditions: [f32; 6],
    pub active_effects: Vec<(String, f32)>,
    pub esm_perk_names: Vec<String>,
    /// Engine Stage 2: Native Hardcore Mode (`H2O`/`FOD`/`SLP`) & Faction Armor Disguise tag.
    pub is_hardcore: bool,
    pub dehydration_h2o: f32,
    pub starvation_fod: f32,
    pub sleep_deprivation_slp: f32,
    pub disguise_label: Option<(String, bool)>,
}

#[derive(Clone, Debug)]
pub struct CharGenUiState {
    /// `0` = S.P.E.C.I.A.L. allocation (40 pts), `1` = 3 Tag Skills, `2` = Courier Name & 2 Traits.
    pub step: u8,
    pub special: [u8; 7],
    pub points_remaining: i32,
    pub special_selected: usize,
    pub tag_skills: [bool; 13],
    pub skill_values: [u8; 13],
    pub skill_selected: usize,
    pub courier_name: String,
    pub name_preset_idx: usize,
    pub custom_name_editing: bool,
    pub traits: [bool; 6],
    /// `0` = Courier Name row, `1..=6` = 6 classic FNV Traits.
    pub step3_selected: usize,
    pub max_hp_preview: f32,
    pub max_ap_preview: f32,
    pub carry_weight_preview: f32,
    pub status_line: String,
}

/// Real `FalloutNV.esm` playable `PERK` row rendered in Level-Up Step 2.
#[derive(Clone, Debug)]
pub struct LevelUpPerkRow {
    pub form_id: u32,
    pub name: String,
    pub desc: String,
    pub min_level: u8,
    pub rank_label: String,
}

#[derive(Clone, Debug)]
pub struct LevelUpUiState {
    /// `0` = Allocate skill points across 13 skills, `1` = Pick 1 real ESM Perk.
    pub step: u8,
    pub new_level: u32,
    pub points_remaining: u32,
    pub base_skills: [u8; 13],
    pub added_skills: [u8; 13],
    pub skill_selected: usize,
    pub perk_selected: usize,
    pub owned_perks: Vec<u8>,
    pub esm_perks: Vec<LevelUpPerkRow>,
    pub has_pending_perk: bool,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct LootItemRow {
    pub name: String,
    pub count: u32,
    pub weight: f32,
    pub value: i32,
}

#[derive(Clone, Debug)]
pub struct LootUiState {
    pub title: String,
    pub is_steal: bool,
    pub items: Vec<LootItemRow>,
    pub selected: usize,
}

#[derive(Clone, Debug)]
pub struct VatsPartRow {
    pub label: String,
    pub hit_chance: u8,
    pub damage: f32,
    pub mult_label: String,
    pub queued_count: usize,
}

#[derive(Clone, Debug)]
pub struct VatsUiState {
    pub target_name: String,
    pub target_idx: usize,
    pub target_count: usize,
    pub distance: f32,
    pub target_hp: f32,
    pub target_max_hp: f32,
    pub projected_damage: f32,
    pub parts: Vec<VatsPartRow>,
    pub selected_part: usize,
    pub queued_labels: Vec<String>,
    pub executing_idx: Option<usize>,
    pub ap_current: f32,
    pub ap_remaining: f32,
    pub ap_max: f32,
    pub ap_cost: f32,
    pub weapon_name: String,
    pub ammo_label: String,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct BarterRow {
    pub name: String,
    pub count: u32,
    pub price: u32,
    pub weight: f32,
    pub affordable: bool,
}

#[derive(Clone, Debug)]
pub struct BarterUiState {
    pub merchant_name: String,
    pub discount_pct: i32,
    pub player_caps: u32,
    pub merchant_caps: u32,
    /// `0` = Player (SELL), `1` = Merchant (BUY).
    pub active_pane: u8,
    pub player_rows: Vec<BarterRow>,
    pub player_selected: usize,
    pub merchant_rows: Vec<BarterRow>,
    pub merchant_selected: usize,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct LockpickUiState {
    pub target_name: String,
    pub difficulty_label: String,
    pub lock_level: u8,
    pub player_skill: u8,
    pub bobby_pins: u32,
    pub pin_angle_deg: f32,
    pub cylinder_turn: f32,
    pub pin_stress: f32,
    pub binding: bool,
    pub unlocked: bool,
    pub status_line: String,
}

#[derive(Clone, Debug, Default)]
pub struct CompassState {
    pub player_yaw_deg: f32,
    pub waypoint_rel_deg: Option<f32>,
    pub waypoint_is_door: bool,
    pub hostile_rel_degs: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseAction {
    Resume,
    SaveGame,
    LoadGame,
    QuickSave,
    Settings,
    Controls,
    ToggleFreeFly,
    LevelUp,
    Wait,
    MainMenu,
    Quit,
    /// Optional `--cheats` developer/trainer overlay (only present when `--cheats` is passed).
    Cheats,
}

impl PauseAction {
    pub const ALL: [Self; 11] = [
        Self::Resume,
        Self::SaveGame,
        Self::LoadGame,
        Self::QuickSave,
        Self::Settings,
        Self::Controls,
        Self::ToggleFreeFly,
        Self::LevelUp,
        Self::Wait,
        Self::MainMenu,
        Self::Quit,
    ];

    pub const ALL_WITH_CHEATS: [Self; 12] = [
        Self::Resume,
        Self::SaveGame,
        Self::LoadGame,
        Self::QuickSave,
        Self::Settings,
        Self::Controls,
        Self::ToggleFreeFly,
        Self::LevelUp,
        Self::Wait,
        Self::MainMenu,
        Self::Quit,
        Self::Cheats,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainMenuAction {
    Continue,
    NewGame,
    LoadGame,
    Settings,
    Quit,
}

#[derive(Clone, Debug)]
pub struct MainMenuUiState {
    pub items: Vec<MainMenuAction>,
    pub selected: usize,
    pub latest_save: Option<SaveSlotUiRow>,
    pub status_line: String,
}

impl MainMenuUiState {
    pub fn move_selection(&mut self, delta: i32) {
        if self.items.is_empty() {
            return;
        }
        let n = self.items.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn current_action(&self) -> MainMenuAction {
        self.items
            .get(self.selected)
            .copied()
            .unwrap_or(MainMenuAction::NewGame)
    }
}

#[derive(Clone, Debug)]
pub struct IntroCinematicUiState {
    pub slide_idx: usize,
    pub slide_count: usize,
    pub title: String,
    pub body: String,
    pub slide_progress: f32,
    pub fade_alpha: f32,
    /// True when playing full-screen `.obvid` video instead of the 5-slide story deck.
    pub is_video_mode: bool,
    /// When `false`, skip prompt is hidden and player skip inputs are ignored.
    pub interruptible: bool,
    /// Optional subtle title badge shown in top-left during video playback.
    pub title_label: String,
    /// Optional custom skip badge label (e.g. `Skip Cutscene` vs `Skip Intro Video`).
    pub skip_label_override: Option<String>,
    /// Active subtitle line for the current video timestamp (from optional sidecar `.srt`).
    pub subtitle: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LoadingUiState {
    pub destination: String,
    pub tip: String,
    pub lore_tag: String,
    pub progress: f32,
    pub spinner_phase: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveLoadMode {
    Save,
    Load,
}

#[derive(Clone, Debug)]
pub struct SaveSlotUiRow {
    pub slot_label: String,
    pub occupied: bool,
    pub writable: bool,
    pub courier_name: String,
    pub traits: Vec<u8>,
    pub location_name: String,
    pub quest_title: String,
    pub level: u32,
    pub hp: f32,
    pub max_hp: f32,
    pub caps: u32,
    pub play_time_str: String,
    pub timestamp_str: String,
}

#[derive(Clone, Debug)]
pub struct SaveLoadUiState {
    pub mode: SaveLoadMode,
    pub slots: Vec<SaveSlotUiRow>,
    pub selected: usize,
    pub confirm_delete: bool,
    pub status_line: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsRow {
    Language,
    MasterVolume,
    MusicVolume,
    SfxVolume,
    VoiceVolume,
    RadioVolume,
    LookSensitivity,
    RenderScale,
    HardcoreMode,
    ControlsGuide,
}

impl SettingsRow {
    pub const ALL: [Self; 10] = [
        Self::Language,
        Self::MasterVolume,
        Self::MusicVolume,
        Self::SfxVolume,
        Self::VoiceVolume,
        Self::RadioVolume,
        Self::LookSensitivity,
        Self::RenderScale,
        Self::HardcoreMode,
        Self::ControlsGuide,
    ];
}

#[derive(Clone, Debug)]
pub struct SettingsUiState {
    pub selected: usize,
    pub master_volume: u8,
    pub music_volume: u8,
    pub sfx_volume: u8,
    pub voice_volume: u8,
    pub radio_volume: u8,
    pub look_sensitivity: f32,
    pub render_scale: f32,
    pub hardcore_mode: bool,
    pub show_controls: bool,
    pub status_line: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeathAction {
    LoadLatest,
    LoadMenu,
    RespawnClinic,
    MainMenu,
}

impl DeathAction {
    pub const ALL: [Self; 4] = [
        Self::LoadLatest,
        Self::LoadMenu,
        Self::RespawnClinic,
        Self::MainMenu,
    ];
}

#[derive(Clone, Debug)]
pub struct DeathUiState {
    pub selected: usize,
    pub has_any_save: bool,
    pub latest_save_hint: Option<String>,
    pub location: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndingAction {
    ReturnToMainMenu,
    LoadSave,
    Credits,
}

impl EndingAction {
    pub const ALL: [Self; 3] = [Self::ReturnToMainMenu, Self::LoadSave, Self::Credits];
}

#[derive(Clone, Debug)]
pub struct EndingUiState {
    pub selected: usize,
    pub courier_name: String,
    pub level: u32,
    pub play_time_str: String,
    pub completed_quests: usize,
    pub ending_quest_title: Option<String>,
    pub show_credits: bool,
    pub credits_lines: Vec<String>,
    pub credits_scroll: usize,
}

#[derive(Clone, Debug, Default)]
pub struct PauseMenuState {
    pub selected: usize,
    pub show_controls: bool,
    pub cheats_enabled: bool,
    pub status: String,
}

impl PauseMenuState {
    pub fn with_cheats(cheats_enabled: bool) -> Self {
        Self {
            cheats_enabled,
            ..Self::default()
        }
    }

    pub fn actions(&self) -> &'static [PauseAction] {
        if self.cheats_enabled {
            &PauseAction::ALL_WITH_CHEATS
        } else {
            &PauseAction::ALL
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        let n = self.actions().len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    pub fn current_action(&self) -> PauseAction {
        self.actions()
            .get(self.selected)
            .copied()
            .unwrap_or(PauseAction::Resume)
    }
}

#[derive(Clone, Debug)]
pub struct PauseUiState {
    pub location: String,
    pub selected: usize,
    pub show_controls: bool,
    pub walk_mode: bool,
    pub pending_level_up: bool,
    pub cheats_enabled: bool,
    pub quest_title: String,
    pub quest_objective: String,
    pub status_line: String,
}

/// Optional `--cheats` Fallout amber/cyan Developer & Trainer overlay.
#[derive(Clone, Debug)]
pub struct CheatsUiState {
    pub selected: usize,
    pub god_mode: bool,
    pub has_pipboy: bool,
    pub teleport_idx: usize,
    pub teleport_count: usize,
    pub teleport_label: String,
    pub quest_idx: usize,
    pub quest_count: usize,
    pub quest_label: String,
    pub game_hour: f32,
    pub caps: u32,
    pub level: u32,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct TerminalUiState {
    pub terminal_name: String,
    pub difficulty_label: String,
    pub player_science: u8,
    pub required_science: u8,
    pub attempts_left: u8,
    pub max_attempts: u8,
    pub words: Vec<String>,
    pub tried: Vec<bool>,
    pub selected: usize,
    pub history: Vec<(String, usize, usize)>,
    pub unlocked: bool,
    pub locked_out: bool,
    pub header_desc: String,
    pub entries: Vec<String>,
    pub selected_entry: usize,
    pub active_entry_body: Option<String>,
    pub safe_unlocked: bool,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct CraftIngredientRow {
    pub name: String,
    pub have: u32,
    pub need: u32,
}

#[derive(Clone, Debug)]
pub struct CraftRecipeRow {
    pub name: String,
    pub effect: String,
    pub req_skill_label: String,
    pub skill_met: bool,
    pub craftable: bool,
    pub ingredients: Vec<CraftIngredientRow>,
}

#[derive(Clone, Debug)]
pub struct CraftUiState {
    pub station_title: String,
    pub survival_skill: u8,
    pub recipes: Vec<CraftRecipeRow>,
    pub selected: usize,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct PickpocketRowUi {
    pub name: String,
    pub count: u32,
    pub weight: f32,
    pub value: u32,
    pub chance_pct: u8,
    pub is_live_explosive: bool,
}

#[derive(Clone, Debug)]
pub struct PickpocketUiState {
    pub target_name: String,
    pub is_plant_mode: bool,
    pub sneak_skill: u8,
    pub target_perception: u8,
    pub stealth: StealthHudState,
    pub steal_count: usize,
    pub plant_count: usize,
    pub items: Vec<PickpocketRowUi>,
    pub selected: usize,
    pub status_line: String,
}

#[derive(Clone, Debug)]
pub struct WeaponModSlotUi {
    pub slot_num: u8,
    pub imod_name: String,
    pub desc: String,
    pub effect_summary: String,
    pub installed: bool,
    pub owned_count: u32,
}

#[derive(Clone, Debug)]
pub struct WeaponModUiState {
    pub weapon_name: String,
    pub condition_pct: f32,
    pub installed_count: usize,
    pub total_slots: usize,
    pub slots: Vec<WeaponModSlotUi>,
    pub selected: usize,
    pub cur_damage: f32,
    pub cur_clip: u32,
    pub cur_spread: f32,
    pub cur_fire_rate: f32,
    pub cur_weight: f32,
    pub cur_max_cond: f32,
    pub cur_silenced: bool,
    pub cur_scoped: bool,
    pub preview_damage: Option<f32>,
    pub preview_clip: Option<u32>,
    pub preview_spread: Option<f32>,
    pub preview_fire_rate: Option<f32>,
    pub preview_weight: Option<f32>,
    pub preview_max_cond: Option<f32>,
    pub preview_silenced: Option<bool>,
    pub preview_scoped: Option<bool>,
    pub status_line: String,
}

/// One card slot rendered inside the Caravan or Casino overlay.
#[derive(Clone, Debug, Default)]
pub struct PlayingCardUi {
    /// Short rank label (`"A"`, `"2"`..`"10"`, `"J"`, `"Q"`, `"K"`, `"JKR"`).
    pub rank: String,
    /// Suit code (`"H"`, `"S"`, `"D"`, `"C"`, `"*"`).
    pub suit_code: String,
    pub is_red: bool,
    pub is_face: bool,
    pub face_down: bool,
}

/// One numeric stack (plus attached face-card modifier badges) inside a Caravan track.
#[derive(Clone, Debug, Default)]
pub struct CaravanStackUi {
    pub base: PlayingCardUi,
    pub effective_value: u32,
    pub modifiers: Vec<String>,
}

/// One player or opponent Caravan track (`A` / `B` / `C`).
#[derive(Clone, Debug, Default)]
pub struct CaravanTrackUi {
    pub label: String,
    pub total: u32,
    pub direction: String,
    /// `0` = neutral/building, `1` = winning (`21..=26`), `2` = overburdened (`> 26`), `3` = tied/valid but behind.
    pub state_flag: u8,
    pub stacks: Vec<CaravanStackUi>,
}

/// Engine Stage 4: Caravan Card Game Overlay (`UiOverlay::Caravan`).
#[derive(Clone, Debug, Default)]
pub struct CaravanUiState {
    pub opponent_name: String,
    pub opponent_deck_name: String,
    pub wager: u32,
    pub pot: u32,
    pub player_caps: u32,
    pub player_sold: u8,
    pub opponent_sold: u8,
    pub player_deck_left: usize,
    pub opponent_deck_left: usize,
    pub opponent_hand_count: usize,
    pub phase_label: String,
    pub is_finished: bool,
    pub player_won: bool,
    pub opponent_tracks: [CaravanTrackUi; 3],
    pub player_tracks: [CaravanTrackUi; 3],
    pub player_hand: Vec<PlayingCardUi>,
    pub selected_hand: usize,
    pub target_is_opponent: bool,
    pub target_track: usize,
    pub status_line: String,
}

/// Engine Stage 4: Generic Casino Minigame Suite Overlay (`UiOverlay::Casino`).
#[derive(Clone, Debug, Default)]
pub struct CasinoUiState {
    pub casino_name: String,
    /// `0 = Blackjack, 1 = Slots, 2 = Roulette, 3 = Cashier`.
    pub active_tab: u8,
    pub chips: u32,
    /// Localized `CHIP` display name resolved from `CSNO::chip_form_id` (empty falls back to `"Chips"`).
    pub chip_name: String,
    /// Optional `CHIP::ICON` VFS texture path resolved from `CSNO::chip_form_id`.
    pub chip_icon: Option<String>,
    pub caps: u32,
    pub net_winnings: i64,
    pub max_winnings: u32,
    pub comp_tier: u8,
    pub banned: bool,
    pub bet: u32,
    pub min_bet: u32,
    pub max_bet: u32,
    pub luck: u8,
    pub blackjack_payout_label: String,
    pub shoe_remaining: usize,
    pub dealer_cards: Vec<PlayingCardUi>,
    pub dealer_total_label: String,
    pub player_cards: Vec<PlayingCardUi>,
    pub player_total_label: String,
    pub bj_in_round: bool,
    pub bj_can_double: bool,
    pub slot_reels: [String; 3],
    pub slot_reel_ids: [u8; 3],
    pub roulette_last_pocket: Option<u8>,
    pub roulette_bets: Vec<(String, bool)>,
    pub cashier_selected: usize,
    pub status_line: String,
    pub comp_banner: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub enum UiOverlay {
    #[default]
    None,
    MainMenu(MainMenuUiState),
    IntroCinematic(IntroCinematicUiState),
    MessageBox(MessageBoxUiState),
    Dialogue(DialogueUiState),
    CharGen(CharGenUiState),
    LevelUp(LevelUpUiState),
    PipBoy(PipBoyUiState),
    WeaponMod(WeaponModUiState),
    Loot(LootUiState),
    Pickpocket(PickpocketUiState),
    Vats(VatsUiState),
    Barter(BarterUiState),
    Lockpick(LockpickUiState),
    Terminal(TerminalUiState),
    Craft(CraftUiState),
    SleepWait(SleepWaitUiState),
    Pause(PauseUiState),
    Cheats(CheatsUiState),
    SaveLoad(SaveLoadUiState),
    Settings(SettingsUiState),
    Death(DeathUiState),
    Ending(EndingUiState),
    Loading(LoadingUiState),
    CompanionWheel(CompanionWheelUiState),
    CompanionTransfer(CompanionTransferUiState),
    Caravan(CaravanUiState),
    Casino(CasinoUiState),
}

#[derive(Clone, Debug)]
pub struct HudState {
    pub lang: UiLang,
    pub telemetry: String,
    pub hp: f32,
    pub max_hp: f32,
    pub ap: f32,
    pub max_ap: f32,
    pub level: u32,
    pub caps: u32,
    pub weapon_name: String,
    pub weapon_holstered: bool,
    pub stance_tag: Option<String>,
    pub stealth: Option<StealthHudState>,
    pub ammo_clip: Option<u32>,
    pub ammo_reserve: Option<u32>,
    /// Engine Stage 2: Active special ammo short label (e.g. `"5.56mm AP"`, `"9mm +P"`).
    pub ammo_label: Option<String>,
    /// Engine Stage 2: True when equipped weapon has a Silencer `IMOD` installed.
    pub weapon_silenced: bool,
    /// Engine Stage 2: Compact Hardcore survival badge `(label, severity: 0=OK, 1=Warn, 2=Crit)`.
    pub hardcore_badge: Option<(String, u8)>,
    /// Engine Stage 2: Active faction armor disguise badge `(label, cover_blown)`.
    pub disguise_badge: Option<(String, bool)>,
    pub compass: CompassState,
    pub objective_banner: Option<String>,
    pub control_hint: Option<String>,
    pub intro_banner: Option<(String, String, f32)>,
    /// Authentic Fallout top-left notification queue (quest updates, item grants, system toasts).
    pub corner_notifications: Vec<String>,
    /// Authentic Fallout: New Vegas top-left Reputation Gained/Lost Banner.
    pub reputation_banner: Option<ReputationBannerUi>,
    /// Non-intrusive bottom-center ambient NPC `HELLO` voice bark subtitle `(speaker, line)`.
    pub ambient_subtitle: Option<(String, String)>,
    pub prompt: Option<String>,
    pub target: CrosshairTarget,
    pub enemy_bar: Option<EnemyBarState>,
    pub hitmarker: Option<HitMarkerState>,
    pub damage_flash: f32,
    /// Optional translucent fullscreen underwater tint `[r, g, b, a]` while camera eye is submerged.
    pub underwater_tint_rgba: Option<[u8; 4]>,
    /// Remaining underwater breath ratio `[0.0..=1.0]` (shown when `< 1.0`).
    pub breath_fraction: Option<f32>,
    /// Fullscreen cross-fade alpha (`0.0` = clear, `1.0` = black) for scene transitions & clinic wake-up.
    pub scene_fade_alpha: f32,
    /// When true, renders the Doc Mitchell clinic wake-up warm vignette & opening eyelids effect.
    pub scene_fade_warm: bool,
    /// Generic zero-FBO `IMAD` fullscreen fade `[r, g, b, a]` (e.g. `VCG01FadeInFromBlackISFX`, `FadeToBlack2sISFX`).
    pub imad_fade_rgba: [f32; 4],
    /// Generic zero-FBO `IMAD` fullscreen tint `[r, g, b, a]` (e.g. `Addiction01ISFX`, `NVEyeAdjustISFX`).
    pub imad_tint_rgba: [f32; 4],
    /// Generic zero-FBO `IMAD` feathered peripheral vignette/groggy haze `[0.0..=1.0]`.
    pub imad_vignette_alpha: f32,
    /// Generic zero-FBO `TriggerScreenSplatter` peripheral crimson splatter alpha `[0.0..=1.0]`.
    pub imad_splatter_alpha: f32,
    /// Route A Phase 3: Player radiation (`0..=1000`), sickness label, and active weather indicator.
    pub rads: f32,
    pub rad_stage_label: Option<String>,
    pub weather_badge: Option<String>,
    pub toast: Option<String>,
    /// Optional subtle bottom-center prompt shown above an active wake-up / `IMAD` fade (e.g. `[A / Enter] 跳过`).
    pub skip_fade_hint: Option<String>,
    pub overlay: UiOverlay,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            lang: UiLang::En,
            telemetry: String::new(),
            hp: 120.0,
            max_hp: 120.0,
            ap: 85.0,
            max_ap: 85.0,
            level: 1,
            caps: 50,
            weapon_name: "Unarmed".to_string(),
            weapon_holstered: false,
            stance_tag: None,
            stealth: None,
            ammo_clip: None,
            ammo_reserve: None,
            ammo_label: None,
            weapon_silenced: false,
            hardcore_badge: None,
            disguise_badge: None,
            compass: CompassState::default(),
            objective_banner: None,
            control_hint: None,
            intro_banner: None,
            corner_notifications: Vec::new(),
            reputation_banner: None,
            ambient_subtitle: None,
            prompt: None,
            target: CrosshairTarget::None,
            enemy_bar: None,
            hitmarker: None,
            damage_flash: 0.0,
            underwater_tint_rgba: None,
            breath_fraction: None,
            scene_fade_alpha: 0.0,
            scene_fade_warm: false,
            imad_fade_rgba: [0.0; 4],
            imad_tint_rgba: [0.0; 4],
            imad_vignette_alpha: 0.0,
            imad_splatter_alpha: 0.0,
            rads: 0.0,
            rad_stage_label: None,
            weather_badge: None,
            toast: None,
            skip_fade_hint: None,
            overlay: UiOverlay::None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HudVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
}

impl_gfx_pod!(HudVertex);

/// Scratch geometry builder sharing the active `FontAtlas` (ensures 1 single draw call).
struct HudCanvas<'a> {
    verts: Vec<HudVertex>,
    font: &'a mut FontAtlas,
    white_uv: (f32, f32),
}

impl<'a> HudCanvas<'a> {
    fn new(font: &'a mut FontAtlas) -> Self {
        let white_uv = font.white_uv();
        Self {
            verts: Vec::with_capacity(4096),
            font,
            white_uv,
        }
    }

    fn text_h(&self, s: f32) -> f32 {
        self.font.text_height(s)
    }

    fn line_h(&self, s: f32) -> f32 {
        (self.text_h(s) + 3.0 * s).round()
    }

    fn row_h(&self, s: f32) -> f32 {
        (self.text_h(s) + 5.0 * s).round()
    }

    fn measure(&self, text: &str, s: f32) -> f32 {
        self.font.measure_text(text, s)
    }

    fn truncate(&self, text: &str, s: f32, max_px: f32) -> String {
        self.font.truncate_to_width(text, s, max_px)
    }

    fn wrap(&self, text: &str, s: f32, max_px: f32) -> Vec<String> {
        self.font.wrap_text_px(text, s, max_px)
    }

    #[allow(clippy::too_many_arguments)]
    fn quad(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        color: [u8; 4],
    ) {
        let tl = HudVertex { pos: [x0, y0], uv: [u0, v0], color };
        let tr = HudVertex { pos: [x1, y0], uv: [u1, v0], color };
        let br = HudVertex { pos: [x1, y1], uv: [u1, v1], color };
        let bl = HudVertex { pos: [x0, y1], uv: [u0, v1], color };
        self.verts.extend_from_slice(&[tl, tr, br, tl, br, bl]);
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        let (u, v) = self.white_uv;
        self.quad(x, y, x + w, y + h, u, v, u, v, color);
    }

    #[allow(clippy::too_many_arguments)]
    fn tri(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, x2: f32, y2: f32, color: [u8; 4]) {
        let (u, v) = self.white_uv;
        self.verts.extend_from_slice(&[
            HudVertex { pos: [x0, y0], uv: [u, v], color },
            HudVertex { pos: [x1, y1], uv: [u, v], color },
            HudVertex { pos: [x2, y2], uv: [u, v], color },
        ]);
    }

    fn diamond(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 4]) {
        self.tri(cx, cy - r, cx + r, cy, cx, cy + r, color);
        self.tri(cx, cy - r, cx, cy + r, cx - r, cy, color);
    }

    fn panel(&mut self, x: f32, y: f32, w: f32, h: f32, border: f32, bg: [u8; 4], edge: [u8; 4]) {
        self.rect(x, y, w, h, bg);
        self.rect(x, y, w, border, edge);
        self.rect(x, y + h - border, w, border, edge);
        self.rect(x, y, border, h, edge);
        self.rect(x + w - border, y, border, h, edge);
    }

    fn double_panel(&mut self, x: f32, y: f32, w: f32, h: f32, s: f32, bg: [u8; 4], edge: [u8; 4]) {
        self.panel(x, y, w, h, (1.5 * s).max(1.5), bg, edge);
        let ins = 3.5 * s;
        if w > ins * 2.0 + 4.0 && h > ins * 2.0 + 4.0 {
            let b = (1.0 * s).max(1.0);
            self.rect(x + ins, y + ins, w - ins * 2.0, b, COL_AMBER_DIM);
            self.rect(x + ins, y + h - ins - b, w - ins * 2.0, b, COL_AMBER_DIM);
            self.rect(x + ins, y + ins, b, h - ins * 2.0, COL_AMBER_DIM);
            self.rect(x + w - ins - b, y + ins, b, h - ins * 2.0, COL_AMBER_DIM);
        }
    }

    fn bar(&mut self, x: f32, y: f32, w: f32, h: f32, frac: f32, fill: [u8; 4]) {
        self.rect(x, y, w, h, COL_BAR_TRACK);
        let fw = (w * frac.clamp(0.0, 1.0)).floor();
        if fw > 0.5 {
            self.rect(x, y, fw, h, fill);
        }
    }

    fn thick_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, color: [u8; 4]) {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 0.25 {
            return;
        }
        let half = thickness * 0.5;
        let nx = -dy / len * half;
        let ny = dx / len * half;
        let (u, v) = self.white_uv;
        let p0 = HudVertex { pos: [x0 + nx, y0 + ny], uv: [u, v], color };
        let p1 = HudVertex { pos: [x1 + nx, y1 + ny], uv: [u, v], color };
        let p2 = HudVertex { pos: [x1 - nx, y1 - ny], uv: [u, v], color };
        let p3 = HudVertex { pos: [x0 - nx, y0 - ny], uv: [u, v], color };
        self.verts.extend_from_slice(&[p0, p1, p2, p0, p2, p3]);
    }

    fn circle_ring(&mut self, cx: f32, cy: f32, radius: f32, thickness: f32, segments: usize, color: [u8; 4]) {
        let n = segments.max(8);
        let step = std::f32::consts::TAU / (n as f32);
        for i in 0..n {
            let a0 = (i as f32) * step;
            let a1 = ((i + 1) as f32) * step;
            self.thick_line(
                cx + a0.cos() * radius,
                cy + a0.sin() * radius,
                cx + a1.cos() * radius,
                cy + a1.sin() * radius,
                thickness,
                color,
            );
        }
    }

    fn text(&mut self, x: f32, y: f32, s: f32, text: &str, color: [u8; 4]) {
        let verts = &mut self.verts;
        self.font.layout_text(x, y, s, text, |x0, y0, x1, y1, u0, v0, u1, v1| {
            let tl = HudVertex { pos: [x0, y0], uv: [u0, v0], color };
            let tr = HudVertex { pos: [x1, y0], uv: [u1, v0], color };
            let br = HudVertex { pos: [x1, y1], uv: [u1, v1], color };
            let bl = HudVertex { pos: [x0, y1], uv: [u0, v1], color };
            verts.extend_from_slice(&[tl, tr, br, tl, br, bl]);
        });
    }

    fn text_shadow(&mut self, x: f32, y: f32, s: f32, text: &str, color: [u8; 4], shadow: [u8; 4]) {
        let off = if s > 1.3 { 1.5 } else { 1.0 };
        self.text(x + off, y + off, s, text, shadow);
        self.text(x, y, s, text, color);
    }
}

pub struct HudRenderer {
    shader: ShaderId,
    pipeline: PipelineId,
    atlas_tex: TextureId,
    vbo: BufferId,
    font: FontAtlas,
}

impl HudRenderer {
    pub fn new(gpu: &mut GfxDevice) -> Result<Self, String> {
        Self::new_with_font(gpu, &FontConfig::default())
    }

    pub fn new_with_font(gpu: &mut GfxDevice, font_cfg: &FontConfig) -> Result<Self, String> {
        let font = FontAtlas::from_config(font_cfg);
        Self::new_with_atlas(gpu, font)
    }

    pub fn new_with_atlas(gpu: &mut GfxDevice, font: FontAtlas) -> Result<Self, String> {
        let shader = gpu.create_shader(&shader::HUD)?;
        const ATTRS: [VertexAttr; 3] = [
            VertexAttr {
                location: 0,
                offset: 0,
                format: VertexFormat::Float2,
            },
            VertexAttr {
                location: 1,
                offset: 8,
                format: VertexFormat::Float2,
            },
            VertexAttr {
                location: 2,
                offset: 16,
                format: VertexFormat::UByte4Norm,
            },
        ];
        let layouts = [VertexBufferLayout {
            stride: size_of::<HudVertex>() as u32,
            step: VertexStep::PerVertex,
            attrs: &ATTRS,
        }];
        let pipeline = gpu.create_pipeline(&PipelineDesc {
            shader,
            vertex_buffers: &layouts,
            cull: CullMode::None,
            depth: DepthState::DISABLED,
            blend: Some(BlendState::ALPHA),
            has_depth_attachment: true,
            label: "hud",
            ..Default::default()
        })?;

        let (aw, ah) = font.atlas_dims();
        let atlas_rgba = font.initial_rgba();
        let atlas_tex = gpu.create_texture(&TextureDesc {
            width: aw as u32,
            height: ah as u32,
            format: TextureFormat::Rgba8,
            sampler: SamplerDesc::nearest_clamp(),
            mips: &[TextureMip {
                width: aw as u32,
                height: ah as u32,
                data: &atlas_rgba,
            }],
            generate_mipmaps: false,
            label: "hud_font_atlas",
        })?;
        let vbo = gpu.create_buffer(&BufferDesc {
            kind: BufferKind::Vertex,
            usage: BufferUsage::Stream,
            size: 0,
            data: None,
            label: "hud_vbo",
        })?;

        Ok(Self {
            shader,
            pipeline,
            atlas_tex,
            vbo,
            font,
        })
    }

    pub fn font_name(&self) -> &str {
        self.font.font_name()
    }

    pub fn is_ttf(&self) -> bool {
        self.font.is_ttf()
    }

    pub fn replace_font_atlas(&mut self, gpu: &mut GfxDevice, font: FontAtlas) -> Result<(), String> {
        let (aw, ah) = font.atlas_dims();
        let atlas_rgba = font.initial_rgba();
        let new_tex = gpu.create_texture(&TextureDesc {
            width: aw as u32,
            height: ah as u32,
            format: TextureFormat::Rgba8,
            sampler: SamplerDesc::nearest_clamp(),
            mips: &[TextureMip {
                width: aw as u32,
                height: ah as u32,
                data: &atlas_rgba,
            }],
            generate_mipmaps: false,
            label: "hud_font_atlas",
        })?;
        gpu.destroy_texture(self.atlas_tex);
        self.atlas_tex = new_tex;
        self.font = font;
        Ok(())
    }

    /// Build HUD vertices, flush dirty glyph atlas rows, and upload the vertex buffer.
    /// Must be called outside an active [`Pass`]; follow with [`Self::draw_prepared`] inside the pass.
    pub fn prepare(&mut self, gpu: &mut GfxDevice, width: i32, height: i32, state: &HudState) -> u32 {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let s = if h >= 640.0 && w >= 1000.0 { 2.0 } else { 1.0 };
        let lang = state.lang;

        self.font.begin_frame();
        let verts = {
            let mut cv = HudCanvas::new(&mut self.font);

            match &state.overlay {
                UiOverlay::Loading(loading) => {
                    draw_loading_overlay(&mut cv, w, h, s, lang, loading);
                    cv.verts
                }
                UiOverlay::MainMenu(mm) => {
                    draw_main_menu_overlay(&mut cv, w, h, s, lang, mm);
                    cv.verts
                }
                UiOverlay::IntroCinematic(intro) => {
                    draw_intro_cinematic_overlay(&mut cv, w, h, s, lang, intro);
                    cv.verts
                }
                _ => {
                // Translucent underwater tint while camera eye is submerged (no shader discard).
                if let Some(tint) = state.underwater_tint_rgba {
                    if tint[3] > 0 {
                        cv.rect(0.0, 0.0, w, h, tint);
                    }
                }
                // Compact breath bar while underwater or refilling breath.
                if let Some(frac) = state.breath_fraction {
                    let f = frac.clamp(0.0, 1.0);
                    let bw = 152.0 * s;
                    let bh = 7.0 * s;
                    let bx = (w - bw) * 0.5;
                    let by = h - 54.0 * s;
                    let pad = 2.0 * s;
                    cv.rect(bx - pad, by - pad, bw + pad * 2.0, bh + pad * 2.0, [8, 16, 20, 185]);
                    let fill_col = if f < 0.25 {
                        [235, 118, 62, 230]
                    } else {
                        [108, 214, 226, 220]
                    };
                    cv.rect(bx, by, bw * f, bh, fill_col);
                }
                // Red damage vignette flash along viewport edges
                if state.damage_flash > 0.01 {
                    let a = (state.damage_flash.clamp(0.0, 1.0) * 145.0) as u8;
                    let edge = 18.0 * s;
                    let vc = [220, 28, 22, a];
                    cv.rect(0.0, 0.0, w, edge, vc);
                    cv.rect(0.0, h - edge, w, edge, vc);
                    cv.rect(0.0, edge, edge, (h - 2.0 * edge).max(0.0), vc);
                    cv.rect(w - edge, edge, edge, (h - 2.0 * edge).max(0.0), vc);
                }

                let modal_open = !matches!(state.overlay, UiOverlay::None);

                // 1. Top-left compact telemetry bar (hidden behind full-frame terminals & dialogue close-up)
                let mut telemetry_right = 0.0f32;
                let mut telemetry_bottom = 8.0 * s;
                if !state.telemetry.is_empty()
                    && !matches!(
                        state.overlay,
                        UiOverlay::PipBoy(_)
                            | UiOverlay::WeaponMod(_)
                            | UiOverlay::Barter(_)
                            | UiOverlay::Pause(_)
                            | UiOverlay::Cheats(_)
                            | UiOverlay::CharGen(_)
                            | UiOverlay::LevelUp(_)
                            | UiOverlay::Dialogue(_)
                            | UiOverlay::MessageBox(_)
                            | UiOverlay::SaveLoad(_)
                            | UiOverlay::Settings(_)
                            | UiOverlay::Death(_)
                            | UiOverlay::Ending(_)
                            | UiOverlay::CompanionWheel(_)
                            | UiOverlay::CompanionTransfer(_)
                            | UiOverlay::Caravan(_)
                            | UiOverlay::Casino(_)
                    )
                {
                    let pad_x = 8.0 * s;
                    let pad_y = 4.0 * s;
                    let txt = cv.truncate(&state.telemetry, s, w - 36.0 * s);
                    let tw = cv.measure(&txt, s);
                    let th = cv.text_h(s);
                    let bx = 10.0 * s;
                    let by = 8.0 * s;
                    let bw = tw + pad_x * 2.0;
                    let bh = th + pad_y * 2.0;
                    cv.panel(bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER);
                    cv.text_shadow(bx + pad_x, by + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
                    telemetry_right = bx + bw;
                    telemetry_bottom = by + bh;
                }

                // 2. Active Objective & Compact Hint Strip (top-right, stacks cleanly under telemetry on narrow screens)
                let mut right_stack_bottom = 8.0 * s;
                let mut right_obj_left = w;
                if !modal_open {
                    if let Some(obj) = state.objective_banner.as_deref() {
                        if !obj.is_empty() {
                            let pad_x = 8.0 * s;
                            let pad_y = 4.0 * s;
                            let max_obj_w = (w - 24.0 * s).min(460.0 * s);
                            let txt = cv.truncate(obj, s, max_obj_w - pad_x * 2.0);
                            let tw = cv.measure(&txt, s);
                            let th = cv.text_h(s);
                            let bw = tw + pad_x * 2.0;
                            let bh = th + pad_y * 2.0;
                            let bx = (w - bw - 10.0 * s).max(10.0 * s);
                            let by = if bx < telemetry_right + 8.0 * s && telemetry_right > 0.0 {
                                telemetry_bottom + 5.0 * s
                            } else {
                                8.0 * s
                            };
                            cv.panel(bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER);
                            cv.rect(bx, by, (3.0 * s).max(2.0), bh, COL_AMBER_BRIGHT);
                            cv.text_shadow(bx + pad_x + 2.0 * s, by + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
                            right_stack_bottom = by + bh;
                            right_obj_left = bx;
                        }
                    }
                }

                // 2b. Authentic Fallout Top-Left Reputation Gained/Lost Banner & Corner Notification Queue
                let mut left_notif_bottom = telemetry_bottom;
                let mut ny = if telemetry_right > 0.0 {
                    telemetry_bottom + 5.0 * s
                } else {
                    8.0 * s
                };
                if !modal_open {
                    if let Some(rep) = &state.reputation_banner {
                        let a = rep.alpha.clamp(0.0, 1.0);
                        if a > 0.02 {
                            let th = cv.text_h(s);
                            let line_h = cv.line_h(s);
                            let pad_x = 10.0 * s;
                            let pad_y = 6.0 * s;
                            let max_rw = (w * 0.56).min(340.0 * s);
                            let badge = if rep.is_positive { "[+]" } else { "[!]" };
                            let l1 = cv.truncate(
                                &format!("{badge} {} · {}", rep.faction_name, rep.delta_label),
                                s,
                                max_rw - pad_x * 2.0 - 4.0 * s,
                            );
                            let standing_lbl = state.lang.pick("Standing", "当前声望");
                            let l2 = cv.truncate(
                                &format!("{standing_lbl}: {}", rep.standing_title),
                                s,
                                max_rw - pad_x * 2.0 - 4.0 * s,
                            );
                            let tw = cv.measure(&l1, s).max(cv.measure(&l2, s));
                            let bw = (tw + pad_x * 2.0 + 6.0 * s).min(max_rw);
                            let bh = th + line_h + pad_y * 2.0;
                            let bx = 10.0 * s;
                            let accent = if rep.is_positive { COL_GREEN } else { COL_RED };
                            let text_hi = if rep.is_positive {
                                COL_GREEN_TEXT
                            } else {
                                COL_AMBER_BRIGHT
                            };
                            let bg = [14, 11, 6, (236.0 * a) as u8];
                            cv.double_panel(bx, ny, bw, bh, s, bg, accent);
                            cv.rect(bx + 2.0 * s, ny + 2.0 * s, (4.0 * s).max(2.0), bh - 4.0 * s, accent);
                            cv.text_shadow(bx + pad_x + 4.0 * s, ny + pad_y, s, &l1, text_hi, COL_SHADOW);
                            cv.text_shadow(
                                bx + pad_x + 4.0 * s,
                                ny + pad_y + line_h,
                                s,
                                &l2,
                                COL_AMBER_BRIGHT,
                                COL_SHADOW,
                            );
                            ny += bh + 5.0 * s;
                            left_notif_bottom = ny;
                        }
                    }
                }
                // Compute top-left corner notification clearance now; actual draw runs above `IMAD`
                // fades so quest / script notifications remain legible during wake-up fades.
                let corner_notif_start_y = if !modal_open && !state.corner_notifications.is_empty() {
                    let start_y = if ny < right_stack_bottom && (right_obj_left - 18.0 * s) < 220.0 * s {
                        right_stack_bottom + 5.0 * s
                    } else {
                        ny
                    };
                    let th = cv.text_h(s);
                    let count = state
                        .corner_notifications
                        .iter()
                        .take(3)
                        .filter(|n| !n.is_empty())
                        .count();
                    left_notif_bottom = start_y + (count as f32) * (th + 12.0 * s);
                    Some(start_y)
                } else {
                    None
                };

                // 3. Active base in-game HUD elements (covered by full-screen `IMAD` / fade veils)
                let top_clear_y = left_notif_bottom.max(right_stack_bottom);
                let bottom_center_top = if !modal_open {
                    draw_ingame_hud(&mut cv, w, h, s, state, top_clear_y)
                } else {
                    h - 14.0 * s
                };

                // 3b. Generic zero-FBO `IMAD` ImageSpace Modifier overlay (fade/tint/vignette/splatter)
                //     Rendered ABOVE the 3D scene & base HUD (crosshair/HP/AP/compass) and BELOW
                //     subtitles, welcome card, notifications, and modal overlays (Dialogue/Pause/CharGen).
                if state.imad_vignette_alpha > 0.005 {
                    let va = state.imad_vignette_alpha.clamp(0.0, 1.0);
                    let band_x = (w * 0.065 * va.sqrt()).max(1.0);
                    let band_y = (h * 0.075 * va.sqrt()).max(1.0);
                    let a1 = (va * 128.0).min(175.0) as u8;
                    let a2 = (va * 72.0).min(110.0) as u8;
                    let a3 = (va * 30.0).min(55.0) as u8;
                    // Top & bottom feathered vignette
                    cv.rect(0.0, 0.0, w, band_y, [10, 8, 5, a1]);
                    cv.rect(0.0, band_y, w, band_y, [14, 11, 7, a2]);
                    cv.rect(0.0, band_y * 2.0, w, band_y, [18, 14, 9, a3]);
                    cv.rect(0.0, h - band_y, w, band_y, [10, 8, 5, a1]);
                    cv.rect(0.0, h - band_y * 2.0, w, band_y, [14, 11, 7, a2]);
                    cv.rect(0.0, h - band_y * 3.0, w, band_y, [18, 14, 9, a3]);
                    // Left & right feathered vignette
                    cv.rect(0.0, 0.0, band_x, h, [10, 8, 5, a1]);
                    cv.rect(band_x, 0.0, band_x, h, [14, 11, 7, a2]);
                    cv.rect(band_x * 2.0, 0.0, band_x, h, [18, 14, 9, a3]);
                    cv.rect(w - band_x, 0.0, band_x, h, [10, 8, 5, a1]);
                    cv.rect(w - band_x * 2.0, 0.0, band_x, h, [14, 11, 7, a2]);
                    cv.rect(w - band_x * 3.0, 0.0, band_x, h, [18, 14, 9, a3]);
                }
                if state.imad_tint_rgba[3] > 0.005 {
                    let tr = (state.imad_tint_rgba[0].clamp(0.0, 1.0) * 255.0) as u8;
                    let tg = (state.imad_tint_rgba[1].clamp(0.0, 1.0) * 255.0) as u8;
                    let tb = (state.imad_tint_rgba[2].clamp(0.0, 1.0) * 255.0) as u8;
                    let ta = (state.imad_tint_rgba[3].clamp(0.0, 0.72) * 255.0) as u8;
                    cv.rect(0.0, 0.0, w, h, [tr, tg, tb, ta]);
                }
                if state.imad_fade_rgba[3] > 0.005 {
                    let fr = (state.imad_fade_rgba[0].clamp(0.0, 1.0) * 255.0) as u8;
                    let fg = (state.imad_fade_rgba[1].clamp(0.0, 1.0) * 255.0) as u8;
                    let fb = (state.imad_fade_rgba[2].clamp(0.0, 1.0) * 255.0) as u8;
                    let fa = (state.imad_fade_rgba[3].clamp(0.0, 1.0) * 255.0) as u8;
                    cv.rect(0.0, 0.0, w, h, [fr, fg, fb, fa]);
                }
                if state.imad_splatter_alpha > 0.005 {
                    let sa = (state.imad_splatter_alpha.clamp(0.0, 0.85) * 145.0) as u8;
                    let rim = (h * 0.07).max(6.0);
                    cv.rect(0.0, 0.0, w, rim, [135, 16, 12, sa]);
                    cv.rect(0.0, h - rim, w, rim, [135, 16, 12, sa]);
                }

                // 3c. Smooth scene transition / clinic wake-up fade overlay (same single HUD draw call!)
                if state.scene_fade_alpha > 0.005 {
                    let a = state.scene_fade_alpha.clamp(0.0, 1.0);
                    if state.scene_fade_warm {
                        // Authentic Doc Mitchell clinic bed wake-up warm sepia vignette + smooth feathered eyelids
                        let veil_a = (a * 145.0) as u8;
                        cv.rect(0.0, 0.0, w, h, [16, 11, 6, veil_a]);
                        // Smooth 3-step feathered side-edge vignette (zero harsh vertical seam!)
                        let side_band = (w * 0.055 * a.sqrt()).max(1.0);
                        let s1 = (a * 110.0).min(140.0) as u8;
                        let s2 = (a * 62.0).min(90.0) as u8;
                        let s3 = (a * 26.0).min(48.0) as u8;
                        cv.rect(0.0, 0.0, side_band, h, [6, 4, 2, s1]);
                        cv.rect(side_band, 0.0, side_band, h, [8, 5, 3, s2]);
                        cv.rect(side_band * 2.0, 0.0, side_band, h, [10, 7, 4, s3]);
                        cv.rect(w - side_band, 0.0, side_band, h, [6, 4, 2, s1]);
                        cv.rect(w - side_band * 2.0, 0.0, side_band, h, [8, 5, 3, s2]);
                        cv.rect(w - side_band * 3.0, 0.0, side_band, h, [10, 7, 4, s3]);
                        // Upper & lower eyelids with multi-band feathered inner rim
                        let lid_h = (h * 0.44 * a).min(h * 0.49);
                        if lid_h > 1.0 {
                            let lid_a = (a.powf(0.45) * 255.0).min(255.0) as u8;
                            cv.rect(0.0, 0.0, w, lid_h, [4, 3, 2, lid_a]);
                            cv.rect(0.0, h - lid_h, w, lid_h, [4, 3, 2, lid_a]);
                            let feather = (34.0 * s * a.sqrt()).min(h * 0.16);
                            let step = feather / 3.0;
                            let f1 = ((lid_a as f32) * 0.64) as u8;
                            let f2 = ((lid_a as f32) * 0.36) as u8;
                            let f3 = ((lid_a as f32) * 0.15) as u8;
                            cv.rect(0.0, lid_h, w, step, [8, 5, 3, f1]);
                            cv.rect(0.0, lid_h + step, w, step, [12, 8, 4, f2]);
                            cv.rect(0.0, lid_h + step * 2.0, w, step, [14, 10, 5, f3]);
                            cv.rect(0.0, h - lid_h - step, w, step, [8, 5, 3, f1]);
                            cv.rect(0.0, h - lid_h - step * 2.0, w, step, [12, 8, 4, f2]);
                            cv.rect(0.0, h - lid_h - step * 3.0, w, step, [14, 10, 5, f3]);
                        }
                    } else {
                        let fade_a = (a * 255.0) as u8;
                        cv.rect(0.0, 0.0, w, h, [0, 0, 0, fade_a]);
                    }
                }

                // 3d. Legible overlays above `IMAD` / wake-up fade: corner notifications, ambient
                //     NPC subtitles, opening welcome card, and optional skip-fade prompt.
                if let Some(mut cny) = corner_notif_start_y {
                    let max_nw = (w * 0.48).min(300.0 * s);
                    let pad_x = 8.0 * s;
                    let pad_y = 4.0 * s;
                    let th = cv.text_h(s);
                    for note in state.corner_notifications.iter().take(3) {
                        if note.is_empty() {
                            continue;
                        }
                        let row_max_w = if cny < right_stack_bottom {
                            (right_obj_left - 18.0 * s).max(120.0 * s).min(max_nw)
                        } else {
                            max_nw
                        };
                        let txt = cv.truncate(note, s, row_max_w - pad_x * 2.0 - 4.0 * s);
                        let tw = cv.measure(&txt, s);
                        let bw = (tw + pad_x * 2.0 + 4.0 * s).min(row_max_w);
                        let bh = th + pad_y * 2.0;
                        let bx = 10.0 * s;
                        cv.panel(bx, cny, bw, bh, 1.2 * s, COL_BG, COL_AMBER);
                        cv.rect(bx, cny, (3.0 * s).max(2.0), bh, COL_AMBER_BRIGHT);
                        cv.text_shadow(bx + pad_x + 3.0 * s, cny + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
                        cny += bh + 4.0 * s;
                    }
                }
                if !modal_open {
                    draw_ingame_subtitles_and_banner(
                        &mut cv,
                        w,
                        h,
                        s,
                        state,
                        top_clear_y,
                        bottom_center_top,
                    );
                    if let Some(hint) = state.skip_fade_hint.as_deref() {
                        if !hint.is_empty() {
                            let pad_x = 10.0 * s;
                            let pad_y = 4.0 * s;
                            let th = cv.text_h(s);
                            let txt = cv.truncate(hint, s, w - 32.0 * s);
                            let tw = cv.measure(&txt, s);
                            let bw = tw + pad_x * 2.0;
                            let bh = th + pad_y * 2.0;
                            let bx = ((w - bw) * 0.5).floor();
                            let by = (h - bh - 14.0 * s).floor();
                            cv.panel(bx, by, bw, bh, 1.2 * s, [12, 9, 5, 200], COL_AMBER_DIM);
                            cv.text_shadow(bx + pad_x, by + pad_y, s, &txt, COL_AMBER, COL_SHADOW);
                        }
                    }
                }

                // 4. Notification toast (suppressed behind full-frame modals to keep framing clean)
                if let Some(toast) = state.toast.as_deref() {
                    if !toast.is_empty()
                        && !matches!(
                            state.overlay,
                            UiOverlay::CharGen(_)
                                | UiOverlay::LevelUp(_)
                                | UiOverlay::Dialogue(_)
                                | UiOverlay::MessageBox(_)
                                | UiOverlay::SaveLoad(_)
                                | UiOverlay::Settings(_)
                                | UiOverlay::Cheats(_)
                                | UiOverlay::Death(_)
                                | UiOverlay::Ending(_)
                                | UiOverlay::CompanionWheel(_)
                                | UiOverlay::CompanionTransfer(_)
                                | UiOverlay::Caravan(_)
                                | UiOverlay::Casino(_)
                        )
                    {
                        let pad_x = 8.0 * s;
                        let pad_y = 4.0 * s;
                        let txt = cv.truncate(toast, s, w - 36.0 * s);
                        let tw = cv.measure(&txt, s);
                        let th = cv.text_h(s);
                        let bw = tw + pad_x * 2.0;
                        let bh = th + pad_y * 2.0;
                        let bx = (w - bw - 10.0 * s).max(10.0 * s);
                        let by = if right_stack_bottom > 10.0 * s {
                            right_stack_bottom + 5.0 * s
                        } else if bx < telemetry_right + 8.0 * s
                            && !matches!(state.overlay, UiOverlay::PipBoy(_) | UiOverlay::Pause(_))
                        {
                            telemetry_bottom + 6.0 * s
                        } else {
                            8.0 * s
                        };
                        cv.panel(bx, by, bw, bh, 1.5 * s, COL_BG, COL_AMBER_BRIGHT);
                        cv.text_shadow(bx + pad_x, by + pad_y, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
                    }
                }

                // 5. Modal overlays
                match &state.overlay {
                    UiOverlay::None
                    | UiOverlay::Loading(_)
                    | UiOverlay::MainMenu(_)
                    | UiOverlay::IntroCinematic(_) => {}
                    UiOverlay::MessageBox(mb) => draw_messagebox_overlay(&mut cv, w, h, s, lang, mb),
                    UiOverlay::Dialogue(dlg) => draw_dialogue_overlay(&mut cv, w, h, s, lang, dlg),
                    UiOverlay::CharGen(cg) => draw_chargen_overlay(&mut cv, w, h, s, lang, cg),
                    UiOverlay::LevelUp(lu) => draw_levelup_overlay(&mut cv, w, h, s, lang, lu),
                    UiOverlay::PipBoy(pb) => draw_pipboy_overlay(&mut cv, w, h, s, lang, pb),
                    UiOverlay::WeaponMod(wm) => draw_weapon_mod_overlay(&mut cv, w, h, s, lang, wm),
                    UiOverlay::Loot(loot) => draw_loot_overlay(&mut cv, w, h, s, lang, loot),
                    UiOverlay::Pickpocket(pp) => draw_pickpocket_overlay(&mut cv, w, h, s, lang, pp),
                    UiOverlay::Vats(vats) => draw_vats_overlay(&mut cv, w, h, s, lang, vats, telemetry_bottom),
                    UiOverlay::Barter(barter) => draw_barter_overlay(&mut cv, w, h, s, lang, barter),
                    UiOverlay::Lockpick(lp) => draw_lockpick_overlay(&mut cv, w, h, s, lang, lp),
                    UiOverlay::Terminal(term) => draw_terminal_overlay(&mut cv, w, h, s, lang, term),
                    UiOverlay::Craft(craft) => draw_craft_overlay(&mut cv, w, h, s, lang, craft),
                    UiOverlay::SleepWait(sw) => draw_sleep_wait_overlay(&mut cv, w, h, s, lang, sw),
                    UiOverlay::Pause(pause) => draw_pause_overlay(&mut cv, w, h, s, lang, pause),
                    UiOverlay::Cheats(cheats) => draw_cheats_overlay(&mut cv, w, h, s, lang, cheats),
                    UiOverlay::SaveLoad(sl) => draw_saveload_overlay(&mut cv, w, h, s, lang, sl),
                    UiOverlay::Settings(st) => draw_settings_overlay(&mut cv, w, h, s, lang, st),
                    UiOverlay::Death(death) => draw_death_overlay(&mut cv, w, h, s, lang, death),
                    UiOverlay::Ending(ending) => draw_ending_overlay(&mut cv, w, h, s, lang, ending),
                    UiOverlay::CompanionWheel(cw) => {
                        draw_companion_wheel_overlay(&mut cv, w, h, s, lang, cw)
                    }
                    UiOverlay::CompanionTransfer(ct) => {
                        draw_companion_transfer_overlay(&mut cv, w, h, s, lang, ct)
                    }
                    UiOverlay::Caravan(cvn) => draw_caravan_overlay(&mut cv, w, h, s, lang, cvn),
                    UiOverlay::Casino(csn) => draw_casino_overlay(&mut cv, w, h, s, lang, csn),
                }

                cv.verts
                }
            }
        };

        upload_font_atlas_dirty(gpu, &mut self.font, self.atlas_tex);
        if !verts.is_empty() {
            gpu.update_buffer(self.vbo, slice_as_bytes(&verts));
        }
        verts.len() as u32
    }

    pub fn draw_prepared(&self, pass: &mut Pass<'_>, vertex_count: u32, width: i32, height: i32) {
        if vertex_count == 0 {
            return;
        }
        let u = HudUniforms {
            screen: [width.max(1) as f32, height.max(1) as f32, 0.0, 0.0],
        };
        pass.set_pipeline(self.pipeline);
        pass.set_uniform(0, &u);
        pass.set_bindings(&Bindings {
            vertex_buffers: &[self.vbo],
            textures: &[self.atlas_tex],
            ..Default::default()
        });
        pass.draw(0, vertex_count, 1);
    }

    pub fn destroy(&mut self, gpu: &mut GfxDevice) {
        gpu.destroy_buffer(self.vbo);
        gpu.destroy_texture(self.atlas_tex);
        gpu.destroy_pipeline(self.pipeline);
        gpu.destroy_shader(self.shader);
    }
}

fn draw_ingame_hud(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    state: &HudState,
    telemetry_bottom: f32,
) -> f32 {
    let lang = state.lang;
    let th = cv.text_h(s);

    // 1. Center crosshair reticle
    let cx = (w * 0.5).floor();
    let cy = (h * 0.5).floor();
    let (ret_col, arm_len, gap) = match state.target {
        CrosshairTarget::None => ([255, 210, 110, 230], 7.0 * s, 4.0 * s),
        CrosshairTarget::Door => (COL_GREEN, 9.0 * s, 5.0 * s),
        CrosshairTarget::Actor | CrosshairTarget::Item | CrosshairTarget::Container => {
            (COL_AMBER_BRIGHT, 9.0 * s, 4.0 * s)
        }
        CrosshairTarget::Hostile | CrosshairTarget::Steal => (COL_RED_BRIGHT, 10.0 * s, 5.0 * s),
    };
    let thick = (1.5 * s).max(2.0);
    let out_col = [12, 9, 5, 200];
    cv.rect(cx - gap - arm_len - 1.0, cy - thick * 0.5 - 1.0, arm_len + 2.0, thick + 2.0, out_col);
    cv.rect(cx + gap - 1.0, cy - thick * 0.5 - 1.0, arm_len + 2.0, thick + 2.0, out_col);
    cv.rect(cx - thick * 0.5 - 1.0, cy - gap - arm_len - 1.0, thick + 2.0, arm_len + 2.0, out_col);
    cv.rect(cx - thick * 0.5 - 1.0, cy + gap - 1.0, thick + 2.0, arm_len + 2.0, out_col);

    cv.rect(cx - gap - arm_len, cy - thick * 0.5, arm_len, thick, ret_col);
    cv.rect(cx + gap, cy - thick * 0.5, arm_len, thick, ret_col);
    cv.rect(cx - thick * 0.5, cy - gap - arm_len, thick, arm_len, ret_col);
    cv.rect(cx - thick * 0.5, cy + gap, thick, arm_len, ret_col);
    if state.target != CrosshairTarget::None {
        cv.rect(cx - 1.0, cy - 1.0, 2.0, 2.0, ret_col);
    }

    // 1b. Authentic Fallout Stealth / Sneak indicator right above the crosshair
    if let Some(st) = state.stealth {
        let (label, col, border_col) = match st {
            StealthHudState::Hidden => (
                lang.pick("[ HIDDEN ]", "[ 隐藏 ]"),
                COL_GREEN_TEXT,
                COL_GREEN,
            ),
            StealthHudState::Detected => (
                lang.pick("[ DETECTED ]", "[ 已被发现 ]"),
                [255, 238, 148, 255],
                COL_AMBER_BRIGHT,
            ),
            StealthHudState::Caution => (
                lang.pick("[ CAUTION ]", "[ 注意 ]"),
                COL_AMBER_BRIGHT,
                COL_AMBER,
            ),
            StealthHudState::Danger => (
                lang.pick("[ DANGER ]", "[ 危险 ]"),
                COL_RED_BRIGHT,
                COL_RED,
            ),
        };
        let tw = cv.measure(label, s);
        let pad_x = 8.0 * s;
        let pad_y = 3.0 * s;
        let bw = tw + pad_x * 2.0;
        let bh = th + pad_y * 2.0;
        let bx = (cx - bw * 0.5).floor();
        let by = (cy - gap - arm_len - bh - 10.0 * s).floor();
        cv.panel(bx, by, bw, bh, 1.2 * s, [10, 8, 5, 196], border_col);
        cv.text_shadow(bx + pad_x, by + pad_y, s, label, col, COL_SHADOW);
    }

    // 2. Hitmarker flash & floating damage number
    if let Some(hm) = &state.hitmarker {
        if hm.alpha > 0.02 {
            let a = (hm.alpha.clamp(0.0, 1.0) * 255.0) as u8;
            let hc = if hm.sneak_crit {
                [255, 210, 66, a]
            } else if hm.headshot {
                [255, 88, 72, a]
            } else {
                [255, 232, 130, a]
            };
            let d = 5.0 * s;
            let t = 4.0 * s;
            cv.rect(cx - d - t, cy - d - t, t, 2.0, hc);
            cv.rect(cx + d, cy - d - t, t, 2.0, hc);
            cv.rect(cx - d - t, cy + d + t - 2.0, t, 2.0, hc);
            cv.rect(cx + d, cy + d + t - 2.0, t, 2.0, hc);

            let tw = cv.measure(&hm.label, s);
            let hm_y = if state.stealth.is_some() {
                (cy + gap + arm_len + 10.0 * s).floor()
            } else {
                (cy - 22.0 * s - th * 0.4).floor()
            };
            cv.text_shadow(
                (cx - tw * 0.5).floor(),
                hm_y,
                s,
                &hm.label,
                hc,
                [8, 6, 3, a],
            );
        }
    }

    // 3. Top-center Enemy HP Bar
    if let Some(eb) = &state.enemy_bar {
        let bw = (230.0 * s).min(w - 32.0 * s);
        let bh = th + 19.0 * s;
        let bx = ((w - bw) * 0.5).floor();
        let by = (telemetry_bottom + 8.0 * s).floor();
        let border = if eb.hostile { COL_RED } else { COL_AMBER };
        let title_col = if eb.hostile { COL_RED_BRIGHT } else { COL_AMBER_BRIGHT };
        cv.panel(bx, by, bw, bh, 1.5 * s, COL_BG, border);

        let hp_label = format!("{}  {:.0}/{:.0}", eb.name, eb.hp.ceil().max(0.0), eb.max_hp.max(1.0));
        let title = cv.truncate(&hp_label, s, bw - 16.0 * s);
        let tw = cv.measure(&title, s);
        cv.text_shadow((bx + (bw - tw) * 0.5).floor(), by + 4.0 * s, s, &title, title_col, COL_SHADOW);
        let frac = (eb.hp / eb.max_hp.max(1.0)).clamp(0.0, 1.0);
        cv.bar(
            bx + 8.0 * s,
            by + th + 8.0 * s,
            bw - 16.0 * s,
            6.0 * s,
            frac,
            if eb.hostile { COL_RED } else { COL_AMBER },
        );
    }

    // 4. Bottom-left HP + Fallout Compass Bar panel
    let bl_w = (218.0 * s).min(w * 0.46);
    let bl_h = (th * 2.0 + 38.0 * s).max(58.0 * s);
    let bl_x = 10.0 * s;
    let bl_y = (h - bl_h - 10.0 * s).floor();

    // Route A Phase 3: Compact Fallout `RAD` / Weather badge neatly above bottom-left HP bar
    let mut badge_y = bl_y - 4.0 * s;
    // Engine Stage 2: Compact Hardcore survival (`H2O`/`FOD`/`SLP`) badge stacked neatly above HP bar
    if let Some((hc_txt, sev)) = state.hardcore_badge.as_ref() {
        if !hc_txt.is_empty() {
            let hc_h = th + 8.0 * s;
            badge_y -= hc_h;
            let hc_col = match sev {
                2 => COL_RED_BRIGHT,
                1 => COL_AMBER_BRIGHT,
                _ => COL_GREEN_TEXT,
            };
            let hc_edge = match sev {
                2 => COL_RED,
                1 => COL_AMBER,
                _ => COL_GREEN,
            };
            let hw = (cv.measure(hc_txt, s) + 16.0 * s).min(bl_w + 34.0 * s);
            cv.panel(bl_x, badge_y, hw, hc_h, 1.2 * s, COL_BG, hc_edge);
            cv.text_shadow(
                bl_x + 8.0 * s,
                badge_y + 4.0 * s,
                s,
                &cv.truncate(hc_txt, s, hw - 12.0 * s),
                hc_col,
                COL_SHADOW,
            );
            badge_y -= 4.0 * s;
        }
    }
    if state.rads > 0.5 {
        let rad_h = th + 8.0 * s;
        badge_y -= rad_h;
        let rad_col = if state.rads >= 600.0 {
            COL_RED
        } else if state.rads >= 200.0 {
            COL_AMBER_BRIGHT
        } else {
            COL_GREEN
        };
        let rad_txt = match state.rad_stage_label.as_deref() {
            Some(lbl) if !lbl.is_empty() && state.rads >= 200.0 => {
                format!("RAD {:.0} · {}", state.rads, lbl)
            }
            _ => format!("RAD {:.0}", state.rads),
        };
        let rw = (cv.measure(&rad_txt, s) + 16.0 * s).min(bl_w);
        cv.panel(bl_x, badge_y, rw, rad_h, 1.2 * s, COL_BG, rad_col);
        cv.text_shadow(
            bl_x + 8.0 * s,
            badge_y + 4.0 * s,
            s,
            &cv.truncate(&rad_txt, s, rw - 12.0 * s),
            rad_col,
            COL_SHADOW,
        );
        badge_y -= 4.0 * s;
    }
    if let Some(wb) = state.weather_badge.as_deref() {
        if !wb.is_empty() {
            let wh = th + 7.0 * s;
            badge_y -= wh;
            let ww = (cv.measure(wb, s) + 14.0 * s).min(bl_w);
            cv.panel(bl_x, badge_y, ww, wh, 1.0 * s, COL_BG, COL_AMBER_DIM);
            cv.text_shadow(
                bl_x + 7.0 * s,
                badge_y + 3.5 * s,
                s,
                &cv.truncate(wb, s, ww - 10.0 * s),
                COL_AMBER,
                COL_SHADOW,
            );
        }
    }

    let hp_frac = (state.hp / state.max_hp.max(1.0)).clamp(0.0, 1.0);
    let hp_col = if hp_frac < 0.30 { COL_RED } else { COL_AMBER };
    cv.panel(bl_x, bl_y, bl_w, bl_h, 1.5 * s, COL_BG, hp_col);
    let hp_txt = format!(
        "{} {:.0}/{:.0}",
        lang.pick("HP", "生命"),
        state.hp.ceil().max(0.0),
        state.max_hp
    );
    cv.text_shadow(bl_x + 8.0 * s, bl_y + 4.0 * s, s, &hp_txt, COL_AMBER_BRIGHT, COL_SHADOW);
    let lvl_txt = match lang {
        UiLang::En => format!("L{} {}c", state.level, state.caps),
        UiLang::Zh => format!("Lv{} {}盖", state.level, state.caps),
    };
    let lvl_w = cv.measure(&lvl_txt, s);
    if bl_x + bl_w - 8.0 * s - lvl_w > bl_x + 8.0 * s + cv.measure(&hp_txt, s) + 4.0 * s {
        cv.text_shadow((bl_x + bl_w - 8.0 * s - lvl_w).floor(), bl_y + 4.0 * s, s, &lvl_txt, COL_AMBER, COL_SHADOW);
    }
    let hp_bar_y = bl_y + th + 7.0 * s;
    cv.bar(bl_x + 8.0 * s, hp_bar_y, bl_w - 16.0 * s, 6.0 * s, hp_frac, hp_col);

    // Authentic Fallout Compass Bar directly beneath the HP bar
    draw_compass_bar(
        cv,
        bl_x + 8.0 * s,
        hp_bar_y + 9.0 * s,
        bl_w - 16.0 * s,
        s,
        lang,
        &state.compass,
    );

    // 5. Bottom-right AP + Equipped Weapon & Ammo panel
    let br_w = (218.0 * s).min(w * 0.46);
    let br_h = (th * 2.0 + 25.0 * s).max(48.0 * s);
    let br_x = (w - br_w - 10.0 * s).floor();
    let br_y = (h - br_h - 10.0 * s).floor();

    // Engine Stage 2: Compact Active Ammo / Silencer & Faction Disguise badges stacked cleanly above bottom-right panel
    let mut br_badge_y = br_y - 4.0 * s;
    let ammo_strip = match (state.ammo_label.as_deref(), state.weapon_silenced) {
        (Some(al), true) if !al.is_empty() => Some(format!(
            "{}  {}",
            al,
            lang.pick("[SIL]", "[消音]")
        )),
        (Some(al), false) if !al.is_empty() => Some(al.to_string()),
        (None, true) => Some(lang.pick("[SILENCED]", "[已消音]").to_string()),
        _ => None,
    };
    if let Some(strip) = ammo_strip.as_deref() {
        let ah = th + 7.0 * s;
        br_badge_y -= ah;
        let aw = (cv.measure(strip, s) + 16.0 * s).min(br_w);
        let ax = (br_x + br_w - aw).floor();
        let edge = if state.weapon_silenced { COL_GREEN } else { COL_AMBER };
        let col = if state.weapon_silenced { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
        cv.panel(ax, br_badge_y, aw, ah, 1.1 * s, COL_BG, edge);
        cv.text_shadow(
            ax + 8.0 * s,
            br_badge_y + 3.5 * s,
            s,
            &cv.truncate(strip, s, aw - 12.0 * s),
            col,
            COL_SHADOW,
        );
        br_badge_y -= 4.0 * s;
    }
    if let Some((disg_txt, blown)) = state.disguise_badge.as_ref() {
        if !disg_txt.is_empty() {
            let dh = th + 7.0 * s;
            br_badge_y -= dh;
            let dw = (cv.measure(disg_txt, s) + 16.0 * s).min(br_w + 26.0 * s);
            let dx = (br_x + br_w - dw).floor();
            let (edge, col) = if *blown {
                (COL_RED, COL_RED_BRIGHT)
            } else {
                (COL_GREEN, COL_GREEN_TEXT)
            };
            cv.panel(dx, br_badge_y, dw, dh, 1.1 * s, COL_BG, edge);
            cv.text_shadow(
                dx + 8.0 * s,
                br_badge_y + 3.5 * s,
                s,
                &cv.truncate(disg_txt, s, dw - 12.0 * s),
                col,
                COL_SHADOW,
            );
        }
    }
    let ap_frac = (state.ap / state.max_ap.max(1.0)).clamp(0.0, 1.0);
    cv.panel(br_x, br_y, br_w, br_h, 1.5 * s, COL_BG, COL_AMBER);
    let ap_txt = format!(
        "{} {:.0}/{:.0}",
        lang.pick("AP", "行动"),
        state.ap.ceil().max(0.0),
        state.max_ap
    );
    cv.text_shadow(br_x + 8.0 * s, br_y + 4.0 * s, s, &ap_txt, COL_AMBER_BRIGHT, COL_SHADOW);
    if let Some(tag) = state.stance_tag.as_deref() {
        let tw = cv.measure(tag, s);
        let tcol = if tag.contains("SNEAK") || tag.contains("潜行") {
            COL_GREEN_TEXT
        } else {
            COL_AMBER_BRIGHT
        };
        cv.text_shadow((br_x + br_w - 8.0 * s - tw).floor(), br_y + 4.0 * s, s, tag, tcol, COL_SHADOW);
    }
    let ap_bar_y = br_y + th + 7.0 * s;
    cv.bar(br_x + 8.0 * s, ap_bar_y, br_w - 16.0 * s, 6.0 * s, ap_frac, COL_AMBER);
    let is_unarmed = state.weapon_name == "Unarmed" || state.weapon_name == "徒手";
    let ammo_str = if state.weapon_holstered && !is_unarmed {
        lang.pick("HOLSTER", "收枪").to_string()
    } else if is_unarmed {
        lang.pick("EMPTY", "空手").to_string()
    } else {
        match (state.ammo_clip, state.ammo_reserve) {
            (Some(clip), Some(res)) => format!("{clip}/{res}"),
            _ => lang.pick("MELEE", "近战").to_string(),
        }
    };
    let ammo_w = cv.measure(&ammo_str, s);
    let weap_max_px = (br_w - 22.0 * s - ammo_w).max(40.0 * s);
    let weap_short = cv.truncate(&state.weapon_name, s, weap_max_px);
    let weap_y = ap_bar_y + 9.0 * s;
    cv.text_shadow(
        br_x + 8.0 * s,
        weap_y,
        s,
        &weap_short,
        if state.weapon_holstered { COL_AMBER_DIM } else { COL_AMBER },
        COL_SHADOW,
    );
    cv.text_shadow(
        (br_x + br_w - 8.0 * s - ammo_w).floor(),
        weap_y,
        s,
        &ammo_str,
        if state.weapon_holstered { COL_AMBER_DIM } else { COL_AMBER_BRIGHT },
        COL_SHADOW,
    );

    // 6. Optional subtle first-time control hint strip
    let mut bottom_center_top = (h - bl_h - 14.0 * s).floor();
    if let Some(hint) = state.control_hint.as_deref() {
        if !hint.is_empty() {
            let pad_x = 8.0 * s;
            let pad_y = 4.0 * s;
            let txt = cv.truncate(hint, s, w - 36.0 * s);
            let tw = cv.measure(&txt, s);
            let bw = tw + pad_x * 2.0;
            let bh = th + pad_y * 2.0;
            let bx = ((w - bw) * 0.5).floor();
            let by = (bottom_center_top - bh - 4.0 * s).floor();
            cv.panel(bx, by, bw, bh, 1.0 * s, [14, 10, 6, 182], COL_AMBER_DIM);
            cv.text_shadow(bx + pad_x, by + pad_y, s, &txt, COL_AMBER, COL_SHADOW);
            bottom_center_top = by;
        }
    }

    // 7. Bottom-center interact prompt
    if let Some(prompt) = state.prompt.as_deref() {
        if !prompt.is_empty() {
            let (p_border, p_text) = match state.target {
                CrosshairTarget::Door => (COL_GREEN, COL_GREEN_TEXT),
                CrosshairTarget::Hostile | CrosshairTarget::Steal => (COL_RED, COL_RED_BRIGHT),
                _ => (COL_AMBER, COL_AMBER_BRIGHT),
            };
            let pad_x = 12.0 * s;
            let pad_y = 5.0 * s;
            let txt = cv.truncate(prompt, s, w - 40.0 * s);
            let tw = cv.measure(&txt, s);
            let bw = tw + pad_x * 2.0;
            let bh = th + pad_y * 2.0;
            let bx = ((w - bw) * 0.5).floor();
            let by = (bottom_center_top - bh - 6.0 * s).floor();
            cv.panel(bx, by, bw, bh, 1.5 * s, COL_BG, p_border);
            cv.text_shadow(bx + pad_x, by + pad_y, s, &txt, p_text, COL_SHADOW);
            bottom_center_top = by;
        }
    }

    bottom_center_top
}

fn draw_ingame_subtitles_and_banner(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    state: &HudState,
    telemetry_bottom: f32,
    bottom_center_top: f32,
) {
    let th = cv.text_h(s);
    // 7b. Non-intrusive bottom-center ambient NPC `HELLO` voice bark subtitle
    if let Some((speaker, line)) = &state.ambient_subtitle {
        if !line.is_empty() {
            let line_h = cv.line_h(s);
            let pad_x = 12.0 * s;
            let pad_y = 5.0 * s;
            let max_box_w = (w - 32.0 * s).min(540.0 * s);
            let full = if speaker.is_empty() {
                format!("\"{line}\"")
            } else {
                format!("{speaker}: \"{line}\"")
            };
            let wrapped: Vec<String> = cv
                .wrap(&full, s, max_box_w - pad_x * 2.0)
                .into_iter()
                .take(3)
                .collect();
            if !wrapped.is_empty() {
                let text_w = wrapped
                    .iter()
                    .map(|l| cv.measure(l, s))
                    .fold(0.0f32, f32::max);
                let bw = (text_w + pad_x * 2.0).min(max_box_w);
                let bh = (wrapped.len() as f32) * line_h + pad_y * 2.0 - 2.0 * s;
                let bx = ((w - bw) * 0.5).floor();
                let by = (bottom_center_top - bh - 6.0 * s).floor();
                cv.panel(bx, by, bw, bh, 1.2 * s, [12, 9, 5, 212], COL_AMBER_DIM);
                for (li, row) in wrapped.iter().enumerate() {
                    let rw = cv.measure(row, s);
                    let rx = (bx + (bw - rw) * 0.5).floor();
                    let ry = by + pad_y + (li as f32) * line_h;
                    let col = if li == 0 { COL_AMBER_BRIGHT } else { COL_AMBER };
                    cv.text_shadow(rx, ry, s, row, col, COL_SHADOW);
                }
            }
        }
    }

    // 8. Opening welcome card (drawn above `IMAD` / wake-up fade without a heavy darkening scrim)
    if let Some((title, subtitle, alpha)) = &state.intro_banner {
        let a = alpha.clamp(0.0, 1.0);
        if a > 0.01 {
            if state.imad_fade_rgba[3] < 0.25 && state.scene_fade_alpha < 0.25 {
                let fade_scrim = (a * 88.0) as u8;
                cv.rect(0.0, 0.0, w, h, [14, 10, 5, fade_scrim]);
            }
            let max_px = w - 64.0 * s;
            let t_txt = cv.truncate(title, s, max_px);
            let s_txt = cv.truncate(subtitle, s, max_px);
            let tw = cv.measure(&t_txt, s).max(cv.measure(&s_txt, s));
            let bw = (tw + 32.0 * s).min(w - 24.0 * s);
            let bh = th * 2.0 + 26.0 * s;
            let bx = ((w - bw) * 0.5).floor();
            let by = (telemetry_bottom + 24.0 * s).min(h * 0.24).floor();
            cv.double_panel(bx, by, bw, bh, s, COL_BG_MODAL, COL_AMBER_BRIGHT);
            let t_w = cv.measure(&t_txt, s);
            cv.text_shadow((bx + (bw - t_w) * 0.5).floor(), by + 9.0 * s, s, &t_txt, COL_AMBER_BRIGHT, COL_SHADOW);
            let s_w = cv.measure(&s_txt, s);
            cv.text_shadow((bx + (bw - s_w) * 0.5).floor(), by + th + 15.0 * s, s, &s_txt, COL_AMBER, COL_SHADOW);
        }
    }
}

const COMPASS_HALF_SPAN_DEG: f32 = 85.0;

#[inline]
fn wrap_compass_deg(deg: f32) -> f32 {
    let mut a = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

fn draw_compass_bar(
    cv: &mut HudCanvas<'_>,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
    lang: UiLang,
    compass: &CompassState,
) {
    let mid_x = x + w * 0.5;
    let half_w = w * 0.5;
    let rule_y = (y + 9.0 * s).floor();
    let rule_h = (1.5 * s).max(1.0);

    cv.rect(x, rule_y, w, rule_h, COL_AMBER);
    cv.rect(x, rule_y - 3.0 * s, rule_h, 7.0 * s, COL_AMBER);
    cv.rect(x + w - rule_h, rule_y - 3.0 * s, rule_h, 7.0 * s, COL_AMBER);

    for deg in (0..360).step_by(15) {
        let rel = wrap_compass_deg(deg as f32 - compass.player_yaw_deg);
        if rel.abs() > COMPASS_HALF_SPAN_DEG - 4.0 {
            continue;
        }
        let tx = (mid_x + (rel / COMPASS_HALF_SPAN_DEG) * half_w).floor();
        if deg % 45 == 0 {
            cv.rect(tx, rule_y - 2.5 * s, (1.5 * s).max(1.0), 5.5 * s, COL_AMBER);
        } else {
            cv.rect(tx, rule_y, (1.0 * s).max(1.0), 3.0 * s, COL_AMBER_DIM);
        }
    }

    cv.rect((mid_x - 1.0 * s).floor(), rule_y - 2.0 * s, (2.0 * s).max(2.0), 5.0 * s, COL_AMBER_BRIGHT);

    let cardinals = lang.compass_cardinals();
    let label_y = (rule_y + 4.0 * s).floor();
    for &(deg, lbl, primary) in &cardinals {
        let rel = wrap_compass_deg(deg - compass.player_yaw_deg);
        let lw = cv.measure(lbl, s);
        let lx = (mid_x + (rel / COMPASS_HALF_SPAN_DEG) * half_w - lw * 0.5).floor();
        if lx >= x + 1.0 && lx + lw <= x + w - 1.0 {
            let col = if primary { COL_AMBER_BRIGHT } else { COL_AMBER_DIM };
            cv.text_shadow(lx, label_y, s, lbl, col, COL_SHADOW);
        }
    }

    for &hrel in &compass.hostile_rel_degs {
        let u = (hrel / COMPASS_HALF_SPAN_DEG).clamp(-0.96, 0.96);
        let hx = (mid_x + u * half_w).floor();
        let tw = (3.0 * s).max(2.0);
        let th = (7.0 * s).max(6.0);
        cv.rect(hx - tw * 0.5 - 1.0, rule_y - th + 1.0, tw + 2.0, th + 1.0, COL_SHADOW);
        cv.rect(hx - tw * 0.5, rule_y - th + 2.0, tw, th - 1.0, COL_RED_BRIGHT);
    }

    if let Some(wrel) = compass.waypoint_rel_deg {
        let behind_left = wrel < -COMPASS_HALF_SPAN_DEG;
        let behind_right = wrel > COMPASS_HALF_SPAN_DEG;
        let u = (wrel / COMPASS_HALF_SPAN_DEG).clamp(-0.95, 0.95);
        let wx = (mid_x + u * half_w).floor();
        let tip_y = rule_y - 1.5 * s;

        if behind_left {
            cv.text_shadow(x + 1.0 * s, y - 2.0 * s, s, "<", COL_AMBER_BRIGHT, COL_SHADOW);
        } else if behind_right {
            let gw = cv.measure(">", s);
            cv.text_shadow((x + w - gw - 1.0 * s).floor(), y - 2.0 * s, s, ">", COL_AMBER_BRIGHT, COL_SHADOW);
        } else if compass.waypoint_is_door {
            let hh = 7.0 * s;
            let hw = 4.5 * s;
            let top_y = tip_y - hh;
            cv.thick_line(wx - hw, top_y, wx + hw, top_y, (1.5 * s).max(1.5), COL_AMBER_BRIGHT);
            cv.thick_line(wx - hw, top_y, wx, tip_y, (1.5 * s).max(1.5), COL_AMBER_BRIGHT);
            cv.thick_line(wx + hw, top_y, wx, tip_y, (1.5 * s).max(1.5), COL_AMBER_BRIGHT);
        } else {
            let steps = 5;
            for i in 0..steps {
                let frac = 1.0 - (i as f32) / (steps as f32);
                let rw = (9.0 * s * frac).max(2.0 * s);
                let ry = tip_y - (steps - i) as f32 * (1.4 * s);
                cv.rect((wx - rw * 0.5).floor(), ry.floor(), rw.ceil(), (1.6 * s).ceil(), COL_AMBER_BRIGHT);
            }
        }
    }
}

/// Authentic Fallout Dialogue Close-Up layout:
/// Keeps the CENTER BAND (26%..67% of viewport height) completely unobstructed so the speaking
/// NPC's face sits crisply framed between the top subtitle panel and bottom topic list!
fn draw_dialogue_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    dlg: &DialogueUiState,
) {
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let row_h = (th + 5.0 * s).round();
    let pad_x = 12.0 * s;
    let box_w = (w - 24.0 * s).min(600.0 * s);
    let box_x = ((w - box_w) * 0.5).floor();
    let inner_w = box_w - pad_x * 2.0;

    // Top Subtitle Panel — compact, anchored cleanly at top edge so NPC face stays centered below it
    let wrapped = cv.wrap(&dlg.text, s, inner_w);
    let max_sub_lines = if h < 520.0 { 4 } else { 4 };
    let vis_lines = wrapped.len().clamp(1, max_sub_lines);
    let header_h = th + 11.0 * s;
    let top_h = (header_h + (vis_lines as f32) * line_h + 10.0 * s).min(h * 0.27);
    let top_y = (8.0 * s).floor();
    cv.double_panel(box_x, top_y, box_w, top_h, s, COL_BG_DIALOGUE, COL_AMBER);

    // Speaker header + voice indicator + page label
    let mut right_tag = String::new();
    if dlg.voice_playing {
        right_tag.push_str(lang.pick("[VOICE] ", "[语音] "));
    }
    if let Some(pl) = dlg.page_label.as_deref() {
        right_tag.push_str(pl);
    }
    let has_cadence = dlg.voice_playing
        || dlg
            .active_lip_pose
            .map(|p| p.active && (p.jaw_open > 0.03 || p.lip_wide > 0.03 || p.lip_round > 0.03))
            .unwrap_or(false);
    let bars_w = if has_cadence { 26.0 * s } else { 0.0 };
    let right_w = if right_tag.is_empty() {
        bars_w
    } else {
        cv.measure(&right_tag, s) + bars_w + 8.0 * s
    };
    let spk_title = cv.truncate(&dlg.speaker, s, (inner_w - right_w).max(60.0 * s));
    cv.text_shadow(box_x + pad_x, top_y + 6.0 * s, s, &spk_title, COL_AMBER_BRIGHT, COL_SHADOW);
    if has_cadence {
        let pose = dlg.active_lip_pose.unwrap_or(LipPose {
            jaw_open: 0.45,
            lip_round: 0.25,
            lip_wide: 0.30,
            active: true,
            ..LipPose::default()
        });
        let amps = [
            (0.18 + pose.lip_wide * 0.72).clamp(0.15, 1.0),
            (0.22 + pose.jaw_open * 0.75 + pose.lip_round * 0.15).clamp(0.18, 1.0),
            (0.25 + pose.jaw_open * 0.90).clamp(0.20, 1.0),
            (0.20 + pose.lip_round * 0.72 + pose.jaw_open * 0.22).clamp(0.18, 1.0),
            (0.16 + pose.brow_raise * 0.55 + pose.lip_wide * 0.35).clamp(0.15, 1.0),
        ];
        let bw = (2.8 * s).max(2.0);
        let gap = (1.6 * s).max(1.0);
        let max_bh = (th * 0.86).max(6.0);
        let rw_only = if right_tag.is_empty() {
            0.0
        } else {
            cv.measure(&right_tag, s) + 5.0 * s
        };
        let bx0 = box_x + box_w - pad_x - rw_only - (amps.len() as f32) * (bw + gap);
        let by_mid = top_y + 6.0 * s + th * 0.52;
        for (bi, &amp) in amps.iter().enumerate() {
            let bh = (max_bh * amp).max(2.0);
            let bx = bx0 + (bi as f32) * (bw + gap);
            let col = if bi == 2 { COL_GREEN_TEXT } else { COL_AMBER };
            cv.rect(bx, by_mid - bh * 0.5, bw, bh, col);
        }
    }
    if !right_tag.is_empty() {
        let rw = cv.measure(&right_tag, s);
        let rcol = if dlg.voice_playing { COL_GREEN_TEXT } else { COL_AMBER_DIM };
        cv.text_shadow(box_x + box_w - pad_x - rw, top_y + 6.0 * s, s, &right_tag, rcol, COL_SHADOW);
    }
    cv.rect(box_x + pad_x, top_y + th + 9.0 * s, inner_w, (1.0 * s).max(1.0), COL_AMBER_DIM);

    for (i, line) in wrapped.iter().take(vis_lines).enumerate() {
        let ly = top_y + header_h + 3.0 * s + (i as f32) * line_h;
        if ly + th <= top_y + top_h - 4.0 * s {
            cv.text_shadow(box_x + pad_x, ly, s, line, COL_AMBER_BRIGHT, COL_SHADOW);
        }
    }

    // Bottom Choice Panel — anchored at bottom edge, max 5 rows so NPC face stays fully visible above it
    let max_rows = if h < 520.0 { 5 } else { 6 };
    let choice_count = if dlg.has_more_pages {
        1
    } else {
        dlg.choices.len().min(max_rows).max(1)
    };
    let footer_h = th + 8.0 * s;
    let bot_h = (10.0 * s + (choice_count as f32) * row_h + footer_h + 4.0 * s).min(h * 0.34);
    let bot_y = (h - bot_h - 8.0 * s).max(top_y + top_h + 8.0 * s).floor();
    cv.double_panel(box_x, bot_y, box_w, bot_h, s, COL_BG_DIALOGUE, COL_AMBER);

    if dlg.has_more_pages {
        let ry = bot_y + 8.0 * s;
        cv.rect(box_x + 8.0 * s, ry - 1.5 * s, box_w - 16.0 * s, row_h - 1.0 * s, COL_AMBER);
        let cont = lang.pick("> [Continue]", "> [继续]");
        cv.text(box_x + pad_x, ry + 1.5 * s, s, cont, COL_DARK_TEXT);
    } else {
        let total = dlg.choices.len();
        let vis = (((bot_h - footer_h - 12.0 * s) / row_h).floor() as usize).clamp(1, max_rows);
        let scroll = if dlg.selected >= vis {
            dlg.selected + 1 - vis
        } else {
            0
        };
        for (vi, idx) in (scroll..(scroll + vis).min(total)).enumerate() {
            let ry = bot_y + 7.0 * s + (vi as f32) * row_h;
            let is_sel = idx == dlg.selected;
            let prefix = if is_sel { "> " } else { "  " };
            let skill_pass = dlg.choice_skill_pass.get(idx).copied().flatten();
            let label = format!("{prefix}{}", dlg.choices[idx]);
            let clipped = cv.truncate(&label, s, inner_w);
            if is_sel {
                let bg = match skill_pass {
                    Some(true) => COL_GREEN,
                    Some(false) => COL_RED_BRIGHT,
                    None => COL_AMBER,
                };
                cv.rect(box_x + 8.0 * s, ry - 1.0 * s, box_w - 16.0 * s, row_h - 1.0 * s, bg);
                cv.text(box_x + pad_x, ry + 1.5 * s, s, &clipped, COL_DARK_TEXT);
            } else {
                let col = match skill_pass {
                    Some(true) => COL_GREEN_TEXT,
                    Some(false) => COL_RED_BRIGHT,
                    None => COL_AMBER_BRIGHT,
                };
                cv.text_shadow(box_x + pad_x, ry + 1.5 * s, s, &clipped, col, COL_SHADOW);
            }
        }
    }

    // Footer hint
    let hint = if dlg.has_more_pages {
        if dlg.can_back_exit {
            lang.pick("[A/Enter/E] Continue   [B/Esc] Exit", "[A/Enter/E] 继续   [B/Esc] 退出")
        } else {
            lang.pick("[A/Enter/E] Continue", "[A/Enter/E] 继续")
        }
    } else if dlg.can_back_exit {
        lang.pick(
            "[UP/DN] Select   [A/Enter/E] Choose   [B/Esc] Goodbye",
            "[上下] 选择对话   [A/Enter/E] 确认   [B/Esc] 告别",
        )
    } else {
        lang.pick(
            "[UP/DN] Select   [A/Enter/E] Choose",
            "[上下] 选择对话   [A/Enter/E] 确认",
        )
    };
    let hclip = cv.truncate(hint, s, inner_w);
    cv.text_shadow(box_x + pad_x, bot_y + bot_h - th - 6.0 * s, s, &hclip, COL_AMBER_DIM, COL_SHADOW);
}

/// Vit-o-matic Vigor Tester (`UiOverlay::CharGen`):
/// Step 1: Allocate 40 S.P.E.C.I.A.L. points with live HP/AP/Carry Weight/Skills preview.
/// Step 2: Select 3 Tag Skills (+15 each) from all 13 FNV skills.
/// Step 3: Choose Courier Name (presets + custom typing) & up to 2 classic FNV Traits.
fn draw_chargen_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    cg: &CharGenUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let pad = 12.0 * s;

    let pw = (w - 20.0 * s).min(616.0 * s);
    let ph = (h - 20.0 * s).min(384.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    // Header
    let hdr_y = py + 8.0 * s;
    let title = match cg.step {
        0 => lang.pick(
            "VIT-O-MATIC VIGOR TESTER  [1/3 S.P.E.C.I.A.L.]",
            "活力测试机 · [第 1/3 步: S.P.E.C.I.A.L. 属性]",
        ),
        1 => lang.pick(
            "VIT-O-MATIC VIGOR TESTER  [2/3 TAG SKILLS]",
            "活力测试机 · [第 2/3 步: 专长技能 (+15)]",
        ),
        _ => lang.pick(
            "DOC MITCHELL CHART  [3/3 NAME & TRAITS]",
            "米切尔医生病历 · [第 3/3 步: 信使姓名与特质]",
        ),
    };
    let traits_count = cg.traits.iter().filter(|&&b| b).count();
    let right_badge = match cg.step {
        0 => match lang {
            UiLang::En => format!("POINTS LEFT: {}", cg.points_remaining),
            UiLang::Zh => format!("剩余点数: {}", cg.points_remaining),
        },
        1 => {
            let tagged = cg.tag_skills.iter().filter(|&&b| b).count();
            match lang {
                UiLang::En => format!("TAGGED: {tagged}/3"),
                UiLang::Zh => format!("已选专长: {tagged}/3"),
            }
        }
        _ => match lang {
            UiLang::En => format!("TRAITS: {traits_count}/2"),
            UiLang::Zh => format!("已选特质: {traits_count}/2"),
        },
    };
    let rw = cv.measure(&right_badge, s);
    let tclip = cv.truncate(title, s, (pw - pad * 2.0 - rw - 10.0 * s).max(80.0 * s));
    cv.text_shadow(px + pad, hdr_y, s, &tclip, COL_AMBER_BRIGHT, COL_SHADOW);
    let bcol = if (cg.step == 0 && cg.points_remaining == 0)
        || (cg.step == 1 && cg.tag_skills.iter().filter(|&&b| b).count() == 3)
        || (cg.step >= 2 && traits_count > 0)
    {
        COL_GREEN_TEXT
    } else {
        COL_AMBER_BRIGHT
    };
    cv.text_shadow(px + pw - pad - rw, hdr_y, s, &right_badge, bcol, COL_SHADOW);

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    if cg.step == 0 {
        let left_w = ((pw - pad * 3.0) * 0.54).floor();
        let right_x = px + pad * 2.0 + left_w;
        let right_w = (px + pw - pad - right_x).max(100.0 * s);
        cv.rect(right_x - 6.0 * s, content_top, (1.0 * s).max(1.0), footer_y - content_top - 8.0 * s, COL_AMBER_DIM);

        let avail_h = (footer_y - content_top - 22.0 * s).max(120.0 * s);
        let row_h = (avail_h / 7.0).clamp(th + 6.0 * s, 32.0 * s);
        for i in 0..7 {
            let ry = content_top + 4.0 * s + (i as f32) * row_h;
            let is_sel = i == cg.special_selected;
            let val = cg.special[i];
            let name = lang.special_full(i);
            let val_str = format!("< {:>2} >", val);
            let vw = cv.measure(&val_str, s);
            let bar_w = (left_w * 0.30).max(46.0 * s);
            let name_max = (left_w - vw - bar_w - 18.0 * s).max(48.0 * s);
            let nclip = cv.truncate(name, s, name_max);

            if is_sel {
                cv.rect(px + pad - 3.0 * s, ry - 1.5 * s, left_w + 4.0 * s, row_h - 3.0 * s, COL_AMBER);
                cv.text(px + pad, ry + 2.0 * s, s, &nclip, COL_DARK_TEXT);
                cv.text(px + pad + left_w - bar_w - vw - 8.0 * s, ry + 2.0 * s, s, &val_str, COL_DARK_TEXT);
            } else {
                cv.text_shadow(px + pad, ry + 2.0 * s, s, &nclip, COL_AMBER_BRIGHT, COL_SHADOW);
                cv.text_shadow(px + pad + left_w - bar_w - vw - 8.0 * s, ry + 2.0 * s, s, &val_str, COL_AMBER, COL_SHADOW);
            }
            let bar_x = px + pad + left_w - bar_w - 2.0 * s;
            let bar_y = ry + (th * 0.25).max(3.0 * s);
            if is_sel {
                cv.rect(bar_x, bar_y, bar_w, 7.0 * s, [132, 92, 28, 220]);
                let fw = (bar_w * (val as f32 / 10.0).clamp(0.0, 1.0)).floor();
                if fw > 0.5 {
                    cv.rect(bar_x, bar_y, fw, 7.0 * s, COL_DARK_TEXT);
                }
            } else {
                cv.bar(bar_x, bar_y, bar_w, 7.0 * s, (val as f32 / 10.0).clamp(0.0, 1.0), COL_AMBER_BRIGHT);
            }
        }

        // Right column: Description + Live Vitals & Derived Skills preview
        let mut ry = content_top + 4.0 * s;
        let sel_name = lang.special_full(cg.special_selected.min(6));
        cv.text_shadow(right_x, ry, s, sel_name, COL_AMBER_BRIGHT, COL_SHADOW);
        ry += line_h + 2.0 * s;
        for line in cv.wrap(lang.special_desc(cg.special_selected.min(6)), s, right_w).into_iter().take(3) {
            cv.text_shadow(right_x, ry, s, &line, COL_AMBER, COL_SHADOW);
            ry += line_h;
        }
        ry += 4.0 * s;
        cv.rect(right_x, ry, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        ry += 6.0 * s;

        cv.text_shadow(right_x, ry, s, lang.pick("DERIVED VITALS", "衍生属性预览"), COL_GREEN_TEXT, COL_SHADOW);
        ry += line_h + 1.0 * s;
        let vitals = [
            format!("{}: {:.0}", lang.pick("Max HP", "最大生命"), cg.max_hp_preview),
            format!("{}: {:.0}", lang.pick("Max AP", "最大行动"), cg.max_ap_preview),
            format!("{}: {:.0}", lang.pick("Carry Wt", "负重上限"), cg.carry_weight_preview),
        ];
        for v in &vitals {
            cv.text_shadow(right_x, ry, s, &cv.truncate(v, s, right_w), COL_AMBER_BRIGHT, COL_SHADOW);
            ry += line_h;
        }

        ry += 4.0 * s;
        cv.rect(right_x, ry, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        ry += 6.0 * s;
        cv.text_shadow(right_x, ry, s, lang.pick("KEY SKILLS", "核心初始技能"), COL_GREEN_TEXT, COL_SHADOW);
        ry += line_h + 1.0 * s;

        // 2-column compact preview of 6 headline skills (Guns, Speech, Barter, Lockpick, Medicine, Explosives)
        let key_indices = [3usize, 10, 0, 4, 5, 2];
        let half_rw = (right_w - 6.0 * s) * 0.5;
        for (k, &sidx) in key_indices.iter().enumerate() {
            let col = k % 2;
            let row = k / 2;
            let sx = right_x + (col as f32) * (half_rw + 6.0 * s);
            let sy = ry + (row as f32) * line_h;
            if sy + th < footer_y - 18.0 * s {
                let sline = format!("{} {}", lang.skill_name(sidx), cg.skill_values[sidx]);
                cv.text_shadow(sx, sy, s, &cv.truncate(&sline, s, half_rw), COL_AMBER, COL_SHADOW);
            }
        }
    } else if cg.step == 1 {
        // Step 2: All 13 FNV Skills in 2 neat columns (7 left + 6 right) -> ZERO clipping at 640x480!
        let gap = 12.0 * s;
        let col_w = ((pw - pad * 2.0 - gap) * 0.5).floor();
        let left_x = px + pad;
        let right_x = left_x + col_w + gap;
        cv.rect(left_x + col_w + gap * 0.5, content_top, (1.0 * s).max(1.0), footer_y - content_top - 22.0 * s, COL_AMBER_DIM);

        let avail_h = (footer_y - content_top - 28.0 * s).max(120.0 * s);
        let row_h = (avail_h / 7.0).clamp(th + 5.0 * s, 30.0 * s);

        for idx in 0..13 {
            let (cx, row_i) = if idx < 7 {
                (left_x, idx)
            } else {
                (right_x, idx - 7)
            };
            let ry = content_top + 4.0 * s + (row_i as f32) * row_h;
            let is_sel = idx == cg.skill_selected;
            let tagged = cg.tag_skills[idx];
            let mark = if tagged { "[*]" } else { "[ ]" };
            let val_s = if tagged {
                format!("{} (+15)", cg.skill_values[idx])
            } else {
                format!("{}", cg.skill_values[idx])
            };
            let vw = cv.measure(&val_s, s);
            let left_lbl = format!("{mark} {}", lang.skill_name(idx));
            let lclip = cv.truncate(&left_lbl, s, (col_w - vw - 12.0 * s).max(40.0 * s));

            if is_sel {
                cv.rect(cx - 2.0 * s, ry - 1.5 * s, col_w + 4.0 * s, row_h - 3.0 * s, COL_AMBER);
                cv.text(cx + 2.0 * s, ry + 2.0 * s, s, &lclip, COL_DARK_TEXT);
                cv.text(cx + col_w - vw - 2.0 * s, ry + 2.0 * s, s, &val_s, COL_DARK_TEXT);
            } else {
                let col = if tagged { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
                cv.text_shadow(cx + 2.0 * s, ry + 2.0 * s, s, &lclip, col, COL_SHADOW);
                cv.text_shadow(cx + col_w - vw - 2.0 * s, ry + 2.0 * s, s, &val_s, col, COL_SHADOW);
            }
        }

        // Bottom-right confirm prompt slot (7th row of right column)
        let confirm_y = content_top + 4.0 * s + 6.0 * row_h;
        let tagged_count = cg.tag_skills.iter().filter(|&&b| b).count();
        let ready = tagged_count == 3;
        let c_txt = if ready {
            lang.pick("[X/Enter] NEXT: NAME & TRAITS ->", "[X/Enter] 下一步: 姓名与特质 ->")
        } else {
            lang.pick("Pick 3 Tag Skills (+15 each)", "请选择 3 项专长技能 (每项 +15)")
        };
        let c_col = if ready { COL_GREEN_TEXT } else { COL_AMBER_DIM };
        cv.text_shadow(right_x + 2.0 * s, confirm_y + 2.0 * s, s, &cv.truncate(c_txt, s, col_w), c_col, COL_SHADOW);
    } else {
        // Step 3: Courier Name selector (presets + custom typing) & up to 2 classic FNV Traits!
        let left_w = ((pw - pad * 3.0) * 0.51).floor();
        let right_x = px + pad * 2.0 + left_w;
        let right_w = (px + pw - pad - right_x).max(110.0 * s);
        cv.rect(
            right_x - 6.0 * s,
            content_top,
            (1.0 * s).max(1.0),
            footer_y - content_top - 8.0 * s,
            COL_AMBER_DIM,
        );

        let avail_h = (footer_y - content_top - 22.0 * s).max(130.0 * s);
        let row_h = (avail_h / 7.5).clamp(th + 5.0 * s, 32.0 * s);

        // Row 0: Courier Name row
        let name_y = content_top + 4.0 * s;
        let name_sel = cg.step3_selected == 0;
        let disp_name = if cg.custom_name_editing {
            format!("{}_", cg.courier_name)
        } else {
            cg.courier_name.clone()
        };
        let name_label = match lang {
            UiLang::En => format!("NAME: < {} >", disp_name),
            UiLang::Zh => format!("信使姓名: < {} >", disp_name),
        };
        let nclip = cv.truncate(&name_label, s, left_w - 4.0 * s);
        if name_sel {
            cv.rect(px + pad - 3.0 * s, name_y - 1.5 * s, left_w + 4.0 * s, row_h + 2.0 * s, COL_AMBER);
            cv.text(px + pad + 1.0 * s, name_y + 3.0 * s, s, &nclip, COL_DARK_TEXT);
        } else {
            cv.panel(px + pad - 3.0 * s, name_y - 1.5 * s, left_w + 4.0 * s, row_h + 2.0 * s, 1.0 * s, [24, 18, 10, 175], COL_AMBER_DIM);
            cv.text_shadow(px + pad + 1.0 * s, name_y + 3.0 * s, s, &nclip, COL_AMBER_BRIGHT, COL_SHADOW);
        }

        // Section divider between Name row and the 6 Traits
        let traits_top = name_y + row_h + 8.0 * s;
        cv.rect(px + pad - 2.0 * s, traits_top - 4.0 * s, left_w + 2.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

        for tid in 0..6u8 {
            let ry = traits_top + (tid as f32) * row_h;
            let is_sel = cg.step3_selected == (tid as usize + 1);
            let picked = cg.traits[tid as usize];
            let mark = if picked { "[*]" } else { "[ ]" };
            let tname = lang.trait_name(tid);
            let badge = if picked {
                lang.pick("ACTIVE", "已选")
            } else {
                ""
            };
            let bw = if badge.is_empty() { 0.0 } else { cv.measure(badge, s) + 6.0 * s };
            let lbl = format!("{mark} {tname}");
            let lclip = cv.truncate(&lbl, s, (left_w - bw - 6.0 * s).max(60.0 * s));

            if is_sel {
                cv.rect(px + pad - 3.0 * s, ry - 1.5 * s, left_w + 4.0 * s, row_h - 3.0 * s, COL_AMBER);
                cv.text(px + pad + 1.0 * s, ry + 2.0 * s, s, &lclip, COL_DARK_TEXT);
                if !badge.is_empty() {
                    cv.text(px + pad + left_w - bw + 2.0 * s, ry + 2.0 * s, s, badge, COL_DARK_TEXT);
                }
            } else {
                let col = if picked { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
                cv.text_shadow(px + pad + 1.0 * s, ry + 2.0 * s, s, &lclip, col, COL_SHADOW);
                if !badge.is_empty() {
                    cv.text_shadow(px + pad + left_w - bw + 2.0 * s, ry + 2.0 * s, s, badge, COL_GREEN_TEXT, COL_SHADOW);
                }
            }
        }

        // Right column: Selected Name / Trait details + Active Traits summary + Confirm prompt
        let mut ry = content_top + 4.0 * s;
        if cg.step3_selected == 0 {
            cv.text_shadow(right_x, ry, s, lang.pick("COURIER RECORD", "信使医疗档案"), COL_AMBER_BRIGHT, COL_SHADOW);
            ry += line_h + 2.0 * s;
            let mode_txt = if cg.custom_name_editing {
                lang.pick("MODE: CUSTOM (TYPE ON KEYBOARD)", "模式: 自定义（直接键盘输入）")
            } else {
                lang.pick("MODE: PRESET (< LEFT / RIGHT >)", "模式: 经典预设（方向左右切换）")
            };
            cv.text_shadow(right_x, ry, s, &cv.truncate(mode_txt, s, right_w), COL_GREEN_TEXT, COL_SHADOW);
            ry += line_h + 3.0 * s;
            let hint = lang.pick(
                "Presets: Courier Six, Mojave Ranger, Vegas Ghost, or Custom. Press Left/Right to switch, or type letters directly.",
                "可选预设：六号信使、莫哈韦游侠、维加斯幽灵，或选择自定义后直接用键盘输入名字。",
            );
            for line in cv.wrap(hint, s, right_w).into_iter().take(4) {
                cv.text_shadow(right_x, ry, s, &line, COL_AMBER, COL_SHADOW);
                ry += line_h;
            }
        } else {
            let tid = (cg.step3_selected - 1).min(5) as u8;
            let picked = cg.traits[tid as usize];
            let hdr = format!(
                "{}  {}",
                lang.trait_name(tid),
                if picked {
                    lang.pick("[SELECTED]", "[已启用]")
                } else {
                    lang.pick("[OPTIONAL]", "[可选]")
                }
            );
            let hcol = if picked { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
            cv.text_shadow(right_x, ry, s, &cv.truncate(&hdr, s, right_w), hcol, COL_SHADOW);
            ry += line_h + 2.0 * s;
            for line in cv.wrap(lang.trait_desc(tid), s, right_w).into_iter().take(5) {
                cv.text_shadow(right_x, ry, s, &line, COL_AMBER, COL_SHADOW);
                ry += line_h;
            }
        }

        // Active Traits & Confirm summary block in lower right
        let summary_y = (ry + 6.0 * s).max(content_top + 116.0 * s);
        if summary_y + line_h * 3.0 < footer_y - 12.0 * s {
            let mut sy = summary_y;
            cv.rect(right_x, sy, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
            sy += 6.0 * s;
            cv.text_shadow(
                right_x,
                sy,
                s,
                lang.pick("ACTIVE TRAITS (UP TO 2)", "已选特质与效果 (最多 2 项)"),
                COL_GREEN_TEXT,
                COL_SHADOW,
            );
            sy += line_h + 2.0 * s;
            let mut shown = 0usize;
            for tid in 0..6u8 {
                if cg.traits[tid as usize] && sy + th < footer_y - 34.0 * s {
                    let tline = format!("* {}: {}", lang.trait_name(tid), lang.trait_short_effect(tid));
                    cv.text_shadow(right_x, sy, s, &cv.truncate(&tline, s, right_w), COL_AMBER_BRIGHT, COL_SHADOW);
                    sy += line_h + 1.0 * s;
                    shown += 1;
                }
            }
            if shown == 0 && sy + th < footer_y - 34.0 * s {
                cv.text_shadow(
                    right_x,
                    sy,
                    s,
                    lang.pick("None selected (standard Courier)", "未选择特质（标准莫哈韦信使）"),
                    COL_AMBER_DIM,
                    COL_SHADOW,
                );
            }
        }

        // Bottom-right highlighted confirm callout
        let confirm_y = footer_y - th - 26.0 * s;
        if confirm_y > content_top + 96.0 * s {
            let c_txt = lang.pick("[Enter/X] CONFIRM & BEGIN!", "[Enter/X] 确认档案并开始冒险!");
            cv.panel(right_x - 2.0 * s, confirm_y - 2.0 * s, right_w + 2.0 * s, th + 8.0 * s, 1.0 * s, [18, 38, 18, 220], COL_GREEN);
            cv.text_shadow(right_x + 4.0 * s, confirm_y + 2.0 * s, s, &cv.truncate(c_txt, s, right_w - 8.0 * s), COL_GREEN_TEXT, COL_SHADOW);
        }
    }

    // Status message just above footer line
    if !cg.status_line.is_empty() {
        let st_y = footer_y - th - 9.0 * s;
        let sclip = cv.truncate(&cg.status_line, s, pw - pad * 2.0);
        cv.text_shadow(px + pad, st_y, s, &sclip, COL_GREEN_TEXT, COL_SHADOW);
    }

    let foot = match cg.step {
        0 => lang.pick(
            "[UP/DN] Stat  [L/R] Adjust  [A/Enter] Next: Tag Skills  [B/Esc] Close",
            "[上下] 选属性  [左右] 增减点数  [A/Enter] 下一步: 专长  [B/Esc] 关闭",
        ),
        1 => lang.pick(
            "[UP/DN/L/R] Skill  [A/Space] Toggle Tag  [X/Enter] Next: Traits  [B] Back",
            "[方向键] 选技能  [A/空格] 勾选专长  [X/Enter] 下一步: 特质  [B] 上一步",
        ),
        _ => lang.pick(
            "[UP/DN] Row  [L/R] Name Preset  [A/Space] Toggle Trait  [Enter] Confirm  [B] Back",
            "[上下] 选择  [左右] 切换姓名  [A/空格] 勾选特质  [Enter] 确认建角  [B] 上一步",
        ),
    };
    let fclip = cv.truncate(foot, s, pw - pad * 2.0);
    cv.text_shadow(px + pad, footer_y, s, &fclip, COL_AMBER_DIM, COL_SHADOW);
}

/// Level-Up & Perk Picker (`UiOverlay::LevelUp`):
/// Step 1: Distribute `10 + INT/2` skill points across the 13 FNV skills.
/// Step 2: Choose 1 starter Perk with live mechanical effect preview.
fn draw_levelup_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    lu: &LevelUpUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let pad = 12.0 * s;

    let pw = (w - 20.0 * s).min(616.0 * s);
    let ph = (h - 20.0 * s).min(368.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_GREEN);

    let hdr_y = py + 8.0 * s;
    let title = if lu.step == 0 {
        match lang {
            UiLang::En => format!("LEVEL {} UP!  [1/2 SKILL POINTS]", lu.new_level),
            UiLang::Zh => format!("升至 {} 级!  [第 1/2 步: 技能加点]", lu.new_level),
        }
    } else {
        match lang {
            UiLang::En => format!("LEVEL {} UP!  [2/2 SELECT A PERK]", lu.new_level),
            UiLang::Zh => format!("升至 {} 级!  [第 2/2 步: 选择特长]", lu.new_level),
        }
    };
    let badge = if lu.step == 0 {
        match lang {
            UiLang::En => format!("PTS LEFT: {}", lu.points_remaining),
            UiLang::Zh => format!("剩余技能点: {}", lu.points_remaining),
        }
    } else {
        lang.pick("PICK 1 PERK", "请选择 1 项特长").to_string()
    };
    let bw = cv.measure(&badge, s);
    let tclip = cv.truncate(&title, s, (pw - pad * 2.0 - bw - 10.0 * s).max(80.0 * s));
    cv.text_shadow(px + pad, hdr_y, s, &tclip, COL_GREEN_TEXT, COL_SHADOW);
    cv.text_shadow(
        px + pw - pad - bw,
        hdr_y,
        s,
        &badge,
        if lu.step == 0 && lu.points_remaining == 0 { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT },
        COL_SHADOW,
    );

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_GREEN);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    if lu.step == 0 {
        let gap = 12.0 * s;
        let col_w = ((pw - pad * 2.0 - gap) * 0.5).floor();
        let left_x = px + pad;
        let right_x = left_x + col_w + gap;
        cv.rect(left_x + col_w + gap * 0.5, content_top, (1.0 * s).max(1.0), footer_y - content_top - 22.0 * s, COL_AMBER_DIM);

        let avail_h = (footer_y - content_top - 28.0 * s).max(120.0 * s);
        let row_h = (avail_h / 7.0).clamp(th + 5.0 * s, 30.0 * s);

        for idx in 0..13 {
            let (cx, row_i) = if idx < 7 { (left_x, idx) } else { (right_x, idx - 7) };
            let ry = content_top + 4.0 * s + (row_i as f32) * row_h;
            let is_sel = idx == lu.skill_selected;
            let base = lu.base_skills[idx];
            let add = lu.added_skills[idx];
            let total = (base as u16 + add as u16).min(100) as u8;
            let val_s = if add > 0 {
                format!("{total} (+{add})")
            } else {
                format!("{total}")
            };
            let vw = cv.measure(&val_s, s);
            let lclip = cv.truncate(lang.skill_name(idx), s, (col_w - vw - 12.0 * s).max(40.0 * s));

            if is_sel {
                cv.rect(cx - 2.0 * s, ry - 1.5 * s, col_w + 4.0 * s, row_h - 3.0 * s, COL_AMBER);
                cv.text(cx + 2.0 * s, ry + 2.0 * s, s, &lclip, COL_DARK_TEXT);
                cv.text(cx + col_w - vw - 2.0 * s, ry + 2.0 * s, s, &val_s, COL_DARK_TEXT);
            } else {
                let col = if add > 0 { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
                cv.text_shadow(cx + 2.0 * s, ry + 2.0 * s, s, &lclip, col, COL_SHADOW);
                cv.text_shadow(cx + col_w - vw - 2.0 * s, ry + 2.0 * s, s, &val_s, col, COL_SHADOW);
            }
        }

        let next_y = content_top + 4.0 * s + 6.0 * row_h;
        let next_msg = if lu.points_remaining == 0 {
            if lu.has_pending_perk {
                lang.pick("[A/Enter] Next: Choose Perk ->", "[A/Enter] 下一步: 选择特长 ->")
            } else {
                lang.pick("[A/Enter] Confirm Skills!", "[A/Enter] 确认技能加点!")
            }
        } else {
            lang.pick("Use [L/R] to spend skill pts", "按 [左右] 分配/退回技能点")
        };
        let col = if lu.points_remaining == 0 { COL_GREEN_TEXT } else { COL_AMBER_DIM };
        cv.text_shadow(right_x + 2.0 * s, next_y + 2.0 * s, s, &cv.truncate(next_msg, s, col_w), col, COL_SHADOW);
    } else if !lu.esm_perks.is_empty() {
        // Step 2 (Route A Phase 3): Real scrollable `FalloutNV.esm` playable `PERK` picker!
        let left_w = ((pw - pad * 3.0) * 0.48).floor();
        let right_x = px + pad * 2.0 + left_w;
        let right_w = (px + pw - pad - right_x).max(100.0 * s);
        cv.rect(
            right_x - 6.0 * s,
            content_top,
            (1.0 * s).max(1.0),
            footer_y - content_top - 8.0 * s,
            COL_AMBER_DIM,
        );

        let avail_h = (footer_y - content_top - 22.0 * s).max(120.0 * s);
        let row_h = (th + 7.0 * s).max(22.0 * s);
        let max_rows = ((avail_h / row_h).floor() as usize).clamp(4, 11);
        let sel = lu.perk_selected.min(lu.esm_perks.len() - 1);
        let scroll = if sel >= max_rows {
            sel + 1 - max_rows
        } else {
            0
        };

        for (vi, idx) in (scroll..(scroll + max_rows).min(lu.esm_perks.len())).enumerate() {
            let p = &lu.esm_perks[idx];
            let ry = content_top + 4.0 * s + (vi as f32) * row_h;
            let is_sel = idx == sel;
            let lbl = format!("{} [Lv.{}]", p.name, p.min_level);
            let clip = cv.truncate(&lbl, s, left_w - 6.0 * s);
            if is_sel {
                cv.rect(
                    px + pad - 2.0 * s,
                    ry - 1.5 * s,
                    left_w + 4.0 * s,
                    row_h - 3.0 * s,
                    COL_GREEN,
                );
                cv.text(px + pad + 2.0 * s, ry + 2.0 * s, s, &clip, COL_DARK_TEXT);
            } else {
                cv.text_shadow(px + pad + 2.0 * s, ry + 2.0 * s, s, &clip, COL_AMBER_BRIGHT, COL_SHADOW);
            }
        }

        if lu.esm_perks.len() > max_rows {
            let count_txt = format!("{}/{}", sel + 1, lu.esm_perks.len());
            let cw = cv.measure(&count_txt, s);
            cv.text_shadow(
                px + pad + left_w - cw,
                footer_y - th - 10.0 * s,
                s,
                &count_txt,
                COL_AMBER_DIM,
                COL_SHADOW,
            );
        }

        let sp = &lu.esm_perks[sel];
        let mut ry = content_top + 6.0 * s;
        for line in cv.wrap(&sp.name, s, right_w).into_iter().take(2) {
            cv.text_shadow(right_x, ry, s, &line, COL_GREEN_TEXT, COL_SHADOW);
            ry += line_h + 1.0 * s;
        }
        let meta = match lang {
            UiLang::En => format!("Req. Lv.{}  |  {}  |  ESM PERK", sp.min_level, sp.rank_label),
            UiLang::Zh => format!("需要等级 {}  |  {}  |  ESM 专长", sp.min_level, sp.rank_label),
        };
        cv.text_shadow(right_x, ry, s, &cv.truncate(&meta, s, right_w), COL_AMBER, COL_SHADOW);
        ry += line_h + 3.0 * s;
        cv.rect(right_x, ry, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        ry += 7.0 * s;
        let desc_txt = if sp.desc.trim().is_empty() {
            lang.pick("Applies permanent Fallout: New Vegas perk bonus.", "提供永久废土专长加成。")
        } else {
            sp.desc.as_str()
        };
        for line in cv.wrap(desc_txt, s, right_w).into_iter().take(7) {
            if ry + th >= footer_y - 18.0 * s {
                break;
            }
            cv.text_shadow(right_x, ry, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
            ry += line_h + 2.0 * s;
        }
    } else {
        // Fallback: 7 starter Perks on left, full effect description on right
        let left_w = ((pw - pad * 3.0) * 0.48).floor();
        let right_x = px + pad * 2.0 + left_w;
        let right_w = (px + pw - pad - right_x).max(100.0 * s);
        cv.rect(right_x - 6.0 * s, content_top, (1.0 * s).max(1.0), footer_y - content_top - 8.0 * s, COL_AMBER_DIM);

        let avail_h = (footer_y - content_top - 22.0 * s).max(120.0 * s);
        let row_h = (avail_h / 7.0).clamp(th + 5.0 * s, 30.0 * s);

        for id in 0..7u8 {
            let ry = content_top + 4.0 * s + (id as f32) * row_h;
            let is_sel = (id as usize) == lu.perk_selected;
            let owned = lu.owned_perks.contains(&id);
            let tag = if owned { lang.pick(" [OWNED]", " [已有]") } else { "" };
            let lbl = format!("{}{tag}", lang.perk_name(id));
            let clip = cv.truncate(&lbl, s, left_w - 6.0 * s);
            if is_sel {
                cv.rect(px + pad - 2.0 * s, ry - 1.5 * s, left_w + 4.0 * s, row_h - 3.0 * s, COL_GREEN);
                cv.text(px + pad + 2.0 * s, ry + 2.0 * s, s, &clip, COL_DARK_TEXT);
            } else {
                let col = if owned { COL_AMBER_DIM } else { COL_AMBER_BRIGHT };
                cv.text_shadow(px + pad + 2.0 * s, ry + 2.0 * s, s, &clip, col, COL_SHADOW);
            }
        }

        let sel_id = (lu.perk_selected.min(6)) as u8;
        let mut ry = content_top + 6.0 * s;
        cv.text_shadow(right_x, ry, s, lang.perk_name(sel_id), COL_GREEN_TEXT, COL_SHADOW);
        ry += line_h + 4.0 * s;
        cv.rect(right_x, ry, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        ry += 8.0 * s;
        for line in cv.wrap(lang.perk_desc(sel_id), s, right_w).into_iter().take(5) {
            cv.text_shadow(right_x, ry, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
            ry += line_h + 2.0 * s;
        }
    }

    if !lu.status_line.is_empty() {
        let st_y = footer_y - th - 9.0 * s;
        cv.text_shadow(px + pad, st_y, s, &cv.truncate(&lu.status_line, s, pw - pad * 2.0), COL_AMBER_BRIGHT, COL_SHADOW);
    }

    let foot = if lu.step == 0 {
        lang.pick(
            "[UP/DN] Skill  [L/R] -/+ Pt  [A/Enter] Next / Confirm  [B/Esc] Defer",
            "[上下] 选技能  [左右] 减/加点  [A/Enter] 下一步/确认  [B/Esc] 暂缓",
        )
    } else {
        lang.pick(
            "[UP/DN] Select Perk  [A/Enter] Confirm Perk  [B] Back to Skills",
            "[上下] 选择特长  [A/Enter] 确认特长  [B] 返回技能加点",
        )
    };
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(foot, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_pipboy_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    pb: &PipBoyUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let row_h = cv.row_h(s);

    let pw = (w - 20.0 * s).min(612.0 * s);
    let ph = (h - 20.0 * s).min(412.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad_x = 12.0 * s;
    let hdr_y = py + 8.0 * s;
    cv.text_shadow(px + pad_x, hdr_y, s, "PIP-BOY 3000", COL_AMBER_BRIGHT, COL_SHADOW);

    // Unmistakable [L1] / [R1] 4-tab strip fitting crisply at 640×480!
    let r1_lbl = "[R1]";
    let l1_lbl = "[L1]";
    let r1_w = cv.measure(r1_lbl, s) + 5.0 * s;
    let l1_w = cv.measure(l1_lbl, s) + 5.0 * s;
    let tabs = [
        (PipBoyTab::Stats, lang.pick("1 STATS", "1 状态")),
        (PipBoyTab::Items, lang.pick("2 ITEMS", "2 物品")),
        (PipBoyTab::Data, lang.pick("3 DATA", "3 任务")),
        (PipBoyTab::Map, lang.pick("4 MAP", "4 地图")),
    ];
    let mut tx = px + pw - pad_x;
    tx -= r1_w;
    cv.text_shadow(tx + 2.0 * s, hdr_y, s, r1_lbl, COL_AMBER, COL_SHADOW);
    tx -= 3.0 * s;
    for (tab, label) in tabs.iter().rev() {
        let tw = cv.measure(label, s) + 10.0 * s;
        tx -= tw + 3.0 * s;
        let active = pb.tab == *tab;
        if active {
            cv.rect(tx, hdr_y - 3.0 * s, tw, th + 6.0 * s, COL_AMBER);
            cv.rect(tx, hdr_y - 4.5 * s, tw, (2.0 * s).max(1.5), COL_AMBER_BRIGHT);
            cv.text(tx + 5.0 * s, hdr_y, s, label, COL_DARK_TEXT);
        } else {
            cv.panel(tx, hdr_y - 2.0 * s, tw, th + 5.0 * s, 1.0 * s, COL_BG, COL_AMBER_DIM);
            cv.text_shadow(tx + 5.0 * s, hdr_y, s, label, COL_AMBER, COL_SHADOW);
        }
    }
    tx -= l1_w + 2.0 * s;
    if tx > px + pad_x + cv.measure("PIP-BOY 3000", s) + 4.0 * s {
        cv.text_shadow(tx + 2.0 * s, hdr_y, s, l1_lbl, COL_AMBER, COL_SHADOW);
    }

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    match pb.tab {
        PipBoyTab::Stats => {
            let left_w = ((pw - pad_x * 3.0) * 0.45).floor();
            let right_x = px + pad_x * 2.0 + left_w;
            let right_w = pw - (right_x - px) - pad_x;
            cv.rect(right_x - 6.0 * s, content_top, (1.0 * s).max(1.0), footer_y - content_top - 8.0 * s, COL_AMBER_DIM);

            let mut y = content_top + 4.0 * s;
            let courier_hdr = if pb.courier_name.is_empty() {
                lang.pick("COURIER STATUS", "信使状态").to_string()
            } else {
                format!("{}: {}", lang.pick("COURIER", "信使"), pb.courier_name)
            };
            cv.text_shadow(px + pad_x, y, s, &cv.truncate(&courier_hdr, s, left_w), COL_AMBER_BRIGHT, COL_SHADOW);
            y += line_h + 2.0 * s;

            let hp_line = format!("{}: {:.0} / {:.0}", lang.pick("HP", "生命"), pb.hp.ceil(), pb.max_hp);
            cv.text_shadow(px + pad_x, y, s, &hp_line, COL_AMBER_BRIGHT, COL_SHADOW);
            cv.bar(px + pad_x, y + th + 2.0 * s, left_w, 5.5 * s, (pb.hp / pb.max_hp.max(1.0)).clamp(0.0, 1.0), COL_AMBER);
            y += th + 10.0 * s;

            let ap_line = format!("{}: {:.0} / {:.0}", lang.pick("AP", "行动"), pb.ap.ceil(), pb.max_ap);
            cv.text_shadow(px + pad_x, y, s, &ap_line, COL_AMBER_BRIGHT, COL_SHADOW);
            cv.bar(px + pad_x, y + th + 2.0 * s, left_w, 5.5 * s, (pb.ap / pb.max_ap.max(1.0)).clamp(0.0, 1.0), COL_AMBER);
            y += th + 10.0 * s;

            // Route A Phase 3: Radiation Meter + Sickness Tier (`0..=1000` RADs)
            let rad_col = if pb.rads >= 600.0 {
                COL_RED
            } else if pb.rads >= 200.0 {
                COL_AMBER_BRIGHT
            } else {
                COL_GREEN
            };
            let rad_line = if pb.rads > 0.5 && !pb.rad_stage_label.is_empty() {
                format!("{}: {:.0}/1000 ({})", lang.pick("RAD", "辐射"), pb.rads, pb.rad_stage_label)
            } else {
                format!("{}: {:.0} / 1000", lang.pick("RAD", "辐射"), pb.rads)
            };
            cv.text_shadow(px + pad_x, y, s, &cv.truncate(&rad_line, s, left_w), rad_col, COL_SHADOW);
            cv.bar(px + pad_x, y + th + 2.0 * s, left_w, 5.5 * s, (pb.rads / 1000.0).clamp(0.0, 1.0), rad_col);
            y += th + 11.0 * s;

            // Route A Phase 3: 6-Limb Condition Grid (`BPTD` Head / Torso / Arms / Legs)
            cv.rect(px + pad_x, y, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
            y += 4.0 * s;
            let limb_hdr = lang.pick("LIMB CONDITION (BPTD)", "肢体健康度");
            cv.text_shadow(px + pad_x, y, s, limb_hdr, COL_GREEN_TEXT, COL_SHADOW);
            y += line_h + 1.0 * s;
            let limb_names_en = ["HEAD", "TORSO", "L.ARM", "R.ARM", "L.LEG", "R.LEG"];
            let limb_names_zh = ["头部", "躯干", "左臂", "右臂", "左腿", "右腿"];
            let half_lw = (left_w - 8.0 * s) * 0.5;
            for row in 0..3 {
                if y + th + 6.0 * s >= footer_y - 36.0 * s {
                    break;
                }
                for col in 0..2 {
                    let li = row * 2 + col;
                    let lx = px + pad_x + (col as f32) * (half_lw + 8.0 * s);
                    let cond = pb.limb_conditions[li].clamp(0.0, 100.0);
                    let crippled = cond <= 0.5;
                    let lcol = if crippled {
                        COL_RED
                    } else if cond < 50.0 {
                        COL_AMBER_BRIGHT
                    } else {
                        COL_GREEN
                    };
                    let lname = match lang {
                        UiLang::En => limb_names_en[li],
                        UiLang::Zh => limb_names_zh[li],
                    };
                    let ltxt = if crippled {
                        format!("{lname} {}", lang.pick("CRIP!", "残废!"))
                    } else {
                        format!("{lname} {:.0}%", cond)
                    };
                    cv.text_shadow(lx, y, s, &cv.truncate(&ltxt, s, half_lw), lcol, COL_SHADOW);
                    cv.bar(lx, y + th + 1.5 * s, half_lw, 4.0 * s, cond / 100.0, lcol);
                }
                y += th + 8.5 * s;
            }

            cv.rect(px + pad_x, y + 1.0 * s, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
            y += 5.0 * s;

            let mut rows = vec![
                format!("{}: {}   {}: {}/{}", lang.pick("LV", "等级"), pb.level, lang.pick("XP", "经验"), pb.xp, pb.xp_next),
                format!("{}: {:.1}   {}: {}", lang.pick("DT", "护甲"), pb.dt, lang.pick("CAPS", "瓶盖"), pb.caps),
                format!("{}: {:.1} / {:.0}", lang.pick("WEIGHT", "负重"), pb.weight.max(0.0), pb.max_weight),
            ];
            if pb.is_hardcore {
                rows.push(format!(
                    "{}: H2O {:.0} · FOD {:.0} · SLP {:.0}",
                    lang.pick("HC", "硬核"),
                    pb.dehydration_h2o,
                    pb.starvation_fod,
                    pb.sleep_deprivation_slp
                ));
            }
            for r in &rows {
                if y + th < footer_y - 8.0 * s {
                    let col = if pb.is_hardcore && r.contains("H2O") {
                        let worst = pb
                            .dehydration_h2o
                            .max(pb.starvation_fod)
                            .max(pb.sleep_deprivation_slp);
                        if worst >= 600.0 {
                            COL_RED_BRIGHT
                        } else if worst >= 200.0 {
                            COL_AMBER_BRIGHT
                        } else {
                            COL_GREEN_TEXT
                        }
                    } else {
                        COL_AMBER
                    };
                    cv.text_shadow(px + pad_x, y, s, &cv.truncate(r, s, left_w), col, COL_SHADOW);
                    y += line_h;
                }
            }
            if let Some((disg, blown)) = pb.disguise_label.as_ref() {
                if !disg.is_empty() && y + th < footer_y - 6.0 * s {
                    let dline = if *blown {
                        format!("{} ({})", disg, lang.pick("BLOWN", "已识破"))
                    } else {
                        disg.clone()
                    };
                    let dcol = if *blown { COL_RED_BRIGHT } else { COL_GREEN_TEXT };
                    cv.text_shadow(px + pad_x, y, s, &cv.truncate(&dline, s, left_w), dcol, COL_SHADOW);
                    y += line_h;
                }
            }

            if pb.pending_level_up && y + th + 6.0 * s < footer_y - 4.0 * s {
                let lu_txt = lang.pick("> [A/Enter] LEVEL UP READY!", "> [A/Enter] 升级加点已就绪!");
                cv.rect(px + pad_x - 2.0 * s, y + 1.0 * s, left_w + 4.0 * s, th + 5.0 * s, COL_GREEN);
                cv.text(px + pad_x + 2.0 * s, y + 3.5 * s, s, &cv.truncate(lu_txt, s, left_w - 4.0 * s), COL_DARK_TEXT);
                y += th + 10.0 * s;
            }

            // Faction Reputation standings (`REPU`) inside Pip-Boy STATS tab (when room allows)
            if !pb.reputations.is_empty() && y + line_h * 2.0 < footer_y - 4.0 * s {
                cv.rect(px + pad_x, y + 1.0 * s, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                y += 4.0 * s;
                cv.text_shadow(
                    px + pad_x,
                    y,
                    s,
                    lang.pick("REPUTATION", "阵营声望"),
                    COL_GREEN_TEXT,
                    COL_SHADOW,
                );
                y += line_h;
                for rep in pb.reputations.iter().take(2) {
                    if y + th >= footer_y - 4.0 * s {
                        break;
                    }
                    let row_txt = format!("{}: {}", rep.faction_name, rep.title);
                    let col = if rep.is_positive && !rep.is_negative {
                        COL_GREEN_TEXT
                    } else if rep.is_negative && !rep.is_positive {
                        COL_RED
                    } else {
                        COL_AMBER_BRIGHT
                    };
                    cv.text_shadow(
                        px + pad_x,
                        y,
                        s,
                        &cv.truncate(&row_txt, s, left_w),
                        col,
                        COL_SHADOW,
                    );
                    y += line_h;
                }
            }

            // Right column: S.P.E.C.I.A.L. + Active MGEF Buffs + Top Skills & Real ESM Perks
            let mut sy = content_top + 4.0 * s;
            cv.text_shadow(right_x, sy, s, "S.P.E.C.I.A.L.", COL_AMBER_BRIGHT, COL_SHADOW);
            sy += line_h + 1.0 * s;
            for i in 0..7 {
                let v = pb.special[i];
                let line = format!("{} {:>2}", lang.special_short(i), v);
                cv.text_shadow(right_x, sy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
                let lw = cv.measure("力量 10", s).max(52.0 * s);
                let bar_x = right_x + lw + 6.0 * s;
                let bar_w = (right_w - lw - 8.0 * s).max(36.0 * s);
                cv.bar(bar_x, sy + 2.0 * s, bar_w, 6.0 * s, (v as f32 / 10.0).clamp(0.0, 1.0), COL_AMBER);
                sy += line_h;
            }

            // Route A Phase 3: Active `MGEF`/`ALCH` Timed Buffs (`ActiveEffect`s)
            if !pb.active_effects.is_empty() && sy + line_h * 2.0 < footer_y - 8.0 * s {
                sy += 3.0 * s;
                cv.rect(right_x, sy, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                sy += 4.0 * s;
                cv.text_shadow(
                    right_x,
                    sy,
                    s,
                    lang.pick("ACTIVE EFFECTS (MGEF)", "生效状态效果"),
                    COL_GREEN_TEXT,
                    COL_SHADOW,
                );
                sy += line_h;
                for (label, rem_secs) in pb.active_effects.iter().take(3) {
                    if sy + th >= footer_y - 8.0 * s {
                        break;
                    }
                    let txt = format!("• {label} ({:.0}s)", rem_secs.ceil());
                    cv.text_shadow(
                        right_x,
                        sy,
                        s,
                        &cv.truncate(&txt, s, right_w),
                        COL_AMBER_BRIGHT,
                        COL_SHADOW,
                    );
                    sy += line_h;
                }
            }

            // Show top 6 skills (prioritizing tag skills) & ESM Perks below
            sy += 3.0 * s;
            if sy + line_h * 2.0 < footer_y - 6.0 * s {
                cv.rect(right_x, sy, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                sy += 4.0 * s;
                cv.text_shadow(right_x, sy, s, lang.pick("TOP SKILLS & PERKS", "核心技能与专长"), COL_GREEN_TEXT, COL_SHADOW);
                sy += line_h;

                let mut order: Vec<usize> = (0..13).collect();
                order.sort_by(|&a, &b| {
                    pb.tag_skills[b]
                        .cmp(&pb.tag_skills[a])
                        .then_with(|| pb.skills[b].cmp(&pb.skills[a]))
                });
                let half_rw = (right_w - 6.0 * s) * 0.5;
                let max_skill_rows = if pb.active_effects.is_empty() { 3 } else { 2 };
                for (k, &sidx) in order.iter().take(max_skill_rows * 2).enumerate() {
                    let col = k % 2;
                    let row = k / 2;
                    let sx = right_x + (col as f32) * (half_rw + 6.0 * s);
                    let r_y = sy + (row as f32) * line_h;
                    if r_y + th < footer_y - 6.0 * s {
                        let star = if pb.tag_skills[sidx] { "*" } else { "" };
                        let sline = format!("{star}{} {}", lang.skill_name(sidx), pb.skills[sidx]);
                        let scol = if pb.tag_skills[sidx] { COL_GREEN_TEXT } else { COL_AMBER };
                        cv.text_shadow(sx, r_y, s, &cv.truncate(&sline, s, half_rw), scol, COL_SHADOW);
                    }
                }
                let mut extra_y = sy + (max_skill_rows as f32) * line_h + 2.0 * s;
                if !pb.traits.is_empty() && extra_y + th < footer_y - 5.0 * s {
                    let tnames: Vec<&str> = pb.traits.iter().map(|&id| lang.trait_name(id)).collect();
                    let tline = format!("{}: {}", lang.pick("Traits", "特质"), tnames.join(", "));
                    cv.text_shadow(right_x, extra_y, s, &cv.truncate(&tline, s, right_w), COL_GREEN_TEXT, COL_SHADOW);
                    extra_y += line_h;
                }
                let mut all_perks: Vec<String> = pb.esm_perk_names.clone();
                for &id in &pb.perks {
                    let s_name = lang.perk_name(id).to_string();
                    if !all_perks.contains(&s_name) {
                        all_perks.push(s_name);
                    }
                }
                if !all_perks.is_empty() && extra_y + th < footer_y - 5.0 * s {
                    let pline = format!("{}: {}", lang.pick("Perks", "专长"), all_perks.join(", "));
                    cv.text_shadow(right_x, extra_y, s, &cv.truncate(&pline, s, right_w), COL_AMBER_BRIGHT, COL_SHADOW);
                }
            }
        }
        PipBoyTab::Items => {
            let cats = [
                lang.pick("ALL", "全部"),
                lang.pick("WEAP", "武器"),
                lang.pick("ARMO", "护甲"),
                lang.pick("AID", "药品"),
                lang.pick("AMMO", "弹药"),
                lang.pick("MISC", "杂项"),
            ];
            let mut cx = px + pad_x;
            let cat_y = content_top + 2.0 * s;
            for (i, label) in cats.iter().enumerate() {
                let cw = cv.measure(label, s) + 8.0 * s;
                if i == pb.item_category_idx {
                    cv.rect(cx, cat_y - 1.5 * s, cw, th + 3.0 * s, COL_AMBER);
                    cv.text(cx + 4.0 * s, cat_y, s, label, COL_DARK_TEXT);
                } else {
                    cv.text_shadow(cx + 4.0 * s, cat_y, s, label, COL_AMBER_DIM, COL_SHADOW);
                }
                cx += cw + 3.0 * s;
            }
            let wg_str = match lang {
                UiLang::En => format!("WG {:.0}/{:.0}  CAPS {}", pb.weight, pb.max_weight, pb.caps),
                UiLang::Zh => format!("负重 {:.0}/{:.0}  瓶盖 {}", pb.weight, pb.max_weight, pb.caps),
            };
            let wg_w = cv.measure(&wg_str, s);
            if px + pw - pad_x - wg_w > cx + 4.0 * s {
                cv.text_shadow(px + pw - pad_x - wg_w, cat_y, s, &wg_str, COL_AMBER, COL_SHADOW);
            }

            let list_y = cat_y + th + 8.0 * s;
            let list_h = (footer_y - list_y - 8.0 * s).max(40.0 * s);
            let left_w = ((pw - pad_x * 3.0) * 0.56).floor();
            let right_x = px + pad_x * 2.0 + left_w;
            let right_w = pw - (right_x - px) - pad_x;
            cv.rect(right_x - 6.0 * s, list_y, (1.0 * s).max(1.0), list_h, COL_AMBER_DIM);

            let max_rows = ((list_h / row_h).floor() as usize).clamp(4, 15);
            if pb.items.is_empty() {
                cv.text_shadow(px + pad_x, list_y + 6.0 * s, s, lang.pick("(No items)", "(此分类无物品)"), COL_AMBER_DIM, COL_SHADOW);
            } else {
                let scroll = if pb.item_selected >= max_rows {
                    pb.item_selected + 1 - max_rows
                } else {
                    0
                };
                for (vi, idx) in (scroll..(scroll + max_rows).min(pb.items.len())).enumerate() {
                    let item = &pb.items[idx];
                    let ry = list_y + (vi as f32) * row_h;
                    let is_sel = idx == pb.item_selected;
                    let eq = if item.equipped { "[E] " } else { "    " };
                    let qty = if item.count > 1 { format!(" ({})", item.count) } else { String::new() };
                    let label = format!("{eq}{}{qty}", item.name);
                    let clipped = cv.truncate(&label, s, left_w - 4.0 * s);
                    if is_sel {
                        cv.rect(px + pad_x - 2.0 * s, ry - 1.0 * s, left_w + 2.0 * s, row_h - 1.0 * s, COL_AMBER);
                        cv.text(px + pad_x, ry + 1.5 * s, s, &clipped, COL_DARK_TEXT);
                    } else {
                        let col = if item.equipped { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
                        cv.text_shadow(px + pad_x, ry + 1.5 * s, s, &clipped, col, COL_SHADOW);
                    }
                }
            }

            if let Some(sel) = pb.items.get(pb.item_selected) {
                let mut dy = list_y + 2.0 * s;
                for line in cv.wrap(&sel.name, s, right_w).into_iter().take(2) {
                    cv.text_shadow(right_x, dy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
                    dy += line_h;
                }
                if sel.equipped {
                    cv.text_shadow(right_x, dy, s, lang.pick("[EQUIPPED]", "[已装备]"), COL_GREEN_TEXT, COL_SHADOW);
                    dy += line_h;
                }
                if let Some(cond) = sel.condition {
                    let c = cond.clamp(0.0, 100.0);
                    let ccol = if c < 35.0 {
                        COL_RED
                    } else if c < 70.0 {
                        COL_AMBER_BRIGHT
                    } else {
                        COL_GREEN
                    };
                    let clbl = format!("{}: {:.0}%", lang.pick("CND", "耐久度"), c);
                    cv.text_shadow(right_x, dy, s, &clbl, ccol, COL_SHADOW);
                    cv.bar(right_x, dy + th + 2.0 * s, right_w, 5.0 * s, c / 100.0, ccol);
                    dy += th + 10.0 * s;
                }
                cv.rect(right_x, dy + 2.0 * s, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                dy += 7.0 * s;
                for line in &sel.detail_lines {
                    if dy + th < list_y + list_h - th - 4.0 * s {
                        cv.text_shadow(right_x, dy, s, &cv.truncate(line, s, right_w), COL_AMBER, COL_SHADOW);
                        dy += line_h + 1.0 * s;
                    }
                }
                if !sel.action_hint.is_empty() {
                    cv.text_shadow(
                        right_x,
                        list_y + list_h - th - 2.0 * s,
                        s,
                        &cv.truncate(&sel.action_hint, s, right_w),
                        COL_AMBER_BRIGHT,
                        COL_SHADOW,
                    );
                }
            }
        }
        PipBoyTab::Data => {
            let inner_w = pw - pad_x * 2.0;
            let mut y = content_top + 3.0 * s;

            // Compact Pip-Boy Radio Tuner Banner across top
            let station_name = lang.radio_station_name(pb.radio_station);
            let radio_line = match &pb.radio_track {
                Some(trk) if pb.radio_station != 0 => format!(
                    "{}: {}  ♪ {}",
                    lang.pick("RADIO", "电台"),
                    station_name,
                    trk
                ),
                _ => format!("{}: {}", lang.pick("RADIO", "电台"), station_name),
            };
            let radio_h = th + 8.0 * s;
            let radio_edge = if pb.radio_station == 2 { COL_GREEN } else { COL_AMBER };
            cv.panel(px + pad_x, y, inner_w, radio_h, 1.0 * s, [24, 18, 10, 220], radio_edge);
            let radio_col = if pb.radio_station == 2 {
                COL_GREEN_TEXT
            } else if pb.radio_station == 1 {
                COL_AMBER_BRIGHT
            } else {
                COL_AMBER_DIM
            };
            cv.text_shadow(
                px + pad_x + 8.0 * s,
                y + 4.0 * s,
                s,
                &cv.truncate(&radio_line, s, inner_w - 16.0 * s),
                radio_col,
                COL_SHADOW,
            );
            y += radio_h + 7.0 * s;

            // Two-column layout: Left = Unified selectable Quests + Radio/Save/Fast-Travel list,
            // Right = Selected Quest details & active tracking indicator!
            let list_h = (footer_y - y - 7.0 * s).max(60.0 * s);
            let left_w = ((pw - pad_x * 3.0) * 0.56).floor();
            let right_x = px + pad_x * 2.0 + left_w;
            let right_w = pw - (right_x - px) - pad_x;
            cv.rect(right_x - 6.0 * s, y, (1.0 * s).max(1.0), list_h, COL_AMBER_DIM);

            cv.text_shadow(
                px + pad_x,
                y,
                s,
                lang.pick("QUESTS & PIP-BOY DATA", "任务追踪 · 电台与快速旅行"),
                COL_AMBER_BRIGHT,
                COL_SHADOW,
            );
            let rows_top = y + line_h + 3.0 * s;
            let rows_h = (footer_y - rows_top - 6.0 * s).max(40.0 * s);
            let avail_rows = ((rows_h / row_h).floor() as usize).clamp(4, 14);

            let total_rows = pb.quests.len() + pb.data_actions.len();
            let sel_idx = pb.data_selected.min(total_rows.saturating_sub(1));
            let scroll = if sel_idx >= avail_rows {
                sel_idx + 1 - avail_rows
            } else {
                0
            };

            for (vi, idx) in (scroll..(scroll + avail_rows).min(total_rows)).enumerate() {
                let ry = rows_top + (vi as f32) * row_h;
                let is_sel = idx == sel_idx;
                if idx < pb.quests.len() {
                    let q = &pb.quests[idx];
                    let badge = if q.tracked {
                        lang.pick("▶ ", "▶ ")
                    } else if q.completed {
                        lang.pick("[✓] ", "[完] ")
                    } else {
                        "  "
                    };
                    let label = cv.truncate(&format!("{badge}{}", q.title), s, left_w - 4.0 * s);
                    if is_sel {
                        cv.rect(px + pad_x - 2.0 * s, ry - 1.0 * s, left_w + 2.0 * s, row_h - 1.0 * s, COL_AMBER);
                        cv.text(px + pad_x, ry + 1.5 * s, s, &label, COL_DARK_TEXT);
                    } else {
                        let col = if q.tracked {
                            COL_GREEN_TEXT
                        } else if q.completed {
                            COL_AMBER_DIM
                        } else {
                            COL_AMBER_BRIGHT
                        };
                        cv.text_shadow(px + pad_x, ry + 1.5 * s, s, &label, col, COL_SHADOW);
                    }
                } else {
                    let act_i = idx - pb.quests.len();
                    let prefix = if is_sel { "> " } else { "· " };
                    let label = cv.truncate(&format!("{prefix}{}", pb.data_actions[act_i]), s, left_w - 4.0 * s);
                    if is_sel {
                        cv.rect(px + pad_x - 2.0 * s, ry - 1.0 * s, left_w + 2.0 * s, row_h - 1.0 * s, COL_AMBER);
                        cv.text(px + pad_x, ry + 1.5 * s, s, &label, COL_DARK_TEXT);
                    } else {
                        cv.text_shadow(px + pad_x, ry + 1.5 * s, s, &label, COL_AMBER, COL_SHADOW);
                    }
                }
            }

            // Right detail pane: selected quest objective & active-tracking status!
            let mut dy = y;
            if sel_idx < pb.quests.len() {
                let q = &pb.quests[sel_idx];
                let status_badge = if q.tracked {
                    (lang.pick("[▶ TRACKED QUEST]", "[▶ 当前追踪任务]"), COL_GREEN_TEXT)
                } else if q.completed {
                    (lang.pick("[COMPLETED]", "[已完成]"), COL_AMBER_DIM)
                } else {
                    (lang.pick("[ACTIVE QUEST]", "[进行中任务]"), COL_AMBER_BRIGHT)
                };
                cv.text_shadow(right_x, dy, s, status_badge.0, status_badge.1, COL_SHADOW);
                dy += line_h + 2.0 * s;

                for line in cv.wrap(&q.title, s, right_w).into_iter().take(2) {
                    cv.text_shadow(right_x, dy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
                    dy += line_h;
                }
                cv.rect(right_x, dy + 2.0 * s, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                dy += 8.0 * s;

                cv.text_shadow(right_x, dy, s, lang.pick("OBJECTIVE:", "当前目标:"), COL_AMBER_DIM, COL_SHADOW);
                dy += line_h + 1.0 * s;
                for line in cv.wrap(&q.objective, s, right_w).into_iter().take(5) {
                    if dy + th < footer_y - line_h - 10.0 * s {
                        cv.text_shadow(right_x, dy, s, &line, COL_AMBER, COL_SHADOW);
                        dy += line_h + 1.0 * s;
                    }
                }

                let hint = if q.tracked {
                    lang.pick("Active on HUD & Compass", "已在顶部与指南针高亮追踪")
                } else {
                    lang.pick("[A/Enter] Track This Quest", "[A/Enter] 设为当前追踪任务")
                };
                cv.text_shadow(
                    right_x,
                    footer_y - th - 10.0 * s,
                    s,
                    &cv.truncate(hint, s, right_w),
                    if q.tracked { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT },
                    COL_SHADOW,
                );
            } else {
                // Highlighting a Radio / Save / Fast Travel action: show active tracked quest summary
                cv.text_shadow(right_x, dy, s, lang.pick("TRACKED QUEST", "当前追踪任务"), COL_GREEN_TEXT, COL_SHADOW);
                dy += line_h + 2.0 * s;
                if let Some(tq) = pb.quests.iter().find(|q| q.tracked).or_else(|| pb.quests.first()) {
                    for line in cv.wrap(&tq.title, s, right_w).into_iter().take(2) {
                        cv.text_shadow(right_x, dy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
                        dy += line_h;
                    }
                    dy += 3.0 * s;
                    for line in cv.wrap(&tq.objective, s, right_w).into_iter().take(3) {
                        cv.text_shadow(right_x, dy, s, &line, COL_AMBER, COL_SHADOW);
                        dy += line_h;
                    }
                }
                if let Some(act_name) = pb.data_actions.get(sel_idx.saturating_sub(pb.quests.len())) {
                    let act_y = footer_y - th * 2.0 - 16.0 * s;
                    if act_y > dy + 4.0 * s {
                        cv.rect(right_x, act_y - 6.0 * s, right_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                        cv.text_shadow(right_x, act_y, s, &cv.truncate(act_name, s, right_w), COL_AMBER_BRIGHT, COL_SHADOW);
                        cv.text_shadow(
                            right_x,
                            act_y + line_h + 1.0 * s,
                            s,
                            lang.pick("[A/Enter] Execute", "[A/Enter] 确认执行"),
                            COL_GREEN_TEXT,
                            COL_SHADOW,
                        );
                    }
                }
            }
        }
        PipBoyTab::Map => {
            if pb.map_mode == PipBoyMapMode::World {
                draw_pipboy_world_map_tab(
                    cv,
                    px + pad_x,
                    content_top + 2.0 * s,
                    pw - pad_x * 2.0,
                    (footer_y - content_top - 10.0 * s).max(80.0 * s),
                    s,
                    lang,
                    pb.world_map.as_ref(),
                );
            } else {
                draw_pipboy_local_map_tab(
                    cv,
                    px + pad_x,
                    content_top + 2.0 * s,
                    pw - pad_x * 2.0,
                    (footer_y - content_top - 10.0 * s).max(80.0 * s),
                    s,
                    lang,
                    pb.local_map.as_ref(),
                );
            }
        }
    }

    let legend = match pb.tab {
        PipBoyTab::Items => lang.pick(
            "[L1/R1] 1-4 Tabs  [L/R] Cat  [A] Use  [B] Close",
            "[L1/R1] 切换标签  [左右] 分类  [A] 使用/装备  [B] 关闭",
        ),
        PipBoyTab::Data => lang.pick(
            "[L1/R1] 1-4 Tabs  [UP/DN] Move  [A] Track/Run  [B] Close",
            "[L1/R1] 切换标签  [上下] 选择  [A] 追踪/执行  [B] 关闭",
        ),
        PipBoyTab::Map => {
            if pb.map_mode == PipBoyMapMode::World {
                lang.pick(
                    "[L1/R1] Tabs  [D-Pad] Select  [A] Fast Travel  [X] Local Map  [Y] Courier  [B] Close",
                    "[L1/R1] 标签  [方向] 选点  [A] 快速旅行  [X] 局部地图  [Y] 定位  [B] 关闭",
                )
            } else {
                lang.pick(
                    "[L1/R1] Tabs  [D-Pad] Pan  [X] World Map  [Y] Center  [B] Close",
                    "[L1/R1] 标签  [方向] 平移  [X] 世界地图  [Y] 居中  [B] 关闭",
                )
            }
        }
        PipBoyTab::Stats => {
            if pb.pending_level_up {
                lang.pick(
                    "[L1/R1] 1-4 Tabs  [A] Level Up!  [B] Close",
                    "[L1/R1] 切换标签  [A] 升级加点!  [B] 关闭",
                )
            } else {
                lang.pick(
                    "[L1/R1] 1-4 Tabs  [F5] Save  [B] Close",
                    "[L1/R1] 切换标签  [F5] 快速存档  [B] 关闭",
                )
            }
        }
    };
    cv.text_shadow(px + pad_x, footer_y, s, &cv.truncate(legend, s, pw - pad_x * 2.0), COL_AMBER, COL_SHADOW);
}

#[allow(clippy::too_many_arguments)]
fn draw_pipboy_local_map_tab(
    cv: &mut HudCanvas<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    map_opt: Option<&PipBoyLocalMapUi>,
) {
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let map_w = ((w - 10.0 * s) * 0.67).floor();
    let info_x = x + map_w + 10.0 * s;
    let info_w = (w - map_w - 10.0 * s).max(110.0 * s);

    // Map CRT viewport panel
    cv.panel(x, y, map_w, h, 1.5 * s, [11, 13, 8, 242], COL_AMBER);
    let mx0 = x + 4.0 * s;
    let my0 = y + 4.0 * s;
    let mw = (map_w - 8.0 * s).max(32.0);
    let mh = (h - 8.0 * s).max(32.0);
    let mx1 = mx0 + mw;
    let my1 = my0 + mh;

    // Subtle Pip-Boy phosphor grid inside viewport
    let grid_col = [56, 46, 20, 90];
    let step_x = (mw / 6.0).max(20.0);
    let step_y = (mh / 5.0).max(20.0);
    for gx in 1..6 {
        let px = mx0 + (gx as f32) * step_x;
        cv.rect(px, my0, 1.0, mh, grid_col);
    }
    for gy in 1..5 {
        let py = my0 + (gy as f32) * step_y;
        cv.rect(mx0, py, mw, 1.0, grid_col);
    }

    let Some(map) = map_opt else {
        cv.text_shadow(
            mx0 + 12.0 * s,
            my0 + 12.0 * s,
            s,
            lang.pick("NO LOCAL MAP DATA", "当前区域无地图数据"),
            COL_AMBER_DIM,
            COL_SHADOW,
        );
        return;
    };

    // World -> Screen mapping (aspect-preserving, +X = East/Right, +Y = North/Up)
    let zoom = map.zoom.clamp(0.6, 4.0);
    let bw = (map.bounds[2] - map.bounds[0]).max(200.0);
    let bh = (map.bounds[3] - map.bounds[1]).max(200.0);
    let base_cx = 0.5 * (map.bounds[0] + map.bounds[2]) + map.pan[0];
    let base_cy = 0.5 * (map.bounds[1] + map.bounds[3]) + map.pan[1];
    let scale = (mw / bw).min(mh / bh) * zoom;
    let mcx = mx0 + mw * 0.5;
    let mcy = my0 + mh * 0.5;
    let to_screen = |wx: f32, wy: f32| -> (f32, f32) {
        (mcx + (wx - base_cx) * scale, mcy - (wy - base_cy) * scale)
    };

    // 1. Walkable NAVM floor polygons (translucent warm phosphor amber fill)
    let nav_fill = if map.is_interior {
        [135, 102, 34, 84]
    } else {
        [98, 82, 30, 62]
    };
    for tri in &map.nav_tris {
        let (x0, y0) = to_screen(tri[0][0], tri[0][1]);
        let (x1, y1) = to_screen(tri[1][0], tri[1][1]);
        let (x2, y2) = to_screen(tri[2][0], tri[2][1]);
        let tmin_x = x0.min(x1).min(x2);
        let tmax_x = x0.max(x1).max(x2);
        let tmin_y = y0.min(y1).min(y2);
        let tmax_y = y0.max(y1).max(y2);
        if tmax_x < mx0 || tmin_x > mx1 || tmax_y < my0 || tmin_y > my1 {
            continue;
        }
        // Clamp vertices cleanly into viewport so edge triangles never spill past frame
        let cx0 = x0.clamp(mx0, mx1);
        let cy0 = y0.clamp(my0, my1);
        let cx1 = x1.clamp(mx0, mx1);
        let cy1 = y1.clamp(my0, my1);
        let cx2 = x2.clamp(mx0, mx1);
        let cy2 = y2.clamp(my0, my1);
        cv.tri(cx0, cy0, cx1, cy1, cx2, cy2, nav_fill);
    }

    // 2. Static building/structure footprints (subtle landmark clarity outdoors)
    let bldg_fill = [64, 52, 24, 148];
    let bldg_edge = [196, 152, 62, 195];
    for fp in &map.buildings {
        let (sx0, sy_bot) = to_screen(fp[0], fp[1]);
        let (sx1, sy_top) = to_screen(fp[2], fp[3]);
        let rx0 = sx0.min(sx1).clamp(mx0, mx1);
        let rx1 = sx0.max(sx1).clamp(mx0, mx1);
        let ry0 = sy_top.min(sy_bot).clamp(my0, my1);
        let ry1 = sy_top.max(sy_bot).clamp(my0, my1);
        let rw = rx1 - rx0;
        let rh = ry1 - ry0;
        if rw >= 3.0 && rh >= 3.0 {
            cv.panel(rx0, ry0, rw, rh, (1.0 * s).max(1.0), bldg_fill, bldg_edge);
        }
    }

    // 3. Crisp NAVM perimeter walls / room outlines (`neighbor == 0xFFFF`)
    let wall_col = if map.is_interior {
        [248, 202, 88, 232]
    } else {
        [220, 174, 72, 185]
    };
    let wall_thick = if map.is_interior {
        (1.6 * s).max(1.4)
    } else {
        (1.2 * s).max(1.1)
    };
    for e in &map.border_edges {
        let (x0, y0) = to_screen(e[0], e[1]);
        let (x1, y1) = to_screen(e[2], e[3]);
        if let Some((cx0, cy0, cx1, cy1)) = clip_segment_rect(x0, y0, x1, y1, mx0, my0, mx1, my1) {
            cv.thick_line(cx0, cy0, cx1, cy1, wall_thick, wall_col);
        }
    }

    // 4. Subtle bed ticks inside interiors
    for b in &map.beds {
        let (bx, by) = to_screen(b[0], b[1]);
        if bx >= mx0 + 4.0 && bx <= mx1 - 4.0 && by >= my0 + 4.0 && by <= my1 - 4.0 {
            cv.rect(bx - 3.0 * s, by - 2.0 * s, 6.0 * s, 4.0 * s, [130, 195, 130, 190]);
        }
    }

    // 5. Door portals (crisp diamond markers + deduplicated non-overlapping short labels)
    let mut placed_labels: Vec<([f32; 4], String)> = Vec::new();
    for d in &map.doors {
        let (dx, dy) = to_screen(d.x, d.y);
        if dx < mx0 + 4.0 || dx > mx1 - 4.0 || dy < my0 + 4.0 || dy > my1 - 4.0 {
            continue;
        }
        cv.diamond(dx, dy, 4.8 * s, [12, 10, 6, 230]);
        cv.diamond(dx, dy, 3.6 * s, COL_AMBER_BRIGHT);
        if !d.label.is_empty() {
            let lbl_s = (s * 0.86).max(0.75);
            let lbl = cv.truncate(&d.label, lbl_s, 96.0 * s);
            let lw = cv.measure(&lbl, lbl_s);
            let lh = cv.text_h(lbl_s);
            let lx = (dx + 6.0 * s).clamp(mx0 + 3.0, (mx1 - lw - 4.0).max(mx0 + 3.0));
            let ly = (dy - lh * 0.5).clamp(my0 + 3.0, (my1 - lh - 3.0).max(my0 + 3.0));
            let rect = [lx - 2.0, ly - 1.0, lx + lw + 2.0, ly + lh + 1.0];
            let dup_nearby = placed_labels.iter().any(|(o, prev_lbl)| {
                let overlap = rect[0] < o[2] && rect[2] > o[0] && rect[1] < o[3] && rect[3] > o[1];
                let same_close = prev_lbl == &lbl
                    && ((rect[0] - o[0]).hypot(rect[1] - o[1]) < 110.0 * s);
                overlap || same_close
            });
            if !dup_nearby {
                cv.rect(rect[0], rect[1], lw + 4.0, lh + 2.0, [10, 11, 7, 196]);
                cv.text_shadow(lx, ly, lbl_s, &lbl, COL_AMBER_BRIGHT, COL_SHADOW);
                placed_labels.push((rect, lbl));
            }
        }
    }

    // 6. Active Tracked Quest Waypoint Beacon
    if let Some(qxy) = map.quest_xy {
        let (qx, qy) = to_screen(qxy[0], qxy[1]);
        let cx = qx.clamp(mx0 + 8.0 * s, mx1 - 8.0 * s);
        let cy = qy.clamp(my0 + 8.0 * s, my1 - 8.0 * s);
        cv.circle_ring(cx, cy, 7.0 * s, (1.6 * s).max(1.4), 16, COL_AMBER_BRIGHT);
        cv.diamond(cx, cy, 3.4 * s, [255, 240, 120, 255]);
    }

    // 7. Living NPCs (Green = friendly, Red = hostile, Gold = quest target)
    for npc in &map.npcs {
        let (nx, ny) = to_screen(npc.x, npc.y);
        if nx < mx0 + 4.0 || nx > mx1 - 4.0 || ny < my0 + 4.0 || ny > my1 - 4.0 {
            continue;
        }
        let col = match npc.kind {
            LocalMapNpcKindUi::Friendly => COL_GREEN_TEXT,
            LocalMapNpcKindUi::Hostile => COL_RED_BRIGHT,
            LocalMapNpcKindUi::QuestTarget => [255, 224, 72, 255],
        };
        let r = if npc.kind == LocalMapNpcKindUi::QuestTarget {
            4.2 * s
        } else {
            3.2 * s
        };
        cv.rect(nx - r - 1.0, ny - r - 1.0, (r + 1.0) * 2.0, (r + 1.0) * 2.0, [8, 8, 6, 220]);
        if npc.kind == LocalMapNpcKindUi::QuestTarget {
            cv.diamond(nx, ny, r, col);
        } else {
            cv.rect(nx - r, ny - r, r * 2.0, r * 2.0, col);
        }
    }

    // 8. Courier Live Position & Directional Heading Arrow
    let (px_s, py_s) = to_screen(map.player_xy[0], map.player_xy[1]);
    if px_s >= mx0 + 4.0 && px_s <= mx1 - 4.0 && py_s >= my0 + 4.0 && py_s <= my1 - 4.0 {
        let yaw_r = map.player_yaw_deg.to_radians();
        // Forward on screen: +X = sin(yaw), +Y_screen = -cos(yaw) (North = up)
        let fx = yaw_r.sin();
        let fy = -yaw_r.cos();
        let rx = -fy;
        let ry = fx;
        let tip_len = 8.5 * s;
        let tail_len = 5.2 * s;
        let wing_w = 5.2 * s;
        let tx = px_s + fx * tip_len;
        let ty = py_s + fy * tip_len;
        let lx = px_s - fx * tail_len - rx * wing_w;
        let ly = py_s - fy * tail_len - ry * wing_w;
        let rxx = px_s - fx * tail_len + rx * wing_w;
        let ryy = py_s - fy * tail_len + ry * wing_w;
        // Dark outline triangle + bright green-gold Courier chevron
        cv.tri(
            tx + fx * 1.5,
            ty + fy * 1.5,
            lx - rx * 1.5,
            ly - ry * 1.5,
            rxx + rx * 1.5,
            ryy + ry * 1.5,
            [8, 8, 5, 240],
        );
        cv.tri(tx, ty, lx, ly, rxx, ryy, [255, 245, 165, 255]);
    }

    // North Compass Badge inside top-right corner of map viewport
    let n_lbl = lang.pick("N", "北");
    let nw = cv.measure(n_lbl, s) + 8.0 * s;
    cv.panel(mx1 - nw - 4.0 * s, my0 + 4.0 * s, nw, th + 4.0 * s, 1.0 * s, [10, 12, 8, 220], COL_AMBER);
    cv.text_shadow(mx1 - nw, my0 + 6.0 * s, s, n_lbl, COL_AMBER_BRIGHT, COL_SHADOW);

    // Right Info & Legend Column
    let mut iy = y + 2.0 * s;
    let hdr = lang.pick("LOCAL MAP  [X] WORLD", "局部地图 · [X] 世界地图");
    cv.text_shadow(info_x, iy, s, &cv.truncate(hdr, s, info_w), COL_GREEN_TEXT, COL_SHADOW);
    iy += line_h + 2.0 * s;
    for line in cv.wrap(&map.location_name, s, info_w).into_iter().take(2) {
        cv.text_shadow(info_x, iy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
        iy += line_h;
    }
    let kind_str = if map.is_interior {
        lang.pick("Interior", "室内区域")
    } else {
        lang.pick("Mojave Exterior", "莫哈韦室外")
    };
    let meta = format!("{kind_str} · {}", map.clock_text);
    cv.text_shadow(info_x, iy, s, &cv.truncate(&meta, s, info_w), COL_AMBER, COL_SHADOW);
    iy += line_h + 4.0 * s;
    cv.rect(info_x, iy, info_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
    iy += 6.0 * s;

    let zoom_txt = match lang {
        UiLang::En => format!("ZOOM: {:.2}x", zoom),
        UiLang::Zh => format!("缩放倍率: {:.2}x", zoom),
    };
    cv.text_shadow(info_x, iy, s, &cv.truncate(&zoom_txt, s, info_w), COL_AMBER_BRIGHT, COL_SHADOW);
    iy += line_h;
    let stats_txt = match lang {
        UiLang::En => format!("DOORS: {}  NPCS: {}", map.doors.len(), map.npcs.len()),
        UiLang::Zh => format!("传送门: {}   角色: {}", map.doors.len(), map.npcs.len()),
    };
    cv.text_shadow(info_x, iy, s, &cv.truncate(&stats_txt, s, info_w), COL_AMBER, COL_SHADOW);
    iy += line_h;
    let nav_txt = match lang {
        UiLang::En => format!("NAVMESH: {} polys", map.nav_tris.len()),
        UiLang::Zh => format!("导航网格: {} 面", map.nav_tris.len()),
    };
    cv.text_shadow(info_x, iy, s, &cv.truncate(&nav_txt, s, info_w), COL_AMBER_DIM, COL_SHADOW);
    iy += line_h + 6.0 * s;

    cv.rect(info_x, iy, info_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
    iy += 6.0 * s;
    cv.text_shadow(info_x, iy, s, lang.pick("LEGEND", "图例说明"), COL_AMBER_BRIGHT, COL_SHADOW);
    iy += line_h + 2.0 * s;

    let legend_rows: [([u8; 4], &str); 5] = [
        ([255, 245, 165, 255], lang.pick("Courier (You)", "信使位置与朝向")),
        (COL_AMBER_BRIGHT, lang.pick("Door Portal", "场景传送门")),
        (COL_GREEN_TEXT, lang.pick("Friendly NPC", "友善居民")),
        (COL_RED_BRIGHT, lang.pick("Hostile NPC", "敌对目标")),
        ([255, 224, 72, 255], lang.pick("Quest Beacon", "任务目标信标")),
    ];
    for (col, label) in legend_rows {
        if iy + th > y + h - 4.0 * s {
            break;
        }
        cv.rect(info_x + 1.0 * s, iy + 3.0 * s, 7.0 * s, 7.0 * s, col);
        cv.text_shadow(
            info_x + 12.0 * s,
            iy,
            s,
            &cv.truncate(label, s, (info_w - 14.0 * s).max(40.0)),
            COL_AMBER,
            COL_SHADOW,
        );
        iy += line_h;
    }
}

/// Real Data-Driven Pip-Boy Tab 4 **Mojave World Map** (`WastelandNV` ESM MapMarkers).
#[allow(clippy::too_many_arguments)]
fn draw_pipboy_world_map_tab(
    cv: &mut HudCanvas<'_>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    wm_opt: Option<&PipBoyWorldMapUi>,
) {
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let map_w = ((w - 10.0 * s) * 0.65).floor();
    let info_x = x + map_w + 10.0 * s;
    let info_w = (w - map_w - 10.0 * s).max(120.0 * s);

    // Outer CRT amber phosphor viewport
    cv.panel(x, y, map_w, h, 1.5 * s, [10, 12, 7, 246], COL_AMBER);
    let mx0 = x + 4.0 * s;
    let my0 = y + 4.0 * s;
    let mw = (map_w - 8.0 * s).max(32.0);
    let mh = (h - 8.0 * s).max(32.0);
    let mx1 = mx0 + mw;
    let my1 = my0 + mh;

    // Subtle lat/lon topographic grid
    let grid_col = [52, 43, 18, 86];
    for gx in 1..6 {
        let px = mx0 + (gx as f32) * (mw / 6.0);
        cv.rect(px, my0, 1.0, mh, grid_col);
    }
    for gy in 1..5 {
        let py = my0 + (gy as f32) * (mh / 5.0);
        cv.rect(mx0, py, mw, 1.0, grid_col);
    }

    let Some(wm) = wm_opt else {
        cv.text_shadow(
            mx0 + 12.0 * s,
            my0 + 12.0 * s,
            s,
            lang.pick("NO WORLD MAP DATA", "暂无莫哈韦世界地图数据"),
            COL_AMBER_DIM,
            COL_SHADOW,
        );
        return;
    };

    let span_x = (wm.bounds_max[0] - wm.bounds_min[0]).max(1000.0);
    let span_y = (wm.bounds_max[1] - wm.bounds_min[1]).max(1000.0);
    let pad = 10.0 * s;
    let inner_w = (mw - pad * 2.0).max(24.0);
    let inner_h = (mh - pad * 2.0).max(24.0);

    let to_screen = |wx: f32, wy: f32| -> (f32, f32) {
        let nx = ((wx - wm.bounds_min[0]) / span_x).clamp(0.0, 1.0);
        let ny = ((wy - wm.bounds_min[1]) / span_y).clamp(0.0, 1.0);
        (mx0 + pad + nx * inner_w, my0 + pad + (1.0 - ny) * inner_h)
    };

    // Mojave desert topographic contour rings (Spring Mountains West, El Dorado Dry Lake SE, Black Mountain center)
    let contour_col = [68, 56, 22, 85];
    let contour_rings: &[&[(f32, f32)]] = &[
        // Western Spring Mountains ridge (Charleston / Goodsprings ridge)
        &[
            (-98000.0, 82000.0),
            (-72000.0, 62000.0),
            (-64000.0, 14000.0),
            (-76000.0, -34000.0),
            (-96000.0, -78000.0),
            (-104000.0, 20000.0),
            (-98000.0, 82000.0),
        ],
        // Central Mojave basin contour (Vegas Valley -> Primm Valley -> Novac Valley)
        &[
            (-42000.0, 110000.0),
            (32000.0, 96000.0),
            (54000.0, 12000.0),
            (36000.0, -68000.0),
            (-26000.0, -98000.0),
            (-64000.0, -64000.0),
            (-48000.0, 32000.0),
            (-42000.0, 110000.0),
        ],
    ];
    for ring in contour_rings {
        for win in ring.windows(2) {
            let (x0, y0) = to_screen(win[0].0, win[0].1);
            let (x1, y1) = to_screen(win[1].0, win[1].1);
            if let Some((cx0, cy0, cx1, cy1)) = clip_segment_rect(x0, y0, x1, y1, mx0, my0, mx1, my1)
            {
                cv.thick_line(cx0, cy0, cx1, cy1, (1.0 * s).max(1.0), contour_col);
            }
        }
    }

    // Colorado River & Lake Mead eastern edge silhouette
    let river_pts: &[(f32, f32)] = &[
        (82000.0, 138000.0),
        (92000.0, 102000.0),
        (78000.0, 74000.0),
        (86000.0, 48000.0),
        (74700.0, 24800.0), // Hoover Dam
        (69000.0, -14000.0),
        (72000.0, -56000.0),
        (61000.0, -94000.0),
        (66000.0, -122000.0),
    ];
    let river_glow = [74, 132, 92, 96];
    let river_core = [110, 194, 134, 185];
    for win in river_pts.windows(2) {
        let (x0, y0) = to_screen(win[0].0, win[0].1);
        let (x1, y1) = to_screen(win[1].0, win[1].1);
        if let Some((cx0, cy0, cx1, cy1)) = clip_segment_rect(x0, y0, x1, y1, mx0, my0, mx1, my1) {
            cv.thick_line(cx0, cy0, cx1, cy1, (4.2 * s).max(2.5), river_glow);
            cv.thick_line(cx0, cy0, cx1, cy1, (1.6 * s).max(1.2), river_core);
        }
    }

    // Highway 15 / 95 Mojave Main Quest route polyline
    let road_glow = [196, 140, 38, 95];
    let road_line = [235, 178, 62, 185];
    for win in wm.highway_polyline.windows(2) {
        let (x0, y0) = to_screen(win[0][0], win[0][1]);
        let (x1, y1) = to_screen(win[1][0], win[1][1]);
        if let Some((cx0, cy0, cx1, cy1)) = clip_segment_rect(x0, y0, x1, y1, mx0, my0, mx1, my1) {
            cv.thick_line(cx0, cy0, cx1, cy1, (3.0 * s).max(2.0), road_glow);
            cv.thick_line(cx0, cy0, cx1, cy1, (1.3 * s).max(1.0), road_line);
        }
    }

    let sel_idx = wm.selected.min(wm.markers.len().saturating_sub(1));

    // Plot ALL visible/discovered real ESM MapMarkers with Fallout-authentic category glyphs!
    for (idx, mk) in wm.markers.iter().enumerate() {
        let (sx, sy) = to_screen(mk.world_xy[0], mk.world_xy[1]);
        if sx < mx0 + 2.0 || sx > mx1 - 2.0 || sy < my0 + 2.0 || sy > my1 - 2.0 {
            continue;
        }
        let is_sel = idx == sel_idx;
        let col = if is_sel {
            [255, 248, 178, 255]
        } else if mk.discovered {
            COL_AMBER_BRIGHT
        } else {
            [148, 114, 48, 178]
        };

        // Active tracked quest target gold beacon ring
        if mk.is_quest_target {
            cv.circle_ring(sx, sy, 8.5 * s, (1.6 * s).max(1.2), 16, [255, 230, 74, 235]);
        }

        let r = if is_sel { 4.8 * s } else if mk.discovered { 3.6 * s } else { 2.8 * s };
        draw_map_marker_glyph(cv, sx, sy, r, mk.marker_type, mk.discovered || is_sel, col);

        // Selected marker: crisp Fallout 4-corner bracket reticle
        if is_sel {
            let b = 8.0 * s;
            let t = (1.6 * s).max(1.2);
            let arm = 3.5 * s;
            let rcol = [255, 245, 160, 255];
            // TL
            cv.rect(sx - b, sy - b, arm, t, rcol);
            cv.rect(sx - b, sy - b, t, arm, rcol);
            // TR
            cv.rect(sx + b - arm, sy - b, arm, t, rcol);
            cv.rect(sx + b - t, sy - b, t, arm, rcol);
            // BL
            cv.rect(sx - b, sy + b - t, arm, t, rcol);
            cv.rect(sx - b, sy + b - arm, t, arm, rcol);
            // BR
            cv.rect(sx + b - arm, sy + b - t, arm, t, rcol);
            cv.rect(sx + b - t, sy + b - arm, t, arm, rcol);
        }
    }

    // Live Courier chevron
    let (px, py) = to_screen(wm.player_xy[0], wm.player_xy[1]);
    let yaw = wm.player_yaw_deg.to_radians();
    let fx = yaw.sin();
    let fy = -yaw.cos();
    let rx = -fy;
    let ry = fx;
    let tip = (px + fx * 7.5 * s, py + fy * 7.5 * s);
    let left_pt = (px - fx * 4.5 * s - rx * 4.2 * s, py - fy * 4.5 * s - ry * 4.2 * s);
    let right_pt = (px - fx * 4.5 * s + rx * 4.2 * s, py - fy * 4.5 * s + ry * 4.2 * s);
    cv.tri(tip.0, tip.1, left_pt.0, left_pt.1, right_pt.0, right_pt.1, COL_GREEN_TEXT);

    // Floating callout label for the currently selected marker (clamped safely inside viewport!)
    if let Some(sel_mk) = wm.markers.get(sel_idx) {
        let (sx, sy) = to_screen(sel_mk.world_xy[0], sel_mk.world_xy[1]);
        let lbl = cv.truncate(&sel_mk.name, s * 0.90, mw * 0.56);
        let lw = cv.measure(&lbl, s * 0.90) + 8.0 * s;
        let lh = cv.text_h(s * 0.90) + 4.0 * s;
        let lx = (sx - lw * 0.5).clamp(mx0 + 3.0 * s, (mx1 - lw - 3.0 * s).max(mx0 + 3.0 * s));
        let ly = if sy - lh - 11.0 * s >= my0 + 18.0 * s {
            sy - lh - 11.0 * s
        } else {
            (sy + 11.0 * s).min(my1 - lh - 3.0 * s)
        };
        cv.panel(lx, ly, lw, lh, 1.0, [14, 16, 10, 236], COL_AMBER_BRIGHT);
        cv.text_shadow(lx + 4.0 * s, ly + 2.0 * s, s * 0.90, &lbl, [255, 248, 178, 255], COL_SHADOW);
    }

    // Subtle top-left badge inside CRT map viewport
    let badge = lang.pick("MOJAVE WASTELAND", "莫哈韦废土 · 世界地图");
    let bw = cv.measure(badge, s * 0.85) + 8.0 * s;
    let bh = cv.text_h(s * 0.85) + 4.0 * s;
    cv.panel(mx0 + 4.0 * s, my0 + 4.0 * s, bw, bh, 1.0, [12, 14, 9, 224], COL_AMBER_DIM);
    cv.text_shadow(mx0 + 8.0 * s, my0 + 6.0 * s, s * 0.85, badge, COL_AMBER_BRIGHT, COL_SHADOW);

    // Compass rose "N" indicator top-right of map viewport
    cv.text_shadow(
        mx1 - 14.0 * s,
        my0 + 5.0 * s,
        s * 0.85,
        lang.pick("N", "北"),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );

    // ---- Right Info Panel ----
    let mut iy = y + 2.0 * s;
    let hdr = lang.pick("WORLD MAP · [X] LOCAL", "世界地图 · [X] 局部地图");
    cv.text_shadow(info_x, iy, s, &cv.truncate(hdr, s, info_w), COL_GREEN_TEXT, COL_SHADOW);
    iy += line_h + 2.0 * s;

    let disc_summary = match lang {
        UiLang::En => format!("DISCOVERED: {}/{}  {}", wm.discovered_count, wm.total_world_markers, wm.clock_text),
        UiLang::Zh => format!("已发现: {}/{}  {}", wm.discovered_count, wm.total_world_markers, wm.clock_text),
    };
    cv.text_shadow(info_x, iy, s * 0.90, &cv.truncate(&disc_summary, s * 0.90, info_w), COL_AMBER, COL_SHADOW);
    iy += line_h + 2.0 * s;
    cv.rect(info_x, iy, info_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
    iy += 6.0 * s;

    if let Some(mk) = wm.markers.get(sel_idx) {
        for line in cv.wrap(&mk.name, s * 1.04, info_w).into_iter().take(2) {
            cv.text_shadow(info_x, iy, s * 1.04, &line, [255, 246, 170, 255], COL_SHADOW);
            iy += line_h + 1.0 * s;
        }
        let cat_line = match lang {
            UiLang::En => format!("Type: {}", mk.category_label),
            UiLang::Zh => format!("类别: {}", mk.category_label),
        };
        cv.text_shadow(info_x, iy, s * 0.92, &cv.truncate(&cat_line, s * 0.92, info_w), COL_AMBER, COL_SHADOW);
        iy += line_h;

        let dist_m = mk.distance_meters.round() as u32;
        let dist_line = match lang {
            UiLang::En => format!("Dist: {dist_m} m  ({},{})", mk.grid.0, mk.grid.1),
            UiLang::Zh => format!("距离: {dist_m} 米  ({},{})", mk.grid.0, mk.grid.1),
        };
        cv.text_shadow(info_x, iy, s * 0.92, &cv.truncate(&dist_line, s * 0.92, info_w), COL_AMBER, COL_SHADOW);
        iy += line_h;

        let state_txt = if mk.discovered {
            lang.pick("Status: DISCOVERED", "状态: 已发现")
        } else {
            lang.pick("Status: UNDISCOVERED", "状态: 未发现")
        };
        cv.text_shadow(
            info_x,
            iy,
            s * 0.92,
            &cv.truncate(state_txt, s * 0.92, info_w),
            if mk.discovered { COL_GREEN_TEXT } else { COL_AMBER_DIM },
            COL_SHADOW,
        );
        iy += line_h;

        if mk.is_quest_target {
            cv.text_shadow(
                info_x,
                iy,
                s * 0.92,
                &cv.truncate(lang.pick("* ACTIVE QUEST TARGET", "★ 当前追踪任务目标"), s * 0.92, info_w),
                [255, 232, 82, 255],
                COL_SHADOW,
            );
            iy += line_h;
        }

        iy += 4.0 * s;
        cv.rect(info_x, iy, info_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        iy += 6.0 * s;

        if mk.can_travel {
            let ft_h = (th + 10.0 * s).min((y + h - iy - 4.0 * s).max(th + 4.0 * s));
            cv.panel(info_x, iy, info_w, ft_h, 1.2 * s, [24, 48, 22, 220], COL_GREEN_TEXT);
            let ft_lbl = lang.pick("[A] FAST TRAVEL", "[A] 快速旅行");
            cv.text_shadow(
                info_x + 6.0 * s,
                iy + (ft_h - th) * 0.5,
                s,
                &cv.truncate(ft_lbl, s, info_w - 12.0 * s),
                COL_GREEN_TEXT,
                COL_SHADOW,
            );
            iy += ft_h + 6.0 * s;
        } else {
            let reason = wm
                .fast_travel_block_msg
                .as_deref()
                .unwrap_or_else(|| {
                    if !mk.discovered {
                        lang.pick("Undiscovered location", "尚未发现，无法快速旅行")
                    } else {
                        lang.pick("Fast travel blocked", "当前无法快速旅行")
                    }
                });
            for line in cv.wrap(reason, s * 0.88, info_w).into_iter().take(2) {
                cv.text_shadow(info_x, iy, s * 0.88, &line, COL_RED_BRIGHT, COL_SHADOW);
                iy += line_h * 0.92;
            }
            iy += 4.0 * s;
        }
    }

    // Compact legend at bottom of right panel if space allows
    let legend_rows: [([u8; 4], &str); 4] = [
        (COL_AMBER_BRIGHT, lang.pick("Discovered", "已发现地标")),
        ([148, 114, 48, 220], lang.pick("Undiscovered", "未发现地标")),
        (COL_GREEN_TEXT, lang.pick("Courier", "信使当前位置")),
        ([255, 232, 82, 255], lang.pick("Quest Marker", "任务目标")),
    ];
    for (col, label) in legend_rows {
        if iy + th > y + h - 2.0 * s {
            break;
        }
        cv.rect(info_x + 1.0 * s, iy + 3.0 * s, 6.5 * s, 6.5 * s, col);
        cv.text_shadow(
            info_x + 11.0 * s,
            iy,
            s * 0.88,
            &cv.truncate(label, s * 0.88, (info_w - 13.0 * s).max(40.0)),
            COL_AMBER,
            COL_SHADOW,
        );
        iy += line_h * 0.92;
    }
}

/// Draw distinct Fallout-authentic map marker icons by ESM `TNAM` category.
fn draw_map_marker_glyph(
    cv: &mut HudCanvas<'_>,
    cx: f32,
    cy: f32,
    r: f32,
    marker_type: u16,
    filled: bool,
    col: [u8; 4],
) {
    if !filled {
        // Hollow crisp outline square/diamond for undiscovered visible markers
        let t = (1.1f32).max(r * 0.30);
        cv.rect(cx - r, cy - r, r * 2.0, t, col);
        cv.rect(cx - r, cy + r - t, r * 2.0, t, col);
        cv.rect(cx - r, cy - r, t, r * 2.0, col);
        cv.rect(cx + r - t, cy - r, t, r * 2.0, col);
        return;
    }
    match marker_type {
        // City / Settlement: iconic town skyline / house silhouette
        1 | 2 => {
            cv.rect(cx - r, cy - r * 0.4, r * 2.0, r * 1.4, col);
            cv.tri(cx, cy - r * 1.35, cx - r * 1.1, cy - r * 0.3, cx + r * 1.1, cy - r * 0.3, col);
        }
        // Encampment / NaturalLandmark / Cave: tent / desert peak triangle
        3 | 4 | 5 => {
            cv.tri(cx, cy - r * 1.25, cx - r * 1.15, cy + r, cx + r * 1.15, cy + r, col);
        }
        // Vault: gear ring + center dot
        14 => {
            cv.circle_ring(cx, cy, r * 1.1, (r * 0.45).max(1.2), 10, col);
            cv.rect(cx - r * 0.35, cy - r * 0.35, r * 0.7, r * 0.7, col);
        }
        // Military / Monument: diamond star
        7 | 8 => {
            cv.diamond(cx, cy, r * 1.25, col);
        }
        // Factory / Office / Ruins / Other: crisp solid block with inner notch
        _ => {
            cv.rect(cx - r * 0.9, cy - r * 0.9, r * 1.8, r * 1.8, col);
        }
    }
}

/// Authentic Fallout: New Vegas **Octagonal 8-Slot Companion Wheel** (`UiOverlay::CompanionWheel`).
#[allow(clippy::too_many_arguments)]
fn draw_companion_wheel_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    cw: &CompanionWheelUiState,
) {
    // Subtle dark scrim keeps the live 3D companion (ED-E / Boone) visible in the background!
    cv.rect(0.0, 0.0, w, h, [8, 9, 5, 138]);

    let cx = w * 0.5;
    let cy = h * 0.485;
    let hub_w = (158.0 * s).min(w * 0.28);
    let hub_h = (98.0 * s).min(h * 0.24);
    let card_w = (134.0 * s).min(w * 0.23);
    let card_h = (34.0 * s).min(h * 0.085);

    // 8 symmetrical radial positions (N, NE, E, SE, S, SW, W, NW) with zero overlap at 640×480!
    let rx_card = (186.0 * s).min(w * 0.31);
    let ry_card = (106.0 * s).min(h * 0.24);
    let dx_diag = (156.0 * s).min(w * 0.26);
    let dy_diag = (74.0 * s).min(h * 0.165);
    let slot_centers: [(f32, f32); 8] = [
        (cx, cy - ry_card),             // 0: N  (Follow / Wait)
        (cx + dx_diag, cy - dy_diag),   // 1: NE (Ranged / Melee)
        (cx + rx_card, cy),             // 2: E  (Aggressive / Passive)
        (cx + dx_diag, cy + dy_diag),   // 3: SE (Distance / Close)
        (cx, cy + ry_card),             // 4: S  (Open Inventory)
        (cx - dx_diag, cy + dy_diag),   // 5: SW (Use Stimpak)
        (cx - rx_card, cy),             // 6: W  (Talk)
        (cx - dx_diag, cy - dy_diag),   // 7: NW (Dismiss)
    ];

    // Title banner at top of screen
    let title = match lang {
        UiLang::En => format!("COMPANION WHEEL · {}", cw.companion_name),
        UiLang::Zh => format!("同伴指挥轮盘 · {}", cw.companion_name),
    };
    let tw = cv.measure(&title, s * 1.12);
    let tb_w = (tw + 28.0 * s).min(w - 24.0 * s);
    let tb_h = cv.text_h(s * 1.12) + 10.0 * s;
    let tb_x = (w - tb_w) * 0.5;
    let tb_y = 14.0 * s;
    cv.double_panel(tb_x, tb_y, tb_w, tb_h, s, [14, 15, 9, 238], COL_AMBER);
    cv.text_shadow(
        tb_x + (tb_w - tw).max(8.0 * s) * 0.5,
        tb_y + 5.0 * s,
        s * 1.12,
        &cv.truncate(&title, s * 1.12, tb_w - 16.0 * s),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );

    // Outer octagonal phosphor connector ring + radial spokes from hub to every wedge
    let sel_slot = cw.selected_slot % 8;
    for i in 0..8 {
        let (x0, y0) = slot_centers[i];
        let (x1, y1) = slot_centers[(i + 1) % 8];
        cv.thick_line(x0, y0, x1, y1, (1.2 * s).max(1.0), [126, 94, 34, 120]);
        let spoke_col = if i == sel_slot {
            COL_AMBER_BRIGHT
        } else {
            [115, 86, 32, 130]
        };
        let spoke_w = if i == sel_slot { (2.4 * s).max(1.8) } else { (1.2 * s).max(1.0) };
        cv.thick_line(cx, cy, x0, y0, spoke_w, spoke_col);
    }

    // Center Hub Card: Companion identity, HP bar, stance summary, active weapon
    let hx = cx - hub_w * 0.5;
    let hy = cy - hub_h * 0.5;
    cv.double_panel(hx, hy, hub_w, hub_h, s, [15, 17, 10, 246], COL_AMBER_BRIGHT);

    let th = cv.text_h(s);
    let lh = cv.line_h(s * 0.90);
    let mut ty = hy + 7.0 * s;
    let name_line = cv.truncate(&cw.companion_name, s * 1.05, hub_w - 14.0 * s);
    let nw = cv.measure(&name_line, s * 1.05);
    cv.text_shadow(cx - nw * 0.5, ty, s * 1.05, &name_line, [255, 248, 176, 255], COL_SHADOW);
    ty += lh + 2.0 * s;

    let status_txt = if cw.is_unconscious {
        lang.pick("UNCONSCIOUS", "昏迷恢复中")
    } else if cw.stance_wait {
        lang.pick("WAITING", "原地待命中")
    } else {
        lang.pick("FOLLOWING", "正在跟随")
    };
    let st_col = if cw.is_unconscious {
        COL_RED_BRIGHT
    } else if cw.stance_wait {
        COL_AMBER
    } else {
        COL_GREEN_TEXT
    };
    let sw = cv.measure(status_txt, s * 0.85);
    cv.text_shadow(cx - sw * 0.5, ty, s * 0.85, status_txt, st_col, COL_SHADOW);
    ty += lh;

    // HP bar inside hub
    let bar_x = hx + 10.0 * s;
    let bar_w = hub_w - 20.0 * s;
    let bar_h = (8.0 * s).max(5.0);
    let hp_frac = if cw.max_hp > 0.0 {
        (cw.hp / cw.max_hp).clamp(0.0, 1.0)
    } else {
        0.0
    };
    cv.bar(bar_x, ty + 1.0 * s, bar_w, bar_h, hp_frac, if hp_frac < 0.3 { COL_RED_BRIGHT } else { COL_GREEN_TEXT });
    let hp_lbl = format!("HP {:.0}/{:.0}", cw.hp, cw.max_hp);
    let hpw = cv.measure(&hp_lbl, s * 0.80);
    cv.text_shadow(cx - hpw * 0.5, ty + bar_h + 3.0 * s, s * 0.80, &hp_lbl, COL_AMBER_BRIGHT, COL_SHADOW);
    ty += bar_h + lh + 2.0 * s;

    // Stance tags (Weapon + Aggression + Spacing)
    let stance_tags = if lang.is_zh() {
        format!(
            "{}·{}·{}",
            if cw.prefer_melee { "近战" } else { "远程" },
            if cw.aggressive { "积极" } else { "被动" },
            if cw.follow_close { "贴身" } else { "远距" },
        )
    } else {
        format!(
            "{}·{}·{}",
            if cw.prefer_melee { "MELEE" } else { "RNG" },
            if cw.aggressive { "AGG" } else { "PAS" },
            if cw.follow_close { "CLOSE" } else { "FAR" },
        )
    };
    let tag_t = cv.truncate(&stance_tags, s * 0.80, hub_w - 12.0 * s);
    let tag_w = cv.measure(&tag_t, s * 0.80);
    cv.text_shadow(cx - tag_w * 0.5, ty, s * 0.80, &tag_t, COL_AMBER, COL_SHADOW);
    ty += lh * 0.92;

    if ty + th * 0.78 <= hy + hub_h - 4.0 * s && !cw.equipped_weapon_name.is_empty() {
        let wlbl = cv.truncate(&cw.equipped_weapon_name, s * 0.78, hub_w - 14.0 * s);
        let ww = cv.measure(&wlbl, s * 0.78);
        cv.text_shadow(cx - ww * 0.5, ty, s * 0.78, &wlbl, COL_AMBER_DIM, COL_SHADOW);
    }

    // 8 Radial Slot Cards
    for (i, &(scx, scy)) in slot_centers.iter().enumerate() {
        let is_sel = i == sel_slot;
        let bx = scx - card_w * 0.5;
        let by = scy - card_h * 0.5;
        let (bg, edge, txt_col) = if is_sel {
            ([64, 48, 16, 248], [255, 245, 160, 255], [255, 250, 190, 255])
        } else if i == 7 {
            ([26, 15, 11, 232], [176, 104, 52, 220], COL_AMBER)
        } else {
            ([15, 17, 10, 234], COL_AMBER_DIM, COL_AMBER)
        };
        if is_sel {
            cv.double_panel(bx, by, card_w, card_h, s, bg, edge);
        } else {
            cv.panel(bx, by, card_w, card_h, 1.2 * s, bg, edge);
        }

        let num_tag = format!("{}", i + 1);
        let raw_label = if i == 5 {
            format!("{} (x{})", cw.slot_labels[i], cw.stimpak_count)
        } else {
            cw.slot_labels[i].clone()
        };
        let label = format!("{num_tag}. {raw_label}");
        let shown = cv.truncate(&label, s * 0.92, card_w - 12.0 * s);
        let lw = cv.measure(&shown, s * 0.92);
        let lth = cv.text_h(s * 0.92);
        cv.text_shadow(
            bx + (card_w - lw).max(6.0 * s) * 0.5,
            by + (card_h - lth) * 0.5,
            s * 0.92,
            &shown,
            txt_col,
            COL_SHADOW,
        );
    }

    // Status feedback & footer controls bar
    let foot_h = (28.0 * s).max(th + 10.0 * s);
    let foot_y = h - foot_h - 10.0 * s;
    let foot_w = (w - 36.0 * s).min(600.0 * s);
    let foot_x = (w - foot_w) * 0.5;
    cv.panel(foot_x, foot_y, foot_w, foot_h, 1.2 * s, [13, 15, 9, 236], COL_AMBER_DIM);
    let footer_txt = if !cw.status_line.is_empty() {
        cw.status_line.as_str()
    } else {
        lang.pick(
            "[D-Pad / 1-8] Select Command   [A/Enter] Execute   [B/Esc] Close",
            "[方向 / 1-8] 选择指令   [A/Enter] 确认执行   [B/Esc] 关闭轮盘",
        )
    };
    let shown_ft = cv.truncate(footer_txt, s * 0.92, foot_w - 16.0 * s);
    let ftw = cv.measure(&shown_ft, s * 0.92);
    cv.text_shadow(
        foot_x + (foot_w - ftw).max(8.0 * s) * 0.5,
        foot_y + (foot_h - cv.text_h(s * 0.92)) * 0.5,
        s * 0.92,
        &shown_ft,
        if !cw.status_line.is_empty() { COL_GREEN_TEXT } else { COL_AMBER },
        COL_SHADOW,
    );
}

/// 2-Pane Companion Shared Inventory Modal (`OpenTeammateContainer` / `UiOverlay::CompanionTransfer`).
#[allow(clippy::too_many_arguments)]
fn draw_companion_transfer_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    ct: &CompanionTransferUiState,
) {
    cv.rect(0.0, 0.0, w, h, [6, 7, 4, 178]);
    let pw = (w - 40.0 * s).min(588.0 * s);
    let ph = (h - 46.0 * s).min(416.0 * s);
    let px = (w - pw) * 0.5;
    let py = (h - ph) * 0.5;
    cv.double_panel(px, py, pw, ph, s, [13, 15, 9, 246], COL_AMBER);

    let pad = 12.0 * s;
    let th = cv.text_h(s);
    let row_h = cv.row_h(s);
    let title = match lang {
        UiLang::En => format!("COMPANION GEAR EXCHANGE · {}", ct.companion_name),
        UiLang::Zh => format!("同伴装备交换 · {}", ct.companion_name),
    };
    cv.text_shadow(px + pad, py + 8.0 * s, s * 1.06, &cv.truncate(&title, s * 1.06, pw - pad * 2.0), COL_AMBER_BRIGHT, COL_SHADOW);
    let top_y = py + th + 16.0 * s;
    cv.rect(px + pad, top_y, pw - pad * 2.0, (1.2 * s).max(1.0), COL_AMBER_DIM);

    let col_gap = 10.0 * s;
    let col_w = ((pw - pad * 2.0 - col_gap) * 0.5).floor();
    let list_y = top_y + 8.0 * s;
    let foot_y = py + ph - th - 12.0 * s;
    let list_h = (foot_y - list_y - 10.0 * s).max(80.0 * s);

    let panes: [(&str, &[CompanionTransferItemRow], usize, bool); 2] = [
        (
            lang.pick("COURIER INVENTORY (Give ->)", "信使背包 (交付 ->)"),
            &ct.player_items,
            ct.player_selected,
            ct.active_pane == 0,
        ),
        (
            &format!(
                "{} ({})",
                ct.companion_name,
                lang.pick("<- Take", "<- 取回")
            ),
            &ct.companion_items,
            ct.companion_selected,
            ct.active_pane == 1,
        ),
    ];

    for (p_idx, (hdr, rows, sel, active)) in panes.iter().enumerate() {
        let bx = px + pad + (p_idx as f32) * (col_w + col_gap);
        cv.panel(
            bx,
            list_y,
            col_w,
            list_h,
            if *active { 1.6 * s } else { 1.0 * s },
            [11, 13, 8, 232],
            if *active { COL_AMBER_BRIGHT } else { COL_AMBER_DIM },
        );
        cv.text_shadow(
            bx + 6.0 * s,
            list_y + 5.0 * s,
            s * 0.92,
            &cv.truncate(hdr, s * 0.92, col_w - 12.0 * s),
            if *active { COL_GREEN_TEXT } else { COL_AMBER },
            COL_SHADOW,
        );
        let ry0 = list_y + th + 10.0 * s;
        cv.rect(bx + 4.0 * s, ry0 - 3.0 * s, col_w - 8.0 * s, 1.0, COL_AMBER_DIM);
        let max_vis = (((list_y + list_h - ry0 - 4.0 * s) / row_h).floor() as usize).max(1);
        let sel_c = (*sel).min(rows.len().saturating_sub(1));
        let scroll = sel_c.saturating_sub(max_vis.saturating_sub(1));

        if rows.is_empty() {
            cv.text_shadow(
                bx + 8.0 * s,
                ry0 + 6.0 * s,
                s * 0.90,
                lang.pick("(Empty)", "(空)"),
                COL_AMBER_DIM,
                COL_SHADOW,
            );
        } else {
            for (vi, item) in rows.iter().skip(scroll).take(max_vis).enumerate() {
                let abs_i = scroll + vi;
                let iy = ry0 + (vi as f32) * row_h;
                let is_sel = *active && abs_i == sel_c;
                if is_sel {
                    cv.rect(bx + 3.0 * s, iy - 1.0, col_w - 6.0 * s, row_h - 1.0, [78, 58, 18, 215]);
                }
                let eq_tag = if item.equipped {
                    lang.pick("[EQ] ", "[已装备] ")
                } else {
                    ""
                };
                let qty = if item.count > 1 {
                    format!(" ({})", item.count)
                } else {
                    String::new()
                };
                let line = format!("{eq_tag}{}{qty}", item.name);
                cv.text_shadow(
                    bx + 7.0 * s,
                    iy + 2.0 * s,
                    s * 0.90,
                    &cv.truncate(&line, s * 0.90, col_w - 14.0 * s),
                    if is_sel {
                        [255, 248, 178, 255]
                    } else if item.equipped {
                        COL_GREEN_TEXT
                    } else {
                        COL_AMBER
                    },
                    COL_SHADOW,
                );
            }
        }
    }

    let foot_txt = if !ct.status_line.is_empty() {
        ct.status_line.as_str()
    } else {
        lang.pick(
            "[L/R] Switch Pane   [UP/DN] Select   [A] Transfer Item   [B] Back",
            "[左右] 切换栏位   [上下] 选择物品   [A] 交付/取回   [B] 返回",
        )
    };
    cv.text_shadow(
        px + pad,
        foot_y,
        s * 0.92,
        &cv.truncate(foot_txt, s * 0.92, pw - pad * 2.0),
        if !ct.status_line.is_empty() { COL_GREEN_TEXT } else { COL_AMBER },
        COL_SHADOW,
    );
}

/// Liang-Barsky 2D line segment clipping against `[rx0, rx1] × [ry0, ry1]`.
fn clip_segment_rect(
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    rx0: f32,
    ry0: f32,
    rx1: f32,
    ry1: f32,
) -> Option<(f32, f32, f32, f32)> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    let checks = [
        (-dx, x0 - rx0),
        (dx, rx1 - x0),
        (-dy, y0 - ry0),
        (dy, ry1 - y0),
    ];
    for (p, q) in checks {
        if p.abs() < 1e-6 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return None;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return None;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    Some((x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy))
}

fn draw_sleep_wait_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    sw: &SleepWaitUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let big_s = s * 1.25;
    let big_h = cv.text_h(big_s);

    let pw = (w - 36.0 * s).min(460.0 * s);
    let ph = (h - 48.0 * s).min(238.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    let accent = if sw.is_sleep { COL_GREEN } else { COL_AMBER };
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, accent);

    let pad = 14.0 * s;
    let mut y = py + 10.0 * s;
    let hdr_col = if sw.is_sleep { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
    cv.text_shadow(px + pad, y, s, &cv.truncate(&sw.title, s, pw * 0.40), hdr_col, COL_SHADOW);
    let loc_t = cv.truncate(&sw.location, s, pw * 0.54);
    let loc_w = cv.measure(&loc_t, s);
    cv.text_shadow(px + pw - pad - loc_w, y, s, &loc_t, COL_AMBER, COL_SHADOW);

    y += th + 8.0 * s;
    cv.rect(px + 8.0 * s, y, pw - 16.0 * s, (1.5 * s).max(1.0), accent);
    y += 10.0 * s;

    // Prominent current time -> wake-up time readout
    let prompt_lbl = if sw.is_sleep {
        lang.pick("How many hours would you like to sleep?", "请选择睡眠时长：")
    } else {
        lang.pick("How many hours would you like to wait?", "请选择原地等待时长：")
    };
    cv.text_shadow(px + pad, y, s, prompt_lbl, COL_AMBER, COL_SHADOW);
    y += line_h + 6.0 * s;

    let time_line = match lang {
        UiLang::En => format!(
            "{}  ->  {} ({})   [{} hr{}]",
            sw.current_clock,
            sw.target_clock,
            sw.target_period,
            sw.hours,
            if sw.hours == 1 { "" } else { "s" }
        ),
        UiLang::Zh => format!(
            "{}  →  {}（{}）  共 {} 小时",
            sw.current_clock, sw.target_clock, sw.target_period, sw.hours
        ),
    };
    let tw = cv.measure(&time_line, big_s);
    cv.text_shadow(
        (px + (pw - tw) * 0.5).floor().max(px + pad),
        y,
        big_s,
        &cv.truncate(&time_line, big_s, pw - pad * 2.0),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    y += big_h + 12.0 * s;

    // Interactive 1..=24 hour Fallout slider bar with tick marks
    let track_x = px + pad + 4.0 * s;
    let track_w = pw - pad * 2.0 - 8.0 * s;
    let track_h = 12.0 * s;
    let frac = ((sw.hours.clamp(1, 24) as f32) / 24.0).clamp(1.0 / 24.0, 1.0);
    cv.panel(track_x, y, track_w, track_h, 1.2 * s, COL_BAR_TRACK, COL_AMBER_DIM);
    let fill_w = ((track_w - 4.0) * frac).max(6.0);
    cv.rect(track_x + 2.0, y + 2.0, fill_w, track_h - 4.0, accent);
    // Glowing thumb marker
    let thumb_x = (track_x + 2.0 + fill_w - 4.0 * s).clamp(track_x, track_x + track_w - 8.0 * s);
    cv.rect(thumb_x, y - 3.0 * s, 8.0 * s, track_h + 6.0 * s, COL_AMBER_BRIGHT);
    // Quarter tick marks (6h, 12h, 18h, 24h)
    for tick_h in [1u8, 6, 12, 18, 24] {
        let tf = (tick_h as f32) / 24.0;
        let tx = track_x + track_w * tf;
        cv.rect(tx, y + track_h + 1.0, 1.0, 4.0 * s, COL_AMBER_DIM);
        let tl = format!("{tick_h}h");
        let tlw = cv.measure(&tl, s * 0.85);
        cv.text_shadow(
            (tx - tlw * 0.5).clamp(track_x, track_x + track_w - tlw),
            y + track_h + 6.0 * s,
            s * 0.85,
            &tl,
            COL_AMBER_DIM,
            COL_SHADOW,
        );
    }

    y += track_h + th + 14.0 * s;
    let effect_txt = if sw.is_sleep {
        lang.pick(
            "Restores 100% HP & AP · Grants Well Rested · Updates town schedules",
            "恢复全部生命值与 AP · 获得「精力充沛」· 推进城镇昼夜作息",
        )
    } else {
        lang.pick(
            "Advances Mojave time of day & Radiant AI NPC schedules",
            "推进莫哈韦昼夜时间与 NPC 城镇作息日程",
        )
    };
    let eff_col = if sw.is_sleep { COL_GREEN_TEXT } else { COL_AMBER };
    cv.text_shadow(px + pad, y, s, &cv.truncate(effect_txt, s, pw - pad * 2.0), eff_col, COL_SHADOW);

    let footer_y = py + ph - th - 9.0 * s;
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
    let foot = lang.pick(
        "[LEFT/RIGHT] Hours (1-24)  [L1/R1] +/-4h  [A/Enter] Confirm  [B/Esc] Cancel",
        "[左右] 调整时长 (1-24h)  [L1/R1] ±4h  [A/Enter] 确认  [B/Esc] 取消",
    );
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(foot, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_messagebox_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    mb: &MessageBoxUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let pad_x = 16.0 * s;

    let pw = (w - 48.0 * s).min(490.0 * s);
    let inner_w = pw - pad_x * 2.0;

    let mut wrapped_lines: Vec<String> = Vec::new();
    for para in mb.body.split('\n') {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            wrapped_lines.push(String::new());
        } else {
            wrapped_lines.extend(cv.wrap(trimmed, s, inner_w));
        }
    }
    let max_body_lines = 12usize;
    wrapped_lines.truncate(max_body_lines);

    let default_ok = lang.pick("OK", "确定").to_string();
    let buttons: Vec<&str> = if mb.buttons.is_empty() {
        vec![default_ok.as_str()]
    } else {
        mb.buttons.iter().map(String::as_str).collect()
    };

    let body_h = (wrapped_lines.len().max(1) as f32) * (line_h + 2.0 * s);
    let btn_row_h = th + 12.0 * s;
    let ph = (th + 24.0 * s + body_h + 22.0 * s + btn_row_h + th + 18.0 * s)
        .min(h - 36.0 * s)
        .max(150.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();

    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER_BRIGHT);

    // Header title strip
    let title_str = if mb.title.trim().is_empty() {
        lang.pick("SYSTEM MESSAGE", "莫哈韦提示")
    } else {
        mb.title.as_str()
    };
    let hdr_y = py + 11.0 * s;
    let title_clipped = cv.truncate(title_str, s, inner_w);
    let title_w = cv.measure(&title_clipped, s);
    cv.text_shadow(
        (px + (pw - title_w) * 0.5).floor(),
        hdr_y,
        s,
        &title_clipped,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    let sep_y = hdr_y + th + 8.0 * s;
    cv.rect(px + 10.0 * s, sep_y, pw - 20.0 * s, (1.5 * s).max(1.0), COL_AMBER);

    // Body text lines
    let mut y = sep_y + 10.0 * s;
    let footer_y = py + ph - th - 9.0 * s;
    let btn_y = footer_y - btn_row_h - 10.0 * s;
    for line in &wrapped_lines {
        if y + th > btn_y - 6.0 * s {
            break;
        }
        if !line.is_empty() {
            cv.text_shadow(px + pad_x, y, s, line, COL_AMBER, COL_SHADOW);
        }
        y += line_h + 2.0 * s;
    }

    // Selectable ITXT button bar (centered horizontal buttons)
    let sel = mb.selected.min(buttons.len().saturating_sub(1));
    let btn_gap = 10.0 * s;
    let btn_widths: Vec<f32> = buttons
        .iter()
        .map(|b| (cv.measure(b, s) + 28.0 * s).clamp(76.0 * s, inner_w * 0.85))
        .collect();
    let total_bw: f32 = btn_widths.iter().sum::<f32>()
        + btn_gap * (buttons.len().saturating_sub(1) as f32);
    let mut bx = (px + (pw - total_bw.min(inner_w)) * 0.5).floor();
    for (bi, (label, &bw)) in buttons.iter().zip(btn_widths.iter()).enumerate() {
        let is_sel = bi == sel;
        let clipped = cv.truncate(label, s, bw - 12.0 * s);
        let lw = cv.measure(&clipped, s);
        if is_sel {
            cv.rect(bx, btn_y, bw, btn_row_h, COL_AMBER);
            cv.panel(bx, btn_y, bw, btn_row_h, 1.5 * s, COL_AMBER, COL_AMBER_BRIGHT);
            cv.text(
                (bx + (bw - lw) * 0.5).floor(),
                btn_y + (btn_row_h - th) * 0.5,
                s,
                &clipped,
                COL_DARK_TEXT,
            );
        } else {
            cv.panel(bx, btn_y, bw, btn_row_h, 1.2 * s, COL_BG, COL_AMBER_DIM);
            cv.text_shadow(
                (bx + (bw - lw) * 0.5).floor(),
                btn_y + (btn_row_h - th) * 0.5,
                s,
                &clipped,
                COL_AMBER_BRIGHT,
                COL_SHADOW,
            );
        }
        bx += bw + btn_gap;
    }

    // Footer legend
    cv.rect(px + 10.0 * s, footer_y - 5.0 * s, pw - 20.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
    let legend = if buttons.len() > 1 {
        lang.pick(
            "[LEFT/RIGHT] Select   [A/Enter] Confirm",
            "[左右] 选择按钮   [A/Enter] 确认",
        )
    } else {
        lang.pick("[A/Enter] Continue", "[A/Enter] 确认继续")
    };
    let lw = cv.measure(legend, s);
    cv.text_shadow(
        (px + (pw - lw) * 0.5).floor(),
        footer_y,
        s,
        legend,
        COL_AMBER_DIM,
        COL_SHADOW,
    );
}

fn draw_loot_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    loot: &LootUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let row_h = cv.row_h(s);

    let pw = (w - 32.0 * s).min(450.0 * s);
    let ph = (h - 32.0 * s).min(280.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    let border_col = if loot.is_steal { COL_RED } else { COL_AMBER };
    let title_col = if loot.is_steal { COL_RED_BRIGHT } else { COL_AMBER_BRIGHT };
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, border_col);

    let pad_x = 12.0 * s;
    let inner_w = pw - pad_x * 2.0;
    let title = cv.truncate(&loot.title, s, inner_w);
    cv.text_shadow(px + pad_x, py + 8.0 * s, s, &title, title_col, COL_SHADOW);
    let list_y = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, list_y - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), border_col);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let list_h = (footer_y - list_y - 6.0 * s).max(30.0 * s);
    let max_rows = ((list_h / row_h).floor() as usize).clamp(3, 12);

    if loot.items.is_empty() {
        cv.text_shadow(px + pad_x, list_y + 8.0 * s, s, lang.pick("(Empty)", "(空)"), COL_AMBER_DIM, COL_SHADOW);
    } else {
        let scroll = if loot.selected >= max_rows {
            loot.selected + 1 - max_rows
        } else {
            0
        };
        for (vi, idx) in (scroll..(scroll + max_rows).min(loot.items.len())).enumerate() {
            let it = &loot.items[idx];
            let ry = list_y + (vi as f32) * row_h;
            let is_sel = idx == loot.selected;
            let qty = if it.count > 1 { format!(" x{}", it.count) } else { String::new() };
            let right = match lang {
                UiLang::En => format!("WT {:.1} VAL {}", it.weight, it.value),
                UiLang::Zh => format!("重{:.1} 值{}", it.weight, it.value),
            };
            let rw = cv.measure(&right, s);
            let left = cv.truncate(&format!("{}{qty}", it.name), s, (inner_w - rw - 10.0 * s).max(40.0 * s));
            if is_sel {
                cv.rect(px + 8.0 * s, ry - 1.0 * s, pw - 16.0 * s, row_h - 1.0 * s, COL_AMBER);
                cv.text(px + pad_x, ry + 1.5 * s, s, &left, COL_DARK_TEXT);
                cv.text(px + pw - pad_x - rw, ry + 1.5 * s, s, &right, COL_DARK_TEXT);
            } else {
                cv.text_shadow(px + pad_x, ry + 1.5 * s, s, &left, COL_AMBER_BRIGHT, COL_SHADOW);
                cv.text_shadow(px + pw - pad_x - rw, ry + 1.5 * s, s, &right, COL_AMBER, COL_SHADOW);
            }
        }
    }

    let hint = lang.pick(
        "[A/Enter/E] Take   [X/R] Take All   [B/Esc] Close",
        "[A/Enter/E] 拿取   [X/R] 全部拿取   [B/Esc] 关闭",
    );
    cv.text_shadow(px + pad_x, footer_y, s, &cv.truncate(hint, s, inner_w), COL_AMBER_DIM, COL_SHADOW);
}

/// Engine Stage 2: Generic Bethesda Weapon Mod Installation Overlay (`UiOverlay::WeaponMod`).
/// Displays all 3 ESM `WMI1..3` modification slots, installed vs owned status, `IMOD::DESC`,
/// and live stat delta preview (Damage / Clip / Spread / Fire Rate / Weight / Cond / Acoustic / Optics).
fn draw_weapon_mod_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    wm: &WeaponModUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let pw = (w - 20.0 * s).min(584.0 * s);
    let ph = (h - 24.0 * s).min(368.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad_x = 12.0 * s;
    let inner_w = pw - pad_x * 2.0;

    // Header row
    let badge = match lang {
        UiLang::En => format!("MODS {}/{}  CND {:.0}%", wm.installed_count, wm.total_slots, wm.condition_pct),
        UiLang::Zh => format!("改装 {}/{}  耐久 {:.0}%", wm.installed_count, wm.total_slots, wm.condition_pct),
    };
    let badge_w = cv.measure(&badge, s);
    let hdr_raw = match lang {
        UiLang::En => format!("WEAPON MODS · {}", wm.weapon_name),
        UiLang::Zh => format!("武器改装 · {}", wm.weapon_name),
    };
    let hdr = cv.truncate(&hdr_raw, s, (inner_w - badge_w - 10.0 * s).max(80.0 * s));
    cv.text_shadow(px + pad_x, py + 8.0 * s, s, &hdr, COL_AMBER_BRIGHT, COL_SHADOW);
    cv.text_shadow(px + pw - pad_x - badge_w, py + 8.0 * s, s, &badge, COL_GREEN_TEXT, COL_SHADOW);

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    let has_status = !wm.status_line.is_empty();
    let status_y = if has_status {
        footer_y - th - 7.0 * s
    } else {
        footer_y
    };
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    cv.rect(px + 8.0 * s, status_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    // 2-column layout: Left = 3 WMI1..3 Mod Slots + Description; Right = Live Stat Preview
    let left_w = ((inner_w - 14.0 * s) * 0.56).floor();
    let right_x = px + pad_x + left_w + 14.0 * s;
    let right_w = (px + pw - pad_x) - right_x;
    cv.rect(
        right_x - 7.0 * s,
        content_top,
        (1.0 * s).max(1.0),
        status_y - content_top - 6.0 * s,
        COL_AMBER_DIM,
    );

    // Left column: Mod Slots
    let mut ly = content_top + 4.0 * s;
    cv.text_shadow(
        px + pad_x,
        ly,
        s,
        lang.pick("COMPATIBLE MOD SLOTS (WMI1-3)", "可用改装槽位 (ESM WMI1-3)"),
        COL_GREEN_TEXT,
        COL_SHADOW,
    );
    ly += line_h + 3.0 * s;

    if wm.slots.is_empty() {
        cv.text_shadow(
            px + pad_x,
            ly + 8.0 * s,
            s,
            lang.pick("(This weapon has no mod slots)", "(该武器不支持改装件)"),
            COL_AMBER_DIM,
            COL_SHADOW,
        );
    } else {
        let card_h = (th * 2.0 + 14.0 * s).round();
        for (idx, sl) in wm.slots.iter().enumerate() {
            let is_sel = idx == wm.selected;
            let (st_lbl, st_col) = if sl.installed {
                (lang.pick("[INSTALLED]", "[已安装]"), COL_GREEN_TEXT)
            } else if sl.owned_count > 0 {
                (
                    if lang.is_zh() { "[可安装]" } else { "[READY]" },
                    COL_AMBER_BRIGHT,
                )
            } else {
                (lang.pick("[MISSING]", "[未持有]"), COL_AMBER_DIM)
            };
            let bg = if is_sel {
                COL_AMBER
            } else if sl.installed {
                [14, 34, 18, 195]
            } else {
                [24, 18, 10, 175]
            };
            let edge = if is_sel {
                COL_AMBER_BRIGHT
            } else if sl.installed {
                COL_GREEN
            } else {
                COL_AMBER_DIM
            };
            cv.panel(px + pad_x, ly, left_w, card_h, 1.1 * s, bg, edge);

            let st_w = cv.measure(st_lbl, s);
            let title_raw = format!("{}. {}", sl.slot_num, sl.imod_name);
            let title_trunc = cv.truncate(&title_raw, s, (left_w - st_w - 16.0 * s).max(40.0 * s));
            if is_sel {
                cv.text(px + pad_x + 6.0 * s, ly + 4.0 * s, s, &title_trunc, COL_DARK_TEXT);
                cv.text(px + pad_x + left_w - 6.0 * s - st_w, ly + 4.0 * s, s, st_lbl, COL_DARK_TEXT);
                let eff_t = cv.truncate(&sl.effect_summary, s, left_w - 12.0 * s);
                cv.text(px + pad_x + 6.0 * s, ly + th + 7.0 * s, s, &eff_t, [44, 30, 8, 255]);
            } else {
                let ncol = if sl.installed {
                    COL_GREEN_TEXT
                } else if sl.owned_count > 0 {
                    COL_AMBER_BRIGHT
                } else {
                    COL_AMBER_DIM
                };
                cv.text_shadow(px + pad_x + 6.0 * s, ly + 4.0 * s, s, &title_trunc, ncol, COL_SHADOW);
                cv.text_shadow(px + pad_x + left_w - 6.0 * s - st_w, ly + 4.0 * s, s, st_lbl, st_col, COL_SHADOW);
                let eff_t = cv.truncate(&sl.effect_summary, s, left_w - 12.0 * s);
                cv.text_shadow(px + pad_x + 6.0 * s, ly + th + 7.0 * s, s, &eff_t, COL_AMBER, COL_SHADOW);
            }
            ly += card_h + 5.0 * s;
        }

        // Selected mod ESM `IMOD::DESC` details below cards
        if let Some(sel) = wm.slots.get(wm.selected) {
            if ly + line_h < status_y - 6.0 * s {
                cv.rect(px + pad_x, ly + 1.0 * s, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
                ly += 5.0 * s;
                let desc_txt = if !sel.desc.trim().is_empty() {
                    sel.desc.as_str()
                } else {
                    sel.effect_summary.as_str()
                };
                for line in cv.wrap(desc_txt, s, left_w).into_iter().take(2) {
                    if ly + th < status_y - 4.0 * s {
                        cv.text_shadow(px + pad_x, ly, s, &line, COL_AMBER, COL_SHADOW);
                        ly += line_h;
                    }
                }
            }
        }
    }

    // Right column: Live Stat Preview (Current -> After Mod)
    let mut ry = content_top + 4.0 * s;
    cv.text_shadow(
        right_x,
        ry,
        s,
        lang.pick("LIVE STAT DELTA", "实时属性预览"),
        COL_GREEN_TEXT,
        COL_SHADOW,
    );
    ry += line_h + 4.0 * s;

    let draw_stat = |cv: &mut HudCanvas<'_>,
                     ry: &mut f32,
                     lbl: &str,
                     cur_str: String,
                     next_opt: Option<String>,
                     improved: bool| {
        if *ry + th >= status_y - 6.0 * s {
            return;
        }
        cv.text_shadow(right_x, *ry, s, lbl, COL_AMBER, COL_SHADOW);
        let val_str = match next_opt {
            Some(nxt) if nxt != cur_str => format!("{cur_str} -> {nxt}"),
            _ => cur_str,
        };
        let vw = cv.measure(&val_str, s);
        let vcol = if improved { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
        cv.text_shadow(
            (right_x + right_w - vw).floor(),
            *ry,
            s,
            &val_str,
            vcol,
            COL_SHADOW,
        );
        *ry += line_h + 3.0 * s;
    };

    draw_stat(
        cv,
        &mut ry,
        lang.pick("DAMAGE", "伤害"),
        format!("{:.0}", wm.cur_damage),
        wm.preview_damage.map(|v| format!("{:.0}", v)),
        wm.preview_damage.map(|v| v > wm.cur_damage + 0.05).unwrap_or(false),
    );
    draw_stat(
        cv,
        &mut ry,
        lang.pick("CLIP", "弹匣"),
        format!("{}", wm.cur_clip),
        wm.preview_clip.map(|v| format!("{}", v)),
        wm.preview_clip.map(|v| v > wm.cur_clip).unwrap_or(false),
    );
    draw_stat(
        cv,
        &mut ry,
        lang.pick("SPREAD", "散布"),
        format!("{:.2}", wm.cur_spread),
        wm.preview_spread.map(|v| format!("{:.2}", v)),
        wm.preview_spread.map(|v| v < wm.cur_spread - 0.01).unwrap_or(false),
    );
    draw_stat(
        cv,
        &mut ry,
        lang.pick("FIRE RATE", "射速"),
        format!("{:.2}x", wm.cur_fire_rate),
        wm.preview_fire_rate.map(|v| format!("{:.2}x", v)),
        wm.preview_fire_rate.map(|v| v > wm.cur_fire_rate + 0.01).unwrap_or(false),
    );
    draw_stat(
        cv,
        &mut ry,
        lang.pick("WEIGHT", "重量"),
        format!("{:.1}", wm.cur_weight),
        wm.preview_weight.map(|v| format!("{:.1}", v)),
        wm.preview_weight.map(|v| v < wm.cur_weight - 0.05).unwrap_or(false),
    );
    draw_stat(
        cv,
        &mut ry,
        lang.pick("MAX COND", "最大耐久"),
        format!("{:.0}", wm.cur_max_cond),
        wm.preview_max_cond.map(|v| format!("{:.0}", v)),
        wm.preview_max_cond.map(|v| v > wm.cur_max_cond + 0.5).unwrap_or(false),
    );
    let ac_cur = if wm.cur_silenced {
        lang.pick("SILENCED", "已消音")
    } else {
        lang.pick("LOUD", "标准")
    };
    let ac_nxt = wm.preview_silenced.map(|sil| {
        if sil {
            lang.pick("SILENCED", "已消音").to_string()
        } else {
            lang.pick("LOUD", "标准").to_string()
        }
    });
    draw_stat(
        cv,
        &mut ry,
        lang.pick("ACOUSTIC", "声学"),
        ac_cur.to_string(),
        ac_nxt,
        wm.preview_silenced.unwrap_or(false) && !wm.cur_silenced,
    );
    let op_cur = if wm.cur_scoped {
        lang.pick("SCOPED", "瞄准镜")
    } else {
        lang.pick("IRON", "机械瞄具")
    };
    let op_nxt = wm.preview_scoped.map(|sc| {
        if sc {
            lang.pick("SCOPED", "瞄准镜").to_string()
        } else {
            lang.pick("IRON", "机械瞄具").to_string()
        }
    });
    draw_stat(
        cv,
        &mut ry,
        lang.pick("OPTICS", "瞄具"),
        op_cur.to_string(),
        op_nxt,
        wm.preview_scoped.unwrap_or(false) && !wm.cur_scoped,
    );

    if has_status {
        cv.text_shadow(
            px + pad_x,
            status_y,
            s,
            &cv.truncate(&wm.status_line, s, inner_w),
            COL_GREEN_TEXT,
            COL_SHADOW,
        );
    }

    let foot = lang.pick(
        "[Up/Down] Select Slot   [A/E/Enter] Install Mod   [B/Esc] Back",
        "[方向键] 选择槽位   [A/E/Enter] 安装改装件   [B/Esc] 返回",
    );
    cv.text_shadow(px + pad_x, footer_y, s, &cv.truncate(foot, s, inner_w), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_pickpocket_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    pp: &PickpocketUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let row_h = cv.row_h(s);

    let pw = (w - 28.0 * s).min(490.0 * s);
    let ph = (h - 28.0 * s).min(312.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_RED);

    let pad_x = 12.0 * s;
    let inner_w = pw - pad_x * 2.0;

    // Header row: Crimson Pickpocket title + right-aligned Sneak & Stealth badge
    let (st_label, st_col) = match pp.stealth {
        StealthHudState::Hidden => (lang.pick("[HIDDEN]", "[隐藏]"), COL_GREEN_TEXT),
        StealthHudState::Detected => (lang.pick("[DETECTED]", "[已被发现]"), [255, 238, 148, 255]),
        StealthHudState::Caution => (lang.pick("[CAUTION]", "[注意]"), COL_AMBER_BRIGHT),
        StealthHudState::Danger => (lang.pick("[DANGER]", "[危险]"), COL_RED_BRIGHT),
    };
    let skill_badge = match lang {
        UiLang::En => format!("SNEAK {}  {}", pp.sneak_skill, st_label),
        UiLang::Zh => format!("潜行 {}  {}", pp.sneak_skill, st_label),
    };
    let badge_w = cv.measure(&skill_badge, s);
    let title_raw = match lang {
        UiLang::En => format!("PICKPOCKET · {}", pp.target_name),
        UiLang::Zh => format!("扒窃 · {}", pp.target_name),
    };
    let title = cv.truncate(&title_raw, s, (inner_w - badge_w - 10.0 * s).max(80.0 * s));
    cv.text_shadow(px + pad_x, py + 8.0 * s, s, &title, COL_RED_BRIGHT, COL_SHADOW);
    cv.text_shadow(px + pw - pad_x - badge_w, py + 8.0 * s, s, &skill_badge, st_col, COL_SHADOW);

    // Mode tabs: [ STEAL ] vs [ PLANT ]
    let tab_y = py + th + 14.0 * s;
    let tab_h = th + 6.0 * s;
    let tab_w = ((inner_w - 8.0 * s) * 0.5).floor();
    let steal_lbl = match lang {
        UiLang::En => format!("STEAL ({})", pp.steal_count),
        UiLang::Zh => format!("窃取 ({})", pp.steal_count),
    };
    let plant_lbl = match lang {
        UiLang::En => format!("PLANT ({})", pp.plant_count),
        UiLang::Zh => format!("塞入 / 反向扒窃 ({})", pp.plant_count),
    };
    for (ti, (lbl, active)) in [
        (&steal_lbl, !pp.is_plant_mode),
        (&plant_lbl, pp.is_plant_mode),
    ]
    .iter()
    .enumerate()
    {
        let tx = px + pad_x + (ti as f32) * (tab_w + 8.0 * s);
        let fill = if *active { COL_RED } else { [24, 14, 12, 210] };
        let edge = if *active { COL_RED_BRIGHT } else { COL_AMBER_DIM };
        cv.panel(tx, tab_y, tab_w, tab_h, 1.2 * s, fill, edge);
        let t_trunc = cv.truncate(lbl, s, tab_w - 10.0 * s);
        let tw = cv.measure(&t_trunc, s);
        let tcol = if *active { [255, 245, 225, 255] } else { COL_AMBER };
        cv.text_shadow(
            (tx + (tab_w - tw) * 0.5).floor(),
            tab_y + 3.0 * s,
            s,
            &t_trunc,
            tcol,
            COL_SHADOW,
        );
    }

    // Column header divider
    let col_hdr_y = tab_y + tab_h + 6.0 * s;
    let col_left = lang.pick("ITEM", "物品");
    let col_right = lang.pick("WT   VAL   CHANCE", "重量   价值   成功率");
    let col_rw = cv.measure(col_right, s);
    cv.text(px + pad_x, col_hdr_y, s, col_left, COL_AMBER_DIM);
    cv.text(px + pw - pad_x - col_rw, col_hdr_y, s, col_right, COL_AMBER_DIM);

    let list_y = col_hdr_y + th + 5.0 * s;
    cv.rect(px + 8.0 * s, list_y - 3.0 * s, pw - 16.0 * s, (1.2 * s).max(1.0), COL_RED);

    let has_status = !pp.status_line.is_empty();
    let footer_y = py + ph - th - 8.0 * s;
    let status_y = if has_status {
        footer_y - th - 6.0 * s
    } else {
        footer_y
    };
    cv.rect(px + 8.0 * s, status_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let list_h = (status_y - list_y - 6.0 * s).max(32.0 * s);
    let max_rows = ((list_h / row_h).floor() as usize).clamp(3, 10);

    if pp.items.is_empty() {
        let empty = if pp.is_plant_mode {
            lang.pick("(No plantable items)", "(没有可塞入的物品)")
        } else {
            lang.pick("(Pockets Empty)", "(口袋空空如也)")
        };
        cv.text_shadow(px + pad_x, list_y + 8.0 * s, s, empty, COL_AMBER_DIM, COL_SHADOW);
    } else {
        let scroll = if pp.selected >= max_rows {
            pp.selected + 1 - max_rows
        } else {
            0
        };
        for (vi, idx) in (scroll..(scroll + max_rows).min(pp.items.len())).enumerate() {
            let it = &pp.items[idx];
            let ry = list_y + (vi as f32) * row_h;
            let is_sel = idx == pp.selected;
            let qty = if it.count > 1 {
                format!(" x{}", it.count)
            } else {
                String::new()
            };
            let expl_tag = if it.is_live_explosive {
                lang.pick(" [LIVE!]", " [引信!]")
            } else {
                ""
            };
            let chance_str = format!("{:>3}%", it.chance_pct);
            let meta_str = format!("{:>4.1}  {:>4}  ", it.weight, it.value);
            let chance_w = cv.measure(&chance_str, s);
            let meta_w = cv.measure(&meta_str, s);
            let right_total = meta_w + chance_w;
            let left_raw = format!("{}{}{}", it.name, qty, expl_tag);
            let left = cv.truncate(&left_raw, s, (inner_w - right_total - 10.0 * s).max(40.0 * s));

            let chance_col = if it.chance_pct >= 60 {
                COL_GREEN_TEXT
            } else if it.chance_pct >= 35 {
                COL_AMBER_BRIGHT
            } else {
                COL_RED_BRIGHT
            };

            if is_sel {
                cv.rect(px + 8.0 * s, ry - 1.0 * s, pw - 16.0 * s, row_h - 1.0 * s, COL_RED);
                cv.text(px + pad_x, ry + 1.5 * s, s, &left, [255, 248, 232, 255]);
                cv.text(px + pw - pad_x - right_total, ry + 1.5 * s, s, &meta_str, [255, 224, 175, 255]);
                cv.text(px + pw - pad_x - chance_w, ry + 1.5 * s, s, &chance_str, [255, 255, 255, 255]);
            } else {
                let name_col = if it.is_live_explosive {
                    COL_RED_BRIGHT
                } else {
                    COL_AMBER_BRIGHT
                };
                cv.text_shadow(px + pad_x, ry + 1.5 * s, s, &left, name_col, COL_SHADOW);
                cv.text_shadow(px + pw - pad_x - right_total, ry + 1.5 * s, s, &meta_str, COL_AMBER, COL_SHADOW);
                cv.text_shadow(px + pw - pad_x - chance_w, ry + 1.5 * s, s, &chance_str, chance_col, COL_SHADOW);
            }
        }
    }

    if has_status {
        let st_trunc = cv.truncate(&pp.status_line, s, inner_w);
        cv.text_shadow(px + pad_x, status_y, s, &st_trunc, COL_AMBER_BRIGHT, COL_SHADOW);
    }

    let hint = if pp.is_plant_mode {
        lang.pick(
            "[A/E] Plant Item   [L1/R1/Tab] Steal Mode   [B/Esc] Close",
            "[A/E] 塞入物品   [L1/R1/Tab] 切换窃取   [B/Esc] 关闭",
        )
    } else {
        lang.pick(
            "[A/E] Steal Item   [L1/R1/Tab] Plant Mode   [B/Esc] Close",
            "[A/E] 窃取物品   [L1/R1/Tab] 切换塞入   [B/Esc] 关闭",
        )
    };
    cv.text_shadow(px + pad_x, footer_y, s, &cv.truncate(hint, s, inner_w), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_vats_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    vats: &VatsUiState,
    telemetry_bottom: f32,
) {
    let th = cv.text_h(s);
    let edge = (2.0 * s).max(2.0);
    let frame_col = [110, 230, 130, 170];
    let brk = 18.0 * s;
    let m = 6.0 * s;
    cv.rect(m, m, brk, edge, frame_col);
    cv.rect(m, m, edge, brk, frame_col);
    cv.rect(w - m - brk, m, brk, edge, frame_col);
    cv.rect(w - m - edge, m, edge, brk, frame_col);
    cv.rect(m, h - m - edge, brk, edge, frame_col);
    cv.rect(m, h - m - brk, edge, brk, frame_col);
    cv.rect(w - m - brk, h - m - edge, brk, edge, frame_col);
    cv.rect(w - m - edge, h - m - brk, edge, brk, frame_col);

    let cx = (w * 0.50).floor();
    let cy = (h * 0.50).floor();
    let r = 34.0 * s;
    let bl = 10.0 * s;
    let rcol = if vats.executing_idx.is_some() { COL_RED_BRIGHT } else { COL_GREEN };
    cv.rect(cx - r, cy - r, bl, edge, rcol);
    cv.rect(cx - r, cy - r, edge, bl, rcol);
    cv.rect(cx + r - bl, cy - r, bl, edge, rcol);
    cv.rect(cx + r - edge, cy - r, edge, bl, rcol);
    cv.rect(cx - r, cy + r - edge, bl, edge, rcol);
    cv.rect(cx - r, cy + r - bl, edge, bl, rcol);
    cv.rect(cx + r - bl, cy + r - edge, bl, edge, rcol);
    cv.rect(cx + r - edge, cy + r - bl, edge, bl, rcol);

    // Target Header + HP Bar
    let hdr_w = (330.0 * s).min(w - 28.0 * s);
    let hdr_h = th * 2.0 + 18.0 * s;
    let hdr_x = ((w - hdr_w) * 0.5).floor();
    let hdr_y = (telemetry_bottom + 6.0 * s).floor();
    cv.double_panel(hdr_x, hdr_y, hdr_w, hdr_h, s, COL_BG_MODAL, COL_GREEN);

    let idx_tag = if vats.target_count > 1 {
        format!(" [{}/{}]", vats.target_idx + 1, vats.target_count)
    } else {
        String::new()
    };
    let left_hdr = format!("V.A.T.S. {}{}", vats.target_name, idx_tag);
    let right_hdr = format!("{:.0}u", vats.distance);
    let rw = cv.measure(&right_hdr, s);
    let lclip = cv.truncate(&left_hdr, s, (hdr_w - 20.0 * s - rw).max(60.0 * s));
    cv.text_shadow(hdr_x + 8.0 * s, hdr_y + 6.0 * s, s, &lclip, COL_GREEN_TEXT, COL_SHADOW);
    cv.text_shadow(hdr_x + hdr_w - 8.0 * s - rw, hdr_y + 6.0 * s, s, &right_hdr, COL_AMBER_BRIGHT, COL_SHADOW);

    let hp_x = hdr_x + 8.0 * s;
    let hp_y = hdr_y + th + 10.0 * s;
    let hp_max = vats.target_max_hp.max(1.0);
    let cur_frac = (vats.target_hp / hp_max).clamp(0.0, 1.0);
    let after_hp = (vats.target_hp - vats.projected_damage).max(0.0);
    let after_frac = (after_hp / hp_max).clamp(0.0, 1.0);
    let dmg_tag = if vats.projected_damage > 0.5 {
        if after_hp <= 0.01 {
            format!(" -{:.0} {}", vats.projected_damage, lang.pick("KILL!", "击杀!"))
        } else {
            format!(" -{:.0}", vats.projected_damage)
        }
    } else {
        format!(" {:.0}/{:.0}", vats.target_hp.ceil(), hp_max)
    };
    let dmg_w = cv.measure(&dmg_tag, s);
    let bar_w = (hdr_w - 18.0 * s - dmg_w).max(60.0 * s);
    cv.rect(hp_x, hp_y + 2.0 * s, bar_w, 8.0 * s, COL_BAR_TRACK);
    let cur_w = (bar_w * cur_frac).floor();
    let aft_w = (bar_w * after_frac).floor();
    if cur_w > aft_w {
        cv.rect(hp_x + aft_w, hp_y + 2.0 * s, cur_w - aft_w, 8.0 * s, COL_AMBER_BRIGHT);
    }
    if aft_w > 0.5 {
        cv.rect(hp_x, hp_y + 2.0 * s, aft_w, 8.0 * s, COL_RED);
    }
    let tag_col = if vats.projected_damage > 0.5 && after_hp <= 0.01 {
        COL_GREEN_TEXT
    } else {
        COL_AMBER_BRIGHT
    };
    cv.text_shadow(hp_x + bar_w + 2.0 * s, hp_y, s, &dmg_tag, tag_col, COL_SHADOW);

    // Body Part Targeting Panel
    let row_h = (th + 5.0 * s).round();
    let bp_w = (236.0 * s).min(w * 0.45);
    let bp_h = th * 2.0 + row_h * 5.0 + 30.0 * s;
    let bp_x = (w - bp_w - 12.0 * s).floor();
    let bp_y = (hdr_y + hdr_h + 10.0 * s).floor();
    cv.double_panel(bp_x, bp_y, bp_w, bp_h, s, COL_BG_MODAL, COL_AMBER);

    let pad = 9.0 * s;
    cv.text_shadow(bp_x + pad, bp_y + 7.0 * s, s, lang.pick("BODY PARTS", "瞄准部位"), COL_GREEN_TEXT, COL_SHADOW);
    let cost_s = format!("{:.0} AP", vats.ap_cost);
    let cw = cv.measure(&cost_s, s);
    cv.text_shadow(bp_x + bp_w - pad - cw, bp_y + 7.0 * s, s, &cost_s, COL_AMBER, COL_SHADOW);
    cv.rect(bp_x + 7.0 * s, bp_y + th + 10.0 * s, bp_w - 14.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let row_y0 = bp_y + th + 14.0 * s;
    for (i, part) in vats.parts.iter().take(5).enumerate() {
        let ry = row_y0 + (i as f32) * row_h;
        let is_sel = i == vats.selected_part;
        let qtag = if part.queued_count > 0 { format!(" x{}", part.queued_count) } else { String::new() };
        let pname = if lang.is_zh() { lang.body_part_name(i) } else { part.label.as_str() };
        let left = format!("{pname}{qtag}");
        let right = format!("{:>2}% {}", part.hit_chance, part.mult_label);
        let rw = cv.measure(&right, s);
        let lclip = cv.truncate(&left, s, (bp_w - pad * 2.0 - rw - 6.0 * s).max(40.0 * s));
        if is_sel {
            cv.rect(bp_x + 7.0 * s, ry - 1.0 * s, bp_w - 14.0 * s, row_h - 1.0 * s, COL_AMBER);
            cv.text(bp_x + pad, ry + 1.5 * s, s, &lclip, COL_DARK_TEXT);
            cv.text(bp_x + bp_w - pad - rw, ry + 1.5 * s, s, &right, COL_DARK_TEXT);
        } else {
            let pct_col = if part.hit_chance >= 70 {
                COL_GREEN_TEXT
            } else if part.hit_chance >= 40 {
                COL_AMBER_BRIGHT
            } else {
                COL_RED_BRIGHT
            };
            cv.text_shadow(bp_x + pad, ry + 1.5 * s, s, &lclip, COL_AMBER_BRIGHT, COL_SHADOW);
            cv.text_shadow(bp_x + bp_w - pad - rw, ry + 1.5 * s, s, &right, pct_col, COL_SHADOW);
        }
    }

    if let Some(sel) = vats.parts.get(vats.selected_part) {
        let dy = bp_y + bp_h - th - 7.0 * s;
        cv.rect(bp_x + 7.0 * s, dy - 4.0 * s, bp_w - 14.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
        let det = match lang {
            UiLang::En => format!("EST DMG {:.0}   HIT {}%", sel.damage, sel.hit_chance),
            UiLang::Zh => format!("预计伤害 {:.0}   命中 {}%", sel.damage, sel.hit_chance),
        };
        cv.text_shadow(bp_x + pad, dy, s, &cv.truncate(&det, s, bp_w - pad * 2.0), COL_AMBER_BRIGHT, COL_SHADOW);
    }

    // Bottom bars
    let foot_h = th + 8.0 * s;
    let foot_y = (h - foot_h - 6.0 * s).floor();
    let bot_h = (th * 2.0 + 24.0 * s).max(46.0 * s);
    let bot_y = (foot_y - bot_h - 6.0 * s).floor();

    let q_w = ((w - 30.0 * s) * 0.56).floor();
    let q_x = 12.0 * s;
    cv.panel(q_x, bot_y, q_w, bot_h, 1.5 * s, COL_BG_MODAL, COL_GREEN);
    let q_hdr = if let Some(ei) = vats.executing_idx {
        match lang {
            UiLang::En => format!("EXECUTING V.A.T.S. SHOT {}/{}", ei + 1, vats.queued_labels.len()),
            UiLang::Zh => format!("正在执行 V.A.T.S. 射击 {}/{}", ei + 1, vats.queued_labels.len()),
        }
    } else if !vats.status_line.is_empty() {
        vats.status_line.clone()
    } else {
        match lang {
            UiLang::En => format!("QUEUED SHOTS ({})", vats.queued_labels.len()),
            UiLang::Zh => format!("已排队射击 ({})", vats.queued_labels.len()),
        }
    };
    cv.text_shadow(q_x + 8.0 * s, bot_y + 6.0 * s, s, &cv.truncate(&q_hdr, s, q_w - 16.0 * s), COL_GREEN_TEXT, COL_SHADOW);

    if vats.queued_labels.is_empty() {
        let empty = lang.pick("Press [Enter/A] to queue shots", "按 [Enter/A] 添加射击队列");
        cv.text_shadow(q_x + 8.0 * s, bot_y + th + 12.0 * s, s, &cv.truncate(empty, s, q_w - 16.0 * s), COL_AMBER_DIM, COL_SHADOW);
    } else {
        let mut chip_x = q_x + 8.0 * s;
        let chip_y = bot_y + th + 11.0 * s;
        let chip_limit = q_x + q_w - 8.0 * s;
        for (i, lbl) in vats.queued_labels.iter().enumerate() {
            let chip = format!("[{}:{}]", i + 1, lbl);
            let cw = cv.measure(&chip, s) + 6.0 * s;
            if chip_x + cw > chip_limit {
                break;
            }
            let bg = if vats.executing_idx == Some(i) { COL_GREEN } else { COL_AMBER };
            cv.rect(chip_x, chip_y - 1.5 * s, cw, th + 3.0 * s, bg);
            cv.text(chip_x + 3.0 * s, chip_y, s, &chip, COL_DARK_TEXT);
            chip_x += cw + 4.0 * s;
        }
    }

    let ap_w = (w - q_x - q_w - 18.0 * s).max(140.0 * s);
    let ap_x = q_x + q_w + 6.0 * s;
    cv.panel(ap_x, bot_y, ap_w, bot_h, 1.5 * s, COL_BG_MODAL, COL_AMBER);
    let committed = (vats.ap_current - vats.ap_remaining).max(0.0);
    let ap_hdr = if committed > 0.5 {
        format!("AP {:.0}/{:.0} (-{:.0})", vats.ap_remaining.floor(), vats.ap_max, committed.ceil())
    } else {
        format!("AP {:.0}/{:.0}", vats.ap_current.floor(), vats.ap_max)
    };
    cv.text_shadow(ap_x + 8.0 * s, bot_y + 5.0 * s, s, &cv.truncate(&ap_hdr, s, ap_w - 16.0 * s), COL_AMBER_BRIGHT, COL_SHADOW);
    let ap_bar_w = ap_w - 16.0 * s;
    let ap_max = vats.ap_max.max(1.0);
    let cur_ap_w = (ap_bar_w * (vats.ap_current / ap_max).clamp(0.0, 1.0)).floor();
    let rem_ap_w = (ap_bar_w * (vats.ap_remaining / ap_max).clamp(0.0, 1.0)).floor();
    let ab_y = bot_y + th + 8.0 * s;
    cv.rect(ap_x + 8.0 * s, ab_y, ap_bar_w, 6.0 * s, COL_BAR_TRACK);
    if cur_ap_w > rem_ap_w {
        cv.rect(ap_x + 8.0 * s + rem_ap_w, ab_y, cur_ap_w - rem_ap_w, 6.0 * s, COL_AMBER_BRIGHT);
    }
    if rem_ap_w > 0.5 {
        cv.rect(ap_x + 8.0 * s, ab_y, rem_ap_w, 6.0 * s, COL_GREEN);
    }
    let weap_line = format!("{}  {}", vats.weapon_name, vats.ammo_label);
    cv.text_shadow(ap_x + 8.0 * s, ab_y + 9.0 * s, s, &cv.truncate(&weap_line, s, ap_w - 16.0 * s), COL_AMBER, COL_SHADOW);

    let foot_w = w - 24.0 * s;
    cv.panel(12.0 * s, foot_y, foot_w, foot_h, 1.0 * s, COL_BG_MODAL, COL_AMBER_DIM);
    let hint = if vats.executing_idx.is_some() {
        lang.pick("Executing V.A.T.S. sequence...", "正在执行 V.A.T.S. 慢动作射击...")
    } else {
        lang.pick(
            "[UP/DN] Part  [L/R] Target  [A/Enter] Queue  [X/R2/E] Fire  [B] Back",
            "[上下] 部位  [左右] 切换目标  [A/Enter] 排队  [X/R2/E] 开火  [B] 返回",
        )
    };
    let hclip = cv.truncate(hint, s, foot_w - 12.0 * s);
    let hw = cv.measure(&hclip, s);
    cv.text_shadow(((w - hw) * 0.5).floor(), foot_y + 4.0 * s, s, &hclip, COL_AMBER_BRIGHT, COL_SHADOW);
}

fn draw_barter_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    barter: &BarterUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let row_h = cv.row_h(s);

    let pw = (w - 20.0 * s).min(612.0 * s);
    let ph = (h - 20.0 * s).min(350.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 10.0 * s;
    let hdr_y = py + 8.0 * s;
    let disc_tag = if barter.discount_pct > 0 { format!(" (-{}%)", barter.discount_pct) } else { String::new() };
    let title = format!("{}: {}{}", lang.pick("BARTER", "交易"), barter.merchant_name, disc_tag);
    let caps_str = match lang {
        UiLang::En => format!("YOU {}c | VENDOR {}c", barter.player_caps, barter.merchant_caps),
        UiLang::Zh => format!("你 {}盖 | 商人 {}盖", barter.player_caps, barter.merchant_caps),
    };
    let cw = cv.measure(&caps_str, s);
    let tclip = cv.truncate(&title, s, (pw - pad * 2.0 - cw - 10.0 * s).max(60.0 * s));
    cv.text_shadow(px + pad, hdr_y, s, &tclip, COL_AMBER_BRIGHT, COL_SHADOW);
    cv.text_shadow(px + pw - pad - cw, hdr_y, s, &caps_str, COL_GREEN_TEXT, COL_SHADOW);

    let div_y = py + th + 14.0 * s;
    cv.rect(px + 8.0 * s, div_y, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);

    let footer_y = py + ph - th - 8.0 * s;
    let status_y = footer_y - th - 7.0 * s;
    cv.rect(px + 8.0 * s, status_y - 4.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let gap = 10.0 * s;
    let pane_w = ((pw - pad * 2.0 - gap) * 0.5).floor();
    let left_x = px + pad;
    let right_x = left_x + pane_w + gap;
    let tab_y = div_y + 5.0 * s;
    let list_y = tab_y + th + 8.0 * s;
    let list_h = (status_y - list_y - 8.0 * s).max(40.0 * s);
    cv.rect(left_x + pane_w + gap * 0.5, div_y + 3.0 * s, (1.0 * s).max(1.0), status_y - div_y - 8.0 * s, COL_AMBER_DIM);

    let panes: [(f32, &str, &[BarterRow], usize, bool, &str); 2] = [
        (
            left_x,
            lang.pick("YOUR ITEMS (SELL)", "你的物品 (出售)"),
            &barter.player_rows,
            barter.player_selected,
            barter.active_pane == 0,
            lang.pick("(No sellable items)", "(无可售物品)"),
        ),
        (
            right_x,
            lang.pick("MERCHANT STOCK (BUY)", "商人库存 (购买)"),
            &barter.merchant_rows,
            barter.merchant_selected,
            barter.active_pane == 1,
            lang.pick("(Out of stock)", "(暂无库存)"),
        ),
    ];

    for (x, header, rows, selected, active, empty_msg) in panes {
        let hclip = cv.truncate(header, s, pane_w - 8.0 * s);
        if active {
            cv.rect(x, tab_y - 1.5 * s, pane_w, th + 4.0 * s, COL_AMBER);
            cv.text(x + 4.0 * s, tab_y, s, &hclip, COL_DARK_TEXT);
        } else {
            cv.panel(x, tab_y - 1.5 * s, pane_w, th + 4.0 * s, 1.0 * s, COL_BG, COL_AMBER_DIM);
            cv.text_shadow(x + 4.0 * s, tab_y, s, &hclip, COL_AMBER_DIM, COL_SHADOW);
        }

        let max_rows = ((list_h / row_h).floor() as usize).clamp(3, 14);
        if rows.is_empty() {
            cv.text_shadow(x + 4.0 * s, list_y + 6.0 * s, s, empty_msg, COL_AMBER_DIM, COL_SHADOW);
            continue;
        }
        let scroll = if selected >= max_rows { selected + 1 - max_rows } else { 0 };
        for (vi, idx) in (scroll..(scroll + max_rows).min(rows.len())).enumerate() {
            let row = &rows[idx];
            let ry = list_y + (vi as f32) * row_h;
            let is_sel = active && idx == selected;
            let qty = if row.count > 1 { format!(" ({})", row.count) } else { String::new() };
            let price = format!("{}c", row.price);
            let pr_w = cv.measure(&price, s);
            let left = cv.truncate(&format!("{}{}", row.name, qty), s, (pane_w - pr_w - 10.0 * s).max(40.0 * s));
            if is_sel {
                cv.rect(x, ry - 1.0 * s, pane_w, row_h - 1.0 * s, COL_AMBER);
                cv.text(x + 3.0 * s, ry + 1.5 * s, s, &left, COL_DARK_TEXT);
                cv.text(x + pane_w - 3.0 * s - pr_w, ry + 1.5 * s, s, &price, COL_DARK_TEXT);
            } else {
                let ncol = if active { COL_AMBER_BRIGHT } else { COL_AMBER };
                let pcol = if row.affordable { COL_GREEN_TEXT } else { COL_RED_BRIGHT };
                cv.text_shadow(x + 3.0 * s, ry + 1.5 * s, s, &left, ncol, COL_SHADOW);
                cv.text_shadow(x + pane_w - 3.0 * s - pr_w, ry + 1.5 * s, s, &price, pcol, COL_SHADOW);
            }
        }
    }

    cv.text_shadow(px + pad, status_y, s, &cv.truncate(&barter.status_line, s, pw - pad * 2.0), COL_AMBER_BRIGHT, COL_SHADOW);
    let hint = lang.pick(
        "[L/R/L1/R1] Pane  [UP/DN] Select  [Enter/A] Trade  [Esc/B] Close",
        "[左右/L1/R1] 切栏  [上下] 选择  [Enter/A] 买卖  [Esc/B] 关闭",
    );
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(hint, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_lockpick_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    lp: &LockpickUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let pw = (w - 28.0 * s).min(470.0 * s);
    let ph = (h - 24.0 * s).min(300.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 12.0 * s;
    let diff = format!("[{}]", lp.difficulty_label);
    let title = format!("{}: {}", lang.pick("LOCKPICK", "撬锁"), lp.target_name);
    let dw = cv.measure(&diff, s);
    cv.text_shadow(px + pad, py + 8.0 * s, s, &cv.truncate(&title, s, (pw - pad * 2.0 - dw - 8.0 * s).max(60.0 * s)), COL_AMBER_BRIGHT, COL_SHADOW);
    cv.text_shadow(px + pw - pad - dw, py + 8.0 * s, s, &diff, if lp.unlocked { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT }, COL_SHADOW);
    cv.rect(px + 8.0 * s, py + th + 14.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);

    let cx = px + pw * 0.29;
    let cy = py + ph * 0.54;
    let outer_r = 62.0 * s;
    let inner_r = 39.0 * s;
    let ring_col = if lp.unlocked { COL_GREEN } else if lp.binding { COL_RED_BRIGHT } else { COL_AMBER };
    cv.circle_ring(cx, cy, outer_r, 3.0 * s, 32, ring_col);
    cv.circle_ring(cx, cy, inner_r, 2.0 * s, 28, COL_AMBER_DIM);

    for deg in (-90..=90).step_by(30) {
        let rad = (deg as f32).to_radians();
        let dx = rad.sin();
        let dy = -rad.cos();
        cv.thick_line(cx + dx * (outer_r - 7.0 * s), cy + dy * (outer_r - 7.0 * s), cx + dx * (outer_r - 1.5 * s), cy + dy * (outer_r - 1.5 * s), (1.5 * s).max(1.5), COL_AMBER_DIM);
    }

    let turn_rad = (lp.cylinder_turn.clamp(0.0, 1.0) * 90.0).to_radians();
    let kx = turn_rad.sin();
    let ky = -turn_rad.cos();
    cv.thick_line(cx - kx * 17.0 * s, cy - ky * 17.0 * s, cx + kx * 21.0 * s, cy + ky * 21.0 * s, 5.5 * s, COL_BAR_TRACK);
    cv.thick_line(cx - kx * 15.0 * s, cy - ky * 15.0 * s, cx + kx * 19.0 * s, cy + ky * 19.0 * s, 2.5 * s, ring_col);

    let wx0 = cx - kx * 13.0 * s;
    let wy0 = cy - ky * 13.0 * s;
    let w_rad = turn_rad + 145.0_f32.to_radians();
    cv.thick_line(wx0, wy0, wx0 + w_rad.sin() * 40.0 * s, wy0 - w_rad.cos() * 40.0 * s, 3.0 * s, COL_AMBER_DIM);

    let jitter = if lp.binding { (lp.pin_stress * 37.0).sin() * 3.0 } else { 0.0 };
    let pin_rad = (lp.pin_angle_deg + jitter).to_radians();
    let px_dir = pin_rad.sin();
    let py_dir = -pin_rad.cos();
    let pin_col = if lp.binding { COL_RED_BRIGHT } else if lp.unlocked { COL_GREEN_TEXT } else { COL_AMBER_BRIGHT };
    cv.thick_line(cx, cy, cx + px_dir * (outer_r + 6.0 * s), cy + py_dir * (outer_r + 6.0 * s), 2.5 * s, pin_col);
    cv.rect(cx + px_dir * (outer_r + 6.0 * s) - 2.5 * s, cy + py_dir * (outer_r + 6.0 * s) - 2.5 * s, 5.0 * s, 5.0 * s, pin_col);

    let rx = px + pw * 0.55;
    let rw = px + pw - pad - rx;
    let mut y = py + th + 20.0 * s;
    let lines = [
        format!("{}: {}", lang.pick("LOCK LVL", "锁具等级"), lp.lock_level),
        format!("{}: {}", lang.pick("LOCKPICK", "开锁技能"), lp.player_skill),
        format!("{}: {}", lang.pick("BOBBY PINS", "发卡数量"), lp.bobby_pins),
        format!("{}: {:+.0}°", lang.pick("PIN ANGLE", "发卡角度"), lp.pin_angle_deg),
    ];
    for line in &lines {
        cv.text_shadow(rx, y, s, &cv.truncate(line, s, rw), COL_AMBER_BRIGHT, COL_SHADOW);
        y += line_h + 1.0 * s;
    }

    y += 4.0 * s;
    let turn_pct = (lp.cylinder_turn * 100.0).round() as u32;
    let turn_lbl = format!("{}: {turn_pct}%", lang.pick("CYLINDER", "锁芯进度"));
    cv.text_shadow(rx, y, s, &cv.truncate(&turn_lbl, s, rw), COL_AMBER, COL_SHADOW);
    cv.bar(rx, y + th + 3.0 * s, rw, 7.0 * s, lp.cylinder_turn, if lp.unlocked || lp.cylinder_turn > 0.85 { COL_GREEN } else { COL_AMBER });
    y += th + 15.0 * s;

    let stress_lbl = if lp.binding {
        lang.pick("STRESS: BINDING!", "压力: 卡死!")
    } else {
        lang.pick("PIN STRESS", "发卡压力")
    };
    cv.text_shadow(rx, y, s, &cv.truncate(stress_lbl, s, rw), if lp.binding { COL_RED_BRIGHT } else { COL_AMBER_DIM }, COL_SHADOW);
    cv.bar(rx, y + th + 3.0 * s, rw, 6.5 * s, lp.pin_stress, COL_RED);
    y += th + 14.0 * s;

    for sline in cv.wrap(&lp.status_line, s, rw).into_iter().take(2) {
        let col = if lp.unlocked { COL_GREEN_TEXT } else if lp.binding { COL_RED_BRIGHT } else { COL_AMBER_BRIGHT };
        cv.text_shadow(rx, y, s, &sline, col, COL_SHADOW);
        y += line_h;
    }

    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
    let hint = lang.pick(
        "[A/D] Pin Angle  [W/Space/R2] Turn  [Esc/B] Exit",
        "[A/D/左摇杆] 调发卡角度  [W/Space/R2] 转动锁芯  [Esc/B] 退出",
    );
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(hint, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_terminal_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    term: &TerminalUiState,
) {
    let th = cv.text_h(s);
    let lh = cv.line_h(s);
    let rh = cv.row_h(s);

    // Subtle green-tinted CRT backdrop dim
    cv.rect(0.0, 0.0, w, h, [2, 10, 4, 178]);

    let pw = (w * 0.88).min(620.0 * s).max(520.0_f32.min(w - 16.0));
    let ph = (h * 0.84).min(420.0 * s).max(340.0_f32.min(h - 16.0));
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();

    // Outer & inner ROBCO green phosphor CRT border
    cv.panel(px, py, pw, ph, (2.0 * s).max(2.0), COL_TERM_BG, COL_TERM_GREEN);
    let ins = 4.0 * s;
    cv.panel(
        px + ins,
        py + ins,
        pw - ins * 2.0,
        ph - ins * 2.0,
        (1.0 * s).max(1.0),
        [0, 0, 0, 0],
        COL_TERM_DIM,
    );

    // Subtle CRT scanlines every 6px for iconic Termlink authenticity (very few quads)
    let mut sy = py + 12.0 * s;
    while sy < py + ph - 12.0 * s {
        cv.rect(px + ins + 2.0, sy, pw - ins * 2.0 - 4.0, 1.0, [24, 96, 40, 26]);
        sy += (6.0 * s).max(5.0);
    }

    let inner_x = px + 14.0 * s;
    let inner_w = pw - 28.0 * s;
    let mut y = py + 12.0 * s;

    // Header banner
    let header_title = lang.pick(
        "ROBCO INDUSTRIES (TM) TERMLINK PROTOCOL",
        "罗科工业 (TM) TERMLINK 终端协议",
    );
    cv.text_shadow(inner_x, y, s, &cv.truncate(header_title, s, inner_w), COL_TERM_BRIGHT, COL_SHADOW);
    let sci_str = match lang {
        UiLang::En => format!("SCI {}/{} [{}]", term.player_science, term.required_science, term.difficulty_label),
        UiLang::Zh => format!("科学 {}/{} [{}]", term.player_science, term.required_science, term.difficulty_label),
    };
    let sci_w = cv.measure(&sci_str, s);
    if inner_x + inner_w - sci_w > inner_x + cv.measure(header_title, s) + 8.0 * s {
        cv.text_shadow(inner_x + inner_w - sci_w, y, s, &sci_str, COL_TERM_GREEN, COL_SHADOW);
    }
    y += lh + 2.0 * s;
    cv.rect(inner_x, y, inner_w, 1.5 * s, COL_TERM_DIM);
    y += 6.0 * s;

    let footer_h = lh + 10.0 * s;
    let status_h = lh + 10.0 * s;
    let content_bottom = py + ph - footer_h - status_h - 14.0 * s;

    if !term.unlocked {
        // Attempts remaining row with glowing green blocks
        let att_label = match lang {
            UiLang::En => format!("ATTEMPTS LEFT ({}):", term.attempts_left),
            UiLang::Zh => format!("剩余尝试次数 ({}):", term.attempts_left),
        };
        cv.text_shadow(inner_x, y, s, &att_label, COL_TERM_GREEN, COL_SHADOW);
        let mut bx = inner_x + cv.measure(&att_label, s) + 10.0 * s;
        let sq = (th * 0.78).max(9.0);
        for i in 0..term.max_attempts {
            let col = if i < term.attempts_left {
                COL_TERM_BRIGHT
            } else {
                [18, 56, 28, 180]
            };
            cv.rect(bx, y + (th - sq) * 0.5, sq, sq, col);
            bx += sq + 5.0 * s;
        }
        y += lh + 6.0 * s;

        let left_w = (inner_w * 0.56).floor();
        let right_x = inner_x + left_w + 10.0 * s;
        let right_w = (inner_w - left_w - 10.0 * s).max(80.0);
        let box_h = (content_bottom - y).max(80.0);

        // Left pane: 2-column memory hex dump + candidate passwords
        cv.panel(inner_x, y, left_w, box_h, 1.0 * s, COL_TERM_PANEL, COL_TERM_DIM);
        let col_w = ((left_w - 16.0 * s) * 0.5).floor();
        let rows_per_col = ((term.words.len() + 1) / 2).max(1);
        for (i, word) in term.words.iter().enumerate() {
            let col_idx = i / rows_per_col;
            let row_idx = i % rows_per_col;
            let rx = inner_x + 8.0 * s + (col_idx as f32) * col_w;
            let ry = y + 8.0 * s + (row_idx as f32) * (rh + 3.0 * s);
            if ry + rh > y + box_h - 4.0 * s {
                continue;
            }
            let addr = 0xF940u32 + (i as u32) * 0x18;
            let is_sel = i == term.selected;
            let is_tried = term.tried.get(i).copied().unwrap_or(false);
            let row_txt = if is_tried {
                format!("0x{addr:04X}  .....")
            } else {
                format!("0x{addr:04X}  {word}")
            };
            let tr = cv.truncate(&row_txt, s, col_w - 6.0 * s);
            if is_sel {
                cv.rect(rx - 3.0 * s, ry - 1.0 * s, col_w - 2.0 * s, rh, COL_TERM_GREEN);
                cv.text(rx, ry + 2.0 * s, s, &tr, COL_TERM_DARK);
            } else {
                let col = if is_tried { COL_TERM_DIM } else { COL_TERM_BRIGHT };
                cv.text_shadow(rx, ry + 2.0 * s, s, &tr, col, COL_SHADOW);
            }
        }

        // Right pane: Termlink Likeness log
        cv.panel(right_x, y, right_w, box_h, 1.0 * s, COL_TERM_PANEL, COL_TERM_DIM);
        let mut ly = y + 8.0 * s;
        let log_hdr = lang.pick("> TERMLINK LOG", "> 终端匹配记录");
        cv.text_shadow(right_x + 8.0 * s, ly, s, log_hdr, COL_TERM_GREEN, COL_SHADOW);
        ly += lh + 4.0 * s;
        if term.history.is_empty() {
            let hint = lang.pick(
                "Select a password and check Likeness (exact letter position matches).",
                "选择候选密码，根据匹配度 (相同位置字母数) 推理出正确口令。",
            );
            for line in cv.wrap(hint, s, right_w - 16.0 * s).into_iter().take(4) {
                cv.text_shadow(right_x + 8.0 * s, ly, s, &line, COL_TERM_DIM, COL_SHADOW);
                ly += lh;
            }
        } else {
            for (guess, likeness, wlen) in term.history.iter().rev().take(4).rev() {
                if ly + lh * 2.0 > y + box_h - 4.0 * s {
                    break;
                }
                let g_line = format!("> {guess}");
                let l_line = match lang {
                    UiLang::En => format!("  Likeness={likeness}/{wlen}"),
                    UiLang::Zh => format!("  匹配度={likeness}/{wlen}"),
                };
                cv.text_shadow(right_x + 8.0 * s, ly, s, &g_line, COL_TERM_BRIGHT, COL_SHADOW);
                ly += lh;
                cv.text_shadow(right_x + 8.0 * s, ly, s, &l_line, COL_TERM_GREEN, COL_SHADOW);
                ly += lh + 3.0 * s;
            }
        }
    } else {
        // Unlocked mode: real TERM DESC + selectable ITXT menu + Safe Unlocked badge!
        let box_h = (content_bottom - y).max(80.0);
        cv.panel(inner_x, y, inner_w, box_h, 1.0 * s, COL_TERM_PANEL, COL_TERM_DIM);
        let mut ly = y + 8.0 * s;
        let access_hdr = if term.safe_unlocked {
            lang.pick("ACCESS GRANTED  [LINKED SAFE UNLOCKED]", "权限已获取  [关联保险箱已解锁]")
        } else {
            lang.pick("ACCESS GRANTED — ROBCO TERMINAL READY", "权限已获取 — 罗科终端已就绪")
        };
        cv.text_shadow(inner_x + 10.0 * s, ly, s, &cv.truncate(access_hdr, s, inner_w - 20.0 * s), COL_TERM_BRIGHT, COL_SHADOW);
        ly += lh + 4.0 * s;

        for line in cv.wrap(&term.header_desc, s, inner_w - 20.0 * s).into_iter().take(3) {
            cv.text_shadow(inner_x + 10.0 * s, ly, s, &line, COL_TERM_GREEN, COL_SHADOW);
            ly += lh;
        }
        ly += 6.0 * s;
        cv.rect(inner_x + 10.0 * s, ly, inner_w - 20.0 * s, 1.0, COL_TERM_DIM);
        ly += 8.0 * s;

        for (i, entry) in term.entries.iter().enumerate() {
            if ly + rh > y + box_h - 46.0 * s {
                break;
            }
            let is_sel = i == term.selected_entry;
            let txt = format!("> {entry}");
            let tr = cv.truncate(&txt, s, inner_w - 28.0 * s);
            if is_sel {
                cv.rect(inner_x + 10.0 * s, ly, inner_w - 20.0 * s, rh, COL_TERM_GREEN);
                cv.text(inner_x + 14.0 * s, ly + 2.0 * s, s, &tr, COL_TERM_DARK);
            } else {
                cv.text_shadow(inner_x + 14.0 * s, ly + 2.0 * s, s, &tr, COL_TERM_BRIGHT, COL_SHADOW);
            }
            ly += rh + 3.0 * s;
        }

        if let Some(body) = &term.active_entry_body {
            ly += 4.0 * s;
            for line in cv.wrap(body, s, inner_w - 24.0 * s).into_iter().take(3) {
                if ly + lh <= y + box_h - 4.0 * s {
                    cv.text_shadow(inner_x + 12.0 * s, ly, s, &line, COL_TERM_BRIGHT, COL_SHADOW);
                    ly += lh;
                }
            }
        }
    }

    // Status line bar
    let st_y = py + ph - footer_h - status_h - 8.0 * s;
    cv.panel(inner_x, st_y, inner_w, status_h, 1.0 * s, [8, 26, 12, 235], COL_TERM_GREEN);
    let st_txt = format!("> {}", term.status_line);
    cv.text_shadow(
        inner_x + 8.0 * s,
        st_y + 4.0 * s,
        s,
        &cv.truncate(&st_txt, s, inner_w - 16.0 * s),
        COL_TERM_BRIGHT,
        COL_SHADOW,
    );

    // Footer controls
    let foot_y = py + ph - footer_h - 4.0 * s;
    let foot = if term.unlocked {
        lang.pick(
            "[Up/Down] Select Command   [A/Enter/E] Run   [B/Esc] Exit Terminal",
            "[↑↓] 选择指令   [A/Enter/E] 执行   [B/Esc] 退出终端",
        )
    } else {
        lang.pick(
            "[Up/Down] Pick Word   [A/Enter/E] Submit Guess   [B/Esc] Exit",
            "[↑↓] 选择密码   [A/Enter/E] 提交测试   [B/Esc] 退出终端",
        )
    };
    let ft = cv.truncate(foot, s, inner_w);
    let fw = cv.measure(&ft, s);
    cv.text_shadow((px + (pw - fw) * 0.5).floor(), foot_y + 2.0 * s, s, &ft, COL_TERM_DIM, COL_SHADOW);
}

fn draw_craft_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    craft: &CraftUiState,
) {
    let lh = cv.line_h(s);
    let rh = cv.row_h(s);

    cv.rect(0.0, 0.0, w, h, COL_DIM);

    let pw = (w * 0.88).min(610.0 * s).max(520.0_f32.min(w - 16.0));
    let ph = (h * 0.80).min(395.0 * s).max(320.0_f32.min(h - 16.0));
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();

    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER_BRIGHT);

    let inner_x = px + 14.0 * s;
    let inner_w = pw - 28.0 * s;
    let mut y = py + 12.0 * s;

    let title = if !craft.station_title.trim().is_empty() {
        craft.station_title.as_str()
    } else {
        lang.pick("CAMPFIRE CRAFTING", "篝火制作台 · 废土生存")
    };
    cv.text_shadow(inner_x, y, s, title, COL_AMBER_BRIGHT, COL_SHADOW);
    let surv = match lang {
        UiLang::En => format!("SURVIVAL: {}  ({} RCPE)", craft.survival_skill, craft.recipes.len()),
        UiLang::Zh => format!("生存: {}  ({} 配方)", craft.survival_skill, craft.recipes.len()),
    };
    let sw = cv.measure(&surv, s);
    cv.text_shadow(inner_x + inner_w - sw, y, s, &surv, COL_AMBER, COL_SHADOW);
    y += lh + 4.0 * s;
    cv.rect(inner_x, y, inner_w, 1.5 * s, COL_AMBER_DIM);
    y += 8.0 * s;

    let footer_h = lh + 10.0 * s;
    let status_h = lh + 10.0 * s;
    let content_h = (py + ph - footer_h - status_h - 18.0 * s - y).max(80.0);

    let left_w = (inner_w * 0.52).floor();
    let right_x = inner_x + left_w + 10.0 * s;
    let right_w = (inner_w - left_w - 10.0 * s).max(90.0);

    // Left pane: Scrollable real ESM `RCPE` recipes list
    cv.panel(inner_x, y, left_w, content_h, 1.2 * s, COL_BG, COL_AMBER_DIM);
    let step_h = rh + 4.0 * s;
    let max_rows = (((content_h - 12.0 * s) / step_h).floor() as usize).clamp(3, 14);
    let sel_idx = craft.selected.min(craft.recipes.len().saturating_sub(1));
    let scroll = if sel_idx >= max_rows {
        sel_idx + 1 - max_rows
    } else {
        0
    };
    let mut ry = y + 8.0 * s;
    for idx in scroll..(scroll + max_rows).min(craft.recipes.len()) {
        let rec = &craft.recipes[idx];
        let is_sel = idx == sel_idx;
        let badge = if rec.craftable { "[+] " } else { "[ ] " };
        let line = format!("{badge}{}", rec.name);
        let tr = cv.truncate(&line, s, left_w - 16.0 * s);
        if is_sel {
            cv.rect(inner_x + 6.0 * s, ry, left_w - 12.0 * s, rh, COL_AMBER);
            cv.text(inner_x + 10.0 * s, ry + 2.0 * s, s, &tr, COL_DARK_TEXT);
        } else {
            let col = if rec.craftable { COL_GREEN_TEXT } else { COL_AMBER_DIM };
            cv.text_shadow(inner_x + 10.0 * s, ry + 2.0 * s, s, &tr, col, COL_SHADOW);
        }
        ry += step_h;
    }

    // Right pane: Selected recipe details & real `RCIL`/`RCQY` ingredients
    cv.panel(right_x, y, right_w, content_h, 1.2 * s, COL_BG, COL_AMBER_DIM);
    if let Some(rec) = craft.recipes.get(sel_idx) {
        let mut dy = y + 8.0 * s;
        let name_tr = cv.truncate(&rec.name, s, right_w - 16.0 * s);
        cv.text_shadow(right_x + 8.0 * s, dy, s, &name_tr, COL_AMBER_BRIGHT, COL_SHADOW);
        dy += lh + 3.0 * s;

        let eff_tr = cv.truncate(&rec.effect, s, right_w - 16.0 * s);
        cv.text_shadow(right_x + 8.0 * s, dy, s, &eff_tr, COL_GREEN_TEXT, COL_SHADOW);
        dy += lh + 3.0 * s;

        let req_col = if rec.skill_met { COL_AMBER } else { COL_RED_BRIGHT };
        cv.text_shadow(
            right_x + 8.0 * s,
            dy,
            s,
            &cv.truncate(&rec.req_skill_label, s, right_w - 16.0 * s),
            req_col,
            COL_SHADOW,
        );
        dy += lh + 6.0 * s;
        cv.rect(right_x + 8.0 * s, dy, right_w - 16.0 * s, 1.0, COL_AMBER_DIM);
        dy += 6.0 * s;

        let ing_hdr = lang.pick("INGREDIENTS:", "所需材料:");
        cv.text_shadow(right_x + 8.0 * s, dy, s, ing_hdr, COL_AMBER, COL_SHADOW);
        dy += lh + 3.0 * s;

        for ing in &rec.ingredients {
            if dy + lh > y + content_h - 4.0 * s {
                break;
            }
            let ok = ing.have >= ing.need;
            let row_txt = format!("{}  ({}/{})", ing.name, ing.have, ing.need);
            let tr = cv.truncate(&row_txt, s, right_w - 16.0 * s);
            let col = if ok { COL_GREEN_TEXT } else { COL_RED_BRIGHT };
            cv.text_shadow(right_x + 10.0 * s, dy, s, &tr, col, COL_SHADOW);
            dy += lh + 2.0 * s;
        }
    }

    // Status line
    let st_y = py + ph - footer_h - status_h - 8.0 * s;
    let st_msg = if craft.status_line.is_empty() {
        lang.pick(
            "Select a recipe and press [A/Enter/E] to craft at the campfire.",
            "选择配方后按 [A/Enter/E] 在篝火旁制作物品。",
        )
    } else {
        craft.status_line.as_str()
    };
    cv.panel(inner_x, st_y, inner_w, status_h, 1.0 * s, COL_BG, COL_AMBER);
    cv.text_shadow(
        inner_x + 8.0 * s,
        st_y + 4.0 * s,
        s,
        &cv.truncate(st_msg, s, inner_w - 16.0 * s),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );

    // Footer hint
    let foot_y = py + ph - footer_h - 4.0 * s;
    let foot = lang.pick(
        "[Up/Down] Select Recipe   [A/Enter/E] Craft   [B/Esc] Leave Campfire",
        "[↑↓] 选择配方   [A/Enter/E] 制作   [B/Esc] 离开篝火",
    );
    let ft = cv.truncate(foot, s, inner_w);
    let fw = cv.measure(&ft, s);
    cv.text_shadow((px + (pw - fw) * 0.5).floor(), foot_y + 2.0 * s, s, &ft, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_pause_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    pause: &PauseUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let (pw, ph) = if pause.show_controls {
        ((w - 20.0 * s).min(616.0 * s), (h - 16.0 * s).min(432.0 * s))
    } else {
        ((w - 32.0 * s).min(388.0 * s), (h - 16.0 * s).min(426.0 * s))
    };
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 12.0 * s;
    let hdr_y = py + 8.0 * s;
    let paused_lbl = lang.pick("PAUSED", "已暂停");
    cv.text_shadow(px + pad, hdr_y, s, paused_lbl, COL_AMBER_BRIGHT, COL_SHADOW);
    let pw_hdr = cv.measure(paused_lbl, s);
    let loc_txt = cv.truncate(&pause.location, s, (pw - pad * 2.0 - pw_hdr - 12.0 * s).max(60.0 * s));
    let loc_w = cv.measure(&loc_txt, s);
    cv.text_shadow((px + pw - pad - loc_w).floor(), hdr_y, s, &loc_txt, COL_AMBER, COL_SHADOW);

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let debug_label = if pause.walk_mode {
        lang.pick("DEBUG: WALK", "调试: 步行模式")
    } else {
        lang.pick("DEBUG: FREE-FLY", "调试: 自由视角")
    };
    let controls_label = if pause.show_controls {
        lang.pick("CONTROLS [ON]", "按键说明 [开]")
    } else {
        lang.pick("CONTROLS", "按键说明")
    };
    let level_label = if pause.pending_level_up {
        lang.pick("LEVEL UP! [READY]", "升级加点 [可分配!]")
    } else {
        lang.pick("LEVEL UP / SKILLS", "角色技能与升级")
    };
    let mut items: Vec<(&str, PauseAction)> = vec![
        (lang.pick("RESUME", "继续游戏"), PauseAction::Resume),
        (lang.pick("SAVE GAME", "保存游戏"), PauseAction::SaveGame),
        (lang.pick("LOAD GAME", "读取存档"), PauseAction::LoadGame),
        (lang.pick("QUICK SAVE", "快速存档"), PauseAction::QuickSave),
        (lang.pick("SETTINGS", "系统设置"), PauseAction::Settings),
        (controls_label, PauseAction::Controls),
        (debug_label, PauseAction::ToggleFreeFly),
        (level_label, PauseAction::LevelUp),
        (lang.pick("WAIT", "原地等待"), PauseAction::Wait),
        (lang.pick("MAIN MENU", "返回主菜单"), PauseAction::MainMenu),
        (lang.pick("QUIT GAME", "退出游戏"), PauseAction::Quit),
    ];
    if pause.cheats_enabled {
        items.push((
            lang.pick("CHEATS / TRAINER [F1]", "金手指 (Cheats) [F1]"),
            PauseAction::Cheats,
        ));
    }

    let left_x = px + pad;
    let left_w = if pause.show_controls { (194.0 * s).min(pw * 0.34) } else { pw - pad * 2.0 };
    let mut y = content_top + 4.0 * s;
    if pause.show_controls {
        cv.text_shadow(left_x, y, s, lang.pick("SYSTEM MENU", "系统菜单"), COL_AMBER_DIM, COL_SHADOW);
        y += line_h + 2.0 * s;
    }

    let row_h = (th + if pause.cheats_enabled { 4.2 } else { 5.5 } * s).round();
    for (i, (label, action)) in items.iter().enumerate() {
        let ry = y + (i as f32) * row_h;
        let is_sel = i == pause.selected;
        let prefix = if is_sel { "> " } else { "  " };
        let line = cv.truncate(&format!("{prefix}{label}"), s, left_w - 4.0 * s);
        if is_sel {
            let bg = match action {
                PauseAction::LevelUp if pause.pending_level_up => COL_GREEN,
                PauseAction::Cheats => COL_CYAN,
                _ => COL_AMBER,
            };
            cv.rect(left_x - 2.0 * s, ry - 1.0 * s, left_w + 2.0 * s, row_h - 1.5 * s, bg);
            cv.text(left_x, ry + 1.5 * s, s, &line, COL_DARK_TEXT);
        } else {
            let col = match action {
                PauseAction::Quit => COL_RED_BRIGHT,
                PauseAction::LevelUp if pause.pending_level_up => COL_GREEN_TEXT,
                PauseAction::Cheats => COL_CYAN_BRIGHT,
                _ => COL_AMBER_BRIGHT,
            };
            cv.text_shadow(left_x, ry + 1.5 * s, s, &line, col, COL_SHADOW);
        }
    }

    let mut qy = y + (items.len() as f32) * row_h + 6.0 * s;
    if qy + line_h * 2.0 < footer_y - 6.0 * s {
        cv.rect(left_x, qy - 3.0 * s, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        qy += 3.0 * s;
        for line in cv.wrap(&pause.quest_title, s, left_w).into_iter().take(2) {
            if qy + th >= footer_y - 6.0 * s { break; }
            cv.text_shadow(left_x, qy, s, &line, COL_AMBER_BRIGHT, COL_SHADOW);
            qy += line_h;
        }
        for line in cv.wrap(&pause.quest_objective, s, left_w).into_iter().take(2) {
            if qy + th >= footer_y - 6.0 * s { break; }
            cv.text_shadow(left_x, qy, s, &line, COL_AMBER, COL_SHADOW);
            qy += line_h;
        }
    }
    if !pause.status_line.is_empty() {
        let sy = (footer_y - th - 6.0 * s).max(qy + 2.0 * s);
        if sy + th < footer_y - 2.0 * s {
            cv.text_shadow(left_x, sy, s, &cv.truncate(&pause.status_line, s, left_w), COL_GREEN_TEXT, COL_SHADOW);
        }
    }

    if pause.show_controls {
        let div_x = (left_x + left_w + 8.0 * s).floor();
        cv.rect(div_x, content_top + 2.0 * s, (1.0 * s).max(1.0), footer_y - content_top - 10.0 * s, COL_AMBER_DIM);
        let rx = div_x + 9.0 * s;
        let rw = (px + pw - pad - rx).max(120.0 * s);
        draw_controls_guide_table(cv, rx, content_top + 4.0 * s, rw, footer_y - 6.0 * s, s, lang);
    }

    let foot = lang.pick(
        "[UP/DN] Move  [A/Enter] Select  [B/Start/Esc] Resume",
        "[上下] 移动  [A/Enter] 确认  [B/Start/Esc] 继续游戏",
    );
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(foot, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_cheats_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    ch: &CheatsUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let pw = (w - 20.0 * s).min(608.0 * s);
    let ph = (h - 16.0 * s).min(448.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_CYAN);
    // Amber inner accent strip along top edge for authentic Fallout + Debug blend
    cv.rect(px + 3.0 * s, py + 3.0 * s, pw - 6.0 * s, (2.0 * s).max(1.0), COL_AMBER);

    let pad = 12.0 * s;
    let hdr_y = py + 9.0 * s;
    let title = lang.pick(
        "CHEATS / TRAINER [--cheats]",
        "金手指 / 调试器 (CHEATS)",
    );
    cv.text_shadow(px + pad, hdr_y, s, title, COL_CYAN_BRIGHT, COL_SHADOW);

    let hh = (ch.game_hour.floor() as u32) % 24;
    let mm = ((ch.game_hour.fract() * 60.0).round() as u32) % 60;
    let meta = match lang {
        UiLang::En => format!("LV {}  CAPS {}  {:02}:{:02}", ch.level, ch.caps, hh, mm),
        UiLang::Zh => format!("等级 {}  瓶盖 {}  {:02}:{:02}", ch.level, ch.caps, hh, mm),
    };
    let meta_w = cv.measure(&meta, s);
    cv.text_shadow(
        (px + pw - pad - meta_w).floor(),
        hdr_y,
        s,
        &meta,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );

    let content_top = py + th + 18.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    let status_y = footer_y - th - 10.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_CYAN);
    cv.rect(px + 8.0 * s, status_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_CYAN_DIM);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let tgm_badge = if ch.god_mode {
        lang.pick("[ON]", "[开]")
    } else {
        lang.pick("[OFF]", "[关]")
    };
    let clinic_badge = if ch.has_pipboy {
        lang.pick("[DONE]", "[已领取]")
    } else {
        lang.pick("[RUN]", "[执行]")
    };
    let time_badge = format!("[{:02}:{:02} +4h]", hh, mm);
    let tp_badge = format!(
        "< {}/{} {} >",
        ch.teleport_idx + 1,
        ch.teleport_count.max(1),
        ch.teleport_label
    );
    let q_badge = format!(
        "< {}/{} {} >",
        ch.quest_idx + 1,
        ch.quest_count.max(1),
        ch.quest_label
    );

    let rows: [(&str, String, bool); 10] = [
        (
            lang.pick("God Mode (TGM: Inf HP / AP / Ammo)", "无敌模式 (God Mode · TGM)"),
            tgm_badge.to_string(),
            ch.god_mode,
        ),
        (
            lang.pick("Skip Clinic + Grant Starter Kit (Pip-Boy & 9mm)", "跳过诊所并领取全套新手装备 (Pip-Boy + 9mm)"),
            clinic_badge.to_string(),
            ch.has_pipboy,
        ),
        (
            lang.pick("Open CharGen Anytime (S.P.E.C.I.A.L. / Skills / Traits)", "随时打开捏人界面 (S.P.E.C.I.A.L. / 技能 / 特质)"),
            lang.pick("[OPEN]", "[打开]").to_string(),
            false,
        ),
        (
            lang.pick("Full Weapon Test Kit (9mm/Varmint/10mm/Dyn + 200 Ammo)", "全武器测试包 (9mm/捕兽步枪/10mm/炸药/补给)"),
            lang.pick("[GIVE]", "[发放]").to_string(),
            false,
        ),
        (
            lang.pick("Add +500 Bottle Caps", "增加 500 瓶盖 (+500 Caps)"),
            "+500".to_string(),
            false,
        ),
        (
            lang.pick("Add +500 XP (Instant Level-Up Ready)", "增加 500 经验 (+500 XP 立即升级)"),
            "+500 XP".to_string(),
            false,
        ),
        (
            lang.pick("Full Heal (Restore HP & AP to 100%)", "满血满 AP (Full Heal)"),
            "100%".to_string(),
            false,
        ),
        (
            lang.pick("Advance Time +4 Hours (Test NPC PACK Schedule)", "时间推进 +4 小时 (测试昼夜 PACK 日程)"),
            time_badge,
            false,
        ),
        (
            lang.pick("Teleport Cell [L/R]", "任意场景传送 [左右切换]"),
            tp_badge,
            true,
        ),
        (
            lang.pick("Quest Quick-Advance [L/R]", "任务快捷推进 [左右切换]"),
            q_badge,
            true,
        ),
    ];

    let inner_w = pw - pad * 2.0;
    let avail_h = (status_y - content_top - 10.0 * s).max(160.0 * s);
    let row_h = (avail_h / (rows.len() as f32)).min((th + 8.0 * s).round()).max(th + 3.0 * s);
    let y0 = content_top + 2.0 * s;

    for (i, (label, badge, highlight)) in rows.iter().enumerate() {
        let ry = y0 + (i as f32) * row_h;
        let is_sel = i == ch.selected;
        let badge_max = if i >= 8 { inner_w * 0.54 } else { inner_w * 0.28 };
        let badge_txt = cv.truncate(badge, s, badge_max);
        let badge_w = cv.measure(&badge_txt, s);
        let label_max = (inner_w - badge_w - 16.0 * s).max(100.0 * s);
        let prefix = if is_sel { "> " } else { "  " };
        let left_txt = cv.truncate(&format!("{prefix}{label}"), s, label_max);
        let text_y = ry + ((row_h - th) * 0.5).max(0.5 * s);

        if is_sel {
            let bg = if i == 0 && ch.god_mode {
                COL_GREEN
            } else if i >= 8 {
                COL_CYAN
            } else {
                COL_AMBER
            };
            cv.rect(px + pad - 3.0 * s, ry + 0.5 * s, inner_w + 6.0 * s, row_h - 1.5 * s, bg);
            cv.text(px + pad, text_y, s, &left_txt, COL_DARK_TEXT);
            cv.text((px + pw - pad - badge_w).floor(), text_y, s, &badge_txt, COL_DARK_TEXT);
        } else {
            if i % 2 == 1 {
                cv.rect(px + pad - 2.0 * s, ry + 0.5 * s, inner_w + 4.0 * s, row_h - 1.5 * s, [24, 20, 14, 96]);
            }
            let l_col = if i == 0 && ch.god_mode {
                COL_GREEN_TEXT
            } else if i >= 8 {
                COL_CYAN_BRIGHT
            } else {
                COL_AMBER_BRIGHT
            };
            let b_col = if i == 0 && ch.god_mode {
                COL_GREEN
            } else if *highlight {
                COL_CYAN_BRIGHT
            } else {
                COL_AMBER
            };
            cv.text_shadow(px + pad, text_y, s, &left_txt, l_col, COL_SHADOW);
            cv.text_shadow((px + pw - pad - badge_w).floor(), text_y, s, &badge_txt, b_col, COL_SHADOW);
        }
    }

    let status_default = lang.pick(
        "Active --cheats session. Normal gameplay has zero cheat shortcuts.",
        "当前已开启 --cheats 调试模式；普通启动模式下所有金手指默认完全隐藏。",
    );
    let status_txt = if ch.status_line.is_empty() {
        status_default
    } else {
        ch.status_line.as_str()
    };
    let status_col = if ch.status_line.is_empty() { COL_CYAN_DIM } else { COL_GREEN_TEXT };
    cv.text_shadow(
        px + pad,
        status_y,
        s,
        &cv.truncate(status_txt, s, inner_w),
        status_col,
        COL_SHADOW,
    );

    let foot = lang.pick(
        "[UP/DN] Select  [L/R] Cycle Teleport/Quest  [A/Enter] Apply  [F1/B/Esc] Close",
        "[上下] 选择  [左右] 切换传送/任务  [A/Enter] 执行  [F1/B/Esc] 关闭",
    );
    cv.text_shadow(
        px + pad,
        footer_y,
        s,
        &cv.truncate(foot, s, inner_w),
        COL_AMBER_DIM,
        COL_SHADOW,
    );
}

fn draw_controls_guide_table(
    cv: &mut HudCanvas<'_>,
    rx: f32,
    top_y: f32,
    rw: f32,
    bottom_y: f32,
    s: f32,
    lang: UiLang,
) {
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let mut cy = top_y;

    let guide_hdr = lang.pick("CONTROLS GUIDE (HANDHELD / KEYBOARD)", "按键操作指南 (掌机 / 键鼠)");
    cv.text_shadow(rx, cy, s, &cv.truncate(guide_hdr, s, rw), COL_AMBER_BRIGHT, COL_SHADOW);
    cy += line_h + 1.0 * s;
    cv.rect(rx, cy, rw, (1.0 * s).max(1.0), COL_AMBER_DIM);
    cy += 5.0 * s;

    let rows: [(&str, &str); 12] = match lang {
        UiLang::En => [
            ("Move / Look", "L-Stick,WASD / R-Stick,Mouse"),
            ("Interact", "A / E (Talk,Door,Loot,Vigor)"),
            ("Pip-Boy 3000", "B / Tab, P (Radio,Stats,Items)"),
            ("Jump", "Y / Space"),
            ("Reload / Draw", "X / R (Hold: Holster)"),
            ("Fire / Aim", "R2, LMB / L2, RMB"),
            ("V.A.T.S.", "R1 / V (X or R2: Fire)"),
            ("Sprint", "L1 / Shift"),
            ("Crouch/Sneak", "L3 / C, Ctrl"),
            ("Stimpak", "D-Pad Up"),
            ("Cycle Weapon", "D-Pad Left / Right"),
            ("Pause / Quit", "Start,Esc | Select+Start"),
        ],
        UiLang::Zh => [
            ("移动 / 视角", "左摇杆,WASD / 右摇杆,鼠标"),
            ("互动", "A / E (对话,门,搜刮,活力机)"),
            ("哔哔小子", "B / Tab, P (电台,状态,物品)"),
            ("跳跃", "Y / Space"),
            ("装弹 / 收枪", "X / R (长按收枪)"),
            ("射击 / 瞄准", "R2, 左键 / L2, 右键"),
            ("V.A.T.S.", "R1 / V (X 或 R2 开火)"),
            ("冲刺", "L1 / Shift"),
            ("潜行蹲伏", "L3 / C, Ctrl"),
            ("治疗针", "十字键 上"),
            ("切换武器", "十字键 左 / 右"),
            ("暂停 / 退出", "Start,Esc | Select+Start"),
        ],
    };

    let avail_h = (bottom_y - cy).max(80.0 * s);
    let c_row_h = (avail_h / rows.len() as f32).clamp(th + 2.0 * s, 24.0 * s);
    let val_x = rx + (rw * 0.36).max(82.0 * s);
    let val_w = (rx + rw - val_x).max(60.0 * s);

    for (i, &(action, bind)) in rows.iter().enumerate() {
        let ry = (cy + (i as f32) * c_row_h).floor();
        if ry + th > bottom_y + 2.0 * s {
            break;
        }
        if i % 2 == 0 {
            cv.rect(rx - 2.0 * s, ry - 1.0 * s, rw + 4.0 * s, c_row_h - 1.0 * s, [26, 19, 11, 140]);
        }
        cv.text_shadow(rx, ry + 1.0 * s, s, &cv.truncate(action, s, val_x - rx - 4.0 * s), COL_AMBER_BRIGHT, COL_SHADOW);
        cv.text_shadow(val_x, ry + 1.0 * s, s, &cv.truncate(bind, s, val_w), COL_AMBER, COL_SHADOW);
    }
}

fn draw_main_menu_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    mm: &MainMenuUiState,
) {
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let title_s = s * 1.55;
    let title_h = cv.text_h(title_s);

    // Subtle bottom bar scrim so legend stays crisp without any vertical seam across the Ranger artwork
    cv.rect(0.0, h - th - 20.0 * s, w, th + 20.0 * s, [10, 7, 4, 196]);

    // Top-left Fallout: New Vegas / OpenBryo title emblem
    let em_x = 18.0 * s;
    let em_y = 18.0 * s;
    let main_title = lang.pick("FALLOUT: NEW VEGAS", "辐射：新维加斯");
    let sub_title = lang.pick("OPENBRYO  ·  MOJAVE EDITION", "FALLOUT: NEW VEGAS  ·  OPENBRYO");
    let badge = lang.pick("CLEAN-ROOM ENGINE  |  60 FPS", "莫哈韦废土版  ·  原生 60 帧引擎");

    let mw1 = cv.measure(main_title, title_s);
    let mw2 = cv.measure(sub_title, s);
    let em_w = (mw1.max(mw2) + 28.0 * s).min(w * 0.58);
    let em_h = title_h + line_h * 2.0 + 24.0 * s;

    cv.panel(em_x, em_y, em_w, em_h, (1.5 * s).max(1.5), [14, 10, 5, 198], COL_AMBER);
    // Decorative Fallout amber top accent bar
    cv.rect(em_x + 4.0 * s, em_y + 4.0 * s, em_w - 8.0 * s, 2.5 * s, COL_AMBER_BRIGHT);
    cv.text_shadow(
        em_x + 12.0 * s,
        em_y + 11.0 * s,
        title_s,
        &cv.truncate(main_title, title_s, em_w - 24.0 * s),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    let sub_y = em_y + title_h + 15.0 * s;
    cv.rect(em_x + 12.0 * s, sub_y - 3.0 * s, em_w - 24.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);
    cv.text_shadow(
        em_x + 12.0 * s,
        sub_y + 1.0 * s,
        s,
        &cv.truncate(sub_title, s, em_w - 24.0 * s),
        COL_AMBER,
        COL_SHADOW,
    );
    cv.text_shadow(
        em_x + 12.0 * s,
        sub_y + line_h + 1.0 * s,
        s,
        &cv.truncate(badge, s, em_w - 24.0 * s),
        COL_AMBER_DIM,
        COL_SHADOW,
    );

    // Classic Fallout right-aligned menu panel
    let menu_w = (224.0 * s).min(w * 0.40);
    let row_h = (th + 11.0 * s).round();
    let menu_pad = 12.0 * s;
    let menu_h = (mm.items.len() as f32) * row_h + menu_pad * 2.0 + line_h + 8.0 * s;
    let menu_x = (w - menu_w - 18.0 * s).floor();
    let footer_top = h - th - 18.0 * s;
    let menu_y = ((footer_top - menu_h - 14.0 * s).max(em_y + 44.0 * s)).floor();

    cv.double_panel(menu_x, menu_y, menu_w, menu_h, s, [14, 10, 6, 224], COL_AMBER);
    let hdr = lang.pick("MAIN MENU", "主菜单");
    cv.text_shadow(menu_x + menu_pad, menu_y + 8.0 * s, s, hdr, COL_AMBER_DIM, COL_SHADOW);
    cv.rect(
        menu_x + 8.0 * s,
        menu_y + line_h + 8.0 * s,
        menu_w - 16.0 * s,
        (1.0 * s).max(1.0),
        COL_AMBER_DIM,
    );

    let list_y = menu_y + line_h + 14.0 * s;
    for (i, action) in mm.items.iter().enumerate() {
        let ry = list_y + (i as f32) * row_h;
        let is_sel = i == mm.selected;
        let label = match action {
            MainMenuAction::Continue => lang.pick("CONTINUE", "继续游戏"),
            MainMenuAction::NewGame => lang.pick("NEW GAME", "新游戏"),
            MainMenuAction::LoadGame => lang.pick("LOAD GAME", "读取存档"),
            MainMenuAction::Settings => lang.pick("SETTINGS", "设置"),
            MainMenuAction::Quit => lang.pick("QUIT", "退出游戏"),
        };
        let prefix = if is_sel { "> " } else { "  " };
        let txt = cv.truncate(&format!("{prefix}{label}"), s, menu_w - menu_pad * 2.0);
        if is_sel {
            cv.rect(
                menu_x + 8.0 * s,
                ry - 2.0 * s,
                menu_w - 16.0 * s,
                row_h - 3.0 * s,
                COL_AMBER,
            );
            cv.text(menu_x + menu_pad, ry + 2.5 * s, s, &txt, COL_DARK_TEXT);
        } else {
            let col = if matches!(action, MainMenuAction::Quit) {
                COL_AMBER
            } else {
                COL_AMBER_BRIGHT
            };
            cv.text_shadow(menu_x + menu_pad, ry + 2.5 * s, s, &txt, col, COL_SHADOW);
        }
    }

    // Bottom-left Continue save preview card when any save slot exists
    if let Some(save) = &mm.latest_save {
        let card_w = (menu_x - em_x - 16.0 * s).min(310.0 * s);
        if card_w >= 170.0 * s {
            let card_h = line_h * 4.0 + 22.0 * s;
            let card_x = em_x;
            let card_y = (footer_top - card_h - 14.0 * s).max(em_y + em_h + 12.0 * s).floor();
            let hi_border = mm.current_action() == MainMenuAction::Continue;
            cv.panel(
                card_x,
                card_y,
                card_w,
                card_h,
                (1.5 * s).max(1.5),
                [14, 10, 6, 214],
                if hi_border { COL_AMBER_BRIGHT } else { COL_AMBER_DIM },
            );
            let cp = 10.0 * s;
            let mut cy = card_y + 7.0 * s;
            let tag = format!(
                "{} · {}",
                lang.pick("CONTINUE", "继续进度"),
                save.slot_label
            );
            cv.text_shadow(card_x + cp, cy, s, &cv.truncate(&tag, s, card_w - cp * 2.0), COL_AMBER, COL_SHADOW);
            cy += line_h + 1.0 * s;
            cv.rect(card_x + cp, cy - 2.0 * s, card_w - cp * 2.0, (1.0 * s).max(1.0), COL_AMBER_DIM);
            cy += 2.0 * s;
            cv.text_shadow(
                card_x + cp,
                cy,
                s,
                &cv.truncate(&save.location_name, s, card_w - cp * 2.0),
                COL_AMBER_BRIGHT,
                COL_SHADOW,
            );
            cy += line_h;
            let stats_line = match lang {
                UiLang::En => format!("Lv.{}  |  HP {:.0}/{:.0}  |  {} Caps", save.level, save.hp, save.max_hp, save.caps),
                UiLang::Zh => format!("等级 {}  |  生命 {:.0}/{:.0}  |  {} 瓶盖", save.level, save.hp, save.max_hp, save.caps),
            };
            cv.text_shadow(card_x + cp, cy, s, &cv.truncate(&stats_line, s, card_w - cp * 2.0), COL_GREEN_TEXT, COL_SHADOW);
            cy += line_h;
            let time_line = match lang {
                UiLang::En => format!("Time {}  ·  {}", save.play_time_str, save.timestamp_str),
                UiLang::Zh => format!("时长 {}  ·  {}", save.play_time_str, save.timestamp_str),
            };
            cv.text_shadow(card_x + cp, cy, s, &cv.truncate(&time_line, s, card_w - cp * 2.0), COL_AMBER_DIM, COL_SHADOW);
        }
    }

    if !mm.status_line.is_empty() {
        let st_y = (menu_y - line_h - 6.0 * s).max(em_y + em_h + 4.0 * s);
        cv.text_shadow(
            menu_x,
            st_y,
            s,
            &cv.truncate(&mm.status_line, s, menu_w),
            COL_AMBER_BRIGHT,
            COL_SHADOW,
        );
    }

    // Bottom legend bar
    let foot = lang.pick(
        "[UP/DN] Select   [A/Enter] Confirm   [Select+Start] Quit",
        "[上下/摇杆] 选择   [A/Enter] 确认   [Select+Start] 退出",
    );
    cv.rect(0.0, footer_top, w, (1.0 * s).max(1.0), COL_AMBER_DIM);
    cv.text_shadow(
        18.0 * s,
        footer_top + 6.0 * s,
        s,
        &cv.truncate(foot, s, w - 36.0 * s),
        COL_AMBER_DIM,
        COL_SHADOW,
    );
}

fn draw_intro_cinematic_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    intro: &IntroCinematicUiState,
) {
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let title_s = s * 1.25;
    let title_h = cv.text_h(title_s);

    // Full-screen .obvid video mode: optional title badge, bottom-center subtitle, timeline bar,
    // and skip badge (only when `interruptible == true`).
    if intro.is_video_mode {
        if !intro.title_label.is_empty() {
            let lbl = cv.truncate(&intro.title_label, s, w - 32.0 * s);
            let tw = cv.measure(&lbl, s) + 14.0 * s;
            cv.panel(14.0 * s, 12.0 * s, tw, th + 6.0 * s, 1.0 * s, [12, 9, 5, 185], COL_AMBER_DIM);
            cv.text_shadow(21.0 * s, 15.0 * s, s, &lbl, COL_AMBER, COL_SHADOW);
        }
        let bar_y = h - 10.0 * s;
        cv.bar(14.0 * s, bar_y, w - 28.0 * s, 3.0 * s, intro.slide_progress, COL_AMBER);
        let skip_h = th + 8.0 * s;
        let skip_y = bar_y - skip_h - 6.0 * s;
        if intro.interruptible {
            let skip_lbl = intro
                .skip_label_override
                .as_deref()
                .unwrap_or_else(|| lang.pick("[A/Start] Skip Intro Video", "[A/Start] 跳过开场视频"));
            let sw = cv.measure(skip_lbl, s) + 16.0 * s;
            let sx = w - sw - 14.0 * s;
            cv.panel(sx, skip_y, sw, skip_h, 1.0 * s, [12, 9, 5, 200], COL_AMBER_DIM);
            cv.text_shadow(sx + 8.0 * s, skip_y + 4.0 * s, s, skip_lbl, COL_AMBER_BRIGHT, COL_SHADOW);
        }
        if let Some(sub) = intro.subtitle.as_deref().filter(|t| !t.trim().is_empty()) {
            let max_sub_w = (w - 48.0 * s).min(560.0 * s);
            let lines = cv.wrap(sub, s, max_sub_w - 20.0 * s);
            let shown = lines.len().clamp(1, 2);
            let widest = lines
                .iter()
                .take(2)
                .map(|l| cv.measure(l, s))
                .fold(0.0f32, f32::max);
            let box_w = (widest + 22.0 * s).min(max_sub_w);
            let box_h = (shown as f32) * line_h + 10.0 * s;
            let box_x = ((w - box_w) * 0.5).floor();
            let box_y = (skip_y - box_h - 8.0 * s).max(16.0 * s).floor();
            cv.panel(box_x, box_y, box_w, box_h, 1.0 * s, [10, 8, 5, 215], COL_AMBER_DIM);
            let mut sy = box_y + 5.0 * s;
            for line in lines.iter().take(2) {
                let lw = cv.measure(line, s);
                cv.text_shadow(
                    (box_x + (box_w - lw) * 0.5).floor(),
                    sy,
                    s,
                    line,
                    [255, 240, 198, 255],
                    COL_SHADOW,
                );
                sy += line_h;
            }
        }
        return;
    }

    // Subtle warm sepia film vignette framing the Ken Burns animated 5-slide story
    let vig_side = (w * 0.045).max(16.0 * s);
    cv.rect(0.0, 0.0, vig_side, h, [14, 9, 4, 86]);
    cv.rect(w - vig_side, 0.0, vig_side, h, [14, 9, 4, 86]);

    // Classic widescreen cinema top letterbox bar
    let top_bar_h = (th + 18.0 * s).max(h * 0.08);
    cv.rect(0.0, 0.0, w, top_bar_h, [8, 6, 4, 218]);
    cv.rect(0.0, top_bar_h, w, (1.0 * s).max(1.0), COL_AMBER_DIM);

    // Top-left chapter header
    let chap = lang.pick("PROLOGUE · MOJAVE WASTELAND", "序章 · 莫哈韦废土");
    cv.text_shadow(16.0 * s, (top_bar_h - th) * 0.5, s, chap, COL_AMBER, COL_SHADOW);

    // Top-right slide counter + progress pips (`1 / 5`)
    let count = intro.slide_count.max(1);
    let cur = (intro.slide_idx + 1).min(count);
    let counter_txt = format!("{cur} / {count}");
    let cw = cv.measure(&counter_txt, s);
    let pip_w = 14.0 * s;
    let pip_gap = 4.0 * s;
    let pips_total = (count as f32) * pip_w + (count.saturating_sub(1) as f32) * pip_gap;
    let counter_x = w - 16.0 * s - cw;
    let pips_x = counter_x - pips_total - 12.0 * s;
    let pip_y = (top_bar_h - 5.0 * s) * 0.5;
    for i in 0..count {
        let px = pips_x + (i as f32) * (pip_w + pip_gap);
        let col = if i < intro.slide_idx {
            COL_AMBER
        } else if i == intro.slide_idx {
            COL_AMBER_BRIGHT
        } else {
            [70, 52, 26, 200]
        };
        cv.rect(px, pip_y, pip_w, 5.0 * s, col);
    }
    cv.text_shadow(counter_x, (top_bar_h - th) * 0.5, s, &counter_txt, COL_AMBER_BRIGHT, COL_SHADOW);

    // Bottom cinematic narration card (crisp dark amber box leaving upper 60% artwork clear!)
    let pad_x = 16.0 * s;
    let pad_y = 11.0 * s;
    let box_w = (w - 32.0 * s).min(680.0 * s);
    let body_lines = cv.wrap(&intro.body, s, box_w - pad_x * 2.0);
    let shown_lines = body_lines.len().clamp(1, 3);
    let box_h = title_h + (shown_lines as f32) * line_h + th + pad_y * 2.0 + 20.0 * s;
    let box_x = ((w - box_w) * 0.5).floor();
    let box_y = (h - box_h - 14.0 * s).floor();

    cv.double_panel(box_x, box_y, box_w, box_h, s, [12, 9, 5, 228], COL_AMBER);

    let mut y = box_y + pad_y;
    cv.text_shadow(
        box_x + pad_x,
        y,
        title_s,
        &cv.truncate(&intro.title, title_s, box_w - pad_x * 2.0),
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );
    y += title_h + 6.0 * s;
    cv.rect(box_x + pad_x, y - 3.0 * s, box_w - pad_x * 2.0, (1.0 * s).max(1.0), COL_AMBER_DIM);
    y += 2.0 * s;

    let cream = [255, 236, 188, 255];
    for line in body_lines.iter().take(3) {
        cv.text_shadow(box_x + pad_x, y, s, line, cream, COL_SHADOW);
        y += line_h;
    }

    // Slide auto-advance progress bar & skip/next footer inside card
    let bar_y = box_y + box_h - th - 14.0 * s;
    cv.bar(box_x + pad_x, bar_y, box_w - pad_x * 2.0, 3.5 * s, intro.slide_progress, COL_AMBER);

    let next_lbl = if intro.slide_idx + 1 >= count {
        lang.pick("[A/Enter/Space] Wake Up in Clinic   [B/Start/Esc] Skip", "[A/Enter/Space] 进入诊室   [B/Start/Esc] 跳过开场")
    } else {
        lang.pick("[A/Enter/Space] Next Slide   [B/Start/Esc] Skip Intro", "[A/Enter/Space] 下一页   [B/Start/Esc] 跳过开场")
    };
    let nw = cv.measure(next_lbl, s);
    let nx = (box_x + box_w - pad_x - nw).max(box_x + pad_x);
    cv.text_shadow(nx, bar_y + 6.5 * s, s, &cv.truncate(next_lbl, s, box_w - pad_x * 2.0), COL_AMBER_DIM, COL_SHADOW);

    // Smooth crossfade veil on slide transitions
    if intro.fade_alpha > 0.01 {
        let a = (intro.fade_alpha.clamp(0.0, 1.0) * 235.0) as u8;
        cv.rect(0.0, 0.0, w, h, [8, 6, 4, a]);
    }
}

fn draw_saveload_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    sl: &SaveLoadUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let pw = (w - 24.0 * s).min(604.0 * s);
    let ph = (h - 24.0 * s).min(416.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 12.0 * s;
    let hdr_y = py + 8.0 * s;
    let title = match sl.mode {
        SaveLoadMode::Save => lang.pick("SAVE GAME", "保存游戏"),
        SaveLoadMode::Load => lang.pick("LOAD GAME", "读取存档"),
    };
    let occupied_cnt = sl.slots.iter().filter(|r| r.occupied).count();
    let count_lbl = format!(
        "{} {}/{}",
        lang.pick("SLOTS", "已用槽位"),
        occupied_cnt,
        sl.slots.len()
    );
    cv.text_shadow(px + pad, hdr_y, s, title, COL_AMBER_BRIGHT, COL_SHADOW);
    let cw = cv.measure(&count_lbl, s);
    cv.text_shadow((px + pw - pad - cw).floor(), hdr_y, s, &count_lbl, COL_AMBER, COL_SHADOW);

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    // Split into left slot list (~56%) and right preview card (~44%)
    let left_x = px + pad;
    let left_w = ((pw - pad * 2.0) * 0.56).floor();
    let div_x = left_x + left_w + 8.0 * s;
    cv.rect(div_x, content_top + 2.0 * s, (1.0 * s).max(1.0), footer_y - content_top - 10.0 * s, COL_AMBER_DIM);

    let list_h = (footer_y - content_top - 14.0 * s).max(100.0 * s);
    let n_slots = sl.slots.len().max(1);
    let row_h = (list_h / (n_slots as f32)).clamp(th + 5.0 * s, 38.0 * s);
    let mut y = content_top + 4.0 * s;

    for (i, slot) in sl.slots.iter().enumerate() {
        let ry = y + (i as f32) * row_h;
        if ry + th > footer_y - 4.0 * s {
            break;
        }
        let is_sel = i == sl.selected;
        let read_only = sl.mode == SaveLoadMode::Save && !slot.writable;

        let main_txt = if slot.occupied {
            format!("[{}] {}", slot.slot_label, slot.location_name)
        } else {
            format!(
                "[{}] {}",
                slot.slot_label,
                lang.pick("EMPTY SLOT", "空槽位")
            )
        };
        let right_tag = if slot.occupied {
            format!("Lv.{}", slot.level)
        } else if read_only {
            lang.pick("AUTO", "自动").to_string()
        } else {
            String::new()
        };
        let rtw = cv.measure(&right_tag, s);
        let max_main_w = (left_w - rtw - 14.0 * s).max(60.0 * s);
        let trunc_main = cv.truncate(&main_txt, s, max_main_w);

        if is_sel {
            let bg = if sl.confirm_delete {
                COL_RED
            } else if read_only {
                COL_AMBER_DIM
            } else {
                COL_AMBER
            };
            cv.rect(left_x - 2.0 * s, ry, left_w + 2.0 * s, row_h - 3.0 * s, bg);
            cv.text(left_x + 3.0 * s, ry + (row_h - th - 3.0 * s) * 0.5, s, &trunc_main, COL_DARK_TEXT);
            if !right_tag.is_empty() {
                cv.text(left_x + left_w - rtw - 4.0 * s, ry + (row_h - th - 3.0 * s) * 0.5, s, &right_tag, COL_DARK_TEXT);
            }
        } else {
            if i % 2 == 0 {
                cv.rect(left_x - 2.0 * s, ry, left_w + 2.0 * s, row_h - 3.0 * s, [24, 18, 10, 115]);
            }
            let col = if read_only {
                COL_AMBER_DIM
            } else if slot.occupied {
                COL_AMBER_BRIGHT
            } else {
                COL_AMBER_DIM
            };
            cv.text_shadow(left_x + 3.0 * s, ry + (row_h - th - 3.0 * s) * 0.5, s, &trunc_main, col, COL_SHADOW);
            if !right_tag.is_empty() {
                cv.text_shadow(left_x + left_w - rtw - 4.0 * s, ry + (row_h - th - 3.0 * s) * 0.5, s, &right_tag, COL_AMBER, COL_SHADOW);
            }
        }
    }

    // Right preview panel for selected slot
    let rx = div_x + 9.0 * s;
    let rw = (px + pw - pad - rx).max(110.0 * s);
    y = content_top + 6.0 * s;
    if let Some(sel) = sl.slots.get(sl.selected) {
        cv.text_shadow(rx, y, s, &cv.truncate(&sel.slot_label, s, rw), COL_AMBER_BRIGHT, COL_SHADOW);
        y += line_h + 2.0 * s;
        cv.rect(rx, y - 2.0 * s, rw, (1.0 * s).max(1.0), COL_AMBER_DIM);
        y += 4.0 * s;

        if sel.occupied {
            if !sel.courier_name.is_empty() {
                let cname = format!("{}: {}", lang.pick("COURIER", "信使"), sel.courier_name);
                cv.text_shadow(rx, y, s, &cv.truncate(&cname, s, rw), COL_GREEN_TEXT, COL_SHADOW);
                y += line_h;
                if !sel.traits.is_empty() {
                    let tnames: Vec<&str> = sel.traits.iter().map(|&id| lang.trait_name(id)).collect();
                    let tline = format!("{}: {}", lang.pick("TRAITS", "特质"), tnames.join(", "));
                    cv.text_shadow(rx, y, s, &cv.truncate(&tline, s, rw), COL_AMBER, COL_SHADOW);
                    y += line_h;
                }
                y += 2.0 * s;
            }
            cv.text_shadow(rx, y, s, lang.pick("LOCATION", "位置"), COL_AMBER_DIM, COL_SHADOW);
            y += line_h;
            for l in cv.wrap(&sel.location_name, s, rw).into_iter().take(2) {
                cv.text_shadow(rx, y, s, &l, COL_AMBER_BRIGHT, COL_SHADOW);
                y += line_h;
            }
            y += 3.0 * s;

            if !sel.quest_title.is_empty() {
                cv.text_shadow(rx, y, s, lang.pick("ACTIVE QUEST", "当前任务"), COL_AMBER_DIM, COL_SHADOW);
                y += line_h;
                for l in cv.wrap(&sel.quest_title, s, rw).into_iter().take(2) {
                    cv.text_shadow(rx, y, s, &l, COL_AMBER, COL_SHADOW);
                    y += line_h;
                }
                y += 3.0 * s;
            }

            let stat1 = match lang {
                UiLang::En => format!("Level: {}   Caps: {}", sel.level, sel.caps),
                UiLang::Zh => format!("等级: {}   瓶盖: {}", sel.level, sel.caps),
            };
            cv.text_shadow(rx, y, s, &cv.truncate(&stat1, s, rw), COL_GREEN_TEXT, COL_SHADOW);
            y += line_h;

            let stat2 = match lang {
                UiLang::En => format!("HP: {:.0} / {:.0}", sel.hp, sel.max_hp),
                UiLang::Zh => format!("生命: {:.0} / {:.0}", sel.hp, sel.max_hp),
            };
            cv.text_shadow(rx, y, s, &cv.truncate(&stat2, s, rw), COL_AMBER_BRIGHT, COL_SHADOW);
            y += line_h + 2.0 * s;

            let pt = match lang {
                UiLang::En => format!("Play Time: {}", sel.play_time_str),
                UiLang::Zh => format!("游玩时长: {}", sel.play_time_str),
            };
            cv.text_shadow(rx, y, s, &cv.truncate(&pt, s, rw), COL_AMBER, COL_SHADOW);
            y += line_h;

            let ts = match lang {
                UiLang::En => format!("Saved: {}", sel.timestamp_str),
                UiLang::Zh => format!("保存时间: {}", sel.timestamp_str),
            };
            cv.text_shadow(rx, y, s, &cv.truncate(&ts, s, rw), COL_AMBER_DIM, COL_SHADOW);
            y += line_h;
        } else {
            let empty_msg = match (sl.mode, sel.writable) {
                (SaveLoadMode::Save, true) => lang.pick(
                    "Empty manual save slot. Press [A/Enter] to save your current progress here.",
                    "空手动存档槽位。按 [A/Enter] 将当前进度保存于此。",
                ),
                (SaveLoadMode::Save, false) => lang.pick(
                    "Autosave is managed automatically on doors, fast travel, and quest milestones.",
                    "自动存档会在过门、快速旅行与任务推进时自动写入。",
                ),
                (SaveLoadMode::Load, _) => lang.pick(
                    "No save data in this slot.",
                    "该槽位暂无存档记录。",
                ),
            };
            for l in cv.wrap(empty_msg, s, rw).into_iter().take(4) {
                cv.text_shadow(rx, y, s, &l, COL_AMBER, COL_SHADOW);
                y += line_h;
            }
        }
    }

    // Status or delete confirmation banner in right pane bottom
    let status_text = if sl.confirm_delete {
        lang.pick("Press [X] again to CONFIRM DELETE!", "再按一次 [X] 确认删除该存档!")
    } else {
        sl.status_line.as_str()
    };
    if !status_text.is_empty() {
        let sy = (footer_y - line_h * 2.0 - 4.0 * s).max(y + 4.0 * s);
        let col = if sl.confirm_delete { COL_RED_BRIGHT } else { COL_GREEN_TEXT };
        for (idx, l) in cv.wrap(status_text, s, rw).into_iter().take(2).enumerate() {
            let ly = sy + (idx as f32) * line_h;
            if ly + th < footer_y - 2.0 * s {
                cv.text_shadow(rx, ly, s, &l, col, COL_SHADOW);
            }
        }
    }

    let foot = match sl.mode {
        SaveLoadMode::Save => lang.pick(
            "[UP/DN] Select   [A/Enter] Save   [X] Delete   [B/Esc] Back",
            "[上下] 选择   [A/Enter] 保存   [X] 删除   [B/Esc] 返回",
        ),
        SaveLoadMode::Load => lang.pick(
            "[UP/DN] Select   [A/Enter] Load   [X] Delete   [B/Esc] Back",
            "[上下] 选择   [A/Enter] 读取   [X] 删除   [B/Esc] 返回",
        ),
    };
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(foot, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_settings_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    st: &SettingsUiState,
) {
    cv.rect(0.0, 0.0, w, h, COL_DIM);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);

    let (pw, ph) = if st.show_controls {
        ((w - 20.0 * s).min(616.0 * s), (h - 20.0 * s).min(430.0 * s))
    } else {
        ((w - 28.0 * s).min(520.0 * s), (h - 24.0 * s).min(416.0 * s))
    };
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, COL_BG_MODAL, COL_AMBER);

    let pad = 12.0 * s;
    let hdr_y = py + 8.0 * s;
    let title = lang.pick("SETTINGS", "系统设置");
    let subtitle = lang.pick("LIVE APPLY · AUTO-SAVED", "即时生效 · 自动保存");
    cv.text_shadow(px + pad, hdr_y, s, title, COL_AMBER_BRIGHT, COL_SHADOW);
    let sw = cv.measure(subtitle, s);
    cv.text_shadow((px + pw - pad - sw).floor(), hdr_y, s, subtitle, COL_AMBER_DIM, COL_SHADOW);

    let content_top = py + th + 16.0 * s;
    let footer_y = py + ph - th - 8.0 * s;
    cv.rect(px + 8.0 * s, content_top - 4.0 * s, pw - 16.0 * s, (1.5 * s).max(1.0), COL_AMBER);
    cv.rect(px + 8.0 * s, footer_y - 5.0 * s, pw - 16.0 * s, (1.0 * s).max(1.0), COL_AMBER_DIM);

    let left_x = px + pad;
    let left_w = if st.show_controls {
        ((pw - pad * 2.0) * 0.45).floor()
    } else {
        pw - pad * 2.0
    };
    let row_h = (th + 9.0 * s).round();
    let start_y = content_top + 6.0 * s;

    let lang_val = match lang {
        UiLang::Zh => "简体中文",
        UiLang::En => "English",
    };
    let scale_val = if st.render_scale >= 0.95 {
        lang.pick("100% (Native)", "100% (原生)")
    } else if st.render_scale >= 0.80 {
        lang.pick("85% (Balanced)", "85% (均衡)")
    } else {
        lang.pick("75% (Performance)", "75% (性能)")
    };
    let hc_val = if st.hardcore_mode {
        lang.pick("ON", "开启")
    } else {
        lang.pick("OFF", "关闭")
    };
    let ctrl_val = if st.show_controls {
        lang.pick("SHOWN", "已展开")
    } else {
        lang.pick("VIEW", "查看")
    };

    for (i, row) in SettingsRow::ALL.iter().enumerate() {
        let ry = start_y + (i as f32) * row_h;
        let is_sel = i == st.selected;
        let label = match row {
            SettingsRow::Language => lang.pick("Language", "界面语言"),
            SettingsRow::MasterVolume => lang.pick("Master Volume", "主音量"),
            SettingsRow::MusicVolume => lang.pick("Music Volume", "音乐音量"),
            SettingsRow::SfxVolume => lang.pick("Effects Volume", "音效音量"),
            SettingsRow::VoiceVolume => lang.pick("Voice Volume", "语音音量"),
            SettingsRow::RadioVolume => lang.pick("Radio Volume", "电台音量"),
            SettingsRow::LookSensitivity => lang.pick("Look Sensitivity", "视角灵敏度"),
            SettingsRow::RenderScale => lang.pick("3D Render Scale", "3D 渲染分辨率"),
            SettingsRow::HardcoreMode => lang.pick("Hardcore Mode", "硬核生存模式"),
            SettingsRow::ControlsGuide => lang.pick("Controls Guide", "按键操作说明"),
        };

        let val_text = match row {
            SettingsRow::Language => format!("< {lang_val} >"),
            SettingsRow::MasterVolume => format!("{}%", st.master_volume),
            SettingsRow::MusicVolume => format!("{}%", st.music_volume),
            SettingsRow::SfxVolume => format!("{}%", st.sfx_volume),
            SettingsRow::VoiceVolume => format!("{}%", st.voice_volume),
            SettingsRow::RadioVolume => format!("{}%", st.radio_volume),
            SettingsRow::LookSensitivity => format!("{:.2}x", st.look_sensitivity),
            SettingsRow::RenderScale => format!("< {scale_val} >"),
            SettingsRow::HardcoreMode => format!("< {hc_val} >"),
            SettingsRow::ControlsGuide => format!("[ {ctrl_val} ]"),
        };

        let bar_frac: Option<f32> = match row {
            SettingsRow::MasterVolume => Some(st.master_volume as f32 / 100.0),
            SettingsRow::MusicVolume => Some(st.music_volume as f32 / 100.0),
            SettingsRow::SfxVolume => Some(st.sfx_volume as f32 / 100.0),
            SettingsRow::VoiceVolume => Some(st.voice_volume as f32 / 100.0),
            SettingsRow::RadioVolume => Some(st.radio_volume as f32 / 100.0),
            SettingsRow::LookSensitivity => Some(((st.look_sensitivity - 0.5) / 1.5).clamp(0.0, 1.0)),
            _ => None,
        };

        if is_sel {
            cv.rect(left_x - 2.0 * s, ry, left_w + 4.0 * s, row_h - 3.0 * s, COL_AMBER);
        } else if i % 2 == 0 {
            cv.rect(left_x - 2.0 * s, ry, left_w + 4.0 * s, row_h - 3.0 * s, [24, 18, 10, 125]);
        }

        let text_y = ry + (row_h - th - 3.0 * s) * 0.5;
        let txt_col = if is_sel { COL_DARK_TEXT } else { COL_AMBER_BRIGHT };
        let val_col = if is_sel { COL_DARK_TEXT } else { COL_GREEN_TEXT };

        let prefix = if is_sel { "> " } else { "  " };
        let lbl_w = left_w * 0.48;
        let lbl = cv.truncate(&format!("{prefix}{label}"), s, lbl_w);
        if is_sel {
            cv.text(left_x + 2.0 * s, text_y, s, &lbl, txt_col);
        } else {
            cv.text_shadow(left_x + 2.0 * s, text_y, s, &lbl, txt_col, COL_SHADOW);
        }

        let vw = cv.measure(&val_text, s);
        let vx = left_x + left_w - vw - 4.0 * s;
        if let Some(frac) = bar_frac {
            let val_col_w = cv
                .measure("100%", s)
                .max(cv.measure("2.00x", s))
                + 8.0 * s;
            let bar_right = left_x + left_w - val_col_w - 4.0 * s;
            let bar_w = (left_w * 0.28).min((bar_right - (left_x + lbl_w) - 8.0 * s).max(0.0));
            if bar_w >= 26.0 * s {
                let bx = (bar_right - bar_w).floor();
                let by = ry + (row_h - 7.0 * s - 3.0 * s) * 0.5;
                if is_sel {
                    cv.rect(bx, by, bar_w, 7.0 * s, [44, 30, 12, 230]);
                    let fw = (bar_w * frac).floor();
                    if fw > 0.5 {
                        cv.rect(bx, by, fw, 7.0 * s, COL_DARK_TEXT);
                    }
                } else {
                    cv.bar(bx, by, bar_w, 7.0 * s, frac, COL_AMBER);
                }
            }
        }
        if is_sel {
            cv.text(vx, text_y, s, &val_text, val_col);
        } else {
            cv.text_shadow(vx, text_y, s, &val_text, val_col, COL_SHADOW);
        }
    }

    // Active setting description & status line below rows
    let desc_y = start_y + (SettingsRow::ALL.len() as f32) * row_h + 8.0 * s;
    if desc_y + line_h < footer_y - 4.0 * s {
        cv.rect(left_x, desc_y - 4.0 * s, left_w, (1.0 * s).max(1.0), COL_AMBER_DIM);
        let desc = match SettingsRow::ALL.get(st.selected).copied().unwrap_or(SettingsRow::Language) {
            SettingsRow::Language => lang.pick(
                "Switches all UI text between Simplified Chinese and English immediately.",
                "立即在简体中文与英文之间切换全部游戏界面文本。",
            ),
            SettingsRow::MasterVolume => lang.pick(
                "Overall volume for voice acting, sound effects, and music.",
                "控制语音、音效与背景音乐的整体输出音量。",
            ),
            SettingsRow::MusicVolume => lang.pick(
                "Volume for Main Title theme, exploration, and combat music.",
                "调节主界面配乐、探索与战斗背景音乐音量。",
            ),
            SettingsRow::SfxVolume => lang.pick(
                "Volume for footsteps, weapons, doors, UI clicks, and world ambience.",
                "调节脚步声、枪械、开关门、界面与环境音效音量。",
            ),
            SettingsRow::VoiceVolume => lang.pick(
                "Volume for NPC dialogue, ambient barks, and cutscene narration.",
                "调节 NPC 对话、环境语音与过场旁白音量。",
            ),
            SettingsRow::RadioVolume => lang.pick(
                "Volume for Pip-Boy Radio stations and tabletop radios.",
                "调节哔哔小子电台与场景台式收音机音量。",
            ),
            SettingsRow::LookSensitivity => lang.pick(
                "Camera turn speed multiplier for both Right Stick and Mouse.",
                "同时调节掌机右摇杆与鼠标的视角转动灵敏度。",
            ),
            SettingsRow::RenderScale => lang.pick(
                "Internal 3D resolution (2D HUD & text always stay razor-sharp native).",
                "调节 3D 场景内部渲染比例（文字与 HUD 始终保持原生高清）。",
            ),
            SettingsRow::HardcoreMode => lang.pick(
                "Enables Dehydration/Starvation/Sleep needs, ammo weight, and gradual Stimpaks.",
                "开启脱水/饥饿/失眠生存指标、弹药负重、治疗针缓慢恢复及同伴永久死亡。",
            ),
            SettingsRow::ControlsGuide => lang.pick(
                "Press [A/Enter] to toggle the handheld & keyboard controls reference.",
                "按 [A/Enter] 展开或收起掌机与键鼠按键对照表。",
            ),
        };
        let mut dy = desc_y + 2.0 * s;
        for l in cv.wrap(desc, s, left_w).into_iter().take(2) {
            if dy + th >= footer_y - 4.0 * s {
                break;
            }
            cv.text_shadow(left_x, dy, s, &l, COL_AMBER, COL_SHADOW);
            dy += line_h;
        }
        if !st.status_line.is_empty() && dy + th < footer_y - 2.0 * s {
            cv.text_shadow(left_x, dy + 2.0 * s, s, &cv.truncate(&st.status_line, s, left_w), COL_GREEN_TEXT, COL_SHADOW);
        }
    }

    if st.show_controls {
        let div_x = (left_x + left_w + 10.0 * s).floor();
        cv.rect(div_x, content_top + 2.0 * s, (1.0 * s).max(1.0), footer_y - content_top - 10.0 * s, COL_AMBER_DIM);
        let rx = div_x + 9.0 * s;
        let rw = (px + pw - pad - rx).max(120.0 * s);
        draw_controls_guide_table(cv, rx, content_top + 4.0 * s, rw, footer_y - 6.0 * s, s, lang);
    }

    let foot = lang.pick(
        "[UP/DN] Select   [LEFT/RIGHT] Adjust   [A/Enter] Toggle   [B/Esc] Back",
        "[上下] 选择   [左右] 调节   [A/Enter] 切换   [B/Esc] 返回",
    );
    cv.text_shadow(px + pad, footer_y, s, &cv.truncate(foot, s, pw - pad * 2.0), COL_AMBER_DIM, COL_SHADOW);
}

fn draw_death_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    death: &DeathUiState,
) {
    // Dramatic crimson-tinted full-screen vignette
    cv.rect(0.0, 0.0, w, h, [28, 6, 6, 206]);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let title_s = s * 1.65;
    let title_h = cv.text_h(title_s);

    let pw = (w - 36.0 * s).min(430.0 * s);
    let ph = (h - 36.0 * s).min(300.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, [20, 8, 8, 240], COL_RED);

    let pad = 16.0 * s;
    let headline = lang.pick("YOU HAVE DIED", "你已阵亡");
    let hw = cv.measure(headline, title_s);
    cv.text_shadow(
        (px + (pw - hw) * 0.5).floor(),
        py + 16.0 * s,
        title_s,
        headline,
        COL_RED_BRIGHT,
        COL_SHADOW,
    );

    let sub = match lang {
        UiLang::En => format!("Fallen in {}", death.location),
        UiLang::Zh => format!("倒在了 {}", death.location),
    };
    let sub_t = cv.truncate(&sub, s, pw - pad * 2.0);
    let sub_w = cv.measure(&sub_t, s);
    let sub_y = py + 16.0 * s + title_h + 6.0 * s;
    cv.text_shadow((px + (pw - sub_w) * 0.5).floor(), sub_y, s, &sub_t, COL_AMBER, COL_SHADOW);

    let div_y = sub_y + line_h + 6.0 * s;
    cv.rect(px + pad, div_y, pw - pad * 2.0, (1.5 * s).max(1.0), COL_RED);

    let latest_label = if let Some(hint) = &death.latest_save_hint {
        match lang {
            UiLang::En => format!("LOAD LATEST SAVE ({hint})"),
            UiLang::Zh => format!("读取最近存档 ({hint})"),
        }
    } else {
        lang.pick("LOAD LATEST SAVE (NONE)", "读取最近存档 (无存档)").to_string()
    };
    let labels = [
        latest_label,
        lang.pick("LOAD GAME", "读取存档列表").to_string(),
        lang.pick("RESPAWN AT DOC MITCHELL'S CLINIC", "在米切尔医生家复活").to_string(),
        lang.pick("RETURN TO MAIN MENU", "返回主菜单").to_string(),
    ];

    let row_h = (th + 10.0 * s).round();
    let list_y = div_y + 10.0 * s;
    for (i, label) in labels.iter().enumerate() {
        let ry = list_y + (i as f32) * row_h;
        let is_sel = i == death.selected;
        let disabled = i == 0 && !death.has_any_save;
        let prefix = if is_sel { "> " } else { "  " };
        let txt = cv.truncate(&format!("{prefix}{label}"), s, pw - pad * 2.0 - 4.0 * s);
        if is_sel {
            let bg = if disabled { COL_AMBER_DIM } else { COL_AMBER };
            cv.rect(px + pad - 2.0 * s, ry, pw - pad * 2.0 + 4.0 * s, row_h - 3.0 * s, bg);
            cv.text(px + pad + 2.0 * s, ry + (row_h - th - 3.0 * s) * 0.5, s, &txt, COL_DARK_TEXT);
        } else {
            let col = if disabled {
                [120, 92, 68, 180]
            } else if i == 3 {
                COL_AMBER
            } else {
                COL_AMBER_BRIGHT
            };
            cv.text_shadow(px + pad + 2.0 * s, ry + (row_h - th - 3.0 * s) * 0.5, s, &txt, col, COL_SHADOW);
        }
    }

    let footer_y = py + ph - th - 10.0 * s;
    let foot = lang.pick("[UP/DN] Select   [A/Enter] Confirm", "[上下] 选择   [A/Enter] 确认");
    let fw = cv.measure(foot, s);
    cv.text_shadow((px + (pw - fw) * 0.5).floor(), footer_y, s, foot, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_ending_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    ending: &EndingUiState,
) {
    cv.rect(0.0, 0.0, w, h, [14, 10, 5, 224]);
    let th = cv.text_h(s);
    let line_h = cv.line_h(s);
    let title_s = s * 1.45;
    let title_h = cv.text_h(title_s);

    let (pw, ph) = if ending.show_credits {
        ((w - 28.0 * s).min(580.0 * s), (h - 24.0 * s).min(430.0 * s))
    } else {
        ((w - 32.0 * s).min(480.0 * s), (h - 32.0 * s).min(360.0 * s))
    };
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, [18, 13, 7, 244], COL_AMBER);

    let pad = 16.0 * s;
    let headline = if ending.show_credits {
        lang.pick("CREDITS", "演职员表")
    } else {
        lang.pick("END OF THE TRAIL", "废土传奇完结")
    };
    let hw = cv.measure(headline, title_s);
    cv.text_shadow(
        (px + (pw - hw) * 0.5).floor(),
        py + 14.0 * s,
        title_s,
        headline,
        COL_AMBER_BRIGHT,
        COL_SHADOW,
    );

    let sub = if ending.show_credits {
        lang.pick("Fallout: New Vegas · Openbryo", "辐射：新维加斯 · Openbryo")
            .to_string()
    } else if let Some(qt) = ending.ending_quest_title.as_deref().filter(|t| !t.is_empty()) {
        qt.to_string()
    } else {
        lang.pick("War... War never changes.", "战争……战争从未改变。")
            .to_string()
    };
    let sub_t = cv.truncate(&sub, s, pw - pad * 2.0);
    let sub_w = cv.measure(&sub_t, s);
    let sub_y = py + 14.0 * s + title_h + 6.0 * s;
    cv.text_shadow(
        (px + (pw - sub_w) * 0.5).floor(),
        sub_y,
        s,
        &sub_t,
        COL_AMBER,
        COL_SHADOW,
    );

    let div_y = sub_y + line_h + 6.0 * s;
    cv.rect(px + pad, div_y, pw - pad * 2.0, (1.5 * s).max(1.0), COL_AMBER);
    let footer_y = py + ph - th - 10.0 * s;
    cv.rect(px + pad, footer_y - 6.0 * s, pw - pad * 2.0, (1.0 * s).max(1.0), COL_AMBER_DIM);

    if ending.show_credits {
        let body_top = div_y + 8.0 * s;
        let body_h = (footer_y - 12.0 * s - body_top).max(line_h);
        let visible = ((body_h / line_h).floor() as usize).max(1);
        let total = ending.credits_lines.len();
        if total == 0 {
            let msg = lang.pick("Credits.txt not found in Data/.", "未在 Data/ 目录找到 Credits.txt。");
            let mw = cv.measure(msg, s);
            cv.text_shadow(
                (px + (pw - mw) * 0.5).floor(),
                body_top + line_h,
                s,
                msg,
                COL_AMBER_DIM,
                COL_SHADOW,
            );
        } else {
            let start = ending.credits_scroll.min(total.saturating_sub(1));
            let mut y = body_top;
            for line in ending.credits_lines.iter().skip(start).take(visible) {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let txt = cv.truncate(trimmed, s, pw - pad * 2.0 - 8.0 * s);
                    let lw = cv.measure(&txt, s);
                    let is_hdr = trimmed.chars().all(|c| !c.is_ascii_lowercase()) && trimmed.len() <= 40;
                    let col = if is_hdr { COL_AMBER_BRIGHT } else { [248, 224, 174, 255] };
                    cv.text_shadow((px + (pw - lw) * 0.5).floor(), y, s, &txt, col, COL_SHADOW);
                }
                y += line_h;
            }
            let max_scroll = total.saturating_sub(visible);
            if max_scroll > 0 {
                let pct = (start as f32 / max_scroll as f32).clamp(0.0, 1.0);
                let track_x = px + pw - pad + 4.0 * s;
                cv.rect(track_x, body_top, 3.0 * s, body_h, [58, 42, 20, 180]);
                let thumb_h = (body_h * (visible as f32 / total as f32)).clamp(16.0 * s, body_h);
                let thumb_y = body_top + (body_h - thumb_h) * pct;
                cv.rect(track_x, thumb_y, 3.0 * s, thumb_h, COL_AMBER);
            }
        }
        let foot = lang.pick(
            "[UP/DN] Scroll   [B/Esc/A] Back to Summary",
            "[上下] 滚动   [B/Esc/A] 返回结局摘要",
        );
        let fw = cv.measure(foot, s);
        cv.text_shadow((px + (pw - fw) * 0.5).floor(), footer_y, s, foot, COL_AMBER_DIM, COL_SHADOW);
        return;
    }

    // Journey summary stats card
    let card_x = px + pad;
    let card_w = pw - pad * 2.0;
    let card_y = div_y + 10.0 * s;
    let rows = [
        (
            lang.pick("Courier", "信使姓名"),
            if ending.courier_name.is_empty() {
                lang.pick("Courier Six", "六号信使").to_string()
            } else {
                ending.courier_name.clone()
            },
        ),
        (lang.pick("Level", "最终等级"), format!("LV. {}", ending.level)),
        (lang.pick("Play Time", "游玩时长"), ending.play_time_str.clone()),
        (
            lang.pick("Completed Quests", "已完成任务"),
            format!("{}", ending.completed_quests),
        ),
    ];
    let stat_row_h = (th + 8.0 * s).round();
    let card_h = (rows.len() as f32) * stat_row_h + 12.0 * s;
    cv.panel(card_x, card_y, card_w, card_h, 1.0 * s, [26, 19, 10, 210], COL_AMBER_DIM);
    for (i, (k, v)) in rows.iter().enumerate() {
        let ry = card_y + 6.0 * s + (i as f32) * stat_row_h;
        cv.text_shadow(card_x + 10.0 * s, ry, s, k, COL_AMBER, COL_SHADOW);
        let vt = cv.truncate(v, s, card_w * 0.6);
        let vw = cv.measure(&vt, s);
        cv.text_shadow(
            (card_x + card_w - 10.0 * s - vw).floor(),
            ry,
            s,
            &vt,
            COL_AMBER_BRIGHT,
            COL_SHADOW,
        );
    }

    let labels = [
        lang.pick("RETURN TO MAIN MENU", "返回主菜单"),
        lang.pick("LOAD SAVE", "读取存档"),
        lang.pick("CREDITS", "演职员表"),
    ];
    let btn_row_h = (th + 11.0 * s).round();
    let list_y = card_y + card_h + 14.0 * s;
    for (i, label) in labels.iter().enumerate() {
        let ry = list_y + (i as f32) * btn_row_h;
        let is_sel = i == ending.selected;
        let prefix = if is_sel { "> " } else { "  " };
        let txt = cv.truncate(&format!("{prefix}{label}"), s, card_w - 8.0 * s);
        if is_sel {
            cv.rect(card_x - 2.0 * s, ry, card_w + 4.0 * s, btn_row_h - 3.0 * s, COL_AMBER);
            cv.text(card_x + 4.0 * s, ry + (btn_row_h - th - 3.0 * s) * 0.5, s, &txt, COL_DARK_TEXT);
        } else {
            cv.text_shadow(card_x + 4.0 * s, ry + (btn_row_h - th - 3.0 * s) * 0.5, s, &txt, COL_AMBER_BRIGHT, COL_SHADOW);
        }
    }

    let foot = lang.pick("[UP/DN] Select   [A/Enter] Confirm", "[上下] 选择   [A/Enter] 确认");
    let fw = cv.measure(foot, s);
    cv.text_shadow((px + (pw - fw) * 0.5).floor(), footer_y, s, foot, COL_AMBER_DIM, COL_SHADOW);
}

fn draw_loading_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    loading: &LoadingUiState,
) {
    let line_h = cv.line_h(s);
    let title_s = s * 1.15;
    let title_h = cv.text_h(title_s);

    // Top-left destination banner pill over the real Fallout loading artwork
    let pad_x = 12.0 * s;
    let pad_y = 8.0 * s;
    let dest = cv.truncate(&loading.destination, title_s, w - 48.0 * s);
    let dw = cv.measure(&dest, title_s);
    let bw = (dw + pad_x * 2.0).max(210.0 * s).min(w - 28.0 * s);
    let bh = title_h + pad_y * 2.0;
    cv.double_panel(14.0 * s, 14.0 * s, bw, bh, s, [14, 10, 6, 218], COL_AMBER);
    cv.text_shadow(14.0 * s + pad_x, 14.0 * s + pad_y, title_s, &dest, COL_AMBER_BRIGHT, COL_SHADOW);

    // Bottom-right Fallout Roulette Wheel loading spinner
    let wheel_r = 28.0 * s;
    let wheel_cx = w - wheel_r - 20.0 * s;
    let wheel_cy = h - wheel_r - 18.0 * s;

    // Bottom-left tip & progress box (leaves crisp clearance for the roulette wheel on the right)
    let tip_x = 14.0 * s;
    let tip_w = (wheel_cx - wheel_r - 16.0 * s - tip_x).max(200.0 * s);
    let tip_pad = 11.0 * s;
    let tip_lines = cv.wrap(&loading.tip, s, tip_w - tip_pad * 2.0);
    let shown = tip_lines.len().clamp(1, 3);
    let tip_h = line_h + (shown as f32) * line_h + 18.0 * s + tip_pad * 2.0;
    let tip_y = (h - tip_h - 14.0 * s).floor();

    cv.double_panel(tip_x, tip_y, tip_w, tip_h, s, [14, 10, 6, 224], COL_AMBER);
    let tag = if loading.lore_tag.is_empty() {
        lang.pick("WASTELAND TIP", "废土提示")
    } else {
        loading.lore_tag.as_str()
    };
    let mut ty = tip_y + tip_pad;
    cv.text_shadow(tip_x + tip_pad, ty, s, &cv.truncate(tag, s, tip_w - tip_pad * 2.0), COL_AMBER, COL_SHADOW);
    ty += line_h + 1.0 * s;
    cv.rect(tip_x + tip_pad, ty - 2.0 * s, tip_w - tip_pad * 2.0, (1.0 * s).max(1.0), COL_AMBER_DIM);
    ty += 2.0 * s;

    let cream = [255, 236, 188, 255];
    for l in tip_lines.iter().take(3) {
        cv.text_shadow(tip_x + tip_pad, ty, s, l, cream, COL_SHADOW);
        ty += line_h;
    }

    let bar_y = tip_y + tip_h - tip_pad - 5.0 * s;
    cv.bar(tip_x + tip_pad, bar_y, tip_w - tip_pad * 2.0, 5.0 * s, loading.progress.clamp(0.12, 1.0), COL_AMBER);

    // Draw stylized Fallout Roulette Wheel spinner with dark backdrop disc, 8 rotating spokes & orbiting ball
    cv.panel(
        wheel_cx - wheel_r - 6.0 * s,
        wheel_cy - wheel_r - 6.0 * s,
        (wheel_r + 6.0 * s) * 2.0,
        (wheel_r + 6.0 * s) * 2.0,
        (1.0 * s).max(1.0),
        [14, 10, 6, 210],
        COL_AMBER_DIM,
    );
    cv.circle_ring(wheel_cx, wheel_cy, wheel_r, 2.5 * s, 28, COL_AMBER);
    cv.circle_ring(wheel_cx, wheel_cy, wheel_r * 0.62, 1.5 * s, 24, COL_AMBER_DIM);
    cv.circle_ring(wheel_cx, wheel_cy, wheel_r * 0.22, 2.0 * s, 16, COL_AMBER_BRIGHT);

    let spin = loading.spinner_phase;
    for k in 0..8 {
        let ang = spin + (k as f32) * (std::f32::consts::TAU / 8.0);
        let dx = ang.cos();
        let dy = ang.sin();
        cv.thick_line(
            wheel_cx + dx * (wheel_r * 0.24),
            wheel_cy + dy * (wheel_r * 0.24),
            wheel_cx + dx * (wheel_r * 0.94),
            wheel_cy + dy * (wheel_r * 0.94),
            (1.5 * s).max(1.5),
            if k % 2 == 0 { COL_AMBER } else { COL_AMBER_DIM },
        );
    }
    // Orbiting roulette ball (counter-rotates on inner track)
    let ball_ang = -spin * 1.65;
    let bx = wheel_cx + ball_ang.cos() * (wheel_r * 0.78);
    let by = wheel_cy + ball_ang.sin() * (wheel_r * 0.78);
    cv.rect(bx - 3.0 * s, by - 3.0 * s, 6.0 * s, 6.0 * s, COL_AMBER_BRIGHT);
}

/// Legacy ASCII character-count word wrapper (kept public for existing callers/tests).
pub fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let limit = max_chars.max(8);
    let bmp = FontAtlas::bitmap_only();
    bmp.wrap_text_px(text, 1.0, (limit as f32) * 8.0)
}

/// Draw a crisp geometric suit emblem centered at `(cx, cy)` with radius `r` (font-independent).
fn draw_suit_pip(cv: &mut HudCanvas<'_>, cx: f32, cy: f32, r: f32, suit_code: &str, col: [u8; 4]) {
    let t = (r * 0.42).max(1.2);
    match suit_code {
        "D" => {
            // Rotated diamond via stacked stepped bars
            let steps = 4i32;
            for i in -steps..=steps {
                let frac = 1.0 - (i.abs() as f32) / (steps as f32 + 0.5);
                let bw = (r * 2.0 * frac).max(1.0);
                let bh = (r * 2.0 / (steps as f32 * 2.0 + 1.0)).max(1.0);
                cv.rect(cx - bw * 0.5, cy + (i as f32) * bh - bh * 0.5, bw, bh, col);
            }
        }
        "H" => {
            // Two upper lobes overlapping smoothly into the tapered lower triangle (zero 1px gap)
            let lr = r * 0.48;
            cv.rect(cx - lr * 1.15, cy - r * 0.64, lr * 1.12, lr * 1.22, col);
            cv.rect(cx + lr * 0.03, cy - r * 0.64, lr * 1.12, lr * 1.22, col);
            for i in 0..=5 {
                let frac = 1.0 - (i as f32) / 5.5;
                let bw = (r * 2.15 * frac).max(1.2);
                let bh = (r * 0.28).max(1.0);
                cv.rect(cx - bw * 0.5, cy - r * 0.22 + (i as f32) * (bh * 0.85), bw, bh, col);
            }
        }
        "S" => {
            // Inverted heart top + stem
            for i in 0..=4 {
                let frac = (i as f32 + 0.4) / 4.6;
                let bw = (r * 1.95 * frac).max(1.2);
                let bh = (r * 0.24).max(1.0);
                cv.rect(cx - bw * 0.5, cy - r * 0.88 + (i as f32) * bh, bw, bh, col);
            }
            cv.rect(cx - r * 0.92, cy + r * 0.06, r * 0.86, r * 0.42, col);
            cv.rect(cx + r * 0.06, cy + r * 0.06, r * 0.86, r * 0.42, col);
            cv.rect(cx - t * 0.35, cy + r * 0.30, t * 0.7, r * 0.62, col);
            cv.rect(cx - r * 0.55, cy + r * 0.72, r * 1.1, (t * 0.55).max(1.0), col);
        }
        "C" => {
            // Three clover lobes + stem
            let lr = r * 0.52;
            cv.rect(cx - lr * 0.5, cy - r * 0.82, lr, lr, col);
            cv.rect(cx - r * 0.92, cy - r * 0.16, lr, lr, col);
            cv.rect(cx + r * 0.92 - lr, cy - r * 0.16, lr, lr, col);
            cv.rect(cx - t * 0.35, cy + r * 0.20, t * 0.7, r * 0.72, col);
            cv.rect(cx - r * 0.52, cy + r * 0.72, r * 1.04, (t * 0.55).max(1.0), col);
        }
        _ => {
            // Joker star cross
            cv.rect(cx - r * 0.75, cy - t * 0.35, r * 1.5, t * 0.7, col);
            cv.rect(cx - t * 0.35, cy - r * 0.75, t * 0.7, r * 1.5, col);
            cv.rect(cx - r * 0.45, cy - r * 0.45, r * 0.9, r * 0.9, col);
        }
    }
}

/// Draw one vintage Mojave playing card at `(x, y)` of size `(cw, ch)`.
#[allow(clippy::too_many_arguments)]
fn draw_playing_card(
    cv: &mut HudCanvas<'_>,
    x: f32,
    y: f32,
    cw: f32,
    ch: f32,
    s: f32,
    card: &PlayingCardUi,
    selected: bool,
) {
    let lift = if selected { 7.0 * s } else { 0.0 };
    let cy = y - lift;
    // Drop shadow
    cv.rect(x + 2.0 * s, cy + 3.0 * s, cw, ch, [4, 3, 2, 165]);
    if card.face_down {
        let edge = if selected { COL_AMBER_BRIGHT } else { COL_AMBER_DIM };
        cv.panel(x, cy, cw, ch, (1.5 * s).max(1.0), [88, 28, 22, 248], edge);
        cv.panel(
            x + 4.0 * s,
            cy + 4.0 * s,
            (cw - 8.0 * s).max(2.0),
            (ch - 8.0 * s).max(2.0),
            1.0,
            [64, 20, 16, 248],
            COL_AMBER_DIM,
        );
        draw_suit_pip(cv, x + cw * 0.5, cy + ch * 0.5, (cw * 0.20).min(ch * 0.20), "D", COL_AMBER);
        return;
    }

    let bg = if card.suit_code == "*" {
        [244, 234, 248, 252]
    } else if selected {
        [255, 246, 218, 255]
    } else {
        [238, 227, 198, 250]
    };
    let edge = if selected { COL_AMBER_BRIGHT } else { [138, 108, 62, 245] };
    let border = if selected { (2.2 * s).max(2.0) } else { (1.2 * s).max(1.0) };
    cv.panel(x, cy, cw, ch, border, bg, edge);

    let ink = if card.suit_code == "*" {
        [124, 52, 168, 255]
    } else if card.is_red {
        [194, 34, 28, 255]
    } else {
        [28, 22, 18, 255]
    };
    // Subtle inner rule for face cards
    if card.is_face {
        cv.panel(
            x + 3.0 * s,
            cy + 3.0 * s,
            (cw - 6.0 * s).max(2.0),
            (ch - 6.0 * s).max(2.0),
            1.0,
            [0, 0, 0, 0],
            [ink[0], ink[1], ink[2], 95],
        );
    }

    // Top-left rank text
    let rx = x + 4.0 * s;
    let ry = cy + 3.0 * s;
    cv.text(rx, ry, s, &card.rank, ink);

    // Center suit pip (or right-aligned small pip on compact stacked cards)
    if ch >= 46.0 * s {
        let pip_r = (cw * 0.22).min(ch * 0.19).clamp(4.0 * s, 11.0 * s);
        draw_suit_pip(cv, x + cw * 0.5, cy + ch * 0.58, pip_r, &card.suit_code, ink);
    } else {
        let pip_r = (ch * 0.24).clamp(3.0 * s, 6.5 * s);
        draw_suit_pip(cv, x + cw - pip_r - 5.0 * s, cy + ch * 0.5, pip_r, &card.suit_code, ink);
    }
}

/// Engine Stage 4: Caravan Card Game Overlay (`UiOverlay::Caravan`).
fn draw_caravan_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    st: &CaravanUiState,
) {
    cv.rect(0.0, 0.0, w, h, [6, 5, 4, 188]);
    let th = cv.text_h(s);
    let pw = (w - 20.0 * s).min(612.0 * s);
    let ph = (h - 20.0 * s).min(454.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, [16, 13, 9, 244], COL_AMBER);

    let pad = 12.0 * s;
    let inner_w = pw - pad * 2.0;

    // Header bar
    let title = match lang {
        UiLang::En => format!("CARAVAN · VS {}", st.opponent_name),
        UiLang::Zh => format!("大篷车纸牌 · 对手 {}", st.opponent_name),
    };
    let pot_info = match lang {
        UiLang::En => format!(
            "POT {} | CAPS {} | SOLD {}-{}",
            st.pot, st.player_caps, st.player_sold, st.opponent_sold
        ),
        UiLang::Zh => format!(
            "彩池 {} | 瓶盖 {} | 成交 {}:{}",
            st.pot, st.player_caps, st.player_sold, st.opponent_sold
        ),
    };
    let pot_w = cv.measure(&pot_info, s);
    let t_trunc = cv.truncate(&title, s, (inner_w - pot_w - 10.0 * s).max(100.0 * s));
    cv.text_shadow(px + pad, py + 7.0 * s, s, &t_trunc, COL_AMBER_BRIGHT, COL_SHADOW);
    cv.text_shadow(px + pw - pad - pot_w, py + 7.0 * s, s, &pot_info, COL_AMBER, COL_SHADOW);

    let sub_y = py + th + 10.0 * s;
    let opp_meta = match lang {
        UiLang::En => format!(
            "{} · Phase: {} · Deck {} / Opp {}",
            st.opponent_deck_name, st.phase_label, st.player_deck_left, st.opponent_deck_left
        ),
        UiLang::Zh => format!(
            "牌组 {} · 阶段: {} · 剩余牌库 我方{} / 对手{}",
            st.opponent_deck_name, st.phase_label, st.player_deck_left, st.opponent_deck_left
        ),
    };
    cv.text(px + pad, sub_y, s, &cv.truncate(&opp_meta, s, inner_w), COL_AMBER_DIM);

    // Subtle green-brown Mojave felt board
    let board_y = sub_y + th + 5.0 * s;
    let hand_h = 84.0 * s;
    let footer_h = th * 2.0 + 18.0 * s;
    let board_h = (py + ph - footer_h - hand_h - board_y - 6.0 * s).max(160.0 * s);
    cv.panel(px + pad, board_y, inner_w, board_h, 1.0, [20, 30, 20, 232], COL_AMBER_DIM);

    let col_gap = 8.0 * s;
    let col_w = ((inner_w - col_gap * 4.0) / 3.0).floor();
    let mid_gap = 12.0 * s;
    let half_h = ((board_h - mid_gap - 12.0 * s) * 0.5).floor();
    let opp_y = board_y + 6.0 * s;
    let ply_y = opp_y + half_h + mid_gap;

    // Divider line between opponent and player sides
    let mid_line_y = opp_y + half_h + mid_gap * 0.5;
    cv.rect(px + pad + 6.0 * s, mid_line_y, inner_w - 12.0 * s, 1.0, [255, 184, 64, 90]);

    let draw_track_box = |cv: &mut HudCanvas<'_>,
                          tx: f32,
                          ty: f32,
                          tw: f32,
                          bh: f32,
                          tr: &CaravanTrackUi,
                          is_opp: bool,
                          targeted: bool| {
        let (badge_col, badge_bg, tag) = match tr.state_flag {
            1 => (COL_GREEN_TEXT, [22, 68, 30, 235], lang.pick("SOLD", "成交")),
            2 => (COL_RED_BRIGHT, [78, 22, 18, 235], lang.pick("BUST", "爆仓")),
            3 => (COL_AMBER_BRIGHT, [72, 52, 16, 235], lang.pick("TIE", "僵持")),
            _ => (COL_AMBER, [28, 22, 14, 215], ""),
        };
        let edge = if targeted {
            COL_AMBER_BRIGHT
        } else if tr.state_flag == 1 {
            COL_GREEN
        } else if tr.state_flag == 2 {
            COL_RED
        } else {
            [110, 88, 48, 175]
        };
        let bw = if targeted { (2.2 * s).max(2.0) } else { 1.0 };
        let fill = if targeted { [40, 48, 28, 238] } else { [14, 22, 14, 212] };
        cv.panel(tx, ty, tw, bh, bw, fill, edge);

        let side_lbl = if is_opp {
            lang.pick("OPP", "敌")
        } else {
            lang.pick("YOU", "我")
        };
        let hdr = format!("{} {} [{}]", side_lbl, tr.label, tr.direction);
        cv.text(tx + 6.0 * s, ty + 3.0 * s, s, &hdr, if targeted { COL_AMBER_BRIGHT } else { COL_AMBER_DIM });

        let score_txt = if tag.is_empty() {
            format!("{}", tr.total)
        } else {
            format!("{} {}", tr.total, tag)
        };
        let sw = cv.measure(&score_txt, s) + 8.0 * s;
        cv.panel(tx + tw - sw - 4.0 * s, ty + 2.0 * s, sw, th + 2.0 * s, 1.0, badge_bg, badge_col);
        cv.text(tx + tw - sw, ty + 3.0 * s, s, &score_txt, badge_col);

        // Stacked mini cards inside track
        let cards_y = ty + th + 7.0 * s;
        let avail_h = (bh - th - 12.0 * s).max(24.0 * s);
        if tr.stacks.is_empty() {
            let empty_lbl = lang.pick("(empty)", "（空商路）");
            let ew = cv.measure(empty_lbl, s);
            cv.text(tx + (tw - ew) * 0.5, cards_y + avail_h * 0.35, s, empty_lbl, [120, 110, 80, 160]);
        } else {
            let n = tr.stacks.len();
            let card_h = (22.0 * s).min((avail_h / (n as f32 * 0.72 + 0.3)).max(15.0 * s));
            let step_y = if n > 1 {
                ((avail_h - card_h) / (n - 1) as f32).min(card_h + 2.0 * s)
            } else {
                0.0
            };
            let card_w = (tw - 14.0 * s).min(68.0 * s);
            for (si, stk) in tr.stacks.iter().enumerate() {
                let sy = cards_y + (si as f32) * step_y;
                draw_playing_card(cv, tx + 6.0 * s, sy, card_w, card_h, s, &stk.base, false);
                // Effective value + face-card modifier badges to the right of the mini card
                let mut info = String::new();
                if stk.effective_value != stk.base.rank.parse::<u32>().unwrap_or(1) && !stk.modifiers.is_empty() {
                    info.push_str(&format!("={} ", stk.effective_value));
                }
                if !stk.modifiers.is_empty() {
                    info.push_str(&stk.modifiers.join(" "));
                }
                if !info.is_empty() {
                    let ix = tx + 10.0 * s + card_w;
                    let iw = (tx + tw - ix - 4.0 * s).max(20.0 * s);
                    cv.text_shadow(ix, sy + 2.0 * s, s, &cv.truncate(&info, s, iw), COL_AMBER_BRIGHT, COL_SHADOW);
                }
            }
        }
    };

    for i in 0..3 {
        let tx = px + pad + col_gap + (i as f32) * (col_w + col_gap);
        draw_track_box(
            cv,
            tx,
            opp_y,
            col_w,
            half_h,
            &st.opponent_tracks[i],
            true,
            st.target_is_opponent && st.target_track == i && !st.is_finished,
        );
        draw_track_box(
            cv,
            tx,
            ply_y,
            col_w,
            half_h,
            &st.player_tracks[i],
            false,
            !st.target_is_opponent && st.target_track == i && !st.is_finished,
        );
    }

    // Player hand strip (up to 8 crisp cards)
    let hand_y = board_y + board_h + 10.0 * s;
    let hand_lbl = match lang {
        UiLang::En => format!("YOUR HAND ({})", st.player_hand.len()),
        UiLang::Zh => format!("你的手牌 ({})", st.player_hand.len()),
    };
    cv.text(px + pad, hand_y - 2.0 * s, s, &hand_lbl, COL_AMBER_DIM);
    let n_hand = st.player_hand.len();
    if n_hand > 0 {
        let cw = 54.0 * s;
        let ch = 64.0 * s;
        let gap = 6.0 * s;
        let total_w = (n_hand as f32) * cw + ((n_hand - 1) as f32) * gap;
        let start_x = px + pad + ((inner_w - total_w.min(inner_w)) * 0.5).max(0.0);
        let step = if total_w > inner_w && n_hand > 1 {
            (inner_w - cw) / (n_hand - 1) as f32
        } else {
            cw + gap
        };
        for (hi, card) in st.player_hand.iter().enumerate() {
            if hi != st.selected_hand {
                draw_playing_card(cv, start_x + (hi as f32) * step, hand_y + 13.0 * s, cw, ch, s, card, false);
            }
        }
        if let Some(sel) = st.player_hand.get(st.selected_hand) {
            draw_playing_card(
                cv,
                start_x + (st.selected_hand as f32) * step,
                hand_y + 13.0 * s,
                cw,
                ch,
                s,
                sel,
                !st.is_finished,
            );
        }
    }

    // Status line + controller hint footer
    let status_y = py + ph - footer_h + 2.0 * s;
    let st_col = if st.is_finished {
        if st.player_won { COL_GREEN_TEXT } else { COL_RED_BRIGHT }
    } else {
        COL_AMBER_BRIGHT
    };
    cv.panel(px + pad, status_y - 2.0 * s, inner_w, th + 5.0 * s, 1.0, [26, 18, 10, 225], COL_AMBER_DIM);
    cv.text_shadow(px + pad + 6.0 * s, status_y, s, &cv.truncate(&st.status_line, s, inner_w - 12.0 * s), st_col, COL_SHADOW);

    let foot = if st.is_finished {
        lang.pick("[A/B/ESC] Collect & Close", "[A/B/ESC] 结算并离开")
    } else {
        lang.pick(
            "[Q/E/L1/R1] Card  [D-Pad] Track/Side  [A] Play  [X] Disband/Side  [Y] Discard  [B] Forfeit",
            "[L1/R1] 选牌  [方向] 选商路/敌我  [A] 出牌  [X] 解散/切边  [Y] 弃牌  [B] 认输",
        )
    };
    cv.text_shadow(
        px + pad,
        status_y + th + 6.0 * s,
        s,
        &cv.truncate(foot, s, inner_w),
        COL_AMBER_DIM,
        COL_SHADOW,
    );
}

/// Engine Stage 4: Generic Casino Suite Overlay (`UiOverlay::Casino`).
fn draw_casino_overlay(
    cv: &mut HudCanvas<'_>,
    w: f32,
    h: f32,
    s: f32,
    lang: UiLang,
    st: &CasinoUiState,
) {
    cv.rect(0.0, 0.0, w, h, [6, 5, 4, 188]);
    let th = cv.text_h(s);
    let pw = (w - 20.0 * s).min(604.0 * s);
    let ph = (h - 20.0 * s).min(436.0 * s);
    let px = ((w - pw) * 0.5).floor();
    let py = ((h - ph) * 0.5).floor();
    cv.double_panel(px, py, pw, ph, s, [18, 12, 8, 246], COL_AMBER);

    let pad = 12.0 * s;
    let inner_w = pw - pad * 2.0;

    // Header
    let tier_tag = if st.banned {
        lang.pick("[BANNED]", "[已禁入]")
    } else if st.comp_tier > 0 {
        match lang {
            UiLang::En => match st.comp_tier {
                1 => "[VIP I]",
                2 => "[VIP II]",
                _ => "[VIP III]",
            },
            UiLang::Zh => match st.comp_tier {
                1 => "[贵宾 I]",
                2 => "[贵宾 II]",
                _ => "[贵宾 III]",
            },
        }
    } else {
        ""
    };
    let title = format!("{}  {}", st.casino_name, tier_tag);
    let bank = match lang {
        UiLang::En => format!("CHIPS {} | CAPS {} | LCK {}", st.chips, st.caps, st.luck),
        UiLang::Zh => format!("筹码 {} | 瓶盖 {} | 幸运 {}", st.chips, st.caps, st.luck),
    };
    let bank_w = cv.measure(&bank, s);
    cv.text_shadow(
        px + pad,
        py + 8.0 * s,
        s,
        &cv.truncate(&title, s, (inner_w - bank_w - 10.0 * s).max(120.0 * s)),
        if st.banned { COL_RED_BRIGHT } else { COL_AMBER_BRIGHT },
        COL_SHADOW,
    );
    cv.text_shadow(px + pw - pad - bank_w, py + 8.0 * s, s, &bank, COL_AMBER, COL_SHADOW);

    // Tab bar: Blackjack | Slots | Roulette | Cashier
    let tab_y = py + th + 14.0 * s;
    let tab_h = th + 8.0 * s;
    let tab_gap = 6.0 * s;
    let tab_w = ((inner_w - tab_gap * 3.0) * 0.25).floor();
    let tabs = [
        lang.pick("BLACKJACK", "二十一点"),
        lang.pick("SLOTS", "老虎机"),
        lang.pick("ROULETTE", "轮盘赌"),
        lang.pick("CASHIER", "收银台"),
    ];
    for (ti, lbl) in tabs.iter().enumerate() {
        let tx = px + pad + (ti as f32) * (tab_w + tab_gap);
        let active = st.active_tab as usize == ti;
        cv.panel(
            tx,
            tab_y,
            tab_w,
            tab_h,
            (1.4 * s).max(1.0),
            if active { COL_AMBER } else { [28, 20, 12, 224] },
            if active { COL_AMBER_BRIGHT } else { COL_AMBER_DIM },
        );
        let tw = cv.measure(lbl, s);
        let col = if active { COL_DARK_TEXT } else { COL_AMBER };
        cv.text((tx + (tab_w - tw) * 0.5).floor(), tab_y + 4.0 * s, s, lbl, col);
    }

    // Main game table area
    let body_y = tab_y + tab_h + 8.0 * s;
    let footer_h = th * 2.0 + 22.0 * s;
    let body_h = (py + ph - footer_h - body_y - 4.0 * s).max(180.0 * s);
    let felt = match st.active_tab {
        0 | 2 => [16, 42, 24, 236],
        1 => [32, 18, 16, 236],
        _ => [24, 18, 12, 236],
    };
    cv.panel(px + pad, body_y, inner_w, body_h, 1.2 * s, felt, COL_AMBER_DIM);

    // Subtle net-winnings progress bar along top of table
    let win_txt = match lang {
        UiLang::En => format!("NET WINNINGS: {} / {} (Ban Limit)", st.net_winnings, st.max_winnings),
        UiLang::Zh => format!("累计净赢: {} / {}（禁入上限）", st.net_winnings, st.max_winnings),
    };
    cv.text(px + pad + 10.0 * s, body_y + 6.0 * s, s, &win_txt, COL_AMBER_DIM);
    let bar_w = 180.0 * s;
    let bar_x = px + pw - pad - bar_w - 10.0 * s;
    let bar_y = body_y + 9.0 * s;
    let frac = if st.max_winnings > 0 {
        (st.net_winnings.max(0) as f32 / st.max_winnings as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    cv.panel(bar_x, bar_y, bar_w, 8.0 * s, 1.0, COL_BAR_TRACK, COL_AMBER_DIM);
    cv.rect(
        bar_x + 1.0,
        bar_y + 1.0,
        ((bar_w - 2.0) * frac).max(0.0),
        (8.0 * s - 2.0).max(1.0),
        if st.banned { COL_RED } else { COL_AMBER },
    );

    let cx = px + pad + inner_w * 0.5;
    let content_y = body_y + th + 14.0 * s;
    match st.active_tab {
        0 => {
            // Blackjack table
            let dl = match lang {
                UiLang::En => format!("DEALER: {}", st.dealer_total_label),
                UiLang::Zh => format!("庄家: {}", st.dealer_total_label),
            };
            cv.text_shadow(px + pad + 14.0 * s, content_y, s, &dl, COL_AMBER_BRIGHT, COL_SHADOW);
            let meta = match lang {
                UiLang::En => format!("PAYS {} · SHOE {}", st.blackjack_payout_label, st.shoe_remaining),
                UiLang::Zh => format!("赔率 {} · 余牌 {}", st.blackjack_payout_label, st.shoe_remaining),
            };
            let mw = cv.measure(&meta, s);
            cv.text(px + pw - pad - mw - 14.0 * s, content_y, s, &meta, COL_AMBER_DIM);

            let cw = 58.0 * s;
            let ch = 74.0 * s;
            let gap = 10.0 * s;
            let d_y = content_y + th + 6.0 * s;
            let draw_row = |cv: &mut HudCanvas<'_>, cards: &[PlayingCardUi], ry: f32| {
                let n = cards.len();
                if n == 0 {
                    for k in 0..2 {
                        let kx = cx - cw - gap * 0.5 + (k as f32) * (cw + gap);
                        cv.panel(kx, ry, cw, ch, 1.0, [10, 26, 16, 160], [180, 130, 50, 90]);
                    }
                    return;
                }
                let tot = (n as f32) * cw + ((n - 1) as f32) * gap;
                let sx = cx - tot * 0.5;
                for (i, c) in cards.iter().enumerate() {
                    draw_playing_card(cv, sx + (i as f32) * (cw + gap), ry, cw, ch, s, c, false);
                }
            };
            draw_row(cv, &st.dealer_cards, d_y);

            let p_lbl_y = d_y + ch + 14.0 * s;
            let pl = match lang {
                UiLang::En => format!("PLAYER: {}", st.player_total_label),
                UiLang::Zh => format!("玩家: {}", st.player_total_label),
            };
            cv.text_shadow(px + pad + 14.0 * s, p_lbl_y, s, &pl, COL_AMBER_BRIGHT, COL_SHADOW);
            draw_row(cv, &st.player_cards, p_lbl_y + th + 6.0 * s);

            // Bet badge & action buttons at bottom of table
            let btn_y = body_y + body_h - th - 16.0 * s;
            let bet_str = match lang {
                UiLang::En => format!("BET: {} ({}-{})", st.bet, st.min_bet, st.max_bet),
                UiLang::Zh => format!("下注: {}（{}-{}）", st.bet, st.min_bet, st.max_bet),
            };
            cv.panel(px + pad + 12.0 * s, btn_y - 3.0 * s, 168.0 * s, th + 8.0 * s, 1.0, [24, 18, 10, 232], COL_AMBER);
            cv.text_shadow(px + pad + 20.0 * s, btn_y + 1.0 * s, s, &bet_str, COL_AMBER_BRIGHT, COL_SHADOW);

            let actions: Vec<(&str, bool)> = if st.bj_in_round {
                vec![
                    (lang.pick("[A] HIT", "[A] 要牌"), true),
                    (lang.pick("[X] STAND", "[X] 停牌"), true),
                    (lang.pick("[Y] DOUBLE", "[Y] 加倍"), st.bj_can_double),
                ]
            } else {
                vec![
                    (lang.pick("[A] DEAL", "[A] 发牌"), !st.banned),
                    (lang.pick("[+/-] BET", "[左右] 调注"), true),
                ]
            };
            let mut ax = px + pw - pad - 12.0 * s;
            for (lbl, enabled) in actions.into_iter().rev() {
                let bw = cv.measure(lbl, s) + 18.0 * s;
                ax -= bw;
                let fill = if enabled { [56, 38, 14, 238] } else { [24, 20, 16, 180] };
                let edge = if enabled { COL_AMBER_BRIGHT } else { COL_AMBER_DIM };
                cv.panel(ax, btn_y - 3.0 * s, bw, th + 8.0 * s, 1.2 * s, fill, edge);
                cv.text_shadow(ax + 9.0 * s, btn_y + 1.0 * s, s, lbl, if enabled { COL_AMBER_BRIGHT } else { COL_AMBER_DIM }, COL_SHADOW);
                ax -= 8.0 * s;
            }
        }
        1 => {
            // Slots machine
            let rw = 112.0 * s;
            let rh = 116.0 * s;
            let gap = 14.0 * s;
            let sx = px + pad + 22.0 * s;
            let ry = content_y + 24.0 * s;
            for i in 0..3 {
                let rx = sx + (i as f32) * (rw + gap);
                cv.panel(rx, ry, rw, rh, 2.0 * s, [242, 232, 204, 250], COL_AMBER_BRIGHT);
                let col = match st.slot_reel_ids[i] {
                    0 => [200, 32, 32, 255],
                    1 => [216, 118, 22, 255],
                    2 => [124, 48, 168, 255],
                    3 => [186, 140, 18, 255],
                    4 => [62, 62, 62, 255],
                    5 => [30, 96, 188, 255],
                    _ => [198, 24, 24, 255],
                };
                draw_suit_pip(
                    cv,
                    rx + rw * 0.5,
                    ry + rh * 0.38,
                    18.0 * s,
                    if st.slot_reel_ids[i] == 6 { "*" } else if st.slot_reel_ids[i] == 0 { "H" } else { "D" },
                    col,
                );
                let lbl = &st.slot_reels[i];
                let lw = cv.measure(lbl, s);
                cv.text((rx + (rw - lw) * 0.5).floor(), ry + rh * 0.72, s, lbl, col);
            }
            // Payout sidebar
            let px_side = sx + 3.0 * (rw + gap) + 8.0 * s;
            let pay_lines = [
                lang.pick("PAYOUTS", "赔率表"),
                lang.pick("3x 777   : 50x", "三七星  : 50x"),
                lang.pick("3x V-BOY : 25x", "三小子  : 25x"),
                lang.pick("3x BAR   : 15x", "三金条  : 15x"),
                lang.pick("3x BELL  : 10x", "三铃铛  : 10x"),
                lang.pick("3x GRAPE :  6x", "三葡萄  :  6x"),
                lang.pick("3x ORNG  :  4x", "三柑橘  :  4x"),
                lang.pick("3x CHRY  :  3x", "三樱桃  :  3x"),
                lang.pick("2x CHRY  :  2x", "二樱桃  :  2x"),
            ];
            for (li, line) in pay_lines.iter().enumerate() {
                cv.text(
                    px_side,
                    content_y + 12.0 * s + (li as f32) * (th + 4.0 * s),
                    s,
                    line,
                    if li == 0 { COL_AMBER_BRIGHT } else { COL_AMBER },
                );
            }
            let bet_bar = match lang {
                UiLang::En => format!("BET: {}   |   [A] PULL LEVER / SPIN", st.bet),
                UiLang::Zh => format!("下注: {}   |   [A] 拉杆旋转", st.bet),
            };
            let bw = cv.measure(&bet_bar, s);
            cv.text_shadow(cx - bw * 0.5, body_y + body_h - th - 16.0 * s, s, &bet_bar, COL_AMBER_BRIGHT, COL_SHADOW);
        }
        2 => {
            // Roulette wheel & bet grid
            let p_str = match st.roulette_last_pocket {
                Some(37) => "00".to_string(),
                Some(n) => n.to_string(),
                None => "--".to_string(),
            };
            let wcx = px + pad + 92.0 * s;
            let wcy = content_y + 100.0 * s;
            let pcol = match st.roulette_last_pocket {
                Some(0) | Some(37) | None => [32, 148, 64, 245],
                Some(n) if matches!(n, 1|3|5|7|9|12|14|16|18|19|21|23|25|27|30|32|34|36) => [194, 34, 28, 245],
                _ => [24, 24, 28, 245],
            };
            cv.circle_ring(wcx, wcy, 62.0 * s, 4.0 * s, 28, COL_AMBER);
            cv.circle_ring(wcx, wcy, 44.0 * s, 2.0 * s, 24, COL_AMBER_DIM);
            cv.panel(wcx - 26.0 * s, wcy - 18.0 * s, 52.0 * s, 36.0 * s, 2.0 * s, pcol, COL_AMBER_BRIGHT);
            let ptw = cv.measure(&p_str, s);
            cv.text_shadow(wcx - ptw * 0.5, wcy - th * 0.5, s, &p_str, [255, 250, 238, 255], COL_SHADOW);
            let wlbl = lang.pick("LAST RESULT", "上轮开奖");
            cv.text(wcx - cv.measure(wlbl, s) * 0.5, wcy + 70.0 * s, s, wlbl, COL_AMBER_DIM);

            // Bet grid (3 columns × 4 rows)
            let gx = px + pad + 188.0 * s;
            let gw = ((inner_w - 208.0 * s) / 3.0).floor();
            let gh = th + 16.0 * s;
            for (bi, (lbl, sel)) in st.roulette_bets.iter().enumerate() {
                let col_i = bi % 3;
                let row_i = bi / 3;
                let bx = gx + (col_i as f32) * (gw + 4.0 * s);
                let by = content_y + 20.0 * s + (row_i as f32) * (gh + 6.0 * s);
                cv.panel(
                    bx,
                    by,
                    gw,
                    gh,
                    if *sel { 2.0 * s } else { 1.0 },
                    if *sel { COL_AMBER } else { [20, 32, 22, 224] },
                    if *sel { COL_AMBER_BRIGHT } else { COL_AMBER_DIM },
                );
                let lt = cv.truncate(lbl, s, gw - 8.0 * s);
                let ltw = cv.measure(&lt, s);
                cv.text((bx + (gw - ltw) * 0.5).floor(), by + 8.0 * s, s, &lt, if *sel { COL_DARK_TEXT } else { COL_AMBER });
            }
            let bet_bar = match lang {
                UiLang::En => format!("BET: {}   |   [A] SPIN WHEEL", st.bet),
                UiLang::Zh => format!("下注: {}   |   [A] 转动轮盘", st.bet),
            };
            cv.text_shadow(gx, body_y + body_h - th - 16.0 * s, s, &bet_bar, COL_AMBER_BRIGHT, COL_SHADOW);
        }
        _ => {
            // Cashier
            let opts = [
                lang.pick("BUY  100 CHIPS  (100 Caps)", "买入  100 筹码（100 瓶盖）"),
                lang.pick("BUY  500 CHIPS  (500 Caps)", "买入  500 筹码（500 瓶盖）"),
                lang.pick("BUY  2000 CHIPS (2000 Caps)", "买入 2000 筹码（2000 瓶盖）"),
                lang.pick("CASH OUT  100 CHIPS", "兑现  100 筹码"),
                lang.pick("CASH OUT  ALL CHIPS", "兑现 全部筹码"),
            ];
            let bw = 340.0 * s;
            let bh = th + 12.0 * s;
            let bx = cx - bw * 0.5;
            for (oi, lbl) in opts.iter().enumerate() {
                let by = content_y + 24.0 * s + (oi as f32) * (bh + 8.0 * s);
                let sel = st.cashier_selected == oi;
                cv.panel(
                    bx,
                    by,
                    bw,
                    bh,
                    if sel { 2.0 * s } else { 1.0 },
                    if sel { COL_AMBER } else { [28, 22, 14, 226] },
                    if sel { COL_AMBER_BRIGHT } else { COL_AMBER_DIM },
                );
                let ltw = cv.measure(lbl, s);
                cv.text((bx + (bw - ltw) * 0.5).floor(), by + 6.0 * s, s, lbl, if sel { COL_DARK_TEXT } else { COL_AMBER });
            }
        }
    }

    // Optional Comp/Ban banner overlay line
    if let Some(ref banner) = st.comp_banner {
        let bw = (inner_w - 40.0 * s).min(520.0 * s);
        let bx = cx - bw * 0.5;
        let by = body_y + body_h - th * 2.0 - 24.0 * s;
        cv.panel(bx, by, bw, th + 8.0 * s, 1.5 * s, if st.banned { [84, 18, 16, 245] } else { [48, 38, 12, 245] }, COL_AMBER_BRIGHT);
        let bt = cv.truncate(banner, s, bw - 12.0 * s);
        cv.text_shadow(cx - cv.measure(&bt, s) * 0.5, by + 4.0 * s, s, &bt, COL_AMBER_BRIGHT, COL_SHADOW);
    }

    // Status + footer
    let status_y = py + ph - footer_h + 4.0 * s;
    cv.panel(px + pad, status_y - 2.0 * s, inner_w, th + 6.0 * s, 1.0, [26, 18, 10, 228], COL_AMBER_DIM);
    cv.text_shadow(px + pad + 8.0 * s, status_y + 1.0 * s, s, &cv.truncate(&st.status_line, s, inner_w - 16.0 * s), COL_AMBER_BRIGHT, COL_SHADOW);
    let foot = lang.pick(
        "[L1/R1] Switch Game  [D-Pad] Bet/Select  [A] Confirm  [X] Stand  [Y] Double  [B] Exit",
        "[L1/R1] 切换项目  [方向] 调注/选择  [A] 确认  [X] 停牌  [Y] 加倍  [B] 离开",
    );
    cv.text_shadow(px + pad, status_y + th + 8.0 * s, s, &cv.truncate(foot, s, inner_w), COL_AMBER_DIM, COL_SHADOW);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::build_bitmap_atlas_rgba;

    #[test]
    fn font_atlas_has_expected_size_and_solid_white_cell() {
        let rgba = build_bitmap_atlas_rgba();
        assert_eq!(rgba.len(), 128 * 48 * 4);
        let o = (44 * 128 + 124) * 4;
        assert_eq!(&rgba[o..o + 4], &[255, 255, 255, 255]);
        assert_eq!(&rgba[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn pause_menu_navigation_wraps_and_toggles_controls() {
        let mut pm = PauseMenuState::default();
        assert_eq!(pm.current_action(), PauseAction::Resume);
        pm.move_selection(-1);
        assert_eq!(pm.current_action(), PauseAction::Quit);
        pm.move_selection(1);
        assert_eq!(pm.current_action(), PauseAction::Resume);
        pm.move_selection(5);
        assert_eq!(pm.current_action(), PauseAction::Controls);
        pm.show_controls = !pm.show_controls;
        assert!(pm.show_controls);

        // When --cheats is enabled, PauseAction::Cheats appears at the bottom.
        let mut pm_ch = PauseMenuState::with_cheats(true);
        pm_ch.move_selection(-1);
        assert_eq!(pm_ch.current_action(), PauseAction::Cheats);
    }

    #[test]
    fn frontend_overlays_emit_valid_single_draw_call_triangles() {
        let mut font = FontAtlas::bitmap_only();

        // MainMenu navigation & geometry
        let mut mm = MainMenuUiState {
            items: vec![
                MainMenuAction::Continue,
                MainMenuAction::NewGame,
                MainMenuAction::LoadGame,
                MainMenuAction::Settings,
                MainMenuAction::Quit,
            ],
            selected: 0,
            latest_save: Some(SaveSlotUiRow {
                slot_label: "AUTOSAVE".into(),
                occupied: true,
                writable: false,
                courier_name: "Courier Six".into(),
                traits: vec![0, 1],
                location_name: "Goodsprings".into(),
                quest_title: "Back in the Saddle".into(),
                level: 2,
                hp: 110.0,
                max_hp: 120.0,
                caps: 145,
                play_time_str: "00:15:30".into(),
                timestamp_str: "2026-12-17 10:00".into(),
            }),
            status_line: String::new(),
        };
        assert_eq!(mm.current_action(), MainMenuAction::Continue);
        mm.move_selection(-1);
        assert_eq!(mm.current_action(), MainMenuAction::Quit);
        mm.move_selection(1);
        assert_eq!(mm.current_action(), MainMenuAction::Continue);

        let mut cv = HudCanvas::new(&mut font);
        draw_main_menu_overlay(&mut cv, 640.0, 480.0, 1.0, UiLang::En, &mm);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_intro_cinematic_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &IntroCinematicUiState {
                slide_idx: 0,
                slide_count: 5,
                title: "War... War never changes.".into(),
                body: "In 2077, nuclear fire erased the old world.".into(),
                slide_progress: 0.35,
                fade_alpha: 0.0,
                is_video_mode: false,
                interruptible: true,
                title_label: String::new(),
                skip_label_override: None,
                subtitle: None,
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_loading_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &LoadingUiState {
                destination: "LOADING: GOODSPRINGS".into(),
                tip: "Press [R1] to enter V.A.T.S.".into(),
                lore_tag: "WASTELAND TIP".into(),
                progress: 0.65,
                spinner_phase: 1.2,
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_saveload_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &SaveLoadUiState {
                mode: SaveLoadMode::Load,
                slots: vec![mm.latest_save.clone().unwrap()],
                selected: 0,
                confirm_delete: false,
                status_line: String::new(),
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_settings_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &SettingsUiState {
                selected: 1,
                master_volume: 90,
                music_volume: 70,
                sfx_volume: 100,
                voice_volume: 100,
                radio_volume: 80,
                look_sensitivity: 1.25,
                render_scale: 0.85,
                hardcore_mode: true,
                show_controls: false,
                status_line: String::new(),
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_death_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &DeathUiState {
                selected: 0,
                has_any_save: true,
                latest_save_hint: Some("Goodsprings".into()),
                location: "Goodsprings Source".into(),
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);
    }

    #[test]
    fn compass_bar_renders_vertices_with_waypoint_and_hostiles() {
        let mut font = FontAtlas::bitmap_only();
        let mut cv = HudCanvas::new(&mut font);
        let compass = CompassState {
            player_yaw_deg: 45.0,
            waypoint_rel_deg: Some(15.0),
            waypoint_is_door: false,
            hostile_rel_degs: vec![-30.0, 120.0],
        };
        draw_compass_bar(&mut cv, 18.0, 430.0, 190.0, 1.0, UiLang::En, &compass);
        assert!(!cv.verts.is_empty());
        assert_eq!(cv.verts.len() % 6, 0);
    }

    #[test]
    fn phase_b_terminal_craft_and_stealth_overlays_emit_single_draw_call_triangles() {
        let mut font = FontAtlas::bitmap_only();

        let mut cv = HudCanvas::new(&mut font);
        draw_terminal_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &TerminalUiState {
                terminal_name: "Schoolhouse Terminal".into(),
                difficulty_label: "Easy".into(),
                player_science: 30,
                required_science: 25,
                attempts_left: 3,
                max_attempts: 4,
                words: vec!["VAULT".into(), "LASER".into(), "GHOST".into(), "POWER".into()],
                tried: vec![true, false, false, false],
                selected: 1,
                history: vec![("VAULT".into(), 2, 5)],
                unlocked: false,
                locked_out: false,
                header_desc: "SoftLock Solutions".into(),
                entries: vec!["Disengage Lock".into()],
                selected_entry: 0,
                active_entry_body: None,
                safe_unlocked: false,
                status_line: "Entry denied. Likeness=2/5".into(),
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_craft_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::En,
            &CraftUiState {
                station_title: "CAMPFIRE CRAFTING".into(),
                survival_skill: 25,
                recipes: vec![CraftRecipeRow {
                    name: "Healing Powder".into(),
                    effect: "Restores 36 HP".into(),
                    req_skill_label: "No Skill Required".into(),
                    skill_met: true,
                    craftable: true,
                    ingredients: vec![
                        CraftIngredientRow { name: "Broc Flower".into(), have: 1, need: 1 },
                        CraftIngredientRow { name: "Xander Root".into(), have: 1, need: 1 },
                    ],
                }],
                selected: 0,
                status_line: String::new(),
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        let hud_state = HudState {
            stealth: Some(StealthHudState::Hidden),
            ambient_subtitle: Some(("Joe Cobb".into(), "Hand over Ringo and nobody gets hurt!".into())),
            corner_notifications: vec!["Pip-Boy 3000 Added".into()],
            reputation_banner: Some(ReputationBannerUi {
                faction_name: "古德斯普林斯".into(),
                delta_label: "声望提升！".into(),
                standing_title: "受崇拜".into(),
                is_positive: true,
                alpha: 1.0,
            }),
            ..Default::default()
        };
        draw_ingame_hud(&mut cv, 640.0, 480.0, 1.0, &hud_state, 20.0);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_messagebox_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::Zh,
            &MessageBoxUiState {
                title: "哔哔小子 3000 已装备".into(),
                body: "米切尔医生将你的随身装备归还给了你。按 [B] 打开哔哔小子，按 [L1/R1] 切换状态、物品与任务。".into(),
                buttons: vec!["确定".into()],
                selected: 0,
                icon_path: None,
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 6 == 0);
    }

    #[test]
    fn pr14_local_map_sleep_wait_and_steal_prompt_render_single_draw_call() {
        let mut font = FontAtlas::bitmap_only();

        let mut cv = HudCanvas::new(&mut font);
        let map = PipBoyLocalMapUi {
            location_name: "米切尔医生的家".into(),
            is_interior: true,
            clock_text: "10:00".into(),
            nav_tris: vec![
                [[0.0, 0.0], [300.0, 0.0], [300.0, 300.0]],
                [[0.0, 0.0], [300.0, 300.0], [0.0, 300.0]],
            ],
            border_edges: vec![
                [0.0, 0.0, 300.0, 0.0],
                [300.0, 0.0, 300.0, 300.0],
                [300.0, 300.0, 0.0, 300.0],
                [0.0, 300.0, 0.0, 0.0],
            ],
            buildings: vec![[50.0, 50.0, 120.0, 120.0]],
            doors: vec![PipBoyLocalMapDoorUi {
                x: 150.0,
                y: 10.0,
                label: "清泉镇".into(),
            }],
            npcs: vec![PipBoyLocalMapNpcUi {
                x: 160.0,
                y: 180.0,
                name: "Doc Mitchell".into(),
                kind: LocalMapNpcKindUi::Friendly,
            }],
            beds: vec![[220.0, 220.0]],
            player_xy: [140.0, 150.0],
            player_yaw_deg: 45.0,
            quest_xy: Some([150.0, 10.0]),
            bounds: [-30.0, -30.0, 330.0, 330.0],
            zoom: 1.0,
            pan: [0.0, 0.0],
        };
        let pb = PipBoyUiState {
            tab: PipBoyTab::Map,
            courier_name: "Courier Six".into(),
            traits: Vec::new(),
            hp: 120.0,
            max_hp: 120.0,
            ap: 85.0,
            max_ap: 85.0,
            level: 1,
            xp: 0,
            xp_next: 200,
            caps: 50,
            dt: 2.0,
            weight: 12.0,
            max_weight: 200.0,
            special: [5; 7],
            skills: [20; 13],
            tag_skills: [false; 13],
            perks: Vec::new(),
            pending_level_up: false,
            item_category_idx: 0,
            items: Vec::new(),
            item_selected: 0,
            quests: Vec::new(),
            data_actions: Vec::new(),
            data_selected: 0,
            reputations: Vec::new(),
            radio_station: 1,
            radio_track: None,
            local_map: Some(map),
            map_mode: PipBoyMapMode::Local,
            world_map: None,
            rads: 265.0,
            rad_stage_label: "轻微辐射病 (-1 耐力)".into(),
            limb_conditions: [100.0, 88.0, 100.0, 72.0, 0.0, 100.0],
            active_effects: vec![("猛犸之力 +2 力量".into(), 180.0)],
            esm_perk_names: vec!["坚韧 (Toughness)".into()],
            is_hardcore: true,
            dehydration_h2o: 245.0,
            starvation_fod: 210.0,
            sleep_deprivation_slp: 110.0,
            disguise_label: Some(("伪装: 火药帮".into(), false)),
        };
        draw_pipboy_overlay(&mut cv, 640.0, 480.0, 1.0, UiLang::Zh, &pb);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        let mut cv = HudCanvas::new(&mut font);
        draw_sleep_wait_overlay(
            &mut cv,
            640.0,
            480.0,
            1.0,
            UiLang::Zh,
            &SleepWaitUiState {
                is_sleep: true,
                title: "睡觉 · 床".into(),
                location: "维克多的小屋".into(),
                hours: 12,
                current_clock: "10:00".into(),
                target_clock: "22:00".into(),
                target_period: "夜晚".into(),
            },
        );
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        let mut cv = HudCanvas::new(&mut font);
        let steal_hud = HudState {
            lang: UiLang::Zh,
            target: CrosshairTarget::Steal,
            prompt: Some("[A/E] 偷窃 消音 .22 手枪".into()),
            ..Default::default()
        };
        draw_ingame_hud(&mut cv, 640.0, 480.0, 1.0, &steal_hud, 20.0);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        // Route A Phase 4: Verify Mojave World Map + Companion Wheel + 2-Pane Transfer at 640×480 ZH
        let mut cv = HudCanvas::new(&mut font);
        let mut pb_world = pb;
        pb_world.map_mode = PipBoyMapMode::World;
        pb_world.world_map = Some(PipBoyWorldMapUi {
            bounds_min: [-115_000.0, -125_000.0],
            bounds_max: [110_000.0, 150_000.0],
            player_xy: [-70_992.0, 2_560.0],
            player_yaw_deg: 135.0,
            markers: vec![
                WorldMapMarkerUi {
                    form_id: 0x000C_DF51,
                    name: "好泉镇".into(),
                    category_label: "营地".into(),
                    marker_type: 3,
                    world_xy: [-70_992.0, 2_560.0],
                    grid: (-18, 0),
                    discovered: true,
                    can_travel: true,
                    is_quest_target: false,
                    distance_meters: 12.0,
                },
                WorldMapMarkerUi {
                    form_id: 0x000C_DF46,
                    name: "普里姆".into(),
                    category_label: "城镇".into(),
                    marker_type: 1,
                    world_xy: [-56_752.0, -52_992.0],
                    grid: (-14, -13),
                    discovered: true,
                    can_travel: true,
                    is_quest_target: true,
                    distance_meters: 810.0,
                },
            ],
            selected: 1,
            total_world_markers: 212,
            discovered_count: 5,
            quest_target_xy: Some([-56_752.0, -52_992.0]),
            fast_travel_block_msg: None,
            highway_polyline: vec![[-70_992.0, 2_560.0], [-56_752.0, -52_992.0], [22_205.0, -32_624.0]],
            clock_text: "10:30".into(),
        });
        draw_pipboy_overlay(&mut cv, 640.0, 480.0, 1.0, UiLang::Zh, &pb_world);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        let mut cv = HudCanvas::new(&mut font);
        let wheel = CompanionWheelUiState {
            companion_name: "ED-E".into(),
            is_non_humanoid: true,
            hp: 220.0,
            max_hp: 220.0,
            stance_wait: false,
            prefer_melee: false,
            aggressive: true,
            follow_close: false,
            is_unconscious: false,
            equipped_weapon_name: "电弧激光发射器".into(),
            stimpak_count: 4,
            slot_labels: [
                "原地等待".into(),
                "使用近战".into(),
                "被动防守".into(),
                "贴身跟随".into(),
                "交换装备".into(),
                "使用治疗针".into(),
                "对话".into(),
                "解散同伴".into(),
            ],
            selected_slot: 0,
            status_line: String::new(),
        };
        draw_companion_wheel_overlay(&mut cv, 640.0, 480.0, 1.0, UiLang::Zh, &wheel);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        let mut cv = HudCanvas::new(&mut font);
        let xfer = CompanionTransferUiState {
            companion_name: "ED-E".into(),
            player_items: vec![CompanionTransferItemRow {
                form_id: 1,
                name: "9毫米手枪".into(),
                count: 1,
                condition: Some(95.0),
                equipped: false,
                weight: 1.5,
                value: 100,
            }],
            companion_items: Vec::new(),
            active_pane: 0,
            player_selected: 0,
            companion_selected: 0,
            status_line: String::new(),
        };
        draw_companion_transfer_overlay(&mut cv, 640.0, 480.0, 1.0, UiLang::Zh, &xfer);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);
    }

    #[test]
    fn stage1_pickpocket_and_stealth_detected_hud_render_cleanly() {
        let mut font = FontAtlas::bitmap_only();
        let mut cv = HudCanvas::new(&mut font);
        let state = HudState {
            lang: UiLang::Zh,
            stealth: Some(StealthHudState::Detected),
            target: CrosshairTarget::Steal,
            prompt: Some("[A] 扒窃 切特".into()),
            ..HudState::default()
        };
        draw_ingame_hud(&mut cv, 640.0, 480.0, 1.0, &state, 20.0);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        let pp = PickpocketUiState {
            target_name: "切特".into(),
            is_plant_mode: false,
            sneak_skill: 65,
            target_perception: 5,
            stealth: StealthHudState::Hidden,
            steal_count: 2,
            plant_count: 1,
            items: vec![
                PickpocketRowUi {
                    name: "瓶盖".into(),
                    count: 35,
                    weight: 0.0,
                    value: 1,
                    chance_pct: 82,
                    is_live_explosive: false,
                },
                PickpocketRowUi {
                    name: "炸药".into(),
                    count: 1,
                    weight: 0.5,
                    value: 30,
                    chance_pct: 74,
                    is_live_explosive: true,
                },
            ],
            selected: 0,
            status_line: "已窃取 治疗针 (+10 XP)".into(),
        };
        let mut cv_zh = HudCanvas::new(&mut font);
        draw_pickpocket_overlay(&mut cv_zh, 640.0, 480.0, 1.0, UiLang::Zh, &pp);
        assert!(!cv_zh.verts.is_empty() && cv_zh.verts.len() % 3 == 0);

        let mut pp_plant = pp.clone();
        pp_plant.is_plant_mode = true;
        let mut cv_en = HudCanvas::new(&mut font);
        draw_pickpocket_overlay(&mut cv_en, 640.0, 480.0, 1.0, UiLang::En, &pp_plant);
        assert!(!cv_en.verts.is_empty() && cv_en.verts.len() % 3 == 0);
    }

    #[test]
    fn stage2_weapon_mod_overlay_and_hardcore_ammo_disguise_hud_render() {
        let mut font = FontAtlas::bitmap_only();
        let wm = WeaponModUiState {
            weapon_name: "害兽步枪".into(),
            condition_pct: 94.0,
            installed_count: 1,
            total_slots: 3,
            slots: vec![
                WeaponModSlotUi {
                    slot_num: 1,
                    imod_name: "Varmint Rifle Extended Mags".into(),
                    desc: "Increases ammunition capacity (+3).".into(),
                    effect_summary: "弹匣容量 +3".into(),
                    installed: true,
                    owned_count: 0,
                },
                WeaponModSlotUi {
                    slot_num: 2,
                    imod_name: "Varmint Rifle Night Scope".into(),
                    desc: "Adds long-range night scope.".into(),
                    effect_summary: "瞄准镜缩放 (15° FOV)".into(),
                    installed: false,
                    owned_count: 0,
                },
                WeaponModSlotUi {
                    slot_num: 3,
                    imod_name: "Varmint Rifle Silencer".into(),
                    desc: "Silences the weapon.".into(),
                    effect_summary: "消音 (大幅降低潜行枪声)".into(),
                    installed: false,
                    owned_count: 1,
                },
            ],
            selected: 2,
            cur_damage: 18.0,
            cur_clip: 8,
            cur_spread: 0.80,
            cur_fire_rate: 1.0,
            cur_weight: 5.5,
            cur_max_cond: 200.0,
            cur_silenced: false,
            cur_scoped: false,
            preview_damage: Some(18.0),
            preview_clip: Some(8),
            preview_spread: Some(0.80),
            preview_fire_rate: Some(1.0),
            preview_weight: Some(5.5),
            preview_max_cond: Some(200.0),
            preview_silenced: Some(true),
            preview_scoped: Some(false),
            status_line: "已准备安装消音器".into(),
        };
        let mut cv = HudCanvas::new(&mut font);
        draw_weapon_mod_overlay(&mut cv, 640.0, 480.0, 1.0, UiLang::Zh, &wm);
        assert!(!cv.verts.is_empty() && cv.verts.len() % 3 == 0);

        let mut cv_hud = HudCanvas::new(&mut font);
        let hud = HudState {
            lang: UiLang::Zh,
            weapon_name: "害兽步枪".into(),
            ammo_clip: Some(8),
            ammo_reserve: Some(40),
            ammo_label: Some("5.56mm AP".into()),
            weapon_silenced: true,
            hardcore_badge: Some(("硬核  H2O 260 · FOD 215 · SLP 120".into(), 1)),
            disguise_badge: Some(("伪装: 火药帮".into(), false)),
            ..HudState::default()
        };
        draw_ingame_hud(&mut cv_hud, 640.0, 480.0, 1.0, &hud, 20.0);
        assert!(!cv_hud.verts.is_empty() && cv_hud.verts.len() % 3 == 0);
    }

    #[test]
    fn stage4_caravan_and_casino_overlays_emit_valid_geometry() {
        let mut font = FontAtlas::bitmap_only();
        let card = PlayingCardUi {
            rank: "10".into(),
            suit_code: "S".into(),
            is_red: false,
            is_face: false,
            face_down: false,
        };
        let cvn = CaravanUiState {
            opponent_name: "林戈".into(),
            wager: 50,
            pot: 100,
            player_caps: 450,
            player_sold: 1,
            opponent_sold: 0,
            phase_label: "对局中".into(),
            player_hand: vec![card.clone()],
            status_line: "测试状态".into(),
            ..CaravanUiState::default()
        };
        let mut c1 = HudCanvas::new(&mut font);
        draw_caravan_overlay(&mut c1, 640.0, 480.0, 1.0, UiLang::Zh, &cvn);
        assert!(!c1.verts.is_empty() && c1.verts.len() % 3 == 0);

        for tab in 0..4u8 {
            let csn = CasinoUiState {
                casino_name: "顶峰娱乐场".into(),
                active_tab: tab,
                chips: 500,
                caps: 1200,
                max_winnings: 10_000,
                bet: 50,
                luck: 7,
                blackjack_payout_label: "3:2".into(),
                dealer_cards: vec![card.clone()],
                dealer_total_label: "10 + ?".into(),
                player_cards: vec![card.clone()],
                player_total_label: "20".into(),
                slot_reels: ["777".into(), "小子".into(), "777".into()],
                roulette_last_pocket: Some(17),
                roulette_bets: vec![("红 (1:1)".into(), true), ("黑 (1:1)".into(), false)],
                status_line: "准备就绪".into(),
                ..CasinoUiState::default()
            };
            let mut c2 = HudCanvas::new(&mut font);
            draw_casino_overlay(&mut c2, 640.0, 480.0, 1.0, UiLang::Zh, &csn);
            assert!(!c2.verts.is_empty() && c2.verts.len() % 3 == 0, "tab {tab}");
        }
    }
}
