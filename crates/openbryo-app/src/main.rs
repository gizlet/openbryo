mod authentic_polish_test;
pub mod autoplay;
mod autosave;
mod ch1_complete_test;
mod engine_b1_test;
mod engine_b2_test;
mod engine_b3_test;
mod engine_stage1_test;
mod engine_stage2_test;
mod engine_stage3_test;
mod engine_stage4_test;
mod frame_meter;
mod frontend;
mod frontend_test;
mod legacy_pack_test;
mod living_world_test;
mod m4_test;
mod m5_test;
mod m7_test;
mod m7b_test;
mod m8a_test;
mod m8b_test;
mod m9_1_test;
mod m9a_test;
mod m9b_test;
mod m10a_test;
mod m10b_test;
mod m11_test;
mod media_audio;
mod pack_cli;
mod phase_a_test;
mod phase_b_test;
mod playthrough_test;
mod pr15_authentic_test;
mod route_a_phase1_test;
mod route_a_phase2_test;
mod route_a_phase3_test;
mod route_a_phase4_test;
mod screenshot_stage;
mod script_director_test;
mod test_drivers;

use std::collections::HashSet;
use std::env;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::{
    discover_plugins_txt, EsmIndex, FurnitureKind, EFSH_FLAG_NO_MEMBRANE, IMPACT_MAT_GLASS,
    IMPACT_MAT_ORGANIC, IMPACT_MAT_STONE,
};
use openbryo_formats::lip::{parse_fnv_lip, periodic_eye_blink, LipPose, LipTrack};
use openbryo_formats::lod::{load_lod_tile_from_vfs, WorldLodCatalog};
use openbryo_formats::math::{Aabb, Frustum, Vec3};
use openbryo_formats::nif::parse_nif;
use openbryo_formats::Result as FormatResult;
use openbryo_gfx::audio::{
    compute_spatial_gains, AudioBus, AudioEngine,
    RadioStation, OUTPUT_SAMPLE_RATE,
};
use openbryo_gfx::font::{FontAtlas, FontConfig};
use openbryo_gfx::gfx::{BackendPreference, GfxDevice};
use openbryo_gfx::hud::{
    BarterRow, BarterUiState, CaravanStackUi, CaravanTrackUi, CaravanUiState, CasinoUiState,
    CharGenTraitRow, CharGenUiState, CheatsUiState, CompanionTransferItemRow,
    CompanionTransferUiState, CompanionWheelUiState, CompassState, CraftIngredientRow,
    CraftRecipeRow, CraftUiState, CrosshairTarget, DeathAction, DialogueUiState, EndingAction,
    EnemyBarState,
    HitMarkerState, HudState, LevelUpPerkRow, LevelUpUiState, LoadingUiState, LocalMapNpcKindUi, LockpickUiState,
    LootItemRow, LootUiState, MainMenuAction, MessageBoxUiState, NpcRepairRowUi, NpcRepairUiState,
    PauseAction, PauseMenuState,
    PauseUiState, PickpocketRowUi, PickpocketUiState, PipBoyChallengeRow, PipBoyItemRow,
    PipBoyLocalMapDoorUi, PipBoyLocalMapNpcUi, PipBoyLocalMapUi, PipBoyNoteRow, PipBoyPerkRow,
    PipBoyRadioRow, PlayingCardUi,
    PipBoyMapMode, PipBoyQuestRow, PipBoyReputationRow, PipBoyTab, PipBoyUiState,
    PipBoyWorldMapUi, ReputationBannerUi, SaveLoadMode, SettingsRow, SleepWaitUiState,
    StealthHudState, TerminalUiState, UiOverlay, VatsPartRow, VatsUiState, VkbdAction,
    WeaponModSlotUi, WeaponModUiState, WorldMapMarkerUi, vkbd_activate, vkbd_move,
};
use openbryo_gfx::i18n::UiLang;
use openbryo_gfx::renderer::{
    compute_lucky38_bearing_deg, should_distance_cull, BackdropSpec, Camera, DynamicPropDraw,
    DynamiteVfx, EfshDrawOverlay, ExplosionVfx, ImpactKind, ImpactVfx, MojaveEnvironment,
    PostFxParams, RenderParams, RenderTier, Renderer, TracerVfx, ViewmodelAnim,
    ViewmodelFeelSpring, WaterStyle, WorldVfxFrame,
};
use openbryo_gfx::sdl::{
    scancode_to_ascii, SdlEvent, SdlWindow, WindowConfig, CONTROLLER_AXIS_LEFTX, CONTROLLER_AXIS_LEFTY, CONTROLLER_AXIS_RIGHTX,
    CONTROLLER_AXIS_RIGHTY, CONTROLLER_AXIS_TRIGGERLEFT, CONTROLLER_AXIS_TRIGGERRIGHT,
    CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B, CONTROLLER_BUTTON_BACK,
    CONTROLLER_BUTTON_DPAD_DOWN, CONTROLLER_BUTTON_DPAD_LEFT, CONTROLLER_BUTTON_DPAD_RIGHT,
    CONTROLLER_BUTTON_DPAD_UP, CONTROLLER_BUTTON_LEFTSHOULDER, CONTROLLER_BUTTON_LEFTSTICK,
    CONTROLLER_BUTTON_RIGHTSHOULDER, CONTROLLER_BUTTON_RIGHTSTICK, CONTROLLER_BUTTON_START,
    CONTROLLER_BUTTON_X,
    CONTROLLER_BUTTON_Y, SCANCODE_1, SCANCODE_2, SCANCODE_3, SCANCODE_4, SCANCODE_A,
    SCANCODE_BACKSPACE,
    SCANCODE_C, SCANCODE_CAPSLOCK, SCANCODE_D, SCANCODE_DELETE, SCANCODE_DOWN, SCANCODE_E, SCANCODE_ESCAPE,
    SCANCODE_F, SCANCODE_F1,
    SCANCODE_F2, SCANCODE_F5, SCANCODE_F9, SCANCODE_G, SCANCODE_H, SCANCODE_J, SCANCODE_L, SCANCODE_LCTRL,
    SCANCODE_LEFT,
    SCANCODE_LEFTBRACKET, SCANCODE_LSHIFT,
    SCANCODE_M, SCANCODE_P, SCANCODE_PAGEDOWN, SCANCODE_PAGEUP, SCANCODE_Q, SCANCODE_R, SCANCODE_RCTRL, SCANCODE_RETURN,
    SCANCODE_RIGHT, SCANCODE_RIGHTBRACKET, SCANCODE_RSHIFT, SCANCODE_S, SCANCODE_SPACE,
    SCANCODE_T, SCANCODE_TAB, SCANCODE_UP, SCANCODE_V, SCANCODE_W, SCANCODE_X, SCANCODE_Y,
};
use openbryo_pack::etc2::Etc2Format;
use openbryo_pack::oblod::LodPack;
use openbryo_pack::packer::dir_size_bytes;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::actors::{
    actor_supports_gpu_skinning, build_player_actor, compute_actor_bone_palettes,
    compute_corpse_slope_angles, evaluate_actor_pose_blended, map_play_group_id_to_kind,
    reskin_actor_blended, reskin_actor_blended_with_tri, reskin_actor_with_world_slice,
    ActorAnimKind, ActorAnimState, ActorInstance, AnimLibrary, FaceGenTriLibrary, FirstPersonRig,
};
use openbryo_world::effects::{
    resolve_impact, DecalRingBuffer, KillCamController, KillCamKind, ParticlePool,
    PhysicsPropKind, PhysicsPropPool, SurfaceDecal, DESKTOP_MAX_CASINGS, DESKTOP_MAX_DECALS,
    DESKTOP_MAX_GIBS, DESKTOP_MAX_PARTICLES, HANDHELD_MAX_CASINGS, HANDHELD_MAX_DECALS,
    HANDHELD_MAX_GIBS, HANDHELD_MAX_PARTICLES,
};
#[cfg(target_os = "macos")]
use openbryo_world::actors::{step_ragdoll_relax, RagdollRuntimeState};
use openbryo_world::cheats;
use openbryo_world::companion::{CompanionWheelAction, CompanionWheelOutcome};
use openbryo_world::director::{
    collect_reputation_standings, DirectorTickOutput, ReputationBannerEvent, SceneSpeechStartEvent,
    ScriptDirector,
};
use openbryo_world::gameplay::{
    detonate_active_explosives_for_owner_with_esm, detonate_placed_explosives_for_owner, npc_offers_repair,
    lock_label, required_lockpick_skill, step_explosives_with_esm, step_placed_explosives, throw_dynamite,
    throw_explosive_from_esm, ActiveDynamite, BarterActionOutcome, BarterPane, BarterSession,
    CampfireCraftSession, CraftOutcome, CraftStationKind, ExplosionEffect, ExplosiveKind,
    LockpickOutcome, LockpickSession, LockpickTargetKind, NpcRepairOutcome, NpcRepairSession,
    PlacedExplosive, TerminalGuessOutcome, TerminalHackSession, VatsBodyPart, VatsSession,
    DYNAMITE_FUSE_SECS,
};
use openbryo_world::layer3::{
    apply_limb_damage, eligible_esm_perks, eligible_esm_traits,
    find_repair_donor, localized_esm_perk_name, repair_inventory_item,
    resolve_gib_models, step_active_projectiles, ActiveProjectile,
    Limb, RadiationStage, RepairOutcome, WeatherEngine,
};
use openbryo_world::identity::has_non_ascii;
use openbryo_world::music::{
    compute_explore_intensity, is_urban_context, MusicCategory, MusicContext, MusicDirector,
    RadioManager,
};
use openbryo_world::physics::{
    actor_capsule_dims, compute_fall_damage, raycast_aabbs, separate_circles_xy, MoveInput,
    PlayerController, PLAYER_RADIUS, PLAYER_STAND_EYE, PLAYER_STAND_HEIGHT, PLAYER_STEP_HEIGHT,
};
use openbryo_world::polish::{
    apply_sleep_or_wait, attempt_pickpocket_plant, attempt_pickpocket_steal, build_pickpocket_rows,
    commit_theft, ensure_npc_pickpocket_inventory, is_bed_owned, is_bed_owned_with_rpg,
    is_theft_for_owner, resolve_effective_owner,
    is_container_stealing_with_rpg, is_item_stealing, is_item_stealing_with_rpg,
    is_world_radio_on, speaking_offsets_from_lip, step_speaking_motion, toggle_world_radio,
    WakeupPovState, LocalMapData,
    LocalMapNpcKind, PickpocketMode, PickpocketOutcome, SleepWaitState, TheftOutcome,
};
use openbryo_world::portal::{
    reconcile_scene_actors, simulate_scheduled_portal_transitions, sync_reconciled_runtimes,
    transfer_followers_through_portal, ActorTemplateCache, CellPortalGraph,
};
use openbryo_world::radiant::{
    apply_actor_gaze_toward, pick_ambient_hello_bark, AmbientBarkEvent, RadiantAiState,
};
use openbryo_world::rpg::{
    actor_perception, collect_hostile_compass_bearings, compute_base_skill,
    compute_dialogue_camera_target, compute_stealth_state_full, evaluate_scene_cell_respawn,
    fire_hitscan_shot_with_esm, fire_player_volley, step_actors_ai,
    sync_actor_enable_states, ActorAiState,
    ActorRenderPose, ActorRuntime, DialogueSession, ItemCategory, Perk, RpgState, ShotOutcome,
    Skill, StealthMovementKind, StealthState, StimpakOutcome, Trait, UseItemOutcome,
    QuestWaypoint, WaypointTargetKind, COURIER_NAME_PRESETS_EN, COURIER_NAME_PRESETS_ZH, FAST_TRAVEL_LOCATIONS,
};
use openbryo_world::script::{CharGenHookRequest, PipBoyRadioCommand, PLAYER_REF_ID};
use openbryo_world::save::{
    now_unix_secs, resolve_quick_load_path, resolve_save_dir, resolve_save_path, SaveData,
    SaveManager, SaveSlotId, UserSettings,
};
use openbryo_world::scene::{
    load_door_destination_cached, load_scene_cached, CellTarget, DoorCellTarget, NifCache, Scene,
};
use openbryo_world::stage2::{
    advance_hardcore_needs, ammo_modifiers_summary, compute_ammo_combat_modifiers,
    compute_effective_weapon_stats, compute_weapon_stats_with_mods, format_hardcore_hud_badge,
    has_installable_weapon_mod, install_weapon_mod, resolve_armor_disguise,
    step_faction_disguise_detection, sync_scene_disguise_reactions, weapon_fire_noise_level,
    weapon_is_moddable, weapon_mod_slots,
};
use openbryo_world::lod::WorldLodManager;
use openbryo_world::minigames::{
    localized_minigame_default, BlackjackPhase, CaravanCard, CaravanOutcome, CaravanPhase,
    CaravanSession, CaravanSide, CaravanTarget, CardRank, CardSuit, CasinoGame, CasinoSession,
    RouletteBetKind,
};
use openbryo_world::streaming::{world_pos_to_grid, WorldStreamer};
use openbryo_world::worldmap::{
    check_map_marker_proximity_discovery, reveal_all_map_markers, reveal_map_marker,
    validate_fast_travel_from_world, FastTravelDestination, WorldMapData,
};
use openbryo_world::Vertex;

use crate::frontend::{
    find_special_music_mp3_in_roots, resolve_main_backdrop_path, DeathOverlayState, DEFAULT_PLAYER_DEATH_RELOAD_SECS,
    EndingOverlayState, IntroCinematicState, IntroVideoState, LoadingScreenPicker, MainMenuState,
    OverlayOrigin, SaveLoadOverlayState, SettingsOverlayState,
};
use crate::media_audio::{
    apply_settings_volumes, build_ending_state, build_scene_speech_hint,
    count_active_combat_hostiles, footstep_sfx_for_state, is_intro_bink_filename,
    play_soun_or_path, play_sound_request, resolve_cutscene_video_path, resolve_response_audio,
    start_obvid_audio, tick_active_radio_station, AudioListener, WorldAmbienceState,
};

const DOOR_INTERACT_REACH: f32 = 185.0;
const ITEM_INTERACT_REACH: f32 = 175.0;
const CONT_INTERACT_REACH: f32 = 185.0;
const ACTIVATOR_INTERACT_REACH: f32 = 195.0;
const FURNITURE_INTERACT_REACH: f32 = 195.0;
const ACTOR_INTERACT_REACH: f32 = 270.0;
const ACTOR_AIM_REACH: f32 = 1800.0;

struct CliArgs {
    autoplay: autoplay::Options,
    data_dir: PathBuf,
    cell: String,
    world: String,
    radius: i32,
    max_tex: u32,
    max_tex_explicit: bool,
    compact_tex: bool,
    compact_tex_explicit: bool,
    width: i32,
    height: i32,
    hour: f32,
    draw_dist: f32,
    render_scale: f32,
    render_scale_explicit: bool,
    tier: Option<RenderTier>,
    walk_mode: bool,
    show_hud: bool,
    enable_audio: bool,
    no_intro: bool,
    title_screen: bool,
    quick_start: bool,
    cheats: bool,
    hardcore: bool,
    esm_override: Option<PathBuf>,
    plugins: Vec<PathBuf>,
    lang: UiLang,
    lang_explicit: bool,
    font_path: Option<PathBuf>,
    bitmap_font: bool,
    save_path: Option<PathBuf>,
    save_dir: Option<PathBuf>,
    screenshot: Option<PathBuf>,
    screenshot_ui: Option<String>,
    video_path: Option<PathBuf>,
    anim_time: Option<f32>,
    aim_actor: Option<String>,
    weapon_override: Option<String>,
    headless_stats: bool,
    test_walk_door: bool,
    test_rpg: bool,
    test_m4: bool,
    test_m5: bool,
    test_phase_a: bool,
    test_phase_b: bool,
    test_frontend: bool,
    test_ch1_complete: bool,
    test_living_world: bool,
    test_script_director: bool,
    test_authentic_polish: bool,
    test_pr15_authentic: bool,
    test_route_a_phase1: bool,
    test_route_a_phase2: bool,
    test_route_a_phase3: bool,
    test_route_a_phase4: bool,
    test_engine_stage1: bool,
    test_engine_stage2: bool,
    test_engine_stage3: bool,
    test_engine_stage4: bool,
    test_engine_b1: bool,
    test_engine_b2: bool,
    test_engine_b3: bool,
    test_playthrough: bool,
    test_m7: bool,
    test_m7b: bool,
    test_m8a: bool,
    test_m8b: bool,
    test_m9a: bool,
    test_m9b: bool,
    test_m9_1: bool,
    test_m10a: bool,
    test_m10b: bool,
    test_m11: bool,
    audit_esm: bool,
    audit_nifs: bool,
    bench_pack: bool,
    bench_frames: usize,
    cam_override: Option<(Vec3, f32, f32)>,
}

#[inline]
fn effective_tex_opts(
    max_tex: u32,
    max_tex_explicit: bool,
    compact_tex: bool,
    compact_tex_explicit: bool,
    tier: RenderTier,
) -> (u32, bool) {
    let eff_max = if max_tex_explicit {
        max_tex
    } else if tier.is_desktop() {
        1024
    } else {
        512
    };
    let eff_compact = if compact_tex_explicit {
        compact_tex
    } else {
        !tier.is_desktop()
    };
    (eff_max, eff_compact)
}

impl CliArgs {
    fn is_cli_only(&self) -> bool {
        self.headless_stats
            || self.bench_pack
            || self.audit_esm
            || self.audit_nifs
            || self.test_walk_door
            || self.test_rpg
            || self.test_m4
            || self.test_m5
            || self.test_phase_a
            || self.test_phase_b
            || self.test_frontend
            || self.test_ch1_complete
            || self.test_living_world
            || self.test_script_director
            || self.test_authentic_polish
            || self.test_pr15_authentic
            || self.test_route_a_phase1
            || self.test_route_a_phase2
            || self.test_route_a_phase3
            || self.test_route_a_phase4
            || self.test_engine_stage1
            || self.test_engine_stage2
            || self.test_engine_stage3
            || self.test_engine_stage4
            || self.test_engine_b1
            || self.test_engine_b2
            || self.test_engine_b3
            || self.test_playthrough
            || self.test_m7
            || self.test_m7b
            || self.test_m8a
            || self.test_m8b
            || self.test_m9a
            || self.test_m9b
            || self.test_m9_1
            || self.test_m10a
            || self.test_m10b
            || self.test_m11
    }
}

fn parse_args() -> Result<CliArgs, String> {
    let mut autoplay = autoplay::Options::default();
    let mut data_dir: Option<PathBuf> = None;
    // Empty = the new-game start cell resolved from `FalloutNV.esm` after boot.
    let mut cell = String::new();
    let mut world = String::new();
    let mut radius = 1i32;
    let mut max_tex = 512u32;
    let mut max_tex_explicit = false;
    let mut compact_tex = true;
    let mut compact_tex_explicit = false;
    let mut width = 1280i32;
    let mut height = 720i32;
    let mut hour = 15.5f32;
    let mut draw_dist = 1.0f32;
    let mut render_scale = 1.0f32;
    let mut render_scale_explicit = false;
    let mut tier: Option<RenderTier> = None;
    let mut walk_mode = true;
    let mut show_hud = true;
    let mut enable_audio = true;
    let mut no_intro = false;
    let mut title_screen = false;
    let mut quick_start = false;
    let mut cheats = false;
    let mut hardcore = false;
    let mut esm_override: Option<PathBuf> = None;
    let mut plugins: Vec<PathBuf> = Vec::new();
    let mut lang = UiLang::detect_auto();
    let mut lang_explicit = false;
    let mut font_path: Option<PathBuf> = None;
    let mut bitmap_font = false;
    let mut save_path: Option<PathBuf> = None;
    let mut save_dir: Option<PathBuf> = None;
    let mut screenshot: Option<PathBuf> = None;
    let mut screenshot_ui: Option<String> = None;
    let mut video_path: Option<PathBuf> = None;
    let mut anim_time: Option<f32> = None;
    let mut aim_actor: Option<String> = None;
    let mut weapon_override: Option<String> = None;
    let mut headless_stats = false;
    let mut test_walk_door = false;
    let mut test_rpg = false;
    let mut test_m4 = false;
    let mut test_m5 = false;
    let mut test_phase_a = false;
    let mut test_phase_b = false;
    let mut test_frontend = false;
    let mut test_ch1_complete = false;
    let mut test_living_world = false;
    let mut test_script_director = false;
    let mut test_authentic_polish = false;
    let mut test_pr15_authentic = false;
    let mut test_route_a_phase1 = false;
    let mut test_route_a_phase2 = false;
    let mut test_route_a_phase3 = false;
    let mut test_route_a_phase4 = false;
    let mut test_engine_stage1 = false;
    let mut test_engine_stage2 = false;
    let mut test_engine_stage3 = false;
    let mut test_engine_stage4 = false;
    let mut test_engine_b1 = false;
    let mut test_engine_b2 = false;
    let mut test_engine_b3 = false;
    let mut test_playthrough = false;
    let mut test_m7 = false;
    let mut test_m7b = false;
    let mut test_m8a = false;
    let mut test_m8b = false;
    let mut test_m9a = false;
    let mut test_m9b = false;
    let mut test_m9_1 = false;
    let mut test_m10a = false;
    let mut test_m10b = false;
    let mut test_m11 = false;
    let mut audit_esm = false;
    let mut audit_nifs = false;
    let mut bench_pack = false;
    let mut bench_frames = 0usize;
    let mut cam_override: Option<(Vec3, f32, f32)> = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                process::exit(0);
            }
            "--autoplay" => {
                autoplay.select_route(&args.next().ok_or("missing --autoplay route")?)?;
            }
            "--record" => autoplay.record = Some(args.next().ok_or("missing record path")?.into()),
            "--replay" => autoplay.replay = Some(args.next().ok_or("missing replay path")?.into()),
            "--autoplay-seed" => autoplay.seed = Some(args.next().ok_or("missing seed")?.parse().map_err(|_| "invalid seed")?),
            "--autoplay-timeout" => autoplay.timeout = Some(args.next().ok_or("missing timeout")?.parse().map_err(|_| "invalid timeout")?),
            "--autoplay-present" => autoplay.present = args.next().ok_or("missing interval")?.parse().map_err(|_| "invalid interval")?,
            "--autoplay-report" => autoplay.report = Some(args.next().ok_or("missing report path")?.into()),
            "--fixed-dt" => autoplay.step = Some(args.next().ok_or("missing step")?.parse().map_err(|_| "invalid step")?),
            "--data" => {
                let v = args.next().ok_or("--data requires a directory path")?;
                data_dir = Some(PathBuf::from(v));
            }
            "--cell" => {
                cell = args.next().ok_or("--cell requires a name or x,y")?;
            }
            "--world" => {
                world = args.next().ok_or("--world requires a worldspace EDID")?;
            }
            "--radius" => {
                let v = args.next().ok_or("--radius requires an integer")?;
                radius = v.parse().map_err(|_| format!("invalid --radius: {v}"))?;
            }
            "--max-tex" => {
                let v = args.next().ok_or("--max-tex requires an integer")?;
                max_tex = v.parse().map_err(|_| format!("invalid --max-tex: {v}"))?;
                max_tex_explicit = true;
            }
            "--compact-tex" => {
                compact_tex = true;
                compact_tex_explicit = true;
            }
            "--no-compact-tex" => {
                compact_tex = false;
                compact_tex_explicit = true;
            }
            "--width" => {
                let v = args.next().ok_or("--width requires an integer")?;
                width = v.parse().map_err(|_| format!("invalid --width: {v}"))?;
            }
            "--height" => {
                let v = args.next().ok_or("--height requires an integer")?;
                height = v.parse().map_err(|_| format!("invalid --height: {v}"))?;
            }
            "--hour" => {
                let v = args.next().ok_or("--hour requires a float in 0.0..24.0")?;
                hour = v.parse().map_err(|_| format!("invalid --hour: {v}"))?;
            }
            "--draw-dist" => {
                let v = args.next().ok_or("--draw-dist requires a float multiplier")?;
                draw_dist = v.parse().map_err(|_| format!("invalid --draw-dist: {v}"))?;
            }
            "--render-scale" => {
                let v = args.next().ok_or("--render-scale requires a float in 0.5..1.0")?;
                let parsed: f32 = v
                    .parse()
                    .map_err(|_| format!("invalid --render-scale: {v}"))?;
                render_scale = parsed.clamp(0.5, 1.0);
                render_scale_explicit = true;
            }
            "--tier" => {
                let v = args.next().ok_or("--tier requires auto|handheld|desktop")?;
                tier = Some(
                    RenderTier::parse(&v)
                        .ok_or_else(|| format!("invalid --tier '{v}' (expected auto|handheld|desktop)"))?,
                );
            }
            "--save" => {
                let v = args.next().ok_or("--save requires a file path")?;
                save_path = Some(PathBuf::from(v));
            }
            "--save-dir" => {
                let v = args.next().ok_or("--save-dir requires a directory path")?;
                save_dir = Some(PathBuf::from(v));
            }
            "--fly" => walk_mode = false,
            "--no-hud" => show_hud = false,
            "--no-audio" => enable_audio = false,
            "--no-intro" => no_intro = true,
            "--title-screen" => title_screen = true,
            "--quick-start" => quick_start = true,
            "--cheats" => cheats = true,
            "--hardcore" => hardcore = true,
            "--esm" => {
                let v = args.next().ok_or("--esm requires a master .esm file path")?;
                esm_override = Some(PathBuf::from(v));
            }
            "--plugin" => {
                let v = args.next().ok_or("--plugin requires a .esp/.esm path")?;
                plugins.push(PathBuf::from(v));
            }
            "--lang" => {
                let v = args.next().ok_or("--lang requires zh|en|auto")?;
                lang = UiLang::parse(&v);
                lang_explicit = true;
            }
            "--font" => {
                let v = args.next().ok_or("--font requires a TTF/OTF/TTC path")?;
                font_path = Some(PathBuf::from(v));
            }
            "--bitmap-font" => bitmap_font = true,
            "--screenshot" => {
                let v = args.next().ok_or("--screenshot requires a file path")?;
                screenshot = Some(PathBuf::from(v));
            }
            "--screenshot-ui" => {
                let v = args
                    .next()
                    .ok_or("--screenshot-ui requires a valid overlay mode (e.g. hud|pause|dialogue|pipboy-stats|loot|npc-repair|mesg-multi)")?;
                if !is_known_screenshot_ui_mode(&v) {
                    return Err(format!("unknown --screenshot-ui mode: {v}"));
                }
                screenshot_ui = Some(v);
            }
            "--video" => {
                let v = args.next().ok_or("--video requires an .obvid file path")?;
                video_path = Some(PathBuf::from(v));
            }
            "--anim-time" => {
                let v = args.next().ok_or("--anim-time requires a float (seconds)")?;
                anim_time = Some(v.parse().map_err(|_| format!("invalid --anim-time: {v}"))?);
            }
            "--aim-actor" => {
                let v = args.next().ok_or("--aim-actor requires a name substring")?;
                aim_actor = Some(v);
            }
            "--weapon" => {
                let v = args.next().ok_or("--weapon requires a WEAP EDID")?;
                weapon_override = Some(v);
            }
            "--headless-stats" => headless_stats = true,
            "--test-walk-door" => test_walk_door = true,
            "--test-rpg" => test_rpg = true,
            "--test-m4" => test_m4 = true,
            "--test-m5" => test_m5 = true,
            "--test-phase-a" => test_phase_a = true,
            "--test-phase-b" => test_phase_b = true,
            "--test-frontend" => test_frontend = true,
            "--test-ch1-complete" => test_ch1_complete = true,
            "--test-living-world" => test_living_world = true,
            "--test-script-director" => test_script_director = true,
            "--test-authentic-polish" => test_authentic_polish = true,
            "--test-pr15-authentic" => test_pr15_authentic = true,
            "--test-route-a-phase1" => test_route_a_phase1 = true,
            "--test-route-a-phase2" => test_route_a_phase2 = true,
            "--test-route-a-phase3" => test_route_a_phase3 = true,
            "--test-route-a-phase4" => test_route_a_phase4 = true,
            "--test-engine-stage1" => test_engine_stage1 = true,
            "--test-engine-stage2" => test_engine_stage2 = true,
            "--test-engine-stage3" => test_engine_stage3 = true,
            "--test-engine-stage4" => test_engine_stage4 = true,
            "--test-engine-b1" => test_engine_b1 = true,
            "--test-engine-b2" => test_engine_b2 = true,
            "--test-engine-b3" => test_engine_b3 = true,
            "--test-playthrough" => test_playthrough = true,
            "--test-m7" => test_m7 = true,
            "--test-m7b" => test_m7b = true,
            "--test-m8a" => test_m8a = true,
            "--test-m8b" => test_m8b = true,
            "--test-m9a" => test_m9a = true,
            "--test-m9b" => test_m9b = true,
            "--test-m9-1" => test_m9_1 = true,
            "--test-m10a" => test_m10a = true,
            "--test-m10b" => test_m10b = true,
            "--test-m11" => test_m11 = true,
            "--audit-esm" => audit_esm = true,
            "--audit-nifs" => audit_nifs = true,
            "--bench-pack" => bench_pack = true,
            "--bench-frames" => {
                bench_frames = args.next().and_then(|v| v.parse::<usize>().ok())
                    .filter(|n| (1..=1_000_000).contains(n))
                    .ok_or("--bench-frames expects a frame count from 1 to 1000000")?;
            }
            "--cam" => {
                let v = args.next().ok_or("--cam requires x,y,z,yaw,pitch")?;
                cam_override = Some(parse_cam_spec(&v)?);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let data_dir = data_dir.ok_or("missing required --data <DIR>")?;
    Ok(CliArgs {
        autoplay,
        data_dir,
        cell,
        world,
        radius,
        max_tex,
        max_tex_explicit,
        compact_tex,
        compact_tex_explicit,
        width,
        height,
        hour: hour.rem_euclid(24.0),
        draw_dist,
        render_scale,
        render_scale_explicit,
        tier,
        walk_mode,
        show_hud,
        enable_audio,
        no_intro,
        title_screen,
        quick_start,
        cheats,
        hardcore,
        esm_override,
        plugins,
        lang,
        lang_explicit,
        font_path,
        bitmap_font,
        save_path,
        save_dir,
        screenshot,
        screenshot_ui,
        video_path,
        anim_time,
        aim_actor,
        weapon_override,
        headless_stats,
        test_walk_door,
        test_rpg,
        test_m4,
        test_m5,
        test_phase_a,
        test_phase_b,
        test_frontend,
        test_ch1_complete,
        test_living_world,
        test_script_director,
        test_authentic_polish,
        test_pr15_authentic,
        test_route_a_phase1,
        test_route_a_phase2,
        test_route_a_phase3,
        test_route_a_phase4,
        test_engine_stage1,
        test_engine_stage2,
        test_engine_stage3,
        test_engine_stage4,
        test_engine_b1,
        test_engine_b2,
        test_engine_b3,
        test_playthrough,
        test_m7,
        test_m7b,
        test_m8a,
        test_m8b,
        test_m9a,
        test_m9b,
        test_m9_1,
        test_m10a,
        test_m10b,
        test_m11,
        audit_esm,
        audit_nifs,
        bench_pack,
        bench_frames,
        cam_override,
    })
}

pub(crate) fn is_known_screenshot_ui_mode(mode: &str) -> bool {
    matches!(
        mode,
        "main-menu"
            | "intro"
            | "intro-slide"
            | "intro-1"
            | "intro-2"
            | "intro-3"
            | "intro-4"
            | "intro-5"
            | "intro-video"
            | "loading"
            | "saveload"
            | "load-menu"
            | "save-menu"
            | "settings"
            | "ending"
            | "hud"
            | "kf-pose"
            | "barter"
            | "bed-wakeup"
            | "campfire-craft"
            | "caravan"
            | "casino"
            | "casino-slots"
            | "casino-roulette"
            | "casino-cashier"
            | "chargen"
            | "chargen-skills"
            | "chargen-traits"
            | "chargen-vkbd"
            | "companion-transfer"
            | "companion-wheel"
            | "death"
            | "dialogue"
            | "dialogue-closeup"
            | "doc-escort"
            | "doc-front-door"
            | "doc-leading"
            | "dynamite-boom"
            | "evil-route-joe-cobb"
            | "first-person-weapon"
            | "first-person-ads"
            | "first-person-rifle-leather"
            | "first-person-unarmed-bare"
            | "pipboy-light"
            | "muzzle-casings"
            | "gore-gibs"
            | "dust-motes"
            | "swing-door-closed"
            | "swing-door-open"
            | "gunfight-polished"
            | "gunfight-sneak"
            | "hardcore-ammo-hud"
            | "legate-tent"
            | "levelup"
            | "living-npcs"
            | "lockpick"
            | "loot"
            | "mesg-multi"
            | "mesg-pipboy"
            | "npc-repair"
            | "pause"
            | "pause-controls"
            | "pickpocket"
            | "pickpocket-plant"
            | "pipboy-data"
            | "pipboy-items"
            | "pipboy-map"
            | "pipboy-notes"
            | "pipboy-quests"
            | "pipboy-radio"
            | "pipboy-stats"
            | "pipboy-worldmap"
            | "pr15-cheats"
            | "pr15-doc-front-door"
            | "pr15-doc-leading"
            | "pr17-vcg00-imad-wakeup"
            | "pr17-vcg01-couch-inkblot"
            | "pr17-vcg01-generic-qobj"
            | "pr17-vcg01-traits-hook"
            | "pr18-cobb-crosscell"
            | "pr18-follower-portal"
            | "pr18-scda-pipboy"
            | "pr19-esm-perks"
            | "pr19-pipboy-stats"
            | "pr19-rcpe-craft"
            | "pr19-wthr-dust-combat"
            | "red-steal"
            | "reputation-banner"
            | "saloon-cobb-trudy"
            | "saloon-scene"
            | "skyline-sunset"
            | "sleep-wait"
            | "stealth-detected"
            | "terminal-hack"
            | "terminal-unlocked"
            | "third-person"
            | "trigger-tutorial-mesg"
            | "vats"
            | "vigor-tester"
            | "weapon-mod"
    )
}

fn parse_cam_spec(spec: &str) -> Result<(Vec3, f32, f32), String> {
    let parts: Vec<&str> = spec.split(',').collect();
    if parts.len() != 5 {
        return Err(format!(
            "--cam expects 5 comma-separated floats x,y,z,yaw,pitch, got '{spec}'"
        ));
    }
    let parse_f = |s: &str| {
        s.trim()
            .parse::<f32>()
            .map_err(|_| format!("invalid float in --cam: '{s}'"))
    };
    let x = parse_f(parts[0])?;
    let y = parse_f(parts[1])?;
    let z = parse_f(parts[2])?;
    let yaw = parse_f(parts[3])?;
    let pitch = parse_f(parts[4])?;
    Ok((Vec3::new(x, y, z), yaw, pitch))
}

fn print_usage() {
    println!(
        "openbryo - Clean-room Gamebryo (2006-2010) 3D RPG Engine\n\
         \n\
         USAGE:\n\
           openbryo --data <DIR> [OPTIONS]\n\
           openbryo pack --input <RAW_DATA_DIR> --output <PACKED_DATA_DIR> [PACK OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --data <DIR>            Path to raw or packed game Data/ directory (required)\n\
           --cell <NAME|X,Y>       Interior EDID or exterior cell/grid (default: new-game start cell from the ESM)\n\
           --world <EDID>          Worldspace EDID (default: primary worldspace in ESM)\n\
           --radius <N>            Exterior cell grid radius (default: 1)\n\
           --hour <0.0..24.0>      Time of day in hours (default: 15.5 Mojave afternoon)\n\
           --draw-dist <MULT>      Prop distance-culling multiplier (default: 1.0, 0=off)\n\
           --render-scale <0.5..1> Internal 3D FBO render scale with native HUD (default: 1.0)\n\
           --tier <auto|handheld|desktop> Runtime rendering tier (default: auto)\n\
           --save <FILE.json>      Save file path for Quick Save/Load (default: $GIZLET_SAVE_DIR/save0.json)\n\
           --save-dir <DIR>        Multi-slot saves & settings.json dir (default: $GIZLET_SAVE_DIR or ./saves)\n\
           --title-screen          Start on the Fallout Main Title Screen (default for interactive launch)\n\
           --autoplay <ROUTE>      Continuous New Game via gamepad (ch1, goodsprings, powder, ncr, legion, house, yesman)\n\
           --fixed-dt <S>          Simulation seconds per frame (default 1/30)\n\
           --autoplay-seed <N>     Reproducible RPG seed\n\
           --autoplay-timeout <S>  Simulation limit (2400s for ch1, 21600s for longer routes)\n\
           --autoplay-present <N>  Present every N frames (default 0)\n\
           --autoplay-report <P>   Write JSON results, including evidence on failure\n\
           --record <P>            Record gameplay (standalone) or autoplay input\n\
           --replay <P>            Replay recorded input with checkpoint verification\n\
           --quick-start           Skip Main Title Screen and launch straight into --cell\n\
           --cheats                Enable optional F1 / L1+R1+Select / Pause Cheats & Trainer overlay\n\
           --esm <FILE.esm>        Override master ESM path while reading BSAs/Sound/Music from --data\n\
           --plugin <FILE.esp>     Load a Bethesda .esp override plugin (repeatable; UTF-8 + GB18030)\n\
           --fly                   Start in Free-Fly noclip mode instead of Walk mode\n\
           --no-hud                Hide 2D bitmap HUD overlay\n\
           --no-audio              Disable SDL2 audio playback\n\
           --no-intro              Skip automatic Doc Mitchell opening dialogue sequence\n\
           --lang <zh|en|auto>     UI language (auto detects $GIZLET_LANG/$LANG)\n\
           --font <PATH>           Override TTF/OTF/TTC font for CJK & Latin HUD rendering\n\
           --bitmap-font           Force embedded 8x8 ASCII bitmap HUD font\n\
           --max-tex <DIM>         Max texture dimension via DDS mip-skip (default: 512)\n\
           --compact-tex           Upload opaque textures as RGB565 (default)\n\
           --no-compact-tex        Upload all textures as RGBA8\n\
           --width <PX>            Viewport width (default: 1280)\n\
           --height <PX>           Viewport height (default: 720)\n\
           --cam <X,Y,Z,YAW,PITCH> Override camera pose (degrees)\n\
           --screenshot <FILE.ppm> Render a single frame to PPM and exit\n\
           --screenshot-ui <MODE>  Capture UI overlay: hud|main-menu|intro|loading|saveload|settings|death|pause|dialogue|pipboy-*|vats|barter|lockpick|pickpocket|stealth-detected|terminal-hack|campfire-craft|gunfight-sneak|dynamite-boom|caravan|casino|kf-pose\n\
           --anim-time <SEC>       Evaluate .kf skeletal pose at timestamp SEC for screenshot\n\
           --aim-actor <NAME>      Position camera in front of matching actor for screenshot\n\
           --weapon <EDID>         Override starting equipped weapon EDID\n\
           --headless-stats        Compute scene, actor & VRAM stats without a window\n\
           --test-walk-door        Run automated M2 physics, XTEL door & actor verification\n\
           --test-rpg              Run automated M3 RPG, dialogue, combat, save/load & perf tests\n\
           --test-m4               Run automated M4 SCPT VM, .kf, VATS, Barter, Lockpick & Streaming tests\n\
           --test-m5               Run automated M5 Intro, Quest Waypoint Compass, Holster & Controls tests\n\
           --test-phase-a          Run automated Phase A Vigor Tester, Skills, Voice, Radio & CJK Font tests\n\
           --test-phase-b          Check Goodsprings components including forced-stage combat\n\
           --test-frontend         Run automated Front-End MainMenu, Intro, LSCR, Multi-Slot Saves & Settings tests\n\
          --test-ch1-complete     Check Chapter 1 component fixtures with a forced raid stage\n\
          --test-living-world     Run automated Living World NAVM, Radiant AI, MESG & Progression tests\n\
          --test-script-director  Check script director fixtures including forced VMS16b combat\n\
          --test-authentic-polish Run automated PR #14 Bed Wake-Up, Local Map, XOWN Stealing, FURN & Obvid tests\n\
          --test-route-a-phase1   Check clinic scripts and staged quest waypoints\n\
          --test-route-a-phase4   Run automated Route A Phase 4 Mojave World Map, Per-Tile Streaming & Companion Wheel tests\n\
          --test-engine-stage1    Run automated Generic Engine Stage 1 SCDA Opcodes, Light+Noise+Witness Stealth & Pickpocket tests\n\
          --test-engine-stage2    Run automated Generic Engine Stage 2 Weapon Mods (IMOD), Special Ammo (AMEF), Disguises & Hardcore tests\n\
          --test-engine-stage3    Run automated Generic Engine Stage 3 .lip Lip-Sync, MUSC Music Director & Explosive/Knockdown Physics tests\n\
          --test-engine-stage4    Run automated Generic Engine Stage 4 World LOD, Caravan/Casino Minigames & SCDA Opcode tests\n\
          --test-engine-b1        Run automated Engine Phase B.1 Shared Static Mesh Instancing, LRU Cache & Populated-Tile tests\n\
          --test-engine-b2        Run automated Engine Phase B.2 Multi-WRLD Worldspaces, Cross-World Portals, LOD & Pure Spawner tests\n\
          --test-engine-b3        Run automated Engine Phase B.3 XESP, Cell Respawn, Strip Fixes & .gzla Split-Pack tests\n\
          --test-playthrough      Run M6 script and scene fixtures with forced quest stages\n\
          --audit-esm             Audit all WRLDs, CELLs, QUSTs, SCDA opcodes, XTEL doors, XESP chains, respawn flags & MAP markers\n\
          --audit-nifs            (With --audit-esm) parallel-parse every .nif in the VFS and verify 0 panics\n\
          split-assets            Subcommand: split packed Data/ into Gizlet OS Schema 4 .gzla archives + assets-manifest.json\n\
           --bench-frames N        Sample N world swaps after 60 warm-up frames, then exit\n\
           --bench-pack            Run standardized startup, cell load, draw call & VRAM benchmark"
    );
}

/// All scene sources, including cached and packed cells, start from the
/// authored geometry. Restore placed leaves once, before spawn and OnLoad.
fn prepare_loaded_scene(scene: &mut Scene, esm: &EsmIndex, rpg: Option<&RpgState>) {
    if let Some(state) = rpg {
        scene.restore_swing_doors(esm, state);
    }
    if let Some(cell) = esm.find_interior_cell(&scene.name) {
        if !cell.full_name.trim().is_empty() {
            scene.display_name = cell.full_name.clone();
        }
    }
    for door in &mut scene.doors {
        if let Some(DoorCellTarget::Interior { edid }) = door.dest_target.as_ref() {
            if let Some(cell) = esm.find_interior_cell(edid) {
                if !cell.full_name.trim().is_empty() {
                    door.dest_cell_name = cell.full_name.clone();
                }
            }
        }
    }
    for actor in &mut scene.actors {
        if let Some(npc) = esm.npcs.get(&actor.base_id) {
            if !npc.full_name.trim().is_empty() {
                actor.name = npc.full_name.clone();
            }
        } else if let Some(crea) = esm.creatures.get(&actor.base_id) {
            if !crea.full_name.trim().is_empty() {
                actor.name = crea.full_name.clone();
            }
        }
    }
    for item in &mut scene.world_items {
        let nm = esm.item_display_name(item.base_id);
        if !nm.is_empty() {
            item.name = nm;
        }
    }
    for cont in &mut scene.containers {
        if let Some(c) = esm.containers.get(&cont.base_id) {
            if !c.full_name.trim().is_empty() {
                cont.name = c.full_name.clone();
            }
        }
    }
    for act in &mut scene.activators {
        if let Some(b) = esm.base_objects.get(&act.base_id) {
            if !b.full_name.trim().is_empty() {
                act.name = b.full_name.clone();
            }
        }
    }
    for furn in &mut scene.furniture {
        if let Some(b) = esm.base_objects.get(&furn.base_id) {
            if !b.full_name.trim().is_empty() {
                furn.name = b.full_name.clone();
            }
        }
    }
    for term in &mut scene.terminals {
        if let Some(t) = esm.terminals.get(&term.base_id) {
            if !t.full_name.trim().is_empty() {
                term.name = t.full_name.clone();
            }
        }
    }
}

fn empty_ref_set() -> &'static HashSet<u32> {
    static EMPTY: OnceLock<HashSet<u32>> = OnceLock::new();
    EMPTY.get_or_init(HashSet::new)
}

#[inline]
fn is_ref_enabled_opt(esm: &EsmIndex, rpg: Option<&RpgState>, rid: u32) -> bool {
    match rpg {
        Some(r) => r.is_ref_enabled(esm, rid),
        None => esm.is_ref_enabled_with_overrides(rid, empty_ref_set(), empty_ref_set()),
    }
}

fn prepare_streamed_scene(
    scene: &mut Scene,
    streamer: &WorldStreamer,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    rpg: Option<&RpgState>,
) {
    openbryo_world::portal::include_streamed_patrols(
        scene,
        streamer,
        esm,
        rpg,
        packed.is_none().then_some(vfs),
        |id, base| packed.and_then(|p| p.find_actor_instance_in_packed_cells(esm, id, base)),
    );
    prepare_loaded_scene(scene, esm, rpg);
    // A cached tile may have been decoded before an intervening Enable or Disable.
    if let Some(state) = rpg {
        sync_collider_disabled_refs(scene, esm, state);
    }
}

pub(crate) fn load_scene_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> FormatResult<Scene> {
    load_scene_any_filtered(packed, vfs, esm, world_edid, target, radius, nif_cache, None)
}

#[allow(clippy::too_many_arguments)]
fn load_scene_any_filtered(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
    rpg: Option<&RpgState>,
) -> FormatResult<Scene> {
    let resolved_ext: Option<(&str, i32, i32)> = match target {
        CellTarget::Grid(gx, gy) => {
            let w = esm
                .find_world(world_edid)
                .map(|wm| wm.edid.as_str())
                .unwrap_or(world_edid);
            Some((w, *gx, *gy))
        }
        CellTarget::Name(name) if esm.find_interior_cell(name).is_none() => esm
            .find_exterior_cell_by_edid(world_edid, name)
            .and_then(|(w, c)| c.grid.map(|(gx, gy)| (w.edid.as_str(), gx, gy))),
        _ => None,
    };
    let eff_world = resolved_ext.map(|(w, _, _)| w).unwrap_or(world_edid);
    if let Some(pack) = packed {
        if radius > 0 {
            if let Some((w, gx, gy)) = resolved_ext {
                if pack.has_individual_tiles(w) {
                    if let Ok((streamer, mut scene)) = pack.open_exterior_window_filtered(
                        esm,
                        w,
                        (gx, gy),
                        radius,
                        nif_cache,
                        |rid| is_ref_enabled_opt(esm, rpg, rid),
                    ) {
                        prepare_streamed_scene(&mut scene, &streamer, packed, vfs, esm, rpg);
                        return Ok(scene);
                    }
                }
            }
        }
        if let Some(mut scene) = pack.try_load_scene(eff_world, target)? {
            prepare_loaded_scene(&mut scene, esm, rpg);
            return Ok(scene);
        }
    }
    let mut scene = load_scene_cached(vfs, esm, eff_world, target, radius, nif_cache)?;
    prepare_loaded_scene(&mut scene, esm, rpg);
    Ok(scene)
}

pub(crate) fn load_door_destination_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> FormatResult<Scene> {
    load_door_destination_any_filtered(packed, vfs, esm, target, radius, nif_cache, None)
}

fn load_door_destination_any_filtered(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
    rpg: Option<&RpgState>,
) -> FormatResult<Scene> {
    if let Some(pack) = packed {
        if radius > 0 {
            if let DoorCellTarget::Exterior { world_edid, gx, gy } = target {
                if pack.has_individual_tiles(world_edid) {
                    if let Ok((streamer, mut scene)) = pack.open_exterior_window_filtered(
                        esm,
                        world_edid,
                        (*gx, *gy),
                        radius,
                        nif_cache,
                        |rid| is_ref_enabled_opt(esm, rpg, rid),
                    ) {
                        prepare_streamed_scene(&mut scene, &streamer, packed, vfs, esm, rpg);
                        return Ok(scene);
                    }
                }
            }
        }
        if let Some(mut scene) = pack.try_load_door_destination(target)? {
            prepare_loaded_scene(&mut scene, esm, rpg);
            return Ok(scene);
        }
    }
    let mut scene = load_door_destination_cached(vfs, esm, target, radius, nif_cache)?;
    prepare_loaded_scene(&mut scene, esm, rpg);
    Ok(scene)
}

/// Player spawn for a freshly loaded cell: the cell's default camera/marker spawn, settled onto
/// the collider. Never keyed on cell or actor identity; scripted placement (`MoveTo`,
/// `PositionCell`, door `XTEL`) is applied afterwards by the caller.
fn default_cell_spawn(scene: &Scene, walk_mode: bool) -> PlayerController {
    let mut p = PlayerController::spawn_grounded(
        scene.default_camera.pos,
        scene.default_camera.yaw_deg,
        scene.default_camera.pitch_deg,
        false,
        walk_mode,
        &scene.collider,
    );
    if p.walk_mode {
        for _ in 0..10 {
            p.step(1.0 / 60.0, MoveInput::default(), scene.is_interior, &scene.collider);
        }
    }
    p
}

fn camera_from_player(player: &PlayerController, scene: &Scene, fov_y_deg: f32) -> Camera {
    Camera {
        pos: player.eye_pos(),
        yaw_deg: player.yaw_deg,
        pitch_deg: player.pitch_deg,
        fov_y_deg,
        z_near: if scene.is_interior { 4.0 } else { 12.0 },
        z_far: if scene.is_interior { 12000.0 } else { 28000.0 },
    }
}

/// Compute a wall-avoiding 3rd-person over-the-shoulder spring-arm camera using `sphere_sweep`
/// (radius `8.0`) so the camera never clips inside walls or ceilings.
pub(crate) fn compute_third_person_camera(
    player: &PlayerController,
    scene: &Scene,
    dist: f32,
    fov_y_deg: f32,
) -> Camera {
    let base = camera_from_player(player, scene, fov_y_deg);
    let fwd = base.forward();
    let right = base.right();
    let pivot = player.eye_pos().add(right.scale(20.0));
    let arm_dir = fwd.scale(-1.0);
    let desired_dist = dist.clamp(48.0, 320.0);
    let eff_dist = scene
        .collider
        .sphere_sweep(pivot, arm_dir, desired_dist, 8.0)
        .map(|(_, _, t)| t.clamp(16.0, desired_dist))
        .unwrap_or(desired_dist);
    Camera {
        pos: pivot.add(arm_dir.scale(eff_dist)),
        ..base
    }
}

#[derive(Clone, Copy, Debug)]
enum LookHit {
    None,
    Door(usize),
    SwingDoor(usize),
    WorldItem(usize),
    Container(usize),
    Activator(usize),
    Terminal(usize),
    Furniture(usize),
    Actor { index: usize, dist: f32 },
}

impl LookHit {
    /// Only the fresh interaction ray can drive scripts. HUD stickiness is cosmetic.
    fn activation_target(self, scene: &Scene, esm: &EsmIndex) -> Option<(u32, u32)> {
        match self {
            Self::Door(i) => {
                let d = scene.doors.get(i)?;
                Some((d.form_id, d.activation_base(esm)?))
            }
            Self::SwingDoor(i) => scene.swing_doors.get(i).map(|d| (d.refr_form_id, d.base_id)),
            Self::WorldItem(i) => scene.world_items.get(i).map(|a| (a.form_id, a.base_id)),
            Self::Container(i) => scene.containers.get(i).map(|a| (a.form_id, a.base_id)),
            Self::Activator(i) => scene.activators.get(i).map(|a| (a.form_id, a.base_id)),
            Self::Terminal(i) => scene.terminals.get(i).map(|a| (a.form_id, a.base_id)),
            Self::Furniture(i) => scene.furniture.get(i).map(|a| (a.form_id, a.base_id)),
            Self::Actor { index, dist } if dist <= ACTOR_INTERACT_REACH => {
                scene.actors.get(index).map(|a| (a.form_id, a.base_id))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct StickyLookTarget {
    last_hit: Option<LookHit>,
    grace_rem: f32,
}

impl StickyLookTarget {
    const GRACE_SECS: f32 = 0.08;

    fn clear(&mut self) {
        self.last_hit = None;
        self.grace_rem = 0.0;
    }

    fn update(
        &mut self,
        raw: LookHit,
        dt: f32,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        picked_up_refs: &HashSet<u32>,
    ) -> LookHit {
        if !matches!(raw, LookHit::None) {
            self.last_hit = Some(raw);
            self.grace_rem = Self::GRACE_SECS;
            return raw;
        }
        if self.grace_rem > 0.0 {
            self.grace_rem = (self.grace_rem - dt.max(0.0)).max(0.0);
            if let Some(prev) = self.last_hit {
                if Self::still_valid(prev, scene, runtimes, picked_up_refs) {
                    return prev;
                }
            }
        }
        self.last_hit = None;
        LookHit::None
    }

    fn still_valid(
        hit: LookHit,
        scene: &Scene,
        runtimes: &[ActorRuntime],
        picked_up_refs: &HashSet<u32>,
    ) -> bool {
        match hit {
            LookHit::None => false,
            LookHit::Door(i) => i < scene.doors.len(),
            LookHit::SwingDoor(i) => i < scene.swing_doors.len(),
            LookHit::WorldItem(i) => scene
                .world_items
                .get(i)
                .map(|it| !picked_up_refs.contains(&it.form_id))
                .unwrap_or(false),
            LookHit::Container(i) => i < scene.containers.len(),
            LookHit::Activator(i) => i < scene.activators.len(),
            LookHit::Terminal(i) => i < scene.terminals.len(),
            LookHit::Furniture(i) => i < scene.furniture.len(),
            LookHit::Actor { index, .. } => runtimes
                .get(index)
                .map(|rt| rt.state != ActorAiState::Inactive)
                .unwrap_or(false),
        }
    }
}

/// Returns `true` when the player's horizontal capsule overlaps a swinging door's closed doorway AABB.
fn player_overlaps_door_xy(foot_pos: Vec3, radius: f32, door_aabb: &Aabb) -> bool {
    if !door_aabb.is_valid() {
        return false;
    }
    let player_top = foot_pos.z + PLAYER_STAND_HEIGHT;
    if player_top < door_aabb.min.z || foot_pos.z > door_aabb.max.z {
        return false;
    }
    let cx = foot_pos.x.clamp(door_aabb.min.x, door_aabb.max.x);
    let cy = foot_pos.y.clamp(door_aabb.min.y, door_aabb.max.y);
    let dx = foot_pos.x - cx;
    let dy = foot_pos.y - cy;
    let r = radius + 2.0;
    dx * dx + dy * dy <= r * r
}

/// Advance non-XTEL doors, including automatic opening for nearby moving NPCs,
/// capsule-safe closing, collision thresholds and latch sounds.
fn advance_swing_doors(
    scene: &mut Scene,
    esm: &EsmIndex,
    rpg: &RpgState,
    runtimes: &[ActorRuntime],
    player_foot: Vec3,
    dt: f32,
) -> (Vec<f32>, Vec<(String, [f32; 3])>) {
    let mut swing_door_progress: Vec<f32> = Vec::with_capacity(scene.swing_doors.len());
    let mut door_sfx_events: Vec<(String, [f32; 3])> = Vec::new();
    for sd in &mut scene.swing_doors {
        // Lightweight NPC auto-open
        let is_unlocked = rpg.effective_lock(sd.refr_form_id, sd.lock).is_none();
        if !sd.is_open && is_unlocked && rpg.is_ref_enabled(esm, sd.refr_form_id)
            && !rpg.destroyed_refs.contains(&sd.refr_form_id)
            && !rpg.disabled_path_links.contains(&sd.refr_form_id)
            && esm.resolve_object_script(sd.base_id).is_none()
        {
            let dcenter = sd.aabb.center();
            let npc_near = runtimes.iter().any(|rt| {
                rt.is_alive_active()
                    && matches!(
                        rt.state,
                        ActorAiState::Walk | ActorAiState::Follow | ActorAiState::Chase
                    )
                    && (rt.pos.z - sd.aabb.min.z).abs() < 90.0
                    && (rt.pos.x - dcenter.x).hypot(rt.pos.y - dcenter.y) <= 85.0
            });
            if npc_near {
                // A passing actor can move a leaf in this scene without
                // changing the last persistent player or script request.
                sd.is_open = true;
                if let Some(ref sfx) = sd.open_sound_path {
                    door_sfx_events.push((sfx.clone(), dcenter.to_array()));
                }
            }
        }

        let target = if sd.is_open { 1.0f32 } else { 0.0f32 };
        let prev_prog = sd.open_progress;
        let prev_col_open = sd.open_progress > 0.35;
        if (sd.open_progress - target).abs() > 1e-4 {
            let step = dt / sd.open_duration.max(0.25);
            if sd.open_progress < target {
                sd.open_progress = (sd.open_progress + step).min(target);
            } else {
                let next_prog = (sd.open_progress - step).max(target);
                if prev_col_open
                    && next_prog <= 0.38
                    && (player_overlaps_door_xy(player_foot, PLAYER_RADIUS, &sd.aabb)
                        || scene.actors.iter().zip(runtimes.iter()).any(|(a, rt)| {
                            let (radius, _) = actor_capsule_dims(&a.local_aabb, rt.scale_override, a.is_creature);
                            rt.is_alive_active() && player_overlaps_door_xy(rt.pos, radius, &sd.aabb)
                        }))
                {
                    // Pause closing at 0.38 until the player clears the doorway.
                    sd.open_progress = 0.38;
                } else {
                    sd.open_progress = next_prog;
                }
            }
            let now_col_open = sd.open_progress > 0.35;
            if now_col_open != prev_col_open {
                sd.sync_collision(&mut scene.collider, esm, rpg);
            }
            if !sd.is_open && prev_prog > 0.06 && sd.open_progress <= 0.06 {
                if let Some(sfx) = sd
                    .close_sound_path
                    .as_deref()
                    .or(sd.open_sound_path.as_deref())
                {
                    door_sfx_events
                        .push((sfx.to_string(), sd.aabb.center().to_array()));
                }
            }
        }
        swing_door_progress.push(sd.open_progress);
    }
    (swing_door_progress, door_sfx_events)
}

/// Returns `true` when an equipped firearm ejects physical brass shell casings (excludes energy/melee/explosive).
fn weapon_ejects_brass(esm: &EsmIndex, weapon_id: Option<u32>) -> bool {
    let Some(w) = weapon_id.and_then(|id| esm.weapons.get(&id)) else {
        return false;
    };
    if w.is_melee() || w.is_explosive() {
        return false;
    }
    let low = w.edid.to_ascii_lowercase();
    if low.contains("laser")
        || low.contains("plasma")
        || low.contains("flamer")
        || low.contains("gauss")
        || low.contains("tesla")
        || low.contains("incinerator")
        || low.contains("alien")
        || low.contains("recharger")
        || low.contains("euclid")
        || low.contains("missile")
        || low.contains("fatman")
    {
        return false;
    }
    true
}

fn compute_look_hit(
    camera: &Camera,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    picked_up_refs: &HashSet<u32>,
) -> LookHit {
    compute_look_hit_filtered(camera, scene, runtimes, picked_up_refs, |_| true)
}

fn compute_look_hit_filtered(
    camera: &Camera,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    picked_up_refs: &HashSet<u32>,
    is_enabled: impl Fn(u32) -> bool,
) -> LookHit {
    let origin = camera.pos;
    let dir = camera.forward();

    // Hoist wall-occlusion raycast so items/containers/terminals/furniture cannot be picked through solid walls.
    let wall_dist = scene
        .collider
        .raycast_distance(origin, dir, ACTOR_AIM_REACH)
        .unwrap_or(ACTOR_AIM_REACH);
    let door_reach = DOOR_INTERACT_REACH.min(wall_dist + 16.0);
    let item_reach = ITEM_INTERACT_REACH.min(wall_dist + 12.0);
    let cont_reach = CONT_INTERACT_REACH.min(wall_dist + 12.0);
    let act_reach = ACTIVATOR_INTERACT_REACH.min(wall_dist + 12.0);
    let furn_reach = FURNITURE_INTERACT_REACH.min(wall_dist + 12.0);

    let mut best: Option<(f32, LookHit)> = None;

    // 1. Doors (skipping XESP/Disable-hidden doors)
    let mut enabled_door_indices: Vec<usize> = Vec::with_capacity(scene.doors.len());
    let mut door_aabbs: Vec<Aabb> = Vec::with_capacity(scene.doors.len());
    for (idx, d) in scene.doors.iter().enumerate() {
        if is_enabled(d.form_id) {
            enabled_door_indices.push(idx);
            door_aabbs.push(d.aabb);
        }
    }
    if let Some((slot, dt)) = raycast_aabbs(origin, dir, door_reach, &door_aabbs, 10.0) {
        best = Some((dt, LookHit::Door(enabled_door_indices[slot])));
    }

    // 1b. Non-`XTEL` in-cell swinging doors (raycast animated `current_world_aabb()` so open doorways pass through)
    for (idx, sd) in scene.swing_doors.iter().enumerate() {
        if !is_enabled(sd.refr_form_id) {
            continue;
        }
        let dyn_aabb = sd.current_world_aabb();
        if let Some(t) = dyn_aabb.expanded(8.0).intersects_ray(origin, dir, door_reach) {
            if best.map(|(bt, _)| t < bt).unwrap_or(true) {
                best = Some((t, LookHit::SwingDoor(idx)));
            }
        }
    }

    // 2. Loose pickable world items (skipping already picked-up or disabled items)
    for (idx, item) in scene.world_items.iter().enumerate() {
        if picked_up_refs.contains(&item.form_id) || !is_enabled(item.form_id) {
            continue;
        }
        if let Some(t) = item.aabb.expanded(8.0).intersects_ray(origin, dir, item_reach) {
            if best.map(|(bt, _)| t < bt - 6.0).unwrap_or(true) {
                best = Some((t, LookHit::WorldItem(idx)));
            }
        }
    }

    // 3. Containers
    for (idx, cont) in scene.containers.iter().enumerate() {
        if !is_enabled(cont.form_id) {
            continue;
        }
        if let Some(t) = cont.aabb.expanded(6.0).intersects_ray(origin, dir, cont_reach) {
            if best.map(|(bt, _)| t < bt - 4.0).unwrap_or(true) {
                best = Some((t, LookHit::Container(idx)));
            }
        }
    }

    // 3b. Scripted activators, including legacy saves with already-picked references.
    for (idx, act) in scene.activators.iter().enumerate() {
        if !is_enabled(act.form_id)
            || act.name.trim().is_empty()
            || picked_up_refs.contains(&act.form_id)
        {
            continue;
        }
        if let Some(t) = act
            .aabb
            .expanded(10.0)
            .intersects_ray(origin, dir, act_reach)
        {
            if best.map(|(bt, _)| t < bt - 4.0).unwrap_or(true) {
                best = Some((t, LookHit::Activator(idx)));
            }
        }
    }

    // 3c. Computer Terminals (`TERM`)
    for (idx, term) in scene.terminals.iter().enumerate() {
        if !is_enabled(term.form_id) {
            continue;
        }
        if let Some(t) = term
            .aabb
            .expanded(10.0)
            .intersects_ray(origin, dir, act_reach)
        {
            if best.map(|(bt, _)| t < bt - 4.0).unwrap_or(true) {
                best = Some((t, LookHit::Terminal(idx)));
            }
        }
    }

    // 3d. Interactive Furniture (`FURN`: Chairs, Benches, Beds)
    for (idx, furn) in scene.furniture.iter().enumerate() {
        if !is_enabled(furn.form_id) || !matches!(
            furn.kind,
            FurnitureKind::Chair | FurnitureKind::Bench | FurnitureKind::Bed
        ) {
            continue;
        }
        if let Some(t) = furn
            .aabb
            .expanded(8.0)
            .intersects_ray(origin, dir, furn_reach)
        {
            // Loose items / tabletop radios resting on or beside furniture win when closer.
            if best.map(|(bt, _)| t < bt - 8.0).unwrap_or(true) {
                best = Some((t, LookHit::Furniture(idx)));
            }
        }
    }

    // 4. Actors (both close-range Talk/Loot and longer-range combat targeting; skip Inactive!)
    for (idx, rt) in runtimes.iter().enumerate() {
        if rt.state == ActorAiState::Inactive || !scene.actors.get(idx).is_some_and(|a| is_enabled(a.form_id)) {
            continue;
        }
        let reach = if rt.hostile && rt.state != ActorAiState::Dead {
            ACTOR_AIM_REACH.min(wall_dist + 8.0)
        } else {
            ACTOR_INTERACT_REACH.min(wall_dist + 8.0)
        };
        if let Some(t) = rt.world_aabb.expanded(6.0).intersects_ray(origin, dir, reach) {
            // Prefer doors/items/containers only when closer than actor
            if best.map(|(bt, _)| t < bt).unwrap_or(true) {
                best = Some((t, LookHit::Actor { index: idx, dist: t }));
            }
        }
    }

    best.map(|(_, h)| h).unwrap_or(LookHit::None)
}

#[derive(Clone, Copy, Debug)]
enum LootSource {
    Container(usize),
    Actor(usize),
}

#[derive(Clone)]
struct PipBoyState {
    tab: PipBoyTab,
    stats_sub: u8,
    stats_selected: usize,
    item_cat_idx: usize,
    item_selected: usize,
    item_qty: u32,
    data_sub: u8,
    data_selected: usize,
    note_selected: usize,
    note_scroll: usize,
    radio_selected: usize,
    challenge_selected: usize,
    map_zoom: f32,
    map_pan: [f32; 2],
    map_mode: PipBoyMapMode,
    world_map_selected: usize,
    world_map_block_msg: Option<String>,
    status: String,
}

impl Default for PipBoyState {
    fn default() -> Self {
        Self {
            tab: PipBoyTab::Items,
            stats_sub: 0,
            stats_selected: 0,
            item_cat_idx: 0,
            item_selected: 0,
            item_qty: 1,
            data_sub: 0,
            data_selected: 0,
            note_selected: 0,
            note_scroll: 0,
            radio_selected: 0,
            challenge_selected: 0,
            map_zoom: 1.0,
            map_pan: [0.0, 0.0],
            map_mode: PipBoyMapMode::Local,
            world_map_selected: 0,
            world_map_block_msg: None,
            status: String::new(),
        }
    }
}

struct CompanionWheelOverlayState {
    companion_ref_id: u32,
    actor_idx: Option<usize>,
    selected_slot: usize,
    status: String,
}

struct CompanionTransferOverlayState {
    companion_ref_id: u32,
    actor_idx: Option<usize>,
    active_pane: u8,
    player_selected: usize,
    companion_selected: usize,
    status: String,
}

struct LootOverlayState {
    source: LootSource,
    selected: usize,
    /// `0` = Container (Take), `1` = Inventory (Store/Deposit).
    active_pane: u8,
    player_selected: usize,
    qty: u32,
    status: String,
}

impl LootOverlayState {
    fn new(source: LootSource) -> Self {
        Self {
            source,
            selected: 0,
            active_pane: 0,
            player_selected: 0,
            qty: 1,
            status: String::new(),
        }
    }
}

fn step_quantity(cur: u32, max: u32, dir: i32) -> u32 {
    let m = max.max(1);
    if m <= 1 {
        return 1;
    }
    let mut stops = vec![1u32];
    for &v in &[5u32, 10, 25, 50] {
        if v < m {
            stops.push(v);
        }
    }
    stops.push(m);
    let c = cur.clamp(1, m);
    if dir > 0 {
        stops.iter().copied().find(|&v| v > c).unwrap_or(1)
    } else {
        stops.iter().rev().copied().find(|&v| v < c).unwrap_or(m)
    }
}

fn build_chargen_trait_rows(esm: &EsmIndex, rpg: &RpgState, lang: UiLang) -> Vec<CharGenTraitRow> {
    let esm_traits = eligible_esm_traits(esm);
    let is_zh = lang.is_zh();
    if !esm_traits.is_empty() {
        return esm_traits
            .into_iter()
            .map(|et| {
                let mapped = Trait::from_edid(&et.edid);
                let trait_id = mapped.map(|t| t.id());
                let name = if let Some(p) = esm.perks.get(&et.form_id) {
                    localized_esm_perk_name(p, is_zh)
                } else {
                    trait_id
                        .map(|id| lang.trait_name(id).to_string())
                        .unwrap_or_else(|| et.name.clone())
                };
                let short_effect = trait_id
                    .map(|id| lang.trait_short_effect(id).to_string())
                    .unwrap_or_else(|| et.desc.lines().next().unwrap_or("").trim().to_string());
                let desc = if !et.desc.trim().is_empty() {
                    et.desc.trim().to_string()
                } else {
                    trait_id
                        .map(|id| lang.trait_desc(id).to_string())
                        .unwrap_or_default()
                };
                let picked = mapped.map(|t| rpg.has_trait(t)).unwrap_or(false)
                    || rpg.esm_perks.get(&et.form_id).copied().unwrap_or(0) > 0;
                CharGenTraitRow {
                    form_id: et.form_id,
                    trait_id,
                    name,
                    short_effect,
                    desc,
                    picked,
                }
            })
            .collect();
    }
    Trait::ALL
        .iter()
        .map(|&t| {
            let id = t.id();
            CharGenTraitRow {
                form_id: 0,
                trait_id: Some(id),
                name: lang.trait_name(id).to_string(),
                short_effect: lang.trait_short_effect(id).to_string(),
                desc: lang.trait_desc(id).to_string(),
                picked: rpg.has_trait(t),
            }
        })
        .collect()
}

#[derive(Clone, Debug)]
struct CharGenOverlayState {
    step: u8,
    /// When triggered by an authentic Bethesda `SCDA` hook (`GetPlayerName`, `ShowRaceMenu`,
    /// `ShowLoveTesterMenuParams`, `SetTagSkills`, `ShowTraitMenu`), completes only that step
    /// and returns control to `ScriptDirector`. `None` runs the full 3-step wizard (`--cheats`).
    hook_mode: Option<CharGenHookRequest>,
    special_budget: i32,
    special: [u8; 7],
    special_selected: usize,
    tag_skills: [bool; 13],
    skill_selected: usize,
    courier_name: String,
    name_preset_idx: usize,
    custom_name_editing: bool,
    vkbd_cursor: usize,
    trait_rows: Vec<CharGenTraitRow>,
    step3_selected: usize,
    custom_title: Option<String>,
    status: String,
}

impl CharGenOverlayState {
    fn from_rpg_with_lang(rpg: &RpgState, lang: UiLang) -> Self {
        let sum: u32 = rpg.special.iter().map(|&v| v as u32).sum();
        let special = if sum <= 40 {
            rpg.special
        } else {
            [5, 6, 5, 6, 6, 6, 6]
        };
        let trait_rows = Trait::ALL
            .iter()
            .map(|&t| {
                let id = t.id();
                CharGenTraitRow {
                    form_id: 0,
                    trait_id: Some(id),
                    name: lang.trait_name(id).to_string(),
                    short_effect: lang.trait_short_effect(id).to_string(),
                    desc: lang.trait_desc(id).to_string(),
                    picked: rpg.has_trait(t),
                }
            })
            .collect();
        let presets = if lang.is_zh() {
            COURIER_NAME_PRESETS_ZH
        } else {
            COURIER_NAME_PRESETS_EN
        };
        let (courier_name, name_preset_idx) = if rpg.courier_name.trim().is_empty()
            || rpg.courier_name == "Courier Six"
        {
            (presets[0].to_string(), 0)
        } else if let Some(idx) = presets
            .iter()
            .position(|&p| p.eq_ignore_ascii_case(&rpg.courier_name))
            .or_else(|| {
                COURIER_NAME_PRESETS_EN
                    .iter()
                    .position(|&p| p.eq_ignore_ascii_case(&rpg.courier_name))
            })
        {
            (presets[idx].to_string(), idx)
        } else {
            (rpg.courier_name.clone(), 3)
        };
        Self {
            step: 0,
            hook_mode: None,
            special_budget: 40,
            special,
            special_selected: 0,
            tag_skills: rpg.tag_skills,
            skill_selected: 0,
            courier_name,
            name_preset_idx,
            custom_name_editing: false,
            vkbd_cursor: 0,
            trait_rows,
            step3_selected: 0,
            custom_title: None,
            status: String::new(),
        }
    }

    fn populate_traits(&mut self, esm: &EsmIndex, rpg: &RpgState, lang: UiLang) {
        self.trait_rows = build_chargen_trait_rows(esm, rpg, lang);
    }

    fn set_trait_picked(&mut self, t: Trait, on: bool) {
        let tid = t.id();
        if let Some(row) = self.trait_rows.iter_mut().find(|r| r.trait_id == Some(tid)) {
            row.picked = on;
        }
    }

    /// Construct a single-step overlay directly from a Bethesda `SCDA` CharGen hook.
    fn from_hook(hook: CharGenHookRequest, rpg: &RpgState, lang: UiLang) -> Self {
        let mut st = Self::from_rpg_with_lang(rpg, lang);
        match hook {
            CharGenHookRequest::Name | CharGenHookRequest::Race => {
                st.step = 2;
                st.step3_selected = 0;
                st.status = lang
                    .pick(
                        "Choose your Courier name ([Enter/A] or [X] to confirm).",
                        "选择信使姓名（按 [Enter/A] 或 [X] 确认继续）。",
                    )
                    .to_string();
            }
            CharGenHookRequest::Special { points } => {
                st.step = 0;
                let budget = if points >= 7 { points.min(70) as i32 } else { 40 };
                st.special_budget = budget;
                let cur_sum: i32 = st.special.iter().map(|&v| v as i32).sum();
                if cur_sum > budget {
                    st.special = [5, 5, 5, 5, 5, 5, 5];
                }
            }
            CharGenHookRequest::TagSkills { .. } => {
                st.step = 1;
                // Pre-populated with the exact 3 Tag Skills computed by real `VCG01TestSCRIPT`!
                st.tag_skills = rpg.tag_skills;
                let tagged = st.tag_skills.iter().filter(|&&b| b).count();
                if tagged == 3 {
                    st.status = lang
                        .pick(
                            "3 Tag Skills recommended by your test results — press [Enter/X] to confirm.",
                            "测试结果推荐了 3 项专长技能 — 按 [Enter/X] 确认。",
                        )
                        .to_string();
                }
            }
            CharGenHookRequest::Traits => {
                st.step = 2;
                st.step3_selected = 1;
                st.status = lang
                    .pick(
                        "Select up to 2 classic Mojave Traits, then press [Enter/X] to confirm.",
                        "可选最多 2 项经典莫哈韦特质，按 [Enter/X] 确认完成。",
                    )
                    .to_string();
            }
        }
        st.hook_mode = Some(hook);
        st
    }

    fn cycle_name_preset(&mut self, delta: i32, lang: UiLang) {
        let next = (self.name_preset_idx as i32 + delta).rem_euclid(4) as usize;
        self.name_preset_idx = next;
        let presets = if lang.is_zh() {
            COURIER_NAME_PRESETS_ZH
        } else {
            COURIER_NAME_PRESETS_EN
        };
        if next < 3 {
            self.courier_name = presets[next].to_string();
            self.custom_name_editing = false;
        } else {
            self.custom_name_editing = true;
            if presets.iter().any(|&p| p == self.courier_name) {
                self.courier_name = "Courier".to_string();
            }
        }
    }

    fn chosen_traits(&self) -> Vec<Trait> {
        let mut out = Vec::with_capacity(2);
        for row in &self.trait_rows {
            if row.picked {
                if let Some(t) = row.trait_id.and_then(Trait::from_id) {
                    out.push(t);
                }
            }
        }
        out
    }

    fn sync_esm_traits(&self, rpg: &mut RpgState) {
        for row in &self.trait_rows {
            if row.form_id != 0 {
                rpg.esm_perks.remove(&row.form_id);
            }
        }
        for row in &self.trait_rows {
            if row.picked && row.form_id != 0 {
                rpg.esm_perks.insert(row.form_id, 1);
            }
        }
    }

    fn points_remaining(&self) -> i32 {
        let spent: i32 = self.special.iter().map(|&v| v as i32).sum();
        self.special_budget - spent
    }

    fn preview_skills(&self, rpg: &RpgState) -> [u8; 13] {
        let mut out = [0u8; 13];
        for sk in Skill::ALL {
            let idx = sk.index();
            let base = compute_base_skill(self.special, sk) as u16;
            let tag = if self.tag_skills[idx] { 15 } else { 0 };
            let spent = rpg.skill_points_spent[idx] as u16;
            out[idx] = (base + tag + spent).min(100) as u8;
        }
        out
    }

    fn to_ui(&self, rpg: &RpgState) -> CharGenUiState {
        let lvl_bonus = rpg.level.saturating_sub(1) as f32;
        let small_frame = self
            .trait_rows
            .iter()
            .any(|r| r.picked && r.trait_id == Some(Trait::SmallFrame.id()));
        let kamikaze = self
            .trait_rows
            .iter()
            .any(|r| r.picked && r.trait_id == Some(Trait::Kamikaze.id()));
        let eff_agi = if small_frame {
            (self.special[5] + 1).min(10)
        } else {
            self.special[5]
        };
        let max_hp = 95.0
            + (self.special[2] as f32) * 5.0
            + lvl_bonus * 15.0
            + (rpg.perk_count(Perk::LifeGiver) as f32) * 30.0;
        let max_ap = 65.0 + (eff_agi as f32) * 4.0 + lvl_bonus * 5.0 + if kamikaze { 10.0 } else { 0.0 };
        let carry_wt = (150.0
            + (self.special[0] as f32) * 10.0
            + (rpg.perk_count(Perk::StrongBack) as f32) * 50.0
            - if small_frame { 15.0 } else { 0.0 })
            .max(50.0);
        CharGenUiState {
            step: self.step,
            special: self.special,
            points_remaining: self.points_remaining(),
            special_selected: self.special_selected,
            tag_skills: self.tag_skills,
            skill_values: self.preview_skills(rpg),
            skill_selected: self.skill_selected,
            courier_name: self.courier_name.clone(),
            name_preset_idx: self.name_preset_idx,
            custom_name_editing: self.custom_name_editing,
            vkbd_cursor: self.vkbd_cursor,
            trait_rows: self.trait_rows.clone(),
            step3_selected: self.step3_selected,
            custom_title: self.custom_title.clone(),
            max_hp_preview: max_hp,
            max_ap_preview: max_ap,
            carry_weight_preview: carry_wt,
            status_line: self.status.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct LevelUpOverlayState {
    step: u8,
    points_remaining: u32,
    base_skills: [u8; 13],
    added_skills: [u8; 13],
    skill_selected: usize,
    perk_selected: usize,
    esm_perks: Vec<LevelUpPerkRow>,
    has_pending_perk: bool,
    status: String,
}

impl LevelUpOverlayState {
    fn from_rpg_with_esm(
        esm: &EsmIndex,
        rpg: &RpgState,
        cell_form_id: Option<u32>,
        lang: UiLang,
    ) -> Self {
        let is_zh = lang.is_zh();
        let esm_perks: Vec<LevelUpPerkRow> = eligible_esm_perks(esm, rpg, cell_form_id)
            .into_iter()
            .map(|ep| {
                let name = esm
                    .perks
                    .get(&ep.form_id)
                    .map(|p| localized_esm_perk_name(p, is_zh))
                    .unwrap_or(ep.name);
                let rank_label = if is_zh {
                    format!("等级 {}/{}", ep.current_rank + 1, ep.max_ranks)
                } else {
                    format!("Rank {}/{}", ep.current_rank + 1, ep.max_ranks)
                };
                LevelUpPerkRow {
                    form_id: ep.form_id,
                    name,
                    desc: ep.desc,
                    min_level: ep.min_level,
                    rank_label,
                }
            })
            .collect();
        Self {
            step: if rpg.pending_skill_points > 0 { 0 } else { 1 },
            points_remaining: rpg.pending_skill_points,
            base_skills: rpg.all_base_skills(),
            added_skills: [0; 13],
            skill_selected: 0,
            perk_selected: 0,
            esm_perks,
            has_pending_perk: rpg.pending_perks > 0,
            status: String::new(),
        }
    }

    fn to_ui(&self, rpg: &RpgState) -> LevelUpUiState {
        LevelUpUiState {
            step: self.step,
            new_level: rpg.level,
            points_remaining: self.points_remaining,
            base_skills: self.base_skills,
            added_skills: self.added_skills,
            skill_selected: self.skill_selected,
            perk_selected: self.perk_selected,
            owned_perks: rpg.perks.iter().map(|p| p.id()).collect(),
            esm_perks: self.esm_perks.clone(),
            has_pending_perk: self.has_pending_perk,
            status_line: self.status.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DialogueCamState {
    saved_yaw: f32,
    saved_pitch: f32,
    saved_fov: f32,
    actor_idx: usize,
    restoring: bool,
}

/// Modal Fallout `MESG` dialog box state (Pip-Boy grant, V.A.T.S. tip, tutorial boxes).
#[derive(Clone, Debug)]
pub(crate) struct MessageBoxState {
    /// Present only for a modal built from an actual MESG record.
    pub record_id: Option<u32>,
    pub title: String,
    pub body: String,
    pub buttons: Vec<String>,
    pub button_indices: Vec<i32>,
    pub selected: usize,
    pub icon_path: Option<String>,
}

impl MessageBoxState {
    fn record_body(m: &openbryo_formats::esm::MessageRecord) -> String {
        let body = m.cleaned_desc();
        if body.is_empty() { m.edid.clone() } else { body }
    }

    fn matches_record(&self, m: &openbryo_formats::esm::MessageRecord) -> bool {
        self.record_id == Some(m.form_id) && self.body == Self::record_body(m)
            && (m.title.trim().is_empty() || self.title == m.title.trim())
    }

    fn to_ui(&self) -> MessageBoxUiState {
        MessageBoxUiState {
            title: self.title.clone(),
            body: self.body.clone(),
            buttons: self.buttons.clone(),
            selected: self.selected,
            icon_path: self.icon_path.clone(),
        }
    }
}

const CHEATS_ROW_COUNT: usize = 10;
const CHEATS_QUEST_PRESET_COUNT: usize = 3;

#[derive(Clone, Debug, Default)]
struct CheatsOverlayState {
    selected: usize,
    teleport_idx: usize,
    quest_idx: usize,
    status: String,
}

impl CheatsOverlayState {
    fn move_selection(&mut self, delta: i32) {
        let n = CHEATS_ROW_COUNT as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }

    fn cycle_teleport(&mut self, delta: i32) {
        let n = FAST_TRAVEL_LOCATIONS.len().max(1) as i32;
        self.teleport_idx = ((self.teleport_idx as i32 + delta).rem_euclid(n)) as usize;
    }

    fn cycle_quest(&mut self, delta: i32) {
        let n = CHEATS_QUEST_PRESET_COUNT as i32;
        self.quest_idx = ((self.quest_idx as i32 + delta).rem_euclid(n)) as usize;
    }

    fn quest_label(&self, lang: UiLang) -> &'static str {
        match self.quest_idx % CHEATS_QUEST_PRESET_COUNT {
            0 => lang.pick("Sunny Tutorial (VCG02)", "桑妮射击教学 (VCG02)"),
            1 => lang.pick("Ghost Town Gunfight (VMS16)", "鬼镇枪战 (VMS16)"),
            _ => lang.pick("Run Goodsprings Run (Evil)", "邪恶占领清泉镇 (VMS16b)"),
        }
    }

    fn to_ui(&self, rpg: &RpgState, hour: f32, lang: UiLang) -> CheatsUiState {
        let ft = FAST_TRAVEL_LOCATIONS
            .get(self.teleport_idx)
            .unwrap_or(&FAST_TRAVEL_LOCATIONS[0]);
        let teleport_label = if lang.is_zh() {
            frontend::localized_location_name(ft.label, lang)
        } else {
            ft.label.to_string()
        };
        CheatsUiState {
            selected: self.selected,
            god_mode: rpg.god_mode,
            has_pipboy: rpg.has_pipboy,
            teleport_idx: self.teleport_idx,
            teleport_count: FAST_TRAVEL_LOCATIONS.len(),
            teleport_label,
            quest_idx: self.quest_idx,
            quest_count: CHEATS_QUEST_PRESET_COUNT,
            quest_label: self.quest_label(lang).to_string(),
            game_hour: hour,
            caps: rpg.caps,
            level: rpg.level,
            status_line: self.status.clone(),
        }
    }
}

struct PickpocketOverlayState {
    actor_idx: usize,
    mode: PickpocketMode,
    selected: usize,
    status: String,
}

struct WeaponModOverlayState {
    weapon_id: u32,
    selected: usize,
    status: String,
    return_pipboy: PipBoyState,
}

enum AppOverlay {
    None,
    MainMenu(MainMenuState),
    IntroCinematic(IntroCinematicState),
    IntroVideo(IntroVideoState),
    MessageBox(MessageBoxState),
    Dialogue(DialogueSession),
    CharGen(CharGenOverlayState),
    LevelUp(LevelUpOverlayState),
    PipBoy(PipBoyState),
    WeaponMod(WeaponModOverlayState),
    Loot(LootOverlayState),
    Pickpocket(PickpocketOverlayState),
    SleepWait(SleepWaitState),
    Vats {
        session: VatsSession,
        status: String,
    },
    Barter {
        session: BarterSession,
        status: String,
        qty: u32,
    },
    NpcRepair(NpcRepairSession),
    Lockpick(LockpickSession),
    Terminal(TerminalHackSession),
    Craft(CampfireCraftSession),
    Pause(PauseMenuState),
    Cheats(CheatsOverlayState),
    SaveLoad(SaveLoadOverlayState),
    Settings(SettingsOverlayState),
    Death(DeathOverlayState),
    Ending(EndingOverlayState),
    CompanionWheel(CompanionWheelOverlayState),
    CompanionTransfer(CompanionTransferOverlayState),
    Caravan(CaravanSession),
    Casino {
        session: CasinoSession,
        cashier_selected: usize,
    },
}

impl AppOverlay {
    /// Map this active overlay to its canonical Fallout: New Vegas `MenuMode` ID (`None` for live gameplay/title).
    fn menu_mode_id(&self) -> Option<u32> {
        match self {
            Self::None
            | Self::MainMenu(_)
            | Self::IntroCinematic(_)
            | Self::IntroVideo(_) => None,
            Self::MessageBox(_) => Some(1001),
            Self::PipBoy(_) => Some(1002),
            Self::Loot(_) | Self::Pickpocket(_) | Self::CompanionTransfer(_) => Some(1008),
            Self::Dialogue(_) => Some(1009),
            Self::SleepWait(_) => Some(1012),
            Self::Pause(_)
            | Self::Cheats(_)
            | Self::SaveLoad(_)
            | Self::Settings(_)
            | Self::Death(_)
            | Self::Ending(_) => Some(1013),
            Self::Lockpick(_) => Some(1014),
            Self::LevelUp(_) => Some(1027),
            Self::WeaponMod(_) | Self::NpcRepair(_) => Some(1034),
            Self::CharGen(cg) => match cg.hook_mode {
                Some(CharGenHookRequest::Name) => Some(1034),
                Some(CharGenHookRequest::Special { .. }) => Some(1060),
                Some(CharGenHookRequest::Race)
                | Some(CharGenHookRequest::TagSkills { .. })
                | Some(CharGenHookRequest::Traits)
                | None => Some(1036),
            },
            Self::Barter { .. } => Some(1053),
            Self::Vats { .. } => Some(1056),
            Self::Terminal(_) => Some(1057),
            Self::CompanionWheel(_) => Some(1075),
            Self::Craft(_) => Some(1077),
            Self::Caravan(_) => Some(1083),
            Self::Casino { .. } => Some(1085),
        }
    }
}

/// Build a `MessageBoxState` directly from a real `FalloutNV.esm` `MESG` FormID triggered by
/// an `SCDA` `ShowMessage` opcode (with localized fallback title/buttons).
pub(crate) fn build_mesg_from_esm(
    esm: &EsmIndex, mesg_id: u32, lang: UiLang, rpg: &RpgState, cell_id: Option<u32>,
) -> MessageBoxState {
    if let Some(m) = esm.messages.get(&mesg_id) {
        let title = if !m.title.trim().is_empty() {
            m.title.trim().to_string()
        } else {
            lang.pick("Notice", "提示").to_string()
        };
        let body = MessageBoxState::record_body(m);
        // MESG evaluates its buttons against the player, including item-count gates.
        let ctx = rpg.build_condition_context(openbryo_world::polish::PLAYER_BASE_ID, None, false, cell_id);
        let visible = m.visible_button_indices(esm, &ctx);
        let mut buttons: Vec<_> = visible.iter().map(|&i| m.buttons[i].clone()).collect();
        let mut button_indices: Vec<_> = visible.iter().map(|&i| i as i32).collect();
        if buttons.is_empty() {
            buttons.push(lang.pick("OK", "确定").to_string());
            // Never dispatch a hidden command through the synthetic dismiss button.
            button_indices.push(if m.buttons.is_empty() { 0 } else { -1 });
        }
        let icon_path = esm.resolve_message_icon(m).map(str::to_string);
        MessageBoxState {
            record_id: Some(mesg_id),
            title,
            body,
            buttons,
            button_indices,
            selected: 0,
            icon_path,
        }
    } else {
        MessageBoxState {
            record_id: None,
            title: lang.pick("Mojave Notice", "莫哈韦提示").to_string(),
            body: format!("Message 0x{mesg_id:08x}"),
            buttons: vec![lang.pick("OK", "确定").to_string()],
            button_indices: vec![0],
            selected: 0,
            icon_path: None,
        }
    }
}

fn rep_banner_to_ui(ev: &ReputationBannerEvent, lang: UiLang, alpha: f32) -> ReputationBannerUi {
    ReputationBannerUi {
        faction_name: if lang.is_zh() {
            ev.faction_name_zh.clone()
        } else {
            ev.faction_name_en.clone()
        },
        delta_label: if lang.is_zh() {
            ev.delta_label_zh.to_string()
        } else {
            ev.delta_label_en.to_string()
        },
        standing_title: if lang.is_zh() {
            ev.title_zh.to_string()
        } else {
            ev.title_en.to_string()
        },
        is_positive: ev.is_positive,
        alpha,
    }
}

/// Active loaded 3D world state (lazily created ONLY after leaving the Main Title Screen,
/// keeping boot-to-title instant `< 0.5s` on handheld hardware!).
struct ActiveWorld {
    scene: Scene,
    world_streamer: Option<WorldStreamer>,
    runtimes: Vec<ActorRuntime>,
    radiant: RadiantAiState,
    director: ScriptDirector,
    /// Entry and modal effects awaiting a live world frame.
    pending_world_events: Option<Box<DirectorTickOutput>>,
    player: PlayerController,
    current_cell: String,
    world_edid: String,
    pub third_person: bool,
    pub third_person_dist: f32,
    player_actor: Option<ActorInstance>,
    player_actor_key: (bool, Option<u32>, Option<u32>, bool),
    player_anim: ActorAnimState,
    player_skin_bufs: Vec<Vec<Vertex>>,
    player_last_pos: Vec3,
    player_last_pos_valid: bool,
    active_radio_station_id: Option<u32>,
}

fn build_frontend_hud_state(
    overlay: &AppOverlay,
    settings: &UserSettings,
    hardcore_mode: bool,
    lang: UiLang,
    toast: Option<&str>,
) -> HudState {
    let ui_overlay = match overlay {
        AppOverlay::MainMenu(mm) => UiOverlay::MainMenu(mm.to_ui(lang)),
        AppOverlay::IntroCinematic(intro) => UiOverlay::IntroCinematic(intro.to_ui(lang)),
        AppOverlay::IntroVideo(vid) => UiOverlay::IntroCinematic(vid.to_ui()),
        AppOverlay::SaveLoad(sl) => UiOverlay::SaveLoad(sl.to_ui(lang)),
        AppOverlay::Settings(st) => UiOverlay::Settings(st.to_ui(settings, hardcore_mode)),
        AppOverlay::Death(d) => UiOverlay::Death(d.to_ui(lang)),
        AppOverlay::Ending(e) => UiOverlay::Ending(e.to_ui()),
        _ => UiOverlay::None,
    };
    HudState {
        lang,
        toast: toast.map(ToString::to_string),
        overlay: ui_overlay,
        ..Default::default()
    }
}

#[allow(clippy::too_many_arguments)]
fn show_loading_art(
    present: bool,
    window: &SdlWindow,
    renderer: &mut Renderer,
    picker: &mut LoadingScreenPicker,
    esm: &EsmIndex,
    lang: UiLang,
    dest_name: &str,
    vfs: &Vfs,
    tex_pack: Option<&openbryo_pack::obtex::TexturePack>,
) {
    if !present {
        return;
    }
    let (dw, dh) = window.drawable_size();
    let (tex_path, loading_ui) = picker.next_screen(esm, lang, dest_name, vfs, tex_pack);
    renderer.render_loading_screen_art(dw, dh, lang, &tex_path, vfs, tex_pack, loading_ui);
    window.swap();
}


/// Analog stick menu repeater with clean deadzone hysteresis and auto-repeat debounce so
/// handheld players can navigate every menu naturally with either D-Pad or Left Stick.
#[derive(Clone, Debug, Default)]
struct MenuStickRepeater {
    dir_x: i8,
    dir_y: i8,
    timer_x: f32,
    timer_y: f32,
}

impl MenuStickRepeater {
    const ACTIVATE: f32 = 0.55;
    const RELEASE: f32 = 0.35;
    const INITIAL_DELAY: f32 = 0.34;
    const REPEAT_INTERVAL: f32 = 0.13;

    fn reset(&mut self) {
        self.dir_x = 0;
        self.dir_y = 0;
        self.timer_x = 0.0;
        self.timer_y = 0.0;
    }

    /// Returns `(up, down, left, right)` edge pulses for the current frame.
    fn update(&mut self, dt: f32, axis_x: f32, axis_y: f32) -> (bool, bool, bool, bool) {
        let step_axis = |val: f32, cur: &mut i8, timer: &mut f32| -> i8 {
            let next_dir = if *cur == 0 {
                if val > Self::ACTIVATE {
                    1
                } else if val < -Self::ACTIVATE {
                    -1
                } else {
                    0
                }
            } else if (*cur > 0 && val < Self::RELEASE) || (*cur < 0 && val > -Self::RELEASE) {
                0
            } else {
                *cur
            };

            if next_dir == 0 {
                *cur = 0;
                *timer = 0.0;
                0
            } else if next_dir != *cur {
                *cur = next_dir;
                *timer = Self::INITIAL_DELAY;
                next_dir
            } else {
                *timer -= dt;
                if *timer <= 0.0 {
                    *timer = Self::REPEAT_INTERVAL;
                    next_dir
                } else {
                    0
                }
            }
        };

        let dx = step_axis(axis_x, &mut self.dir_x, &mut self.timer_x);
        let dy = step_axis(axis_y, &mut self.dir_y, &mut self.timer_y);
        (dy < 0, dy > 0, dx < 0, dx > 0)
    }
}

fn build_vats_ui(
    esm: &EsmIndex,
    scene: &Scene,
    player: &PlayerController,
    rpg: &RpgState,
    runtimes: &[ActorRuntime],
    vats: &VatsSession,
    status: &str,
) -> VatsUiState {
    let aidx = vats.current_actor_idx();
    let actor = &scene.actors[aidx];
    let rt = &runtimes[aidx];
    let cam_pos = player.eye_pos();
    let dist = rt.world_aabb.center().sub(cam_pos).length();
    let stats = vats.part_stats_with_esm(Some(esm), cam_pos, scene, runtimes, rpg);
    let parts = stats
        .iter()
        .map(|st| {
            let qcount = vats
                .queued
                .iter()
                .filter(|q| q.actor_idx == aidx && q.part == st.part)
                .count();
            let mult_label = format!("{:.2}x", st.damage_mult);
            VatsPartRow {
                label: st.part.label().to_string(),
                hit_chance: st.hit_chance,
                damage: st.projected_damage,
                mult_label,
                queued_count: qcount,
            }
        })
        .collect();
    let queued_labels = vats
        .queued
        .iter()
        .map(|q| format!("{} {}%", q.part.label(), q.hit_chance))
        .collect();
    let ammo_label = match rpg.equipped_weapon_ammo_status(esm) {
        Some((_, clip, res, false)) => format!("{clip}/{res}"),
        _ => "MELEE".to_string(),
    };
    VatsUiState {
        target_name: actor.name.clone(),
        target_idx: vats.selected_target,
        target_count: vats.targets.len(),
        distance: dist,
        target_hp: rt.hp,
        target_max_hp: rt.max_hp,
        projected_damage: vats.projected_damage_on_target(aidx),
        parts,
        selected_part: vats.selected_part,
        queued_labels,
        executing_idx: if vats.executing {
            Some(vats.exec_index.min(vats.queued.len().saturating_sub(1)))
        } else {
            None
        },
        ap_current: rpg.ap,
        ap_remaining: vats.remaining_ap(rpg),
        ap_max: rpg.max_ap,
        ap_cost: vats.ap_cost_per_shot,
        weapon_name: vats.weapon_name.clone(),
        ammo_label,
        status_line: status.to_string(),
    }
}

fn build_barter_ui(
    esm: &EsmIndex,
    rpg: &RpgState,
    barter: &BarterSession,
    status: &str,
    qty: u32,
    lang: UiLang,
) -> BarterUiState {
    let m_caps = barter.merchant_caps(rpg);
    let eff_qty = qty.max(1);
    let player_rows = rpg
        .inventory
        .iter()
        .map(|it| {
            let price = barter.sell_price(esm, rpg, it.form_id);
            BarterRow {
                name: esm.item_display_name(it.form_id),
                count: it.count,
                price,
                weight: esm.item_weight(it.form_id),
                affordable: m_caps >= price,
            }
        })
        .collect();
    let merchant_rows = barter
        .merchant_stock(rpg)
        .iter()
        .map(|it| {
            let price = barter.buy_price(esm, rpg, it.form_id);
            BarterRow {
                name: esm.item_display_name(it.form_id),
                count: it.count,
                price,
                weight: esm.item_weight(it.form_id),
                affordable: rpg.caps >= price,
            }
        })
        .collect();
    let default_status = match barter.active_pane {
        BarterPane::Merchant => barter
            .merchant_stock(rpg)
            .get(barter.merchant_selected)
            .map(|it| {
                let n = esm.item_display_name(it.form_id);
                let p = barter.buy_price(esm, rpg, it.form_id);
                let wt = esm.item_weight(it.form_id);
                match lang {
                    UiLang::En => format!("BUY {n} for {p} Caps (WT {wt:.1})"),
                    UiLang::Zh => format!("购买 {n}：{p} 瓶盖 (重量 {wt:.1})"),
                }
            })
            .unwrap_or_default(),
        BarterPane::Player => rpg
            .inventory
            .get(barter.player_selected)
            .map(|it| {
                let n = esm.item_display_name(it.form_id);
                let p = barter.sell_price(esm, rpg, it.form_id);
                let wt = esm.item_weight(it.form_id);
                match lang {
                    UiLang::En => format!("SELL {n} for {p} Caps (WT {wt:.1})"),
                    UiLang::Zh => format!("出售 {n}：{p} 瓶盖 (重量 {wt:.1})"),
                }
            })
            .unwrap_or_default(),
    };
    let discount_pct = (100 - barter.price_scale_pct).max(0);
    BarterUiState {
        merchant_name: barter.merchant_name.clone(),
        discount_pct,
        player_caps: rpg.caps,
        merchant_caps: m_caps,
        active_pane: match barter.active_pane {
            BarterPane::Player => 0,
            BarterPane::Merchant => 1,
        },
        player_rows,
        player_selected: barter.player_selected,
        merchant_rows,
        merchant_selected: barter.merchant_selected,
        offers_repair: npc_offers_repair(esm, barter.merchant_base_id),
        qty: eff_qty,
        status_line: if status.is_empty() {
            default_status
        } else {
            status.to_string()
        },
    }
}

fn build_npc_repair_ui(esm: &EsmIndex, rpg: &RpgState, nr: &NpcRepairSession) -> NpcRepairUiState {
    let entries = nr.repairable_items(esm, rpg);
    let rows = entries
        .into_iter()
        .map(|e| NpcRepairRowUi {
            name: e.name,
            equipped: e.equipped,
            cur_cond: e.cur_cond.round().clamp(0.0, 100.0) as u8,
            target_cond: e.target_cond.round().clamp(0.0, 100.0) as u8,
            cost: e.cost,
            affordable: rpg.caps >= e.cost,
        })
        .collect();
    NpcRepairUiState {
        merchant_name: nr.merchant_name.clone(),
        repair_cap: nr.repair_cap,
        player_caps: rpg.caps,
        rows,
        selected: nr.selected,
        status_line: nr.status.clone(),
    }
}

fn lock_prompt(name: &str, level: u8, lang: UiLang) -> String {
    format!("[A/E] {} {} [{}]", lang.pick("Unlock", "撬锁"), name, lock_label(level, lang.is_zh()))
}

fn build_lockpick_ui(
    esm: &EsmIndex,
    rpg: &RpgState,
    lp: &LockpickSession,
    lang: UiLang,
) -> LockpickUiState {
    let player_skill = rpg.skill(Skill::Lockpick);
    let diff = lock_label(lp.lock.level, lang.is_zh()).to_string();
    LockpickUiState {
        target_name: lp.target_name.clone(),
        difficulty_label: diff,
        lock_level: lp.lock.level,
        player_skill,
        bobby_pins: rpg.bobby_pin_count(esm),
        pin_angle_deg: lp.pin_angle_deg,
        cylinder_turn: lp.cylinder_turn,
        pin_stress: lp.pin_stress,
        binding: lp.is_binding,
        unlocked: lp.cylinder_turn >= 0.995,
        status_line: lp.status_hint.clone(),
    }
}

fn build_terminal_ui(term: &TerminalHackSession, lang: UiLang) -> TerminalUiState {
    let difficulty_label = match term.difficulty {
        0 => lang.pick("Very Easy", "极易"),
        1 => lang.pick("Easy", "简单"),
        2 => lang.pick("Average", "普通"),
        3 => lang.pick("Hard", "困难"),
        4 => lang.pick("Very Hard", "极难"),
        _ => lang.pick("Unlocked", "已解锁"),
    }
    .to_string();
    let status_line = if lang.is_zh() {
        if has_non_ascii(&term.status_line) {
            term.status_line.clone()
        } else if term.unlocked {
            if term.safe_unlocked {
                "权限已验证 — 关联锁已解除！".to_string()
            } else {
                "权限已验证 — 请选择终端指令。".to_string()
            }
        } else if term.locked_out {
            "终端已锁定 — 请退出重试。".to_string()
        } else if let Some((_, lk, wlen)) = term.history.last() {
            format!("密码错误。匹配度={lk}/{wlen}（剩余 {} 次）", term.attempts_left)
        } else {
            "请输入密码进行破解".to_string()
        }
    } else {
        term.status_line.clone()
    };
    TerminalUiState {
        terminal_name: term.terminal_name.clone(),
        difficulty_label,
        player_science: term.player_science,
        required_science: term.required_science,
        attempts_left: term.attempts_left,
        max_attempts: term.max_attempts,
        words: term.words.clone(),
        tried: term.tried.clone(),
        selected: term.selected,
        history: term.history.clone(),
        unlocked: term.unlocked,
        locked_out: term.locked_out,
        header_desc: term.header_desc.clone(),
        entries: term.entries.iter().map(|(l, _)| l.clone()).collect(),
        selected_entry: term.selected_entry,
        active_entry_body: term.active_entry_body.clone(),
        body_scroll: term.body_scroll,
        safe_unlocked: term.safe_unlocked,
        status_line,
    }
}

fn build_craft_ui(
    esm: &EsmIndex,
    rpg: &RpgState,
    craft: &CampfireCraftSession,
    lang: UiLang,
) -> CraftUiState {
    let is_zh = lang.is_zh();
    let station_title = if is_zh {
        craft.station.title_zh().to_string()
    } else {
        craft.station.title_en().to_string()
    };
    let recipes = craft
        .recipes
        .iter()
        .map(|r| {
            let ingredients = r
                .inputs
                .iter()
                .map(|ing| CraftIngredientRow {
                    name: esm.item_display_name(ing.form_id),
                    have: rpg.item_count(ing.form_id),
                    need: ing.qty,
                })
                .collect();
            let (req_skill_label, skill_met) = if let Some((sk, req)) = r.required_skill() {
                let cur = rpg.skill(sk);
                let sk_name = lang.skill_name(sk.index());
                let lbl = if is_zh {
                    format!("需要 {sk_name}: {req} (当前 {cur})")
                } else {
                    format!("Req. {sk_name}: {req} (Cur {cur})")
                };
                (lbl, cur >= req)
            } else {
                (
                    lang.pick("No Skill Required", "无技能要求").to_string(),
                    true,
                )
            };
            CraftRecipeRow {
                name: r.display_name(esm, is_zh),
                effect: r.effect_summary(esm, is_zh),
                req_skill_label,
                skill_met,
                craftable: CampfireCraftSession::can_craft_recipe(rpg, r),
                ingredients,
            }
        })
        .collect();
    CraftUiState {
        station_title,
        survival_skill: rpg.skill(Skill::Survival),
        recipes,
        selected: craft.selected,
        status_line: craft.status_line.clone(),
    }
}

fn combined_hidden_refs(rpg: &RpgState, esm: &EsmIndex, scene: &Scene) -> HashSet<u32> {
    let mut set = rpg.picked_up_refs.clone();
    set.extend(rpg.destroyed_refs.iter().copied());
    for batch in &scene.batches {
        let id = batch.material.visibility_ref;
        if id != 0 && !rpg.is_ref_enabled(esm, id) {
            set.insert(id);
        }
    }
    for it in &scene.world_items {
        if !rpg.is_ref_enabled(esm, it.form_id) {
            set.insert(it.form_id);
        }
    }
    for tb in &scene.target_bottles {
        if !rpg.is_ref_enabled(esm, tb.form_id) {
            set.insert(tb.form_id);
        }
    }
    set
}

/// Synchronize `SpatialCollider::disabled_refs` with `rpg.disabled_refs` (script `Disable`/`Enable`)
/// and currently open non-`XTEL` swinging doors in `scene` (synced to physical `open_progress > 0.35`).
fn sync_collider_disabled_refs(scene: &mut Scene, esm: &EsmIndex, rpg: &RpgState) {
    scene.collider.clear_disabled_refs();
    for batch in &scene.batches {
        let id = batch.material.visibility_ref;
        if id != 0 && !rpg.is_ref_enabled(esm, id) {
            scene.collider.set_ref_disabled(id, true);
        }
    }
    for &rid in rpg.disabled_refs.iter().chain(&rpg.destroyed_refs).chain(&rpg.picked_up_refs) {
        scene.collider.set_ref_disabled(rid, true);
    }
    for d in &scene.doors {
        if !rpg.is_ref_enabled(esm, d.form_id) {
            scene.collider.set_ref_disabled(d.form_id, true);
        }
    }
    for sd in &scene.swing_doors {
        sd.sync_collision(&mut scene.collider, esm, rpg);
    }
}

fn stealth_to_hud(st: StealthState) -> Option<StealthHudState> {
    match st {
        StealthState::Standing => None,
        StealthState::Hidden => Some(StealthHudState::Hidden),
        StealthState::Detected => Some(StealthHudState::Detected),
        StealthState::Caution => Some(StealthHudState::Caution),
        StealthState::Danger => Some(StealthHudState::Danger),
    }
}

fn terminal_difficulty_label(difficulty: u8, lang: UiLang) -> &'static str {
    match difficulty {
        0 => lang.pick("Very Easy", "极易"),
        1 => lang.pick("Easy", "简单"),
        2 => lang.pick("Average", "普通"),
        3 => lang.pick("Hard", "困难"),
        4 => lang.pick("Very Hard", "极难"),
        _ => lang.pick("Unlocked", "已解锁"),
    }
}

/// Apply `.kf` skeletal animation to nearby visible living actors and stream updated vertex buffers
/// into `renderer` via `glBufferSubData`.
#[allow(clippy::too_many_arguments)]
fn apply_kf_animations(
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    anim_lib: &mut AnimLibrary,
    vfs: &Vfs,
    renderer: &mut Renderer,
    skin_bufs: &mut Vec<Vec<Vec<Vertex>>>,
    cam_pos: Vec3,
    anim_time: f32,
    force_all: bool,
) {
    let mut rr = 0usize;
    apply_kf_animations_full(
        scene,
        None,
        runtimes,
        anim_lib,
        vfs,
        renderer,
        skin_bufs,
        cam_pos,
        anim_time,
        if force_all { 0.016 } else { 1.0 / 24.0 },
        force_all,
        None,
        &mut rr,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn apply_kf_animations_prioritized(
    scene: &Scene,
    runtimes: &mut [ActorRuntime],
    anim_lib: &mut AnimLibrary,
    vfs: &Vfs,
    renderer: &mut Renderer,
    skin_bufs: &mut Vec<Vec<Vec<Vertex>>>,
    cam_pos: Vec3,
    anim_time: f32,
    force_all: bool,
    dialogue_actor_idx: Option<usize>,
) {
    let mut rr = 0usize;
    apply_kf_animations_full(
        scene,
        None,
        runtimes,
        anim_lib,
        vfs,
        renderer,
        skin_bufs,
        cam_pos,
        anim_time,
        if force_all { 0.016 } else { 1.0 / 24.0 },
        force_all,
        dialogue_actor_idx,
        &mut rr,
        None,
    );
}

/// Apply two-layer blended `.kf` skeletal animation, `IDLE`/`PlayGroup`, `RGDL` ragdoll relax,
/// and terrain-conforming corpse settling to nearby actors, streaming updated vertices to `renderer`.
///
/// On ARM64 handhelds (`!macos`), steps the top priority actors (up to 6: speaker/gaze/attacking/
/// moving/newly-dead) at full cadence and round-robins remaining in-range actors so none permanently
/// freeze mid-stride. Actors leaving range reset `kf_animated = false` cleanly.
#[allow(clippy::too_many_arguments)]
fn apply_kf_animations_full(
    scene: &Scene,
    esm: Option<&EsmIndex>,
    runtimes: &mut [ActorRuntime],
    anim_lib: &mut AnimLibrary,
    vfs: &Vfs,
    renderer: &mut Renderer,
    skin_bufs: &mut Vec<Vec<Vec<Vertex>>>,
    cam_pos: Vec3,
    anim_time: f32,
    dt: f32,
    force_all: bool,
    dialogue_actor_idx: Option<usize>,
    rr_cursor: &mut usize,
    mut facegen_tris: Option<(&mut FaceGenTriLibrary, Option<&PackedDataset>)>,
) -> Vec<(u32, [f32; 3], bool, bool)> {
    let mut footstep_events: Vec<(u32, [f32; 3], bool, bool)> = Vec::new();
    if skin_bufs.len() != scene.actors.len() {
        skin_bufs.clear();
        skin_bufs.resize_with(scene.actors.len(), Vec::new);
    }
    #[cfg(target_os = "macos")]
    const MAX_ANIM_DIST_SQ: f32 = 1600.0 * 1600.0;
    #[cfg(not(target_os = "macos"))]
    const MAX_ANIM_DIST_SQ: f32 = 1100.0 * 1100.0;

    let step_dt = dt.clamp(0.001, 0.25);

    // Tuple: (priority_tier: 0 = talking/gaze/attack/moving/unsettled-dead, 1 = idle/seated, dist_sq, actor_idx)
    let mut candidates: Vec<(u8, f32, usize)> = Vec::new();
    for (i, actor) in scene.actors.iter().enumerate() {
        let Some(rt) = runtimes.get_mut(i) else {
            continue;
        };
        if rt.state == ActorAiState::Inactive || actor.skin_rig.is_none() {
            continue;
        }
        let ragdoll_done = rt.anim.ragdoll.as_ref().is_none_or(|r| r.sleeping);
        if rt.state == ActorAiState::Dead
            && rt.death_anim_time > 1.35
            && rt.kf_animated
            && rt.anim.slope_settled
            && ragdoll_done
            && !force_all
        {
            continue;
        }
        let d2 = rt.pos.sub(cam_pos).length_sq();
        if !force_all && d2 > MAX_ANIM_DIST_SQ {
            if rt.state != ActorAiState::Dead && rt.kf_animated {
                // Out of range: restore static relaxed vertices and re-enable procedural sway cleanly.
                rt.kf_animated = false;
                let rest: Vec<Vec<Vertex>> =
                    actor.batches.iter().map(|b| b.vertices.clone()).collect();
                renderer.update_actor_vertices(i, &rest);
            }
            continue;
        }
        let is_priority = dialogue_actor_idx == Some(i)
            || rt.speaking_level > 0.05
            || rt.lip_pose.active
            || rt.lip_pose.blink > 0.08
            || rt.head_yaw_rad.abs() > 0.01
            || rt.head_pitch_rad.abs() > 0.01
            || (rt.state == ActorAiState::Dead && (!rt.kf_animated || !rt.anim.slope_settled))
            || rt.anim.oneshot_idle_key.is_some()
            || rt.anim.upper_clip_key.is_some()
            || matches!(
                rt.state,
                ActorAiState::Walk
                    | ActorAiState::Follow
                    | ActorAiState::Chase
                    | ActorAiState::Attack
            );
        candidates.push((if is_priority { 0 } else { 1 }, d2, i));
    }

    let selected: Vec<(usize, f32)> = if force_all {
        candidates.into_iter().map(|(_, _, i)| (i, step_dt)).collect()
    } else {
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        #[cfg(target_os = "macos")]
        {
            let _ = rr_cursor;
            candidates.into_iter().map(|(_, _, i)| (i, step_dt)).collect()
        }
        #[cfg(not(target_os = "macos"))]
        {
            const FULL_CADENCE_CAP: usize = 6;
            const RR_SLICE: usize = 3;
            if candidates.len() <= FULL_CADENCE_CAP {
                candidates.into_iter().map(|(_, _, i)| (i, step_dt)).collect()
            } else {
                let mut picked: Vec<(usize, f32)> = candidates[..FULL_CADENCE_CAP]
                    .iter()
                    .map(|&(_, _, i)| (i, step_dt))
                    .collect();
                let tail = &candidates[FULL_CADENCE_CAP..];
                let stride_mult = ((tail.len() + RR_SLICE - 1) / RR_SLICE).max(1) as f32;
                let start = *rr_cursor % tail.len();
                for k in 0..RR_SLICE.min(tail.len()) {
                    let idx = (start + k) % tail.len();
                    picked.push((tail[idx].2, (step_dt * stride_mult).min(0.25)));
                }
                *rr_cursor = (start + RR_SLICE) % tail.len();
                picked
            }
        }
    };

    let sample_ground = |x: f32, y: f32, z: f32| -> Option<f32> {
        scene
            .collider
            .ground_height_below(x, y, z, 260.0)
            .map(|(gz, _)| gz)
    };

    for (i, actor_dt) in selected {
        let actor = &scene.actors[i];
        let rt = &mut runtimes[i];
        let Some(rig) = actor.skin_rig.as_ref() else {
            continue;
        };

        if rt.state == ActorAiState::Dead {
            rt.anim.clear_idle();
            rt.anim.clear_upper();
            // Settle initially-dead or floating corpses onto the nearest supporting surface below.
            if !rt.kf_animated || !rt.anim.slope_settled {
                if let Some(gz) = sample_ground(rt.pos.x, rt.pos.y, rt.pos.z + 36.0) {
                    let drop = rt.pos.z - gz;
                    if drop > 2.0 && drop < 160.0 {
                        rt.pos.z = gz;
                        rt.update_aabb_public(actor);
                    }
                }
            }
            let death_key = anim_lib.resolve_for_actor_key(actor, ActorAnimKind::Death, esm, vfs);
            let mut bones = if let Some(ref dk) = death_key {
                rt.anim.set_base_clip(ActorAnimKind::Death, dk, false, 0.08);
                rt.anim.base_time = rt.death_anim_time;
                if let Some(clip) = anim_lib.peek_by_key(dk) {
                    let layer = openbryo_formats::nif::ClipLayer {
                        clip,
                        time: rt.death_anim_time,
                        looping: false,
                        weight: 1.0,
                    };
                    rig.skeleton.evaluate_blended_into(
                        Some(layer),
                        None,
                        None,
                        None,
                        openbryo_formats::nif::HeadGazePose::default(),
                        &mut rt.anim.pose_buf,
                    )
                } else {
                    0
                }
            } else {
                0
            };
            // Guard: if a death clip is partial/upright/seated (e.g. only 3 bones or leaves head
            // above 36u once settled), synthesize a full articulated collapse pose instead.
            let prog = (rt.death_anim_time / 0.72).clamp(0.0, 1.0);
            let looks_upright = bones > 0 && prog >= 0.85 && {
                let head_or_max_z = rig
                    .skeleton
                    .find_node_index("bip01 head")
                    .or_else(|| rig.skeleton.find_node_index("npc head"))
                    .and_then(|hi| rt.anim.pose_buf.get(hi).map(|xf| xf.translation.z))
                    .unwrap_or(0.0);
                head_or_max_z > 36.0
            };
            if bones < 8 || looks_upright {
                bones = rig.skeleton.evaluate_death_collapse_into(
                    prog,
                    actor.is_creature,
                    &mut rt.anim.pose_buf,
                );
            }

            let damping = esm
                .and_then(|e| e.ragdoll_for_actor(actor.base_id, actor.race_id))
                .map(|r| r.damping_factor())
                .unwrap_or(0.85);

            // Terrain-conforming corpse settling once death pose nears rest (or initially dead).
            if rt.death_anim_time >= 0.45 || force_all {
                let (sp, sr, gz_opt) =
                    compute_corpse_slope_angles(rt.pos, rt.yaw_rad, actor.local_height, sample_ground);
                rt.anim.settled_pitch = sp;
                rt.anim.settled_roll = sr;
                let slew = if force_all || rt.death_anim_time >= 1.5 {
                    1.0
                } else {
                    (actor_dt * 6.0 * damping).clamp(0.08, 1.0)
                };
                rt.death_pitch += (sp - rt.death_pitch) * slew;
                rt.death_roll += (sr - rt.death_roll) * slew;
                if let Some(gz) = gz_opt {
                    let drop = rt.pos.z - gz;
                    if drop > 1.0 && drop < 120.0 {
                        rt.pos.z -= drop * slew;
                    }
                }
                if (rt.death_pitch - sp).abs() < 0.015 && (rt.death_roll - sr).abs() < 0.015 {
                    rt.anim.slope_settled = true;
                }
            }

            // Desktop-only lightweight damped ragdoll bone-chain relax (sleeps when velocity < threshold).
            #[cfg(target_os = "macos")]
            if bones > 0 && !force_all {
                if let Some(ref rrig) = rig.skeleton.ragdoll {
                    let rstate = rt.anim.ragdoll.get_or_insert_with(RagdollRuntimeState::default);
                    if !rstate.sleeping {
                        let actor_xf = openbryo_formats::math::Transform {
                            translation: rt.pos,
                            rotation: openbryo_formats::math::Mat3::from_refr_euler(
                                rt.death_pitch,
                                rt.death_roll,
                                rt.yaw_rad,
                            ),
                            scale: actor.transform.scale * rt.scale_override.clamp(0.1, 10.0),
                        };
                        step_ragdoll_relax(
                            rrig,
                            rstate,
                            &actor_xf,
                            damping,
                            actor_dt,
                            &mut rt.anim.pose_buf,
                            sample_ground,
                        );
                    }
                }
            }

            if bones > 0 {
                if rt.dismembered_mask == 0 && actor_supports_gpu_skinning(actor) {
                    let palettes = compute_actor_bone_palettes(actor, rig, &rt.anim.pose_buf);
                    rt.kf_animated = true;
                    renderer.update_actor_bone_palettes(i, &palettes);
                } else {
                    let _ = reskin_actor_with_world_slice(actor, rig, &rt.anim.pose_buf, &mut skin_bufs[i]);
                    if rt.dismembered_mask != 0 {
                        openbryo_world::actors::apply_dismemberment_to_batches(
                            actor,
                            rig,
                            Some(&rt.anim.pose_buf),
                            rt.dismembered_mask,
                            &mut skin_bufs[i],
                        );
                    }
                    rt.kf_animated = true;
                    renderer.update_actor_vertices(i, &skin_bufs[i]);
                }
            }
            continue;
        }

        // Measure actual horizontal movement speed to scale locomotion playback smoothly.
        let horiz_speed = if rt.anim.last_pos_valid && actor_dt > 1e-4 {
            let dx = rt.pos.x - rt.anim.last_pos.x;
            let dy = rt.pos.y - rt.anim.last_pos.y;
            (dx * dx + dy * dy).sqrt() / actor_dt
        } else {
            0.0
        };
        rt.anim.last_pos = rt.pos;
        rt.anim.last_pos_valid = true;
        rt.anim.speed_scale = if horiz_speed > 10.0 {
            (horiz_speed / 100.0).clamp(0.55, 1.85)
        } else {
            1.0
        };

        // Determine desired base locomotion/posture kind.
        let is_moving = matches!(
            rt.state,
            ActorAiState::Walk | ActorAiState::Chase | ActorAiState::Follow
        );
        if is_moving && rt.anim.oneshot_idle_key.is_some() {
            rt.anim.clear_idle();
        }
        let base_kind = if rt.knocked_timer > 0.0 && rt.knocked_timer <= 0.6 {
            ActorAnimKind::GetUp
        } else {
            match rt.state {
                ActorAiState::Walk | ActorAiState::Chase | ActorAiState::Follow => {
                    if rt.sneaking {
                        ActorAnimKind::SneakWalk
                    } else if rt.state == ActorAiState::Chase || horiz_speed > 135.0 {
                        ActorAnimKind::Run
                    } else {
                        ActorAnimKind::Walk
                    }
                }
                ActorAiState::Sit => ActorAnimKind::Sit,
                ActorAiState::Sleep => ActorAnimKind::Sleep,
                ActorAiState::Work => ActorAnimKind::Work,
                ActorAiState::Attack => {
                    if actor.has_ranged_weapon {
                        ActorAnimKind::Aim
                    } else {
                        ActorAnimKind::Idle
                    }
                }
                _ => {
                    if rt.sneaking {
                        ActorAnimKind::SneakIdle
                    } else {
                        ActorAnimKind::Idle
                    }
                }
            }
        };

        let was_empty = rt.anim.base_clip_key.is_empty();
        if rt.anim.base_kind != base_kind || was_empty {
            if let Some(key) = anim_lib.resolve_for_actor_key(actor, base_kind, esm, vfs) {
                let looping = !base_kind.is_oneshot();
                rt.anim.set_base_clip(base_kind, &key, looping, 0.18);
                if was_empty && looping {
                    rt.anim.base_time = anim_time + actor.phase * 0.73;
                }
            }
        }

        // Dispatch active `PlayGroup` scripted group ID when present.
        if let Some(gid) = rt.active_anim_group {
            if let Some(gk) = map_play_group_id_to_kind(gid) {
                if gk == ActorAnimKind::Idle {
                    rt.anim.clear_idle();
                    rt.anim.clear_upper();
                } else if gk.is_upper_body() && rt.anim.upper_clip_key.is_none() {
                    if let Some(k) = anim_lib.resolve_for_actor_key(actor, gk, esm, vfs) {
                        rt.anim.trigger_upper(&k, false);
                    }
                } else if !gk.is_upper_body() && rt.anim.oneshot_idle_key.is_none() {
                    if let Some(k) = anim_lib.resolve_for_actor_key(actor, gk, esm, vfs) {
                        rt.anim.trigger_idle(&k, 1);
                    }
                }
            }
        }

        // Trigger one-shot upper-body overlay for flinch or attack (including ranged creatures!).
        if rt.flinch_timer > 0.0 && rt.anim.upper_clip_key.is_none() {
            if let Some(k) = anim_lib.resolve_for_actor_key(actor, ActorAnimKind::HitFlinch, esm, vfs)
            {
                rt.anim.trigger_upper(&k, false);
            }
        } else if rt.state == ActorAiState::Attack && rt.anim.upper_clip_key.is_none() {
            let ak = if actor.has_ranged_weapon {
                ActorAnimKind::RangedAttack
            } else {
                ActorAnimKind::Attack
            };
            if let Some(k) = anim_lib.resolve_for_actor_key(actor, ak, esm, vfs) {
                rt.anim.trigger_upper(&k, false);
            }
        }

        let text_events = rt.anim.advance(actor_dt, anim_lib);
        for tev in &text_events {
            let low = tev.to_ascii_lowercase();
            let is_left = low.contains("footleft") || low.contains("foot_left") || low == "left";
            let is_right =
                !is_left && (low.contains("footright") || low.contains("foot_right") || low == "right");
            if is_left || is_right {
                let is_run = matches!(rt.state, openbryo_world::rpg::ActorAiState::Chase);
                footstep_events.push((actor.form_id, rt.pos.to_array(), is_left, is_run));
            }
        }

        let has_gaze = rt.head_yaw_rad.abs() > 1e-3 || rt.head_pitch_rad.abs() > 1e-3;
        let gaze = if rt.speaking_level > 0.005
            || rt.lip_pose.active
            || rt.lip_pose.blink > 0.05
            || has_gaze
        {
            let (hp, hy, hr, sp) = if rt.lip_pose.active {
                let off = speaking_offsets_from_lip(
                    rt.lip_pose,
                    rt.speaking_level,
                    rt.speaking_phase,
                );
                (
                    off.head_pitch_rad,
                    off.head_yaw_rad,
                    off.head_roll_rad,
                    off.spine_pitch_rad,
                )
            } else if rt.speaking_level > 0.005 {
                let p = rt.speaking_phase;
                let tau = std::f32::consts::TAU;
                let nod_wave =
                    (p * 3.4 * tau * 0.5).sin() * 0.65 + (p * 4.9 * tau * 0.5).sin() * 0.35;
                let yaw_wave = (p * 1.45 * tau * 0.5).sin();
                let spine_wave = (p * 1.85 * tau * 0.5).sin();
                (
                    nod_wave * 6.5_f32.to_radians() * rt.speaking_level,
                    yaw_wave * 4.2_f32.to_radians() * rt.speaking_level,
                    0.0,
                    spine_wave * 2.5_f32.to_radians() * rt.speaking_level,
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            openbryo_formats::nif::HeadGazePose {
                head_pitch_rad: (hp + rt.head_pitch_rad).clamp(-0.62, 0.62),
                head_yaw_rad: (hy + rt.head_yaw_rad).clamp(-1.05, 1.05),
                head_roll_rad: hr,
                spine_pitch_rad: sp,
                jaw_open_rad: -rt.lip_pose.jaw_open.clamp(0.0, 1.0) * 18.0_f32.to_radians(),
            }
        } else {
            openbryo_formats::nif::HeadGazePose::default()
        };

        let needs_cpu_lip = !actor.is_creature
            && (rt.lip_pose.jaw_open > 0.015
                || rt.lip_pose.lip_round > 0.015
                || rt.lip_pose.lip_wide > 0.015
                || rt.lip_pose.blink > 0.05);
        if !needs_cpu_lip && rt.dismembered_mask == 0 && actor_supports_gpu_skinning(actor) {
            let bones = evaluate_actor_pose_blended(actor, &mut rt.anim, anim_lib, gaze);
            if bones > 0 {
                if let Some(rig) = actor.skin_rig.as_ref() {
                    let palettes = compute_actor_bone_palettes(actor, rig, &rt.anim.pose_buf);
                    rt.kf_animated = true;
                    renderer.update_actor_bone_palettes(i, &palettes);
                }
            }
        } else {
            let head_tri = if needs_cpu_lip {
                facegen_tris.as_mut().and_then(|(tri_lib, pk)| {
                    tri_lib.get_for_actor(actor, vfs, |p| pk.and_then(|d| d.read_fp_nif(p)))
                })
            } else {
                None
            };
            let (bones, _) = reskin_actor_blended_with_tri(
                actor,
                &mut rt.anim,
                anim_lib,
                gaze,
                rt.lip_pose,
                head_tri,
                &mut skin_bufs[i],
            );
            if bones > 0 {
                if rt.dismembered_mask != 0 {
                    if let Some(rig) = actor.skin_rig.as_ref() {
                        openbryo_world::actors::apply_dismemberment_to_batches(
                            actor,
                            rig,
                            Some(&rt.anim.pose_buf),
                            rt.dismembered_mask,
                            &mut skin_bufs[i],
                        );
                    }
                }
                rt.kf_animated = true;
                renderer.update_actor_vertices(i, &skin_bufs[i]);
            }
        }
    }
    footstep_events
}

fn sync_scene_water_style(
    renderer: &mut Renderer,
    scene: &Scene,
    esm: &EsmIndex,
    vfs: &Vfs,
    tex_pack: Option<&openbryo_pack::obtex::TexturePack>,
    max_tex: u32,
    compact_tex: bool,
) {
    let water_id = scene
        .water
        .and_then(|w| w.water_id)
        .or_else(|| scene.extra_water_planes.iter().find_map(|w| w.water_id));
    let style = water_id
        .and_then(|wid| esm.waters.get(&wid))
        .map(WaterStyle::from_watr)
        .unwrap_or_default();
    renderer.set_water_style(style, vfs, tex_pack, max_tex, compact_tex);
}

#[allow(clippy::too_many_arguments)]
fn upload_scene_and_water(
    renderer: &mut Renderer,
    scene: &Scene,
    esm: &EsmIndex,
    vfs: &Vfs,
    tex_pack: Option<&openbryo_pack::obtex::TexturePack>,
    max_tex: u32,
    compact_tex: bool,
) {
    renderer.upload_scene(scene, vfs, tex_pack, max_tex, compact_tex);
    sync_scene_water_style(renderer, scene, esm, vfs, tex_pack, max_tex, compact_tex);
}

fn build_actor_efsh_overlays(
    scene: &Scene,
    imad_state: &openbryo_world::director::ImageSpaceModifierState,
    esm: &EsmIndex,
    time_sec: f32,
) -> (Vec<EfshDrawOverlay>, Option<EfshDrawOverlay>) {
    if imad_state.active_magic_shaders.is_empty() {
        return (Vec::new(), None);
    }
    let eval_efsh = |shader_id: u32| -> Option<EfshDrawOverlay> {
        let ef = esm.effect_shaders.get(&shader_id)?;
        if (ef.flags & EFSH_FLAG_NO_MEMBRANE) != 0 {
            return None;
        }
        let pulse = if ef.pulse_freq > 0.01 {
            0.65 + 0.35 * (time_sec * ef.pulse_freq * std::f32::consts::TAU).sin()
        } else {
            1.0
        };
        let fill_a = (ef.fill_alpha_ratio * pulse).clamp(0.0, 1.0);
        let edge_a = (ef.edge_alpha_ratio * pulse).clamp(0.0, 1.0);
        if fill_a <= 0.005 && edge_a <= 0.005 {
            return None;
        }
        Some(EfshDrawOverlay {
            fill_rgba: [
                ef.fill_color[0] as f32 / 255.0,
                ef.fill_color[1] as f32 / 255.0,
                ef.fill_color[2] as f32 / 255.0,
                fill_a,
            ],
            edge_rgba: [
                ef.edge_color[0] as f32 / 255.0,
                ef.edge_color[1] as f32 / 255.0,
                ef.edge_color[2] as f32 / 255.0,
                edge_a,
            ],
            edge_falloff: ef.edge_falloff.clamp(0.25, 8.0),
        })
    };

    let mut player_efsh: Option<EfshDrawOverlay> = None;
    let mut actor_efsh: Vec<EfshDrawOverlay> = Vec::new();
    for &(target_ref, shader_id) in imad_state.active_magic_shaders.keys() {
        let Some(ov) = eval_efsh(shader_id) else {
            continue;
        };
        if target_ref == PLAYER_REF_ID {
            player_efsh = Some(ov);
        } else if let Some(idx) = scene.actors.iter().position(|a| a.form_id == target_ref) {
            if actor_efsh.is_empty() {
                actor_efsh.resize(scene.actors.len(), EfshDrawOverlay::default());
            }
            actor_efsh[idx] = ov;
        }
    }
    (actor_efsh, player_efsh)
}

/// Smoothly slew `current` yaw/pitch angle toward `target` (handling 360-degree wraparound).
fn slew_angle_deg(current: f32, target: f32, alpha: f32) -> f32 {
    let diff = (target - current + 540.0).rem_euclid(360.0) - 180.0;
    current + diff * alpha.clamp(0.0, 1.0)
}

/// Load a scene and spin up a dual-backend `WorldStreamer` for exterior cells (BOTH Raw `Data/`
/// AND Standalone `PackedData` v13 individual 1×1 `.obcell` tiles!) so walking across exterior
/// cell borders streams new Mojave tiles seamlessly while holding RAM `< 256 MiB`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load_scene_and_streamer(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> FormatResult<(Scene, Option<WorldStreamer>)> {
    load_scene_and_streamer_filtered(packed, vfs, esm, world_edid, target, radius, nif_cache, None)
}

#[allow(clippy::too_many_arguments)]
fn load_scene_and_streamer_filtered(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
    rpg: Option<&RpgState>,
) -> FormatResult<(Scene, Option<WorldStreamer>)> {
    let resolved_ext: Option<(&str, i32, i32)> = match target {
        CellTarget::Grid(gx, gy) => {
            let w = esm
                .find_world(world_edid)
                .map(|wm| wm.edid.as_str())
                .unwrap_or(world_edid);
            Some((w, *gx, *gy))
        }
        CellTarget::Name(name) => {
            if esm.find_interior_cell(name).is_none() {
                esm.find_exterior_cell_by_edid(world_edid, name)
                    .and_then(|(w, c)| c.grid.map(|(gx, gy)| (w.edid.as_str(), gx, gy)))
            } else {
                None
            }
        }
    };
    let eff_world = resolved_ext.map(|(w, _, _)| w).unwrap_or(world_edid);
    if let Some(ds) = packed {
        if let Some((w, gx, gy)) = resolved_ext {
            if ds.has_individual_tiles(w) {
                if let Ok((streamer, mut scene)) = ds.open_exterior_window_filtered(
                    esm,
                    w,
                    (gx, gy),
                    radius,
                    nif_cache,
                    |rid| is_ref_enabled_opt(esm, rpg, rid),
                ) {
                    prepare_streamed_scene(&mut scene, &streamer, packed, vfs, esm, rpg);
                    return Ok((scene, Some(streamer)));
                }
            }
        }
    } else if esm.path().is_file() {
        if let Some((w, gx, gy)) = resolved_ext {
            let (streamer, mut scene) =
                WorldStreamer::open(vfs, esm, w, gx, gy, radius, nif_cache)?;
            prepare_streamed_scene(&mut scene, &streamer, None, vfs, esm, rpg);
            return Ok((scene, Some(streamer)));
        }
    }
    let scene = load_scene_any_filtered(packed, vfs, esm, eff_world, target, radius, nif_cache, rpg)?;
    Ok((scene, None))
}

fn load_door_and_streamer_filtered(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
    rpg: Option<&RpgState>,
) -> FormatResult<(Scene, Option<WorldStreamer>)> {
    if let DoorCellTarget::Exterior { world_edid, gx, gy } = target {
        if let Some(ds) = packed {
            if ds.has_individual_tiles(world_edid) {
                if let Ok((streamer, mut scene)) = ds.open_exterior_window_filtered(
                    esm,
                    world_edid,
                    (*gx, *gy),
                    radius,
                    nif_cache,
                    |rid| is_ref_enabled_opt(esm, rpg, rid),
                ) {
                    prepare_streamed_scene(&mut scene, &streamer, packed, vfs, esm, rpg);
                    return Ok((scene, Some(streamer)));
                }
            }
        } else if esm.path().is_file() {
            let (streamer, mut scene) =
                WorldStreamer::open(vfs, esm, world_edid, *gx, *gy, radius, nif_cache)?;
            prepare_streamed_scene(&mut scene, &streamer, None, vfs, esm, rpg);
            return Ok((scene, Some(streamer)));
        }
    }
    let scene =
        load_door_destination_any_filtered(packed, vfs, esm, target, radius, nif_cache, rpg)?;
    Ok((scene, None))
}

fn filtered_inventory_ids(esm: &EsmIndex, rpg: &RpgState, cat_idx: usize) -> Vec<u32> {
    let cat = ItemCategory::ALL_TABS
        .get(cat_idx)
        .copied()
        .unwrap_or(ItemCategory::All);
    rpg.inventory
        .iter()
        .filter(|it| cat == ItemCategory::All || rpg.item_category(esm, it.form_id) == cat)
        .map(|it| it.form_id)
        .collect()
}

fn format_period_label(hour: f32, lang: UiLang) -> String {
    let h = hour.rem_euclid(24.0);
    if (5.0..11.0).contains(&h) {
        lang.pick("Morning", "清晨").to_string()
    } else if (11.0..17.0).contains(&h) {
        lang.pick("Afternoon", "午后").to_string()
    } else if (17.0..20.5).contains(&h) {
        lang.pick("Evening", "傍晚").to_string()
    } else {
        lang.pick("Night", "深夜").to_string()
    }
}

// Keep the physical stance and the script-visible furniture reference in sync.
fn seat_player(
    player: &mut PlayerController,
    state: &mut RpgState,
    seat: &openbryo_world::scene::FurnitureInstance,
) {
    player.sit_on(seat.pos, seat.rot_z, seat.aabb);
    state.player_furniture_ref_id = Some(seat.form_id);
}

fn build_sleep_wait_ui(sw: &SleepWaitState, location: &str, lang: UiLang) -> SleepWaitUiState {
    let target_h = sw.target_hour();
    let title = if sw.is_sleep {
        if lang.is_zh() {
            format!("睡眠 · {}", sw.target_name)
        } else {
            format!("Sleep · {}", sw.target_name)
        }
    } else {
        lang.pick("Wait", "原地等待").to_string()
    };
    SleepWaitUiState {
        is_sleep: sw.is_sleep,
        title,
        location: frontend::localized_location_name(location, lang),
        hours: sw.hours,
        current_clock: MojaveEnvironment::format_clock(sw.current_hour),
        target_clock: MojaveEnvironment::format_clock(target_h),
        target_period: format_period_label(target_h, lang),
    }
}

fn build_local_map_ui(
    wp: &QuestWaypoint,
    scene: &Scene,
    player: &PlayerController,
    runtimes: &[ActorRuntime],
    pb: &PipBoyState,
    hour: f32,
    lang: UiLang,
) -> PipBoyLocalMapUi {
    let quest_xy = wp.world_pos.map(|p| [p.x, p.y]);
    let quest_actor_idx = if wp.target_kind == WaypointTargetKind::Actor {
        wp.world_pos.and_then(|qp| {
            runtimes
                .iter()
                .enumerate()
                .filter(|(_, rt)| rt.is_alive_active())
                .min_by(|(_, a), (_, b)| {
                    let da = (a.pos.x - qp.x).hypot(a.pos.y - qp.y);
                    let db = (b.pos.x - qp.x).hypot(b.pos.y - qp.y);
                    da.total_cmp(&db)
                })
                .filter(|(_, rt)| (rt.pos.x - qp.x).hypot(rt.pos.y - qp.y) < 120.0)
                .map(|(i, _)| i)
        })
    } else {
        None
    };

    let data = LocalMapData::build(
        scene,
        player.foot_pos,
        player.yaw_deg,
        runtimes,
        quest_xy,
        quest_actor_idx,
    );

    PipBoyLocalMapUi {
        location_name: frontend::localized_location_name(&data.location_name, lang),
        is_interior: data.is_interior,
        clock_text: MojaveEnvironment::format_clock(hour),
        nav_tris: data.nav_tris,
        border_edges: data.border_edges,
        buildings: data.buildings,
        doors: data
            .doors
            .into_iter()
            .map(|d| PipBoyLocalMapDoorUi {
                x: d.x,
                y: d.y,
                label: if lang.is_zh() { d.label_zh } else { d.label_en },
            })
            .collect(),
        npcs: data
            .npcs
            .into_iter()
            .map(|n| PipBoyLocalMapNpcUi {
                x: n.x,
                y: n.y,
                name: n.name,
                kind: match n.kind {
                    LocalMapNpcKind::Friendly => LocalMapNpcKindUi::Friendly,
                    LocalMapNpcKind::Hostile => LocalMapNpcKindUi::Hostile,
                    LocalMapNpcKind::QuestTarget => LocalMapNpcKindUi::QuestTarget,
                },
            })
            .collect(),
        beds: data.beds,
        player_xy: data.player_xy,
        player_yaw_deg: data.player_yaw_deg,
        quest_xy: data.quest_xy,
        bounds: data.bounds,
        zoom: pb.map_zoom,
        pan: pb.map_pan,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_weapon_mod_ui(
    esm: &EsmIndex,
    rpg: &RpgState,
    wm: &WeaponModOverlayState,
    lang: UiLang,
) -> WeaponModUiState {
    let is_zh = lang.is_zh();
    let weapon_name = esm.item_display_name(wm.weapon_id);
    let condition_pct = rpg.item_condition(wm.weapon_id);
    let raw_slots = weapon_mod_slots(esm, rpg, wm.weapon_id);
    let installed_count = raw_slots.iter().filter(|s| s.installed).count();
    let total_slots = raw_slots.len();
    let selected = if raw_slots.is_empty() {
        0
    } else {
        wm.selected.min(raw_slots.len() - 1)
    };

    let cur_stats = compute_effective_weapon_stats(esm, rpg, wm.weapon_id);
    let (
        cur_damage,
        cur_clip,
        cur_spread,
        cur_fire_rate,
        cur_weight,
        cur_max_cond,
        cur_silenced,
        cur_scoped,
    ) = if let Some(st) = cur_stats {
        (
            st.base_damage,
            st.clip_size,
            st.min_spread,
            1.0 / st.fire_cooldown_secs.max(0.05),
            st.weight,
            st.max_condition_hp,
            st.is_silenced,
            st.zoom_fov_deg.is_some(),
        )
    } else {
        (0.0, 0, 0.0, 1.0, 0.0, 100.0, false, false)
    };

    let mut preview_damage = None;
    let mut preview_clip = None;
    let mut preview_spread = None;
    let mut preview_fire_rate = None;
    let mut preview_weight = None;
    let mut preview_max_cond = None;
    let mut preview_silenced = None;
    let mut preview_scoped = None;

    if let (Some(weap), Some(sel_slot)) = (esm.weapons.get(&wm.weapon_id), raw_slots.get(selected)) {
        if !sel_slot.installed {
            let mut next_mods = rpg
                .installed_weapon_mods
                .get(&wm.weapon_id)
                .cloned()
                .unwrap_or_default();
            if !next_mods.contains(&sel_slot.imod_id) {
                next_mods.push(sel_slot.imod_id);
            }
            let prev = compute_weapon_stats_with_mods(weap, &next_mods);
            preview_damage = Some(prev.base_damage);
            preview_clip = Some(prev.clip_size);
            preview_spread = Some(prev.min_spread);
            preview_fire_rate = Some(1.0 / prev.fire_cooldown_secs.max(0.05));
            preview_weight = Some(prev.weight);
            preview_max_cond = Some(prev.max_condition_hp);
            preview_silenced = Some(prev.is_silenced);
            preview_scoped = Some(prev.zoom_fov_deg.is_some());
        }
    }

    let slots = raw_slots
        .into_iter()
        .map(|s| WeaponModSlotUi {
            slot_num: (s.slot_index + 1) as u8,
            imod_name: s.name,
            desc: s.desc,
            effect_summary: if is_zh {
                s.effect_summary_zh
            } else {
                s.effect_summary_en
            },
            installed: s.installed,
            owned_count: s.owned_count,
        })
        .collect();

    WeaponModUiState {
        weapon_name,
        condition_pct,
        installed_count,
        total_slots,
        slots,
        selected,
        cur_damage,
        cur_clip,
        cur_spread,
        cur_fire_rate,
        cur_weight,
        cur_max_cond,
        cur_silenced,
        cur_scoped,
        preview_damage,
        preview_clip,
        preview_spread,
        preview_fire_rate,
        preview_weight,
        preview_max_cond,
        preview_silenced,
        preview_scoped,
        status_line: wm.status.clone(),
    }
}

fn collect_pipboy_notes(esm: &EsmIndex, rpg: &RpgState, lang: UiLang) -> Vec<PipBoyNoteRow> {
    let mut ids: HashSet<u32> = rpg.notes.iter().copied().collect();
    for it in &rpg.inventory {
        if it.count > 0 && esm.is_note(it.form_id) {
            ids.insert(it.form_id);
        }
    }
    let mut sorted: Vec<u32> = ids.into_iter().collect();
    sorted.sort_unstable();
    let mut rows: Vec<PipBoyNoteRow> = sorted
        .into_iter()
        .map(|fid| {
            if let Some(n) = esm.notes.get(&fid) {
                let title = if !n.full_name.trim().is_empty() {
                    n.full_name.trim().to_string()
                } else if !n.edid.trim().is_empty() {
                    n.edid.clone()
                } else {
                    format!("Note 0x{fid:08X}")
                };
                let body = if !n.text.trim().is_empty() {
                    n.text.trim().to_string()
                } else {
                    match n.note_type {
                        0 => lang.pick("[Audio holotape recording]", "[音频全息磁带记录]").to_string(),
                        2 => lang.pick("[Image note]", "[图像笔记]").to_string(),
                        3 => lang.pick("[Voice recording]", "[语音记录]").to_string(),
                        _ => lang.pick("(No text content)", "(无正文内容)").to_string(),
                    }
                };
                PipBoyNoteRow { form_id: fid, title, body }
            } else {
                PipBoyNoteRow {
                    form_id: fid,
                    title: esm.item_display_name(fid),
                    body: lang.pick("(Collected note record)", "(已收集的笔记记录)").to_string(),
                }
            }
        })
        .collect();
    rows.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.form_id.cmp(&b.form_id)));
    rows
}

#[allow(clippy::too_many_arguments)]
fn collect_pipboy_radio_rows(
    esm: &EsmIndex,
    scene: &Scene,
    world_edid: &str,
    player: &PlayerController,
    rpg: &RpgState,
    radio_mgr: &RadioManager,
    radio_station: RadioStation,
    active_station_id: Option<u32>,
    lang: UiLang,
) -> Vec<PipBoyRadioRow> {
    let cur_wc = if scene.is_interior {
        scene.cell_form_id
    } else {
        scene
            .cell_form_id
            .and_then(|cid| esm.world_for_cell_id(cid))
            .or_else(|| esm.find_world(world_edid))
            .map(|w| w.form_id)
    };
    let pos = player.foot_pos.to_array();
    let mut rows = vec![
        PipBoyRadioRow {
            station_id: None,
            mode: 0,
            name: lang.pick("Radio Off", "关闭电台").to_string(),
            detail: lang.pick("Silence", "静音").to_string(),
            active: radio_station == RadioStation::Off,
            in_range: true,
        },
        PipBoyRadioRow {
            station_id: None,
            mode: 1,
            name: lang.pick("Ambient Score", "环境配乐").to_string(),
            detail: lang.pick("Exploration", "探索音乐").to_string(),
            active: radio_station == RadioStation::Ambient,
            in_range: true,
        },
    ];
    let stations = radio_mgr.all_stations();
    if stations.is_empty() {
        rows.push(PipBoyRadioRow {
            station_id: None,
            mode: 2,
            name: lang.radio_station_name(RadioStation::MojaveRadio.as_u8()).to_string(),
            detail: lang.pick("Fallback", "默认").to_string(),
            active: radio_station == RadioStation::MojaveRadio,
            in_range: true,
        });
    } else {
        for st in stations {
            let in_range = radio_mgr.is_station_receivable(st, esm, rpg, cur_wc, pos);
            let active = radio_station == RadioStation::MojaveRadio
                && active_station_id == Some(st.base_id);
            let detail = if !in_range && !active {
                lang.pick("No Signal", "无信号").to_string()
            } else if st.tracks.is_empty() && st.dj_info_count > 0 {
                lang.pick("Broadcast", "广播").to_string()
            } else if st.tracks.is_empty() {
                lang.pick("On Air", "播音中").to_string()
            } else {
                match lang {
                    UiLang::En => format!("{} tracks", st.tracks.len()),
                    UiLang::Zh => format!("{} 首", st.tracks.len()),
                }
            };
            rows.push(PipBoyRadioRow {
                station_id: Some(st.base_id),
                mode: 2,
                name: st.name.clone(),
                detail,
                active,
                in_range: in_range || active,
            });
        }
    }
    rows
}

fn collect_pipboy_challenges(esm: &EsmIndex, rpg: &RpgState) -> (Vec<PipBoyChallengeRow>, usize, usize) {
    let mut rows = Vec::new();
    let mut done = 0usize;
    for (&cid, ch) in &esm.challenges {
        let prog = rpg.challenge_progress.get(&cid).copied().unwrap_or(0);
        let comps = rpg.challenge_completions.get(&cid).copied().unwrap_or(0);
        let visible = !ch.is_start_disabled()
            || rpg.unlocked_challenges.contains(&cid)
            || prog > 0
            || comps > 0;
        if !visible {
            continue;
        }
        if comps > 0 {
            done += 1;
        }
        let title = if !ch.full_name.trim().is_empty() {
            ch.full_name.trim().to_string()
        } else {
            ch.edid.clone()
        };
        rows.push(PipBoyChallengeRow {
            title,
            desc: ch.desc.trim().to_string(),
            progress: prog,
            threshold: ch.threshold.max(1),
            completed_count: comps,
        });
    }
    rows.sort_by(|a, b| {
        (b.completed_count > 0)
            .cmp(&(a.completed_count > 0))
            .then_with(|| b.progress.cmp(&a.progress))
            .then_with(|| a.title.cmp(&b.title))
    });
    let total = rows.len();
    (rows, done, total)
}

fn collect_pipboy_perk_rows(esm: &EsmIndex, rpg: &RpgState, lang: UiLang) -> Vec<PipBoyPerkRow> {
    let is_zh = lang.is_zh();
    let mut rows = Vec::new();
    let mut seen_traits: HashSet<u8> = HashSet::new();
    let mut esm_pairs: Vec<(u32, u8)> = rpg
        .esm_perks
        .iter()
        .filter(|&(_, &r)| r > 0)
        .map(|(&id, &r)| (id, r))
        .collect();
    esm_pairs.sort_unstable_by_key(|(id, _)| *id);
    for (pid, rank) in esm_pairs {
        if let Some(p) = esm.perks.get(&pid) {
            if p.is_hidden {
                continue;
            }
            if p.is_trait {
                if let Some(t) = Trait::from_edid(&p.edid) {
                    seen_traits.insert(t.id());
                }
            }
            let name = localized_esm_perk_name(p, is_zh);
            let desc = if !p.desc.trim().is_empty() {
                p.desc.trim().to_string()
            } else if p.is_trait {
                Trait::from_edid(&p.edid)
                    .map(|t| lang.trait_desc(t.id()).to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            rows.push(PipBoyPerkRow {
                name,
                desc,
                is_trait: p.is_trait,
                rank_label: if p.is_trait {
                    lang.pick("TRAIT", "特质").to_string()
                } else if rank > 1 {
                    format!("R{rank}")
                } else {
                    String::new()
                },
            });
        }
    }
    for t in &rpg.traits {
        if seen_traits.insert(t.id()) {
            rows.push(PipBoyPerkRow {
                name: lang.trait_name(t.id()).to_string(),
                desc: lang.trait_desc(t.id()).to_string(),
                is_trait: true,
                rank_label: lang.pick("TRAIT", "特质").to_string(),
            });
        }
    }
    let mut perk_counts: std::collections::BTreeMap<u8, u32> = std::collections::BTreeMap::new();
    for p in &rpg.perks {
        *perk_counts.entry(p.id()).or_insert(0) += 1;
    }
    for (pid, cnt) in perk_counts {
        rows.push(PipBoyPerkRow {
            name: lang.perk_name(pid).to_string(),
            desc: lang.perk_desc(pid).to_string(),
            is_trait: false,
            rank_label: if cnt > 1 { format!("R{cnt}") } else { String::new() },
        });
    }
    rows.sort_by(|a, b| b.is_trait.cmp(&a.is_trait).then_with(|| a.name.cmp(&b.name)));
    rows
}

fn nearest_repair_npc(scene: &Scene, runtimes: &[ActorRuntime], player_pos: Vec3, lang: UiLang) -> (u32, String) {
    scene
        .actors
        .iter()
        .zip(runtimes.iter())
        .filter(|(a, rt)| !a.is_creature && rt.is_alive_active())
        .min_by(|(_, a), (_, b)| {
            a.pos
                .sub(player_pos)
                .length_sq()
                .partial_cmp(&b.pos.sub(player_pos).length_sq())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(a, _)| (a.base_id, a.name.clone()))
        .unwrap_or_else(|| (0, lang.pick("Repair Technician", "修理技师").to_string()))
}

#[allow(clippy::too_many_arguments)]
fn build_pipboy_ui(
    esm: &EsmIndex,
    waypoint: &QuestWaypoint,
    scene: &Scene,
    world_edid: &str,
    player: &PlayerController,
    rpg: &RpgState,
    runtimes: &[ActorRuntime],
    hour: f32,
    pb: &PipBoyState,
    lang: UiLang,
    radio_mgr: &RadioManager,
    radio_station: RadioStation,
    active_radio_station_id: Option<u32>,
    radio_track: Option<String>,
) -> PipBoyUiState {
    let item_ids = filtered_inventory_ids(esm, rpg, pb.item_cat_idx);
    let mut items = Vec::with_capacity(item_ids.len());
    for fid in item_ids {
        let count = rpg.item_count(fid);
        let mut name = esm.item_display_name(fid);
        let mut equipped = rpg.equipped_weapon == Some(fid) || rpg.equipped_armor == Some(fid);
        let wt = esm.item_weight_for_mode(fid, rpg.is_hardcore);
        let val = esm.item_value(fid);
        let mut detail_lines = Vec::new();
        let mut stats_short = String::new();
        let mut action_hint = String::new();

        if let Some(w) = esm.weapons.get(&fid) {
            let eff = compute_effective_weapon_stats(esm, rpg, fid);
            let eff_dmg = eff
                .map(|e| e.base_damage.round() as u32)
                .unwrap_or(w.base_damage as u32);
            let eff_clip = eff.map(|e| e.clip_size).unwrap_or(w.clip_size as u32);
            let eff_wt = eff.map(|e| e.weight).unwrap_or(wt);
            let mod_slots = weapon_mod_slots(esm, rpg, fid);
            let mod_installed = mod_slots.iter().filter(|s| s.installed).count();
            if mod_installed > 0 {
                name = format!("{name} [{mod_installed}/{}]", mod_slots.len());
            }
            stats_short = format!("{} {}", lang.pick("DMG", "伤害"), eff_dmg);
            detail_lines.push(format!(
                "{} {}{}",
                lang.pick("TYPE:  ", "类型:"),
                if w.is_melee() {
                    lang.pick("Melee", "近战武器")
                } else {
                    lang.pick("Firearm", "枪械")
                },
                if eff.map(|e| e.is_silenced).unwrap_or(false) {
                    lang.pick(" [SILENCED]", " [已消音]")
                } else {
                    ""
                }
            ));
            detail_lines.push(format!(
                "{} {}",
                lang.pick("DAMAGE:", "伤害:"),
                eff_dmg
            ));
            if !w.is_melee() {
                let clip = *rpg.ammo_in_clip.get(&fid).unwrap_or(&0);
                let ammo_name = rpg
                    .active_weapon_ammo_id(esm, fid)
                    .and_then(|aid| esm.ammos.get(&aid))
                    .map(|a| {
                        if !a.short_name.is_empty() {
                            a.short_name.as_str()
                        } else {
                            a.full_name.as_str()
                        }
                    })
                    .unwrap_or(lang.pick("Standard", "标准"));
                detail_lines.push(format!(
                    "{} {} / {} ({})",
                    lang.pick("CLIP:  ", "弹匣:"),
                    clip,
                    eff_clip,
                    ammo_name
                ));
            }
            if !mod_slots.is_empty() {
                let ready = mod_slots.iter().filter(|s| !s.installed && s.owned_count > 0).count();
                detail_lines.push(if lang.is_zh() {
                    format!("改装槽: {mod_installed}/{} (可装 {ready})", mod_slots.len())
                } else {
                    format!("MODS:   {mod_installed}/{} ({ready} ready)", mod_slots.len())
                });
            }
            detail_lines.push(format!("{} {:.1}", lang.pick("WEIGHT:", "重量:"), eff_wt));
            detail_lines.push(format!(
                "{} {} {}",
                lang.pick("VALUE: ", "价值:"),
                val,
                lang.pick("Caps", "瓶盖")
            ));
            action_hint = if equipped {
                lang.pick("[Enter/A] Unequip", "[Enter/A] 卸下").into()
            } else {
                lang.pick("[Enter/A] Equip", "[Enter/A] 装备").into()
            };
            if rpg.item_condition(fid) < 99.5 && find_repair_donor(esm, rpg, fid).is_some() {
                action_hint.push_str(lang.pick("  [R/X] Repair", "  [R/X] 修理"));
            }
            if weapon_is_moddable(esm, fid) {
                if has_installable_weapon_mod(esm, rpg, fid) {
                    action_hint.push_str(lang.pick("  [Y/M] Mod*", "  [Y/M] 改装*"));
                } else {
                    action_hint.push_str(lang.pick("  [Y/M] Mods", "  [Y/M] 改装"));
                }
            }
        } else if let Some(a) = esm.armors.get(&fid) {
            stats_short = format!("DT {:.0}", a.dt);
            detail_lines.push(format!(
                "{} {}",
                lang.pick("TYPE:  ", "类型:"),
                lang.pick("Apparel", "服装护甲")
            ));
            detail_lines.push(format!("{} {:.1}", lang.pick("DT:    ", "护甲值(DT):"), a.dt));
            if let Some(disg) = resolve_armor_disguise(esm, fid) {
                let fname = if lang.is_zh() {
                    &disg.faction_name_zh
                } else {
                    &disg.faction_name_en
                };
                detail_lines.push(if lang.is_zh() {
                    format!("阵营伪装: {fname}")
                } else {
                    format!("DISGUISE: {fname}")
                });
            }
            detail_lines.push(format!("{} {:.1}", lang.pick("WEIGHT:", "重量:"), wt));
            detail_lines.push(format!(
                "{} {} {}",
                lang.pick("VALUE: ", "价值:"),
                val,
                lang.pick("Caps", "瓶盖")
            ));
            action_hint = if equipped {
                lang.pick("[Enter/A] Unequip", "[Enter/A] 卸下").into()
            } else {
                lang.pick("[Enter/A] Equip", "[Enter/A] 装备").into()
            };
            if rpg.item_condition(fid) < 99.5 && find_repair_donor(esm, rpg, fid).is_some() {
                action_hint.push_str(lang.pick("  [R/X] Repair", "  [R/X] 修理"));
            }
        } else if let Some(a) = esm.alchs.get(&fid) {
            let heal = if a.heal_hp > 0.0 { a.heal_hp } else { 15.0 };
            stats_short = format!("+{:.0} HP", heal);
            detail_lines.push(format!(
                "{} {}",
                lang.pick("TYPE:  ", "类型:"),
                lang.pick("Aid", "药品补给")
            ));
            // Effect duration from the item's `EFID`/`EFIT` data (Hardcore applies healing over time).
            let hot_secs = esm
                .alch_effects
                .get(&fid)
                .and_then(|effs| effs.iter().map(|e| e.duration).max())
                .unwrap_or(0);
            if rpg.is_hardcore && hot_secs > 0 {
                detail_lines.push(if lang.is_zh() {
                    format!("效果: +{:.0} 生命 (硬核 {hot_secs}秒缓回)", heal)
                } else {
                    format!("EFFECT: +{:.0} HP ({hot_secs}s HoT)", heal)
                });
            } else {
                detail_lines.push(format!(
                    "{} +{:.0} {}",
                    lang.pick("EFFECT:", "效果:"),
                    heal,
                    lang.pick("HP", "生命")
                ));
            }
            detail_lines.push(format!("{} {:.1}", lang.pick("WEIGHT:", "重量:"), wt));
            detail_lines.push(format!(
                "{} {} {}",
                lang.pick("VALUE: ", "价值:"),
                val,
                lang.pick("Caps", "瓶盖")
            ));
            action_hint = lang.pick("[Enter/A] Consume", "[Enter/A] 使用").into();
        } else if let Some(a) = esm.ammos.get(&fid) {
            stats_short = if !a.abbr.is_empty() {
                a.abbr.clone()
            } else {
                a.short_name.clone()
            };
            let is_active_ammo = rpg
                .equipped_weapon
                .and_then(|wid| rpg.active_weapon_ammo_id(esm, wid))
                == Some(fid);
            let is_compat_ammo = rpg
                .equipped_weapon
                .and_then(|wid| esm.weapons.get(&wid))
                .map(|w| esm.resolve_weapon_ammo_variants(w).contains(&fid))
                .unwrap_or(false);
            if is_active_ammo {
                equipped = true;
            }
            detail_lines.push(format!(
                "{} {}",
                lang.pick("TYPE:  ", "类型:"),
                lang.pick("Ammunition", "弹药")
            ));
            detail_lines.push(format!("{} {}", lang.pick("QTY:   ", "数量:"), count));
            let amods = compute_ammo_combat_modifiers(esm, fid);
            let amod_txt = ammo_modifiers_summary(&amods, lang.is_zh());
            if !amod_txt.is_empty() {
                detail_lines.push(format!("{} {amod_txt}", lang.pick("AMEF:  ", "弹种特效:")));
            }
            if rpg.is_hardcore && a.weight > 0.0 {
                detail_lines.push(if lang.is_zh() {
                    format!("硬核重量: {:.3}/发 (共 {:.2})", a.weight, a.weight * count as f32)
                } else {
                    format!("HC WT:  {:.3}/ea ({:.2} total)", a.weight, a.weight * count as f32)
                });
            }
            detail_lines.push(format!(
                "{} {} {}",
                lang.pick("VALUE: ", "价值:"),
                val,
                lang.pick("Caps", "瓶盖")
            ));
            if is_compat_ammo && !is_active_ammo {
                action_hint = lang.pick("[Enter/A] Load Ammo", "[Enter/A] 装填此弹种").into();
            }
        } else if let Some(im) = esm.item_mods.get(&fid) {
            stats_short = lang.pick("MOD", "配件").to_string();
            detail_lines.push(format!(
                "{} {}",
                lang.pick("TYPE:  ", "类型:"),
                lang.pick("Weapon Mod (IMOD)", "武器改装配件 (IMOD)")
            ));
            if !im.desc.trim().is_empty() {
                detail_lines.push(im.desc.trim().to_string());
            }
            detail_lines.push(format!("{} {:.1}", lang.pick("WEIGHT:", "重量:"), wt));
            detail_lines.push(format!(
                "{} {} {}",
                lang.pick("VALUE: ", "价值:"),
                val,
                lang.pick("Caps", "瓶盖")
            ));
        } else {
            detail_lines.push(format!(
                "{} {}",
                lang.pick("TYPE:  ", "类型:"),
                lang.pick("Misc", "杂项")
            ));
            detail_lines.push(format!("{} {:.1}", lang.pick("WEIGHT:", "重量:"), wt));
            detail_lines.push(format!(
                "{} {} {}",
                lang.pick("VALUE: ", "价值:"),
                val,
                lang.pick("Caps", "瓶盖")
            ));
        }

        let item_cond = if esm.weapons.contains_key(&fid) || esm.armors.contains_key(&fid) {
            Some(rpg.item_condition(fid))
        } else {
            None
        };
        items.push(PipBoyItemRow {
            name,
            count,
            equipped,
            condition: item_cond,
            stats_short,
            detail_lines,
            action_hint,
        });
    }

    let tracked_id = rpg.effective_tracked_quest_id(esm);
    let quests = rpg
        .quests
        .iter()
        .map(|q| {
            let (title, objective) = localized_quest_display(&q.edid, &q.title, &q.objective, lang);
            PipBoyQuestRow {
                quest_id: q.quest_id,
                title,
                objective,
                completed: q.completed,
                tracked: tracked_id == Some(q.quest_id),
            }
        })
        .collect();

    let station_label = lang.radio_station_name(radio_station.as_u8());
    let radio_row = match &radio_track {
        Some(trk) if radio_station != RadioStation::Off => match lang {
            UiLang::En => format!("Radio: {station_label} ({trk})"),
            UiLang::Zh => format!("电台频道: {station_label} ({trk})"),
        },
        _ => match lang {
            UiLang::En => format!("Radio: {station_label}"),
            UiLang::Zh => format!("电台频道: {station_label}"),
        },
    };
    let mut data_actions = vec![
        radio_row,
        lang.pick("Quick Save Game (F5)", "快速存档 (F5)").to_string(),
        lang.pick("Quick Load Game (F9)", "快速读档 (F9)").to_string(),
    ];
    for ft in rpg.discovered_fast_travel_targets(esm) {
        let name = if ft.full_name.trim().is_empty() { &ft.edid } else { ft.full_name.trim() };
        let label = match lang {
            UiLang::En => format!("Fast Travel: {name}"),
            UiLang::Zh => format!(
                "快速旅行: {}",
                frontend::localized_location_name(name, lang)
            ),
        };
        data_actions.push(label);
    }

    let reputations: Vec<PipBoyReputationRow> = collect_reputation_standings(esm, rpg)
        .into_iter()
        .map(|s| PipBoyReputationRow {
            faction_name: if lang.is_zh() {
                s.faction_name_zh
            } else {
                s.faction_name_en
            },
            title: if lang.is_zh() {
                s.title_zh.to_string()
            } else {
                s.title_en.to_string()
            },
            fame: s.fame,
            infamy: s.infamy,
            is_positive: s.fame_tier > 0,
            is_negative: s.infamy_tier > 0,
        })
        .collect();

    let is_zh = lang.is_zh();
    let rad_stage = rpg.radiation_stage();
    let rad_stage_label = if rad_stage == RadiationStage::None {
        String::new()
    } else if is_zh {
        rad_stage.label_zh().to_string()
    } else {
        rad_stage.label_en().to_string()
    };
    let active_effects: Vec<(String, f32)> = rpg
        .active_effects
        .iter()
        .filter(|e| e.remaining_secs > 0.0)
        .map(|e| {
            let sign = if e.is_detrimental { "-" } else { "+" };
            let av_lbl = if (5..=11).contains(&e.actor_value) {
                lang.special_short((e.actor_value - 5) as usize).to_string()
            } else if e.actor_value == 16 {
                lang.pick("Max HP", "最大生命").to_string()
            } else if e.actor_value == 76 {
                lang.pick("DT", "护甲").to_string()
            } else if e.actor_value == 13 {
                lang.pick("Carry", "负重").to_string()
            } else if e.actor_value == 20 {
                lang.pick("RadRes", "辐射抗性").to_string()
            } else if let Some(sk) = Skill::from_av_index(e.actor_value.max(0) as u32) {
                lang.skill_name(sk.index()).to_string()
            } else {
                e.effect_name.clone()
            };
            (
                format!("{} {sign}{:.0} {av_lbl}", e.source_name, e.magnitude),
                e.remaining_secs,
            )
        })
        .collect();
    let mut esm_perk_pairs: Vec<(u32, u8)> = rpg
        .esm_perks
        .iter()
        .filter(|&(_, &r)| r > 0)
        .map(|(&id, &r)| (id, r))
        .collect();
    esm_perk_pairs.sort_unstable_by_key(|(id, _)| *id);
    let esm_perk_names: Vec<String> = esm_perk_pairs
        .into_iter()
        .filter_map(|(pid, rank)| {
            let p = esm.perks.get(&pid)?;
            let name = localized_esm_perk_name(p, is_zh);
            Some(if rank > 1 {
                format!("{name} x{rank}")
            } else {
                name
            })
        })
        .collect();

    let lookup_avif = |names: &[&str]| -> String {
        for &k in names {
            if let Some(av) = esm
                .actor_value_info_by_edid(k)
                .or_else(|| esm.actor_value_info_by_edid(&format!("AV{k}")))
            {
                if !av.desc.trim().is_empty() {
                    return av.desc.trim().to_string();
                }
            }
        }
        String::new()
    };
    const SPECIAL_KEYS: [&[&str]; 7] = [
        &["Strength"],
        &["Perception"],
        &["Endurance"],
        &["Charisma"],
        &["Intelligence"],
        &["Agility"],
        &["Luck"],
    ];
    const SKILL_KEYS: [&[&str]; 13] = [
        &["Barter"],
        &["EnergyWeapons"],
        &["Explosives"],
        &["Guns", "SmallGuns"],
        &["Lockpick"],
        &["Medicine"],
        &["MeleeWeapons"],
        &["Repair"],
        &["Science"],
        &["Sneak"],
        &["Speech", "Speechcraft"],
        &["Survival", "BigGuns"],
        &["Unarmed"],
    ];
    let special_descs: [String; 7] = std::array::from_fn(|i| lookup_avif(SPECIAL_KEYS[i]));
    let skill_descs: [String; 13] = std::array::from_fn(|i| lookup_avif(SKILL_KEYS[i]));
    let perk_rows = collect_pipboy_perk_rows(esm, rpg, lang);
    let karma = rpg
        .script_locals
        .get(&(PLAYER_REF_ID, 0xFF20))
        .copied()
        .unwrap_or(0.0)
        .round() as i32;
    let notes = collect_pipboy_notes(esm, rpg, lang);
    let radio_rows = collect_pipboy_radio_rows(
        esm,
        scene,
        world_edid,
        player,
        rpg,
        radio_mgr,
        radio_station,
        active_radio_station_id,
        lang,
    );
    let (challenges, challenges_done, challenges_total) = collect_pipboy_challenges(esm, rpg);

    PipBoyUiState {
        tab: pb.tab,
        courier_name: rpg.courier_name.clone(),
        traits: rpg.traits.iter().map(|t| t.id()).collect(),
        hp: rpg.hp,
        max_hp: rpg.max_hp,
        ap: rpg.ap,
        max_ap: rpg.max_ap,
        level: rpg.level,
        xp: rpg.xp,
        xp_next: rpg.xp_next,
        caps: rpg.caps,
        dt: rpg.player_dt(esm),
        weight: rpg.carry_weight(esm),
        max_weight: rpg.max_weight(),
        special: rpg.effective_special(),
        skills: rpg.all_skills(),
        tag_skills: rpg.tag_skills,
        perks: rpg.perks.iter().map(|p| p.id()).collect(),
        pending_level_up: rpg.has_pending_level_up(),
        item_category_idx: pb.item_cat_idx,
        items,
        item_selected: pb.item_selected,
        quests,
        data_actions,
        data_selected: pb.data_selected,
        reputations,
        radio_station: radio_station.as_u8(),
        radio_track,
        local_map: if pb.tab == PipBoyTab::Map && pb.map_mode == PipBoyMapMode::Local {
            Some(build_local_map_ui(
                waypoint, scene, player, runtimes, pb, hour, lang,
            ))
        } else {
            None
        },
        map_mode: pb.map_mode,
        world_map: if pb.tab == PipBoyTab::Map && pb.map_mode == PipBoyMapMode::World {
            Some(build_world_map_ui(
                esm, waypoint, scene, world_edid, player, rpg, runtimes, pb, hour, lang,
            ))
        } else {
            None
        },
        rads: rpg.rads,
        rad_stage_label,
        limb_conditions: rpg.limb_conditions,
        active_effects,
        esm_perk_names,
        is_hardcore: rpg.is_hardcore,
        dehydration_h2o: rpg.dehydration_h2o,
        starvation_fod: rpg.starvation_fod,
        sleep_deprivation_slp: rpg.sleep_deprivation_slp,
        disguise_label: rpg.active_disguise_faction_id.map(|_| {
            let fname = if is_zh {
                rpg.active_disguise_name_zh.clone()
            } else {
                rpg.active_disguise_name_en.clone()
            };
            (fname, rpg.disguise_blown)
        }),
        stats_sub: pb.stats_sub,
        stats_selected: pb.stats_selected,
        special_descs,
        skill_descs,
        perk_rows,
        karma,
        challenges_done,
        challenges_total,
        data_sub: pb.data_sub,
        notes,
        note_selected: pb.note_selected,
        note_scroll: pb.note_scroll,
        radio_rows,
        radio_selected: pb.radio_selected,
        radio_dj_status: None,
        challenges,
        challenge_selected: pb.challenge_selected,
        item_qty: pb.item_qty.max(1),
        status_line: pb.status.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_world_map_ui(
    esm: &EsmIndex,
    waypoint: &QuestWaypoint,
    scene: &Scene,
    world_edid: &str,
    player: &PlayerController,
    rpg: &RpgState,
    runtimes: &[ActorRuntime],
    pb: &PipBoyState,
    hour: f32,
    lang: UiLang,
) -> PipBoyWorldMapUi {
    let enemies_nearby = runtimes
        .iter()
        .any(|rt| rt.is_alive_active() && rt.hostile && rt.pos.sub(player.foot_pos).length() < 1600.0);
    let eff_world = if !world_edid.trim().is_empty() {
        world_edid
    } else if !scene.is_interior {
        scene
            .cell_form_id
            .and_then(|cid| esm.world_for_cell_id(cid))
            .map(|w| w.edid.as_str())
            .unwrap_or_else(|| esm.default_world_edid())
    } else {
        esm.default_world_edid()
    };
    let data = WorldMapData::build_with_waypoint(
        esm,
        rpg,
        eff_world,
        player.foot_pos,
        player.yaw_deg,
        scene.is_interior,
        enemies_nearby,
        Some(waypoint),
    );
    let markers: Vec<WorldMapMarkerUi> = data
        .markers
        .iter()
        .map(|m| WorldMapMarkerUi {
            form_id: m.form_id,
            name: m.name.clone(),
            category_label: if lang.is_zh() {
                m.category.label_zh().to_string()
            } else {
                m.category.label_en().to_string()
            },
            marker_type: m.marker_type,
            world_xy: [m.pos[0], m.pos[1]],
            grid: m.grid,
            discovered: m.discovered,
            can_travel: m.can_travel,
            is_quest_target: m.is_quest_target,
            distance_meters: m.distance_meters,
        })
        .collect();

    // FNV's world map draws roads from its map texture only; no hardcoded route overlay.
    let highway_polyline: Vec<[f32; 2]> = Vec::new();

    let block_msg = pb.world_map_block_msg.clone().or_else(|| {
        if !rpg.fast_travel_enabled {
            Some(lang.pick("Fast travel unavailable", "当前无法快速旅行").to_string())
        } else if scene.is_interior {
            Some(lang.pick("Cannot fast travel indoors", "室内无法快速旅行").to_string())
        } else if enemies_nearby {
            Some(lang.pick("Enemies nearby!", "附近有敌人，无法快速旅行！").to_string())
        } else {
            None
        }
    });

    PipBoyWorldMapUi {
        bounds_min: data.bounds_min,
        bounds_max: data.bounds_max,
        player_xy: data.player_pos,
        player_yaw_deg: data.player_yaw_deg,
        markers,
        selected: pb.world_map_selected,
        total_world_markers: data.total_world_markers,
        discovered_count: data.discovered_count,
        quest_target_xy: data.quest_target_pos,
        fast_travel_block_msg: block_msg,
        highway_polyline,
        clock_text: MojaveEnvironment::format_clock(hour),
    }
}

fn build_companion_wheel_ui(
    esm: &EsmIndex,
    rpg: &RpgState,
    cw: &CompanionWheelOverlayState,
    lang: UiLang,
) -> CompanionWheelUiState {
    let stimpak_count: u32 = rpg
        .inventory
        .iter()
        .filter(|it| openbryo_world::rpg::is_engine_stimpak(esm, it.form_id))
        .map(|it| it.count)
        .sum();

    if let Some(c) = rpg.companions.get(cw.companion_ref_id) {
        let eq_name = c
            .equipped_weapon
            .map(|id| esm.item_display_name(id))
            .unwrap_or_else(|| {
                if c.is_non_humanoid {
                    lang.pick("Built-in Laser", "内置激光武器").to_string()
                } else {
                    lang.pick("Default Sidearm", "默认配枪").to_string()
                }
            });
        let is_zh = lang.is_zh();
        let slot_labels = std::array::from_fn(|i| {
            CompanionWheelAction::from_index(i).label(c, is_zh).to_string()
        });
        CompanionWheelUiState {
            companion_name: c.name.clone(),
            is_non_humanoid: c.is_non_humanoid,
            hp: c.hp,
            max_hp: c.max_hp,
            stance_wait: c.stance_wait,
            prefer_melee: c.prefer_melee,
            aggressive: c.aggressive,
            follow_close: c.follow_close,
            is_unconscious: c.is_unconscious(),
            equipped_weapon_name: eq_name,
            stimpak_count,
            slot_labels,
            selected_slot: cw.selected_slot,
            status_line: cw.status.clone(),
        }
    } else {
        CompanionWheelUiState {
            companion_name: lang.pick("Companion", "同伴").to_string(),
            is_non_humanoid: false,
            hp: 100.0,
            max_hp: 100.0,
            stance_wait: false,
            prefer_melee: false,
            aggressive: true,
            follow_close: false,
            is_unconscious: false,
            equipped_weapon_name: String::new(),
            stimpak_count,
            slot_labels: std::array::from_fn(|_| String::new()),
            selected_slot: cw.selected_slot,
            status_line: cw.status.clone(),
        }
    }
}

fn build_companion_transfer_ui(
    esm: &EsmIndex,
    rpg: &RpgState,
    ct: &CompanionTransferOverlayState,
) -> CompanionTransferUiState {
    let player_items: Vec<CompanionTransferItemRow> = rpg
        .inventory
        .iter()
        .map(|it| CompanionTransferItemRow {
            form_id: it.form_id,
            name: esm.item_display_name(it.form_id),
            count: it.count,
            condition: if esm.weapons.contains_key(&it.form_id) || esm.armors.contains_key(&it.form_id) {
                Some(it.condition)
            } else {
                None
            },
            equipped: rpg.equipped_weapon == Some(it.form_id)
                || rpg.equipped_armor == Some(it.form_id),
            weight: esm.item_weight(it.form_id),
            value: esm.item_value(it.form_id),
        })
        .collect();
    let (companion_name, companion_items) = if let Some(c) = rpg.companions.get(ct.companion_ref_id) {
        let rows = c
            .inventory
            .iter()
            .map(|it| CompanionTransferItemRow {
                form_id: it.form_id,
                name: esm.item_display_name(it.form_id),
                count: it.count,
                condition: if esm.weapons.contains_key(&it.form_id)
                    || esm.armors.contains_key(&it.form_id)
                {
                    Some(it.condition)
                } else {
                    None
                },
                equipped: c.equipped_weapon == Some(it.form_id)
                    || c.equipped_armor == Some(it.form_id),
                weight: esm.item_weight(it.form_id),
                value: esm.item_value(it.form_id),
            })
            .collect();
        (c.name.clone(), rows)
    } else {
        ("Companion".to_string(), Vec::new())
    };
    CompanionTransferUiState {
        companion_name,
        player_items,
        companion_items,
        active_pane: ct.active_pane,
        player_selected: ct.player_selected,
        companion_selected: ct.companion_selected,
        status_line: ct.status.clone(),
    }
}

fn build_loot_ui(
    esm: &EsmIndex,
    scene: &Scene,
    runtimes: &[ActorRuntime],
    rpg: &mut RpgState,
    loot: &LootOverlayState,
    lang: UiLang,
) -> LootUiState {
    let (title, raw_items, is_steal) = match loot.source {
        LootSource::Container(idx) => {
            let cont = &scene.containers[idx];
            let steal = is_container_stealing_with_rpg(cont, scene, runtimes, rpg);
            let items = rpg.ensure_container_initialized(cont).clone();
            let title = if steal {
                format!("{}: {}", lang.pick("Steal from", "偷窃容器"), cont.name)
            } else {
                format!("{}: {}", lang.pick("Search", "搜查"), cont.name)
            };
            (title, items, steal)
        }
        LootSource::Actor(idx) => {
            let actor = &scene.actors[idx];
            let disp = rpg.actor_display_name(actor).to_string();
            let items = rpg.ensure_actor_loot_initialized(actor).clone();
            let ash_kind = runtimes.get(idx).map(|rt| rt.ash_pile_kind).unwrap_or(0);
            let title = match ash_kind {
                1 => format!("{} ({})", lang.pick("Ash Pile", "灰烬堆"), disp),
                2 => format!("{} ({})", lang.pick("Goo Pile", "黏液堆"), disp),
                _ => format!("{}: {}", lang.pick("Loot", "搜刮"), disp),
            };
            (title, items, false)
        }
    };
    let rows = raw_items
        .iter()
        .map(|it| LootItemRow {
            name: esm.item_display_name(it.form_id),
            count: it.count,
            weight: esm.item_weight(it.form_id),
            value: rpg.item_value_for(esm, it.form_id) as i32,
        })
        .collect();
    let player_rows = rpg
        .inventory
        .iter()
        .map(|it| LootItemRow {
            name: esm.item_display_name(it.form_id),
            count: it.count,
            weight: esm.item_weight_for_mode(it.form_id, rpg.is_hardcore),
            value: rpg.item_value_for(esm, it.form_id) as i32,
        })
        .collect();
    LootUiState {
        title,
        is_steal,
        active_pane: loot.active_pane,
        items: rows,
        selected: loot.selected,
        player_items: player_rows,
        player_selected: loot.player_selected,
        player_weight: rpg.carry_weight(esm),
        player_max_weight: rpg.max_weight(),
        qty: loot.qty.max(1),
        status_line: loot.status.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_pickpocket_ui(
    esm: &EsmIndex,
    scene: &Scene,
    player: &PlayerController,
    runtimes: &[ActorRuntime],
    rpg: &mut RpgState,
    hour: f32,
    pipboy_light_on: bool,
    pp: &PickpocketOverlayState,
) -> PickpocketUiState {
    let actor = &scene.actors[pp.actor_idx];
    let target_name = rpg.actor_display_name(actor).to_string();
    let stealth_state = compute_stealth_state_full(
        true,
        player.foot_pos,
        player.eye_pos(),
        rpg.skill(Skill::Sneak),
        hour,
        scene.is_interior,
        pipboy_light_on,
        StealthMovementKind::Still,
        rpg.equipped_armor_weight(esm),
        &rpg.active_noise_events,
        &rpg.gmst,
        Some(esm),
        &scene.actors,
        runtimes,
        &scene.collider,
    );
    let steal_rows = build_pickpocket_rows(esm, rpg, actor, PickpocketMode::Steal, stealth_state);
    let plant_rows = build_pickpocket_rows(esm, rpg, actor, PickpocketMode::Plant, stealth_state);
    let active_rows = match pp.mode {
        PickpocketMode::Steal => &steal_rows,
        PickpocketMode::Plant => &plant_rows,
    };
    let items: Vec<PickpocketRowUi> = active_rows
        .iter()
        .map(|r| PickpocketRowUi {
            name: r.name.clone(),
            count: r.count,
            weight: r.weight,
            value: r.value,
            chance_pct: r.chance_pct,
            is_live_explosive: r.is_live_explosive,
        })
        .collect();
    let sel = if items.is_empty() {
        0
    } else {
        pp.selected.min(items.len() - 1)
    };
    PickpocketUiState {
        target_name,
        is_plant_mode: pp.mode == PickpocketMode::Plant,
        sneak_skill: rpg.skill(Skill::Sneak),
        target_perception: actor_perception(Some(esm), actor),
        stealth: stealth_to_hud(stealth_state).unwrap_or(StealthHudState::Hidden),
        steal_count: steal_rows.len(),
        plant_count: plant_rows.len(),
        items,
        selected: sel,
        status_line: pp.status.clone(),
    }
}

fn localized_quest_display(
    edid: &str,
    en_title: &str,
    en_obj: &str,
    lang: UiLang,
) -> (String, String) {
    if !lang.is_zh() {
        return (en_title.to_string(), en_obj.to_string());
    }
    let zh_title = if has_non_ascii(en_title) {
        en_title.to_string()
    } else {
        match edid.to_ascii_uppercase().as_str() {
            "VCG01" => "当头一棒 (Ain't That a Kick in the Head)".to_string(),
            "VCG02" => "重返正轨 (Back in the Saddle)".to_string(),
            "VCG03" => "路边篝火 (By a Campfire on the Trail)".to_string(),
            "VMS16" => "鬼镇枪战 (Ghost Town Gunfight)".to_string(),
            "VMQ01" => "他们往那边去了 (They Went That-a-Way)".to_string(),
            _ => en_title.to_string(),
        }
    };
    let low = en_obj.to_ascii_lowercase();
    let zh_obj = if has_non_ascii(en_obj) {
        en_obj.to_string()
    } else if low.contains("talk to doc mitchell") {
        "与米切尔医生交谈，完成身体检查并取回随身装备。".to_string()
    } else if low.contains("leave doc mitchell") {
        "从诊所正门离开，踏入古德斯普林斯镇。".to_string()
    } else if low.contains("meet sunny smiles") {
        "前往探矿者酒馆寻找桑妮·斯迈尔斯。".to_string()
    } else if low.contains("shoot 3 bottles") || low.contains("clear geckos") {
        "在酒馆后院击碎靶瓶，或前往清泉水源地清理壁虎。".to_string()
    } else if low.contains("ringo") {
        "前往古德斯普林斯加油站见林戈，并联合镇民备战。".to_string()
    } else if low.contains("primm") || low.contains("attacked you") || low.contains("shot you") {
        "向古德斯普林斯镇民打听袭击你的枪手线索，沿15号公路南下前往普里姆。".to_string()
    } else {
        en_obj.to_string()
    };
    (zh_title, zh_obj)
}

fn localized_objective_banner(
    lang: UiLang,
    rpg: &RpgState,
    default_banner: String,
    dist_m: Option<f32>,
    show_compact_hint: bool,
) -> String {
    let base = if !lang.is_zh() {
        default_banner
    } else if has_non_ascii(&default_banner) {
        if let Some(rest) = default_banner.strip_prefix("Objective: ") {
            format!("当前目标: {rest}")
        } else {
            default_banner
        }
    } else if default_banner.starts_with("Explore") || default_banner.trim().is_empty() {
        if let Some(d) = dist_m {
            format!("当前目标: 探索莫哈韦废土 ({:.0}m)", d)
        } else {
            "当前目标: 探索莫哈韦废土".to_string()
        }
    } else if let Some(rest) = default_banner.strip_prefix("Objective: ") {
        format!("当前目标: {rest}")
    } else {
        default_banner
    };
    if !show_compact_hint {
        return if base.trim() == "OBJ:" {
            String::new()
        } else {
            base
        };
    }
    let clean_base = if base.trim() == "OBJ:" {
        ""
    } else {
        base.trim()
    };
    let hint = if rpg.has_pipboy {
        lang.pick("[B] Pip-Boy", "[B] 哔哔小子")
    } else {
        lang.pick("[A] Talk", "[A] 对话")
    };
    if clean_base.is_empty() {
        hint.to_string()
    } else {
        format!("{clean_base} | {hint}")
    }
}

fn format_choice_prompt_for_lang(
    choice: &openbryo_world::rpg::DialogueChoice,
    lang: UiLang,
) -> String {
    if lang.is_zh() {
        if choice.is_continue_followup && !has_non_ascii(&choice.prompt) {
            if choice.prompt == "[Continue]" {
                return "[继续]".to_string();
            }
        }
        if choice.is_goodbye && !has_non_ascii(&choice.prompt) {
            if choice.prompt == "[Goodbye]" {
                return "[告别]".to_string();
            }
        }
        if choice.is_barter_shortcut && !has_non_ascii(&choice.prompt) {
            return "[交易] 让我看看你这儿有什么卖的。".to_string();
        }
    }
    if let Some(sc) = choice.skill_check {
        let sk_lbl = lang.actor_value_label(sc.av_index);
        let tag = if sc.passed {
            format!("[{sk_lbl} {}]", sc.required)
        } else {
            format!("[{sk_lbl} {}/{}]", sc.current, sc.required)
        };
        let rest = if choice.prompt.starts_with('[') {
            choice
                .prompt
                .find(']')
                .map(|idx| choice.prompt[idx + 1..].trim_start())
                .unwrap_or(&choice.prompt)
        } else {
            choice.prompt.as_str()
        };
        return format!("{tag} {rest}");
    }
    choice.prompt.clone()
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn build_hud_state(
    esm: &EsmIndex,
    portal_graph: &CellPortalGraph,
    show_compact_hint: bool,
    scene: &Scene,
    world_edid: &str,
    player: &PlayerController,
    rpg: &mut RpgState,
    runtimes: &[ActorRuntime],
    hour: f32,
    fps: f64,
    vram_mib: f64,
    viewport_width: i32,
    show_telemetry: bool,
    sprinting: bool,
    pipboy_light_on: bool,
    movement: StealthMovementKind,
    look_hit: LookHit,
    hitmarker: Option<HitMarkerState>,
    damage_flash: f32,
    toast: Option<&str>,
    control_hint: Option<&str>,
    intro_banner: Option<(String, String, f32)>,
    overlay: &AppOverlay,
    settings: &UserSettings,
    lang: UiLang,
    radio_mgr: &RadioManager,
    radio_station: RadioStation,
    active_radio_station_id: Option<u32>,
    radio_track: Option<String>,
    dialogue_text_page: usize,
    voice_playing: bool,
) -> HudState {
    let clock = MojaveEnvironment::format_clock(hour);
    let telemetry = if !show_telemetry {
        String::new()
    } else if viewport_width < 900 {
        format!("{} | {} | {:.0} FPS", scene.display_name, clock, fps)
    } else {
        format!(
            "{} | {} | {:.0} FPS | {:.0} MiB",
            scene.display_name, clock, fps, vram_mib
        )
    };

    let stance_tag = if !player.walk_mode {
        Some(lang.pick("[FLY]", "[自由视角]").to_string())
    } else if player.is_seated {
        Some(lang.pick("[SEATED]", "[坐姿]").to_string())
    } else if player.crouching {
        Some(lang.pick("[SNEAK]", "[潜行]").to_string())
    } else if sprinting {
        Some(lang.pick("[SPRINT]", "[冲刺]").to_string())
    } else {
        None
    };

    let stealth = if player.walk_mode && player.crouching {
        stealth_to_hud(compute_stealth_state_full(
            true,
            player.foot_pos,
            player.eye_pos(),
            rpg.skill(Skill::Sneak),
            hour,
            scene.is_interior,
            pipboy_light_on,
            movement,
            rpg.equipped_armor_weight(esm),
            &rpg.active_noise_events,
            &rpg.gmst,
            Some(esm),
            &scene.actors,
            runtimes,
            &scene.collider,
        ))
    } else {
        None
    };

    let (weapon_name, ammo_clip, ammo_reserve) = match rpg.equipped_weapon_ammo_status(esm) {
        Some((name, clip, res, is_melee)) => {
            if is_melee {
                (name, None, None)
            } else {
                (name, Some(clip), Some(res))
            }
        }
        None => (lang.pick("Unarmed", "徒手").to_string(), None, None),
    };

    let waypoint = rpg.resolve_quest_waypoint_with_graph(
        esm, player.foot_pos, player.yaw_deg, scene, runtimes, world_edid, Some(portal_graph),
    );
    let hostile_rel_degs =
        collect_hostile_compass_bearings(player.foot_pos, player.yaw_deg, runtimes, 2600.0);
    let compass = CompassState {
        player_yaw_deg: player.yaw_deg,
        waypoint_rel_deg: waypoint.rel_bearing_deg,
        waypoint_is_door: waypoint.target_kind == WaypointTargetKind::Door,
        hostile_rel_degs,
    };
    let objective_banner = Some(localized_objective_banner(
        lang,
        rpg,
        waypoint.format_banner(),
        waypoint.distance_meters,
        show_compact_hint,
    ));

    let mut enemy_bar = None;
    let (target, prompt) = match look_hit {
        LookHit::Door(i) => {
            let d = &scene.doors[i];
            let txt = if let Some(lock) = rpg.effective_lock(d.form_id, d.lock) {
                lock_prompt(&d.name, lock.level, lang)
            } else if d.dest_cell_name.is_empty() {
                format!("[A/E] {} {}", lang.pick("Open", "打开"), d.name)
            } else {
                format!("[A/E] {} {} -> {}", lang.pick("Open", "打开"), d.name, d.dest_cell_name)
            };
            (CrosshairTarget::Door, Some(txt))
        }
        LookHit::SwingDoor(i) => {
            let sd = &scene.swing_doors[i];
            let txt = if sd.is_open {
                format!("[A/E] {} {}", lang.pick("Close", "关闭"), sd.name)
            } else if let Some(lock) = rpg.effective_lock(sd.refr_form_id, sd.lock) {
                lock_prompt(&sd.name, lock.level, lang)
            } else {
                format!("[A/E] {} {}", lang.pick("Open", "打开"), sd.name)
            };
            (CrosshairTarget::Door, Some(txt))
        }
        LookHit::WorldItem(i) => {
            let item = &scene.world_items[i];
            if is_item_stealing_with_rpg(item, scene, runtimes, rpg) {
                (
                    CrosshairTarget::Steal,
                    Some(format!(
                        "[A/E] {} {}",
                        lang.pick("Steal", "偷窃"),
                        item.name
                    )),
                )
            } else {
                (
                    CrosshairTarget::Item,
                    Some(format!(
                        "[A/E] {} {}",
                        lang.pick("Take", "拾取"),
                        item.name
                    )),
                )
            }
        }
        LookHit::Container(i) => {
            let c = &scene.containers[i];
            if let Some(lock) = rpg.effective_lock(c.form_id, c.lock) {
                (CrosshairTarget::Container, Some(lock_prompt(&c.name, lock.level, lang)))
            } else if is_container_stealing_with_rpg(c, scene, runtimes, rpg) {
                (CrosshairTarget::Steal, Some(format!("[A/E] {} {}", lang.pick("Steal", "偷窃"), c.name)))
            } else {
                (CrosshairTarget::Container, Some(format!("[A/E] {} {}", lang.pick("Search", "搜索"), c.name)))
            }
        }
        LookHit::Activator(i) => {
            let act = &scene.activators[i];
            // A placement override is a complete action, such as "Call".
            // Avoid prefixing another verb on an already localized action.
            let override_label = !act.is_radio() && esm.base_objects.get(&act.base_id)
                .is_some_and(|base| base.full_name.trim() != act.name);
            let label = if override_label {
                format!("[A/E] {}", act.name)
            } else if act.is_vigor_tester(esm) {
                lang.pick(
                    "[A/E] Use Vit-o-matic Vigor Tester",
                    "[A/E] 使用 活力测试机 (S.P.E.C.I.A.L.)",
                )
                .to_string()
            } else if act.opens_recipe_menu(esm) {
                format!("[A/E] {} {}", lang.pick("Craft", "制作"), act.name)
            } else if act.is_radio() {
                let on = is_world_radio_on(act, rpg);
                if on {
                    lang.pick("[A/E] Turn Radio Off", "[A/E] 关闭收音机")
                        .to_string()
                } else {
                    lang.pick("[A/E] Turn Radio On", "[A/E] 开启收音机")
                        .to_string()
                }
            } else {
                format!("[A/E] {} {}", lang.pick("Use", "使用"), act.name)
            };
            (CrosshairTarget::Container, Some(label))
        }
        LookHit::Furniture(i) => {
            let furn = &scene.furniture[i];
            match furn.kind {
                FurnitureKind::Bed => {
                    if is_bed_owned_with_rpg(furn, scene, runtimes, rpg) {
                        (
                            CrosshairTarget::Steal,
                            Some(
                                lang.pick(
                                    "You cannot sleep in an owned bed",
                                    "无法在他人床上睡觉",
                                )
                                .to_string(),
                            ),
                        )
                    } else {
                        (
                            CrosshairTarget::Container,
                            Some(format!(
                                "[A/E] {} {}",
                                lang.pick("Sleep", "睡觉"),
                                furn.name
                            )),
                        )
                    }
                }
                FurnitureKind::Chair | FurnitureKind::Bench => (
                    CrosshairTarget::Container,
                    Some(format!(
                        "[A/E] {} {}",
                        lang.pick("Sit", "坐下"),
                        furn.name
                    )),
                ),
                FurnitureKind::Other => (
                    CrosshairTarget::Container,
                    Some(format!("[A/E] {} {}", lang.pick("Use", "使用"), furn.name)),
                ),
            }
        }
        LookHit::Terminal(i) => {
            let term = &scene.terminals[i];
            let already = TerminalHackSession::is_unlocked(term, rpg);
            let label = if already {
                format!(
                    "[A/E] {} {}",
                    lang.pick("Use Terminal", "使用终端"),
                    term.name
                )
            } else {
                format!(
                    "[A/E] {} {} ({})",
                    lang.pick("Hack Terminal", "黑入终端"),
                    term.name,
                    terminal_difficulty_label(term.difficulty, lang)
                )
            };
            (CrosshairTarget::Container, Some(label))
        }
        LookHit::Actor { index, dist } => {
            let actor = &scene.actors[index];
            let rt = &runtimes[index];
            let actor_disp = rpg.actor_display_name(actor).to_string();
            if rt.state == ActorAiState::Dead {
                let p = if dist <= ACTOR_INTERACT_REACH {
                    match rt.ash_pile_kind {
                        1 => Some(format!(
                            "[A/E] {} ({})",
                            lang.pick("Search Ash Pile", "搜索灰烬堆"),
                            actor_disp
                        )),
                        2 => Some(format!(
                            "[A/E] {} ({})",
                            lang.pick("Search Goo Pile", "搜索黏液堆"),
                            actor_disp
                        )),
                        _ => Some(format!("[A/E] {} {}", lang.pick("Loot", "搜刮"), actor_disp)),
                    }
                } else {
                    None
                };
                (CrosshairTarget::Actor, p)
            } else if rt.hostile || rt.hp < rt.max_hp {
                enemy_bar = Some(EnemyBarState {
                    name: actor_disp,
                    hp: rt.hp,
                    max_hp: rt.max_hp,
                    hostile: rt.hostile,
                });
                (CrosshairTarget::Hostile, None)
            } else {
                let is_comp = rpg.companions.is_companion(actor.form_id)
                    || rpg.player_teammates.contains(&actor.form_id);
                if dist <= ACTOR_INTERACT_REACH && player.crouching && !actor.is_creature && !is_comp {
                    (
                        CrosshairTarget::Steal,
                        Some(format!(
                            "[A] {} {}",
                            lang.pick("Pickpocket", "扒窃"),
                            actor_disp
                        )),
                    )
                } else {
                    let p = if dist <= ACTOR_INTERACT_REACH {
                        if is_comp {
                            Some(format!(
                                "[A/E] {} · {}",
                                lang.pick("Companion Wheel", "同伴轮盘"),
                                actor_disp
                            ))
                        } else {
                            Some(format!("[A/E] {} {}", lang.pick("Talk to", "对话"), actor_disp))
                        }
                    } else {
                        Some(actor_disp)
                    };
                    (CrosshairTarget::Actor, p)
                }
            }
        }
        LookHit::None => {
            if player.is_seated {
                (
                    CrosshairTarget::None,
                    Some(
                        lang.pick("[A / Move] Stand Up", "[A / 移动] 起身")
                            .to_string(),
                    ),
                )
            } else {
                (CrosshairTarget::None, None)
            }
        }
    };

    let ui_overlay = match overlay {
        AppOverlay::None => UiOverlay::None,
        AppOverlay::MainMenu(mm) => UiOverlay::MainMenu(mm.to_ui(lang)),
        AppOverlay::IntroCinematic(intro) => UiOverlay::IntroCinematic(intro.to_ui(lang)),
        AppOverlay::IntroVideo(vid) => UiOverlay::IntroCinematic(vid.to_ui()),
        AppOverlay::MessageBox(mb) => UiOverlay::MessageBox(mb.to_ui()),
        AppOverlay::Dialogue(sess) => UiOverlay::Dialogue(DialogueUiState {
            speaker: sess.speaker_name.clone(),
            text: sess.current_text().to_string(),
            page_label: if sess.current_pages.len() > 1 {
                Some(format!(
                    "{} {}/{}",
                    lang.pick("PAGE", "页"),
                    sess.current_page + 1,
                    sess.current_pages.len()
                ))
            } else {
                None
            },
            has_more_pages: sess.has_more_pages(),
            can_back_exit: dialogue_allows_back_exit(
                sess,
                openbryo_world::script::PlayerControlFlags::default(),
            ),
            choices: sess
                .choices
                .iter()
                .map(|c| format_choice_prompt_for_lang(c, lang))
                .collect(),
            choice_skill_pass: sess
                .choices
                .iter()
                .map(|c| c.skill_check.map(|sc| sc.passed))
                .collect(),
            selected: sess.selected,
            text_page: dialogue_text_page,
            voice_playing,
            active_lip_pose: scene
                .actors
                .iter()
                .zip(runtimes.iter())
                .find(|(a, _)| {
                    sess.talking_activator_ref.is_none()
                        && ((sess.speaker_ref_id != 0 && a.form_id == sess.speaker_ref_id)
                            || a.base_id == sess.speaker_base_id)
                })
                .map(|(_, r)| r.lip_pose)
                .filter(|p| p.active),
        }),
        AppOverlay::CharGen(cg) => UiOverlay::CharGen(cg.to_ui(rpg)),
        AppOverlay::LevelUp(lu) => UiOverlay::LevelUp(lu.to_ui(rpg)),
        AppOverlay::PipBoy(pb) => UiOverlay::PipBoy(build_pipboy_ui(
            esm,
            &waypoint,
            scene,
            world_edid,
            player,
            rpg,
            runtimes,
            hour,
            pb,
            lang,
            radio_mgr,
            radio_station,
            active_radio_station_id,
            radio_track,
        )),
        AppOverlay::WeaponMod(wm) => UiOverlay::WeaponMod(build_weapon_mod_ui(esm, rpg, wm, lang)),
        AppOverlay::Loot(loot) => UiOverlay::Loot(build_loot_ui(esm, scene, runtimes, rpg, loot, lang)),
        AppOverlay::Pickpocket(pp) => UiOverlay::Pickpocket(build_pickpocket_ui(
            esm,
            scene,
            player,
            runtimes,
            rpg,
            hour,
            pipboy_light_on,
            pp,
        )),
        AppOverlay::SleepWait(sw) => {
            UiOverlay::SleepWait(build_sleep_wait_ui(sw, &scene.display_name, lang))
        }
        AppOverlay::Vats { session, status } => {
            UiOverlay::Vats(build_vats_ui(esm, scene, player, rpg, runtimes, session, status))
        }
        AppOverlay::Barter { session, status, qty } => {
            UiOverlay::Barter(build_barter_ui(esm, rpg, session, status, *qty, lang))
        }
        AppOverlay::NpcRepair(nr) => UiOverlay::NpcRepair(build_npc_repair_ui(esm, rpg, nr)),
        AppOverlay::Lockpick(lp) => UiOverlay::Lockpick(build_lockpick_ui(esm, rpg, lp, lang)),
        AppOverlay::Terminal(term) => UiOverlay::Terminal(build_terminal_ui(term, lang)),
        AppOverlay::Craft(craft) => UiOverlay::Craft(build_craft_ui(esm, rpg, craft, lang)),
        AppOverlay::Pause(pm) => {
            let (qtitle, qobj) = rpg.active_quest_objective_text(esm);
            UiOverlay::Pause(PauseUiState {
                location: scene.display_name.clone(),
                selected: pm.selected,
                show_controls: pm.show_controls,
                walk_mode: player.walk_mode,
                pending_level_up: rpg.has_pending_level_up(),
                cheats_enabled: pm.cheats_enabled,
                quest_title: qtitle,
                quest_objective: qobj,
                status_line: pm.status.clone(),
            })
        }
        AppOverlay::Cheats(ch) => UiOverlay::Cheats(ch.to_ui(rpg, hour, lang)),
        AppOverlay::SaveLoad(sl) => UiOverlay::SaveLoad(sl.to_ui(lang)),
        AppOverlay::Settings(st) => UiOverlay::Settings(st.to_ui(settings, rpg.is_hardcore)),
        AppOverlay::Death(d) => UiOverlay::Death(d.to_ui(lang)),
        AppOverlay::Ending(e) => UiOverlay::Ending(e.to_ui()),
        AppOverlay::CompanionWheel(cw) => {
            UiOverlay::CompanionWheel(build_companion_wheel_ui(esm, rpg, cw, lang))
        }
        AppOverlay::CompanionTransfer(ct) => {
            UiOverlay::CompanionTransfer(build_companion_transfer_ui(esm, rpg, ct))
        }
        AppOverlay::Caravan(cvn) => UiOverlay::Caravan(build_caravan_ui(cvn, rpg, lang)),
        AppOverlay::Casino {
            session,
            cashier_selected,
        } => UiOverlay::Casino(build_casino_ui(session, *cashier_selected, rpg, lang)),
    };

    let rad_stage = rpg.radiation_stage();
    let rad_stage_label = if rad_stage == RadiationStage::None {
        None
    } else if lang.is_zh() {
        Some(rad_stage.label_zh().to_string())
    } else {
        Some(rad_stage.label_en().to_string())
    };
    let ammo_label = if ammo_clip.is_some() {
        rpg.active_weapon_ammo_badge(esm)
    } else {
        None
    };
    let weapon_silenced = rpg
        .equipped_weapon
        .and_then(|wid| compute_effective_weapon_stats(esm, rpg, wid))
        .map(|s| s.is_silenced)
        .unwrap_or(false);
    let hardcore_badge = format_hardcore_hud_badge(rpg, lang.is_zh()).map(|label| {
        let peak = rpg
            .dehydration_h2o
            .max(rpg.starvation_fod)
            .max(rpg.sleep_deprivation_slp);
        let sev = if peak >= 600.0 {
            2
        } else if peak >= 200.0 {
            1
        } else {
            0
        };
        (label, sev)
    });
    let disguise_badge = rpg.active_disguise_faction_id.map(|_| {
        let fname = if lang.is_zh() {
            &rpg.active_disguise_name_zh
        } else {
            &rpg.active_disguise_name_en
        };
        let txt = if lang.is_zh() {
            if rpg.disguise_blown {
                format!("伪装识破: {fname}")
            } else {
                format!("伪装: {fname}")
            }
        } else if rpg.disguise_blown {
            format!("BLOWN: {fname}")
        } else {
            format!("DISGUISE: {fname}")
        };
        (txt, rpg.disguise_blown)
    });

    HudState {
        lang,
        telemetry,
        hp: rpg.hp,
        max_hp: rpg.max_hp,
        ap: rpg.ap,
        max_ap: rpg.max_ap,
        level: rpg.level,
        caps: rpg.caps,
        weapon_name,
        weapon_holstered: rpg.weapon_holstered,
        stance_tag,
        stealth,
        ammo_clip,
        ammo_reserve,
        ammo_label,
        weapon_silenced,
        hardcore_badge,
        disguise_badge,
        compass,
        objective_banner,
        control_hint: control_hint.map(ToString::to_string),
        intro_banner,
        corner_notifications: Vec::new(),
        ambient_subtitle: None,
        reputation_banner: None,
        prompt,
        target,
        enemy_bar,
        hitmarker,
        damage_flash,
        underwater_tint_rgba: None,
        breath_fraction: None,
        scene_fade_alpha: 0.0,
        scene_fade_warm: false,
        imad_fade_rgba: [0.0; 4],
        imad_tint_rgba: [0.0; 4],
        imad_vignette_alpha: (rpg.head_cripple_blur_timer * 0.35).clamp(0.0, 0.55),
        imad_splatter_alpha: 0.0,
        rads: rpg.rads,
        rad_stage_label,
        weather_badge: None,
        toast: toast.map(ToString::to_string),
        skip_fade_hint: None,
        overlay: ui_overlay,
    }
}

fn equipped_weapon_model<'a>(esm: &'a EsmIndex, rpg: &RpgState) -> Option<&'a str> {
    let wid = rpg.equipped_weapon?;
    esm.resolve_weapon_first_person_model(wid)
}

fn weapon_reload_duration(esm: &EsmIndex, rpg: &RpgState, anim_lib: &mut AnimLibrary, vfs: &Vfs) -> f32 {
    let Some(wid) = rpg.equipped_weapon else {
        return 1.1;
    };
    let Some(weap) = esm.weapons.get(&wid) else {
        return 1.1;
    };
    let speed = rpg.cached_perk_mods.reload_speed_mult;
    let speed = if speed > 0.0 { speed } else { 1.0 };
    if weap.combat.anim_reload_time > 0.0 {
        return weap.combat.anim_reload_time / speed;
    }
    let mult = weap.anim_mult.clamp(0.4, 3.0) * speed;
    if let Some(key) =
        FirstPersonRig::resolve_clip(weap.anim_prefix(), "reload", weap.reload_anim_letter(), anim_lib, vfs)
    {
        if let Some(clip) = anim_lib.peek_by_key(&key) {
            if clip.duration > 0.15 {
                return (clip.duration / mult).clamp(0.4, 4.5);
            }
        }
    }
    1.1
}

fn active_viewmodel_model<'a>(esm: &'a EsmIndex, rpg: &RpgState) -> Option<&'a str> {
    if rpg.weapon_holstered {
        return None;
    }
    equipped_weapon_model(esm, rpg)
}

fn build_fp_rig_for_player(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    is_female: bool,
    equipped_armor: Option<u32>,
    has_pipboy: bool,
) -> Option<FirstPersonRig> {
    FirstPersonRig::build_with_reader(
        |path| {
            packed
                .and_then(|pk| pk.read_fp_nif(path))
                .or_else(|| vfs.read(path).ok())
        },
        esm,
        is_female,
        None,
        equipped_armor,
        has_pipboy,
    )
}

fn resolve_weapon_fire_wav(vfs: &Vfs, esm: &EsmIndex, weapon: Option<u32>) -> String {
    if let Some(wid) = weapon {
        if let Some(weap) = esm.weapons.get(&wid) {
            if let Some(sid) = weap.fire_sound_id {
                if let Some(soun) = esm.sounds.get(&sid) {
                    if let Some(found) = vfs.sound_variants(&soun.filename, 1).pop() {
                        return found;
                    }
                }
            }
        }
    }
    vfs.find_first_with_prefix("sound\\fx\\wpn\\pistol_9mm\\fire_2d\\", ".wav")
        .or_else(|| vfs.find_first_with_prefix("sound\\fx\\wpn\\pistol_10mm\\", ".wav"))
        .unwrap_or_else(|| "sound\\fx\\wpn\\pistol_10mm\\wpn_pistol10mm_firedry.wav".into())
}

fn resolve_weapon_impact_wav(
    vfs: &Vfs,
    esm: &EsmIndex,
    rpg: &RpgState,
    material_idx: usize,
) -> Option<String> {
    let wid = rpg.equipped_weapon?;
    let path = esm.resolve_weapon_impact_sound(wid, material_idx)?;
    vfs.sound_variants(path, 1).pop()
}

fn resolve_sfx_fallback(vfs: &Vfs, candidates: &[&str]) -> Option<String> {
    candidates
        .iter()
        .find_map(|c| vfs.sound_variants(c, 1).pop())
}

fn run_headless_stats(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    scene: &Scene,
    max_tex: u32,
    compact_tex: bool,
) {
    let t0 = Instant::now();
    let mut unique_paths = HashSet::new();
    let mut geom_bytes = 0usize;
    for b in &scene.batches {
        geom_bytes += b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
        if let Some(p) = &b.texture_path {
            unique_paths.insert(p.as_str());
        }
    }
    for a in &scene.actors {
        for b in &a.batches {
            geom_bytes +=
                b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
            if let Some(p) = &b.texture_path {
                unique_paths.insert(p.as_str());
            }
        }
    }
    for it in &scene.world_items {
        for b in &it.batches {
            geom_bytes +=
                b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
            if let Some(p) = &b.texture_path {
                unique_paths.insert(p.as_str());
            }
        }
    }

    let tex_pack = packed.and_then(PackedDataset::textures);
    let mut decoded_ok = 0usize;
    let mut decoded_rgb565 = 0usize;
    let mut decoded_rgba8 = 0usize;
    let mut decoded_etc2_rgb8 = 0usize;
    let mut decoded_etc2_rgba8 = 0usize;
    let mut missing = 0usize;
    let mut tex_vram_bytes = 0usize;

    for path in &unique_paths {
        if let Some(meta) = tex_pack.and_then(|tp| tp.get_meta(path)) {
            decoded_ok += 1;
            match meta.format {
                Etc2Format::Rgb8 => decoded_etc2_rgb8 += 1,
                Etc2Format::Rgba8Eac => decoded_etc2_rgba8 += 1,
            }
            tex_vram_bytes += meta.byte_len as usize;
            continue;
        }
        match vfs.read(path).and_then(|bytes| decode_dds(&bytes, max_tex)) {
            Ok(img) => {
                decoded_ok += 1;
                if compact_tex && !img.has_alpha {
                    decoded_rgb565 += 1;
                } else {
                    decoded_rgba8 += 1;
                }
                tex_vram_bytes += img.estimated_gpu_bytes(compact_tex, true);
            }
            Err(_) => {
                missing += 1;
            }
        }
    }

    let total_vram_bytes = tex_vram_bytes + geom_bytes;
    println!(
        "=== openbryo headless stats ({}) ===",
        if packed.is_some() { "PACKED ETC2" } else { "RAW" }
    );
    println!(
        "Scene:              {} [{}] ({})",
        scene.display_name,
        scene.name,
        if scene.is_interior { "interior" } else { "exterior" }
    );
    println!(
        "Cells loaded:       {} (terrain cells: {}, water: {:?})",
        scene.stats.cells_loaded,
        scene.stats.terrain_cells,
        scene.water.map(|w| w.height)
    );
    println!(
        "REFRs:              {} total / {} rendered ({} persistent)",
        scene.stats.refrs_total, scene.stats.refrs_rendered, scene.stats.persistent_refrs
    );
    println!(
        "M3 Systems:         {} actors ({} tris) | {} doors | {} world items | {} containers | {} lights | {} col tris",
        scene.stats.actors_loaded,
        scene.stats.actor_triangles,
        scene.stats.doors_interactive,
        scene.stats.world_items,
        scene.stats.containers,
        scene.stats.point_lights,
        scene.stats.collider_triangles
    );
    for a in &scene.actors {
        println!(
            "  Actor:            {} ({}, {}, hp={:.0}) @ ({:.1}, {:.1}, {:.1}) -> {} tris",
            a.name,
            a.edid,
            if a.is_creature { "CREA" } else { "NPC_" },
            a.max_hp,
            a.transform.translation.x,
            a.transform.translation.y,
            a.transform.translation.z,
            a.triangle_count
        );
    }
    println!(
        "Draw calls:         {} ({} untextured batches)",
        scene.stats.draw_calls, scene.stats.untextured_batches
    );
    println!(
        "Geometry:           {} vertices, {} triangles ({:.2} MiB)",
        scene.stats.total_vertices,
        scene.stats.total_triangles,
        geom_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "Textures (max {}):  {} unique / {} decoded ({} ETC2-RGB8, {} ETC2-RGBA8, {} RGB565, {} RGBA8) / {} missing",
        max_tex,
        unique_paths.len(),
        decoded_ok,
        decoded_etc2_rgb8,
        decoded_etc2_rgba8,
        decoded_rgb565,
        decoded_rgba8,
        missing
    );
    println!(
        "VRAM estimate:      {:.2} MiB total ({:.2} MiB textures + {:.2} MiB geometry, compact={})",
        total_vram_bytes as f64 / (1024.0 * 1024.0),
        tex_vram_bytes as f64 / (1024.0 * 1024.0),
        geom_bytes as f64 / (1024.0 * 1024.0),
        compact_tex
    );
    println!(
        "Texture decode ms:  {:.1}",
        t0.elapsed().as_secs_f64() * 1000.0
    );
}


pub(crate) fn effective_data_roots(data_dir: &Path, packed: Option<&PackedDataset>) -> Vec<PathBuf> {
    match packed {
        Some(ds) => ds.data_roots().into_iter().map(Path::to_path_buf).collect(),
        None => PackedDataset::discover_data_roots(data_dir),
    }
}

fn find_ambient_music_mp3_in_roots<P: AsRef<Path>>(roots: &[P]) -> Option<PathBuf> {
    for root in roots {
        let preferred = root
            .as_ref()
            .join("Music/LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3");
        if preferred.is_file() {
            return Some(preferred);
        }
    }
    fn scan(dir: &Path) -> Option<PathBuf> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for p in &entries {
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mp3"))
                    .unwrap_or(false)
            {
                return Some(p.clone());
            }
        }
        for p in &entries {
            if p.is_dir() {
                if let Some(found) = scan(p) {
                    return Some(found);
                }
            }
        }
        None
    }
    fn same_dir(a: &Path, b: &Path) -> bool {
        if a == b {
            return true;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) {
                return ma.dev() == mb.dev() && ma.ino() == mb.ino();
            }
        }
        false
    }
    let canon_roots: Vec<PathBuf> = roots
        .iter()
        .map(|r| std::fs::canonicalize(r.as_ref()).unwrap_or_else(|_| r.as_ref().to_path_buf()))
        .collect();
    for (ri, root) in roots.iter().enumerate() {
        let music_dir = root.as_ref().join("Music");
        let music_canon = std::fs::canonicalize(&music_dir).unwrap_or_else(|_| music_dir.clone());
        if canon_roots
            .iter()
            .enumerate()
            .any(|(oi, cr)| oi != ri && same_dir(cr, &music_canon))
        {
            continue;
        }
        if let Some(found) = scan(&music_dir) {
            return Some(found);
        }
    }
    None
}

/// Discover Mojave Music Radio MP3 tracks under `Data/Sound/songs/radionv/` (case-insensitive).
/// Prefers lightweight `_mono.mp3` tracks first (`Big Iron`, `Jingle Jangle Jingle`, `Heartaches...`).
pub(crate) fn find_mojave_radio_mp3s(data_dir: &Path) -> Vec<PathBuf> {
    find_mojave_radio_mp3s_in_roots(&[data_dir])
}

pub(crate) fn find_mojave_radio_mp3s_in_roots<P: AsRef<Path>>(roots: &[P]) -> Vec<PathBuf> {
    fn find_dir_ci(root: &Path, rel: &str) -> Option<PathBuf> {
        let mut cur = root.to_path_buf();
        for seg in rel.split('/') {
            if seg.is_empty() {
                continue;
            }
            let direct = cur.join(seg);
            if direct.is_dir() {
                cur = direct;
                continue;
            }
            cur = std::fs::read_dir(&cur)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|n| n.eq_ignore_ascii_case(seg))
                            .unwrap_or(false)
                })?;
        }
        Some(cur)
    }

    let mut mp3s: Vec<PathBuf> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    for root in roots {
        let Some(radio_dir) = find_dir_ci(root.as_ref(), "Sound/songs/radionv")
            .or_else(|| find_dir_ci(root.as_ref(), "Sound/songs/mojave"))
        else {
            continue;
        };
        for p in std::fs::read_dir(&radio_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mp3"))
                    .unwrap_or(false)
            {
                let key = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if seen_names.insert(key) {
                    mp3s.push(p);
                }
            }
        }
    }

    mp3s.sort_by_key(|p| {
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let prio = if name.contains("big_iron") && name.contains("_mono") {
            0
        } else if name.contains("jingle_jangle") && name.contains("_mono") {
            1
        } else if name.contains("heartaches") && name.contains("_mono") {
            2
        } else if name.contains("_mono") {
            3
        } else {
            4
        };
        (prio, name)
    });

    // Prefer mono tracks when present to avoid playing duplicate mono + stereo copies back-to-back.
    let mono: Vec<PathBuf> = mp3s
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase().contains("_mono"))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if !mono.is_empty() {
        mono
    } else {
        mp3s
    }
}

#[inline]
fn make_audio_listener(player: &PlayerController, hour: f32) -> AudioListener {
    AudioListener {
        pos: player.eye_pos().to_array(),
        yaw_rad: player.yaw_deg.to_radians(),
        hour,
        submerged: player.is_underwater,
    }
}

fn apply_radio_station(
    station: RadioStation,
    active_station_id: Option<u32>,
    radio_mgr: &mut RadioManager,
    ambient: Option<&Path>,
    radio_tracks: &[PathBuf],
    audio: &mut AudioEngine,
) {
    audio.set_radio_mode(station == RadioStation::MojaveRadio);
    if station != RadioStation::MojaveRadio {
        audio.stop_ambient_voices_on_bus(AudioBus::Radio);
    }
    match station {
        RadioStation::Off => audio.stop_music(),
        RadioStation::Ambient => {
            if let Some(p) = ambient {
                audio.start_music_file(p, 0.22);
            } else {
                audio.stop_music();
            }
        }
        RadioStation::MojaveRadio => {
            let st_track = active_station_id.and_then(|sid| radio_mgr.next_track_for_station(sid));
            if let Some(trk) = st_track {
                audio.play_music_track(&trk, 0.30, 0.45, false);
            } else if !radio_tracks.is_empty() {
                audio.start_music_playlist(radio_tracks.to_vec(), 0.28);
            } else if let Some(p) = ambient {
                audio.set_radio_mode(false);
                audio.start_music_file(p, 0.22);
            } else {
                audio.stop_music();
            }
        }
    }
}

fn resolve_voice_lip_track(
    esm: &EsmIndex,
    vt: &str,
    info_id: u32,
    resp_num: u8,
    matched_ogg_path: Option<&str>,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    clip_samples: Option<&[i16]>,
) -> Option<LipTrack> {
    if let Some(lpack) = packed.and_then(PackedDataset::lips) {
        if let Ok(Some(track)) = lpack.read_lip(vt, info_id, resp_num) {
            return Some(track);
        }
    }
    if let Some(ogg_p) = matched_ogg_path {
        if let Some(lip_p) = vfs.find_paired_lip(ogg_p) {
            if let Ok(raw) = vfs.read(&lip_p) {
                if let Ok(track) = parse_fnv_lip(&raw) {
                    return Some(track);
                }
            }
        }
    } else if let Some(lip_p) =
        vfs.find_voice_lip_in_plugins(&esm.loaded_plugins, vt, info_id, resp_num, None)
    {
        if let Ok(raw) = vfs.read(&lip_p) {
            if let Ok(track) = parse_fnv_lip(&raw) {
                return Some(track);
            }
        }
    }
    clip_samples.map(|pcm| LipTrack::from_pcm_envelope_channels(pcm, OUTPUT_SAMPLE_RATE, 2))
}

/// Return `true` only when pressing `B`/`Esc` can close an interactive dialogue without
/// aborting a multi-page response or a mandatory/control-locked conversation (such as a
/// scripted scene where aborting leaves `DisablePlayerControls` stuck forever).
pub(crate) fn dialogue_allows_back_exit(
    sess: &DialogueSession,
    controls: openbryo_world::script::PlayerControlFlags,
) -> bool {
    if sess.has_more_pages() {
        return false;
    }
    if sess.choices.is_empty() {
        return true;
    }
    !controls.movement_disabled
        && !controls.activate_disabled
        && sess.choices.iter().any(|c| c.is_goodbye)
}

fn play_dialogue_voice_line(
    sess: &DialogueSession,
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
) -> bool {
    let Some((quest_id, dial_id, info_id, resp_num)) = sess.current_voice_line() else {
        return false;
    };
    let vt = esm.resolve_actor_voice_type(sess.speaker_base_id, sess.speaker_is_creature);
    let q_edid = esm.quests.get(&quest_id).map(|q| q.edid.as_str());
    let t_edid = esm.dialogue().topics.get(&dial_id).map(|t| t.edid.as_str());
    if let Some((clip, lip)) = resolve_response_audio(
        esm, packed, vfs, audio, vt, info_id, resp_num, q_edid, t_edid, None, true,
    ) {
        audio.play_dialogue_clip(clip, lip, info_id, resp_num);
        return true;
    }
    if let Some(vt) = vt {
        println!("[VOICE] miss dlg {}:{info_id:08x}:{resp_num}", vt.to_ascii_lowercase());
    }
    false
}

/// Play a friendly NPC's ambient `HELLO` voice bark on the concurrent 3D ambient voice channel
/// (so distant barks never cut off primary dialogue).
fn play_ambient_bark_voice(
    bark: &AmbientBarkEvent,
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
    listener: AudioListener,
    emitter_pos: Option<[f32; 3]>,
) -> bool {
    if let Some((clip, _)) = resolve_response_audio(
        esm, packed, vfs, audio, bark.voice_type_edid.as_deref(), bark.info_id,
        bark.response_num, None, None, bark.voice_hint.as_deref(), false,
    ) {
        let (gl, gr) = if let Some(ep) = emitter_pos {
            compute_spatial_gains(listener.pos, listener.yaw_rad, ep, 160.0, 1400.0, 0.82)
        } else {
            (0.82, 0.82)
        };
        if gl > 0.004 || gr > 0.004 {
            audio.play_ambient_voice_clip(clip, gl, gr, AudioBus::Voice);
        }
        return true;
    }
    false
}

/// Play a multi-NPC `Say` / `SayTo` / `StartConversation` scene voice clip from
/// `voices.obvox` or VFS BSAs across all loaded plugins, returning clip duration when played.
fn play_scene_speech_voice(
    ev: &SceneSpeechStartEvent,
    esm: &EsmIndex,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
) -> Option<f32> {
    let vt = ev.voice_type.as_deref();
    let topic_edid = esm
        .dialogue()
        .topics
        .get(&ev.topic_id)
        .map(|t| t.edid.as_str())
        .filter(|s| !s.is_empty());
    let quest_edid = if ev.quest_edid.is_empty() {
        None
    } else {
        Some(ev.quest_edid.as_str())
    };
    let hint = build_scene_speech_hint(esm, ev);
    if let Some((clip, lip)) = resolve_response_audio(
        esm, packed, vfs, audio, vt, ev.info_form_id, ev.response_num,
        quest_edid, topic_edid, hint.as_deref(), true,
    ) {
        let dur = clip.duration_secs();
        audio.play_voice_clip(clip, 0.90);
        audio.set_voice_lip_track(lip);
        return Some(dur);
    }
    if let Some(vt) = vt {
        println!(
            "[VOICE] miss scene {}:{:08x}:{}",
            vt.to_ascii_lowercase(), ev.info_form_id, ev.response_num
        );
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn dispatch_scene_speech(
    sp: SceneSpeechStartEvent,
    esm: &EsmIndex,
    director: &mut ScriptDirector,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    audio: &mut AudioEngine,
    ambient_subtitle: &mut Option<(String, String, f64)>,
    now: f64,
) {
    let mut dur = sp.duration_secs;
    if let Some(clip_dur) = play_scene_speech_voice(&sp, esm, packed, vfs, audio) {
        dur = clip_dur + 0.15;
        director.sync_speech_audio(sp.info_form_id, sp.response_num, dur);
    }
    *ambient_subtitle = Some((sp.speaker_name, sp.text, now + dur as f64));
}

/// Find a clean floor-level standing spawn directly in front of an actor's face — strictly on
/// the same floor elevation (never on top of beds, chairs, or tables!) with zero capsule wall/prop
/// intersection and unobstructed eye-level sightline.
pub(crate) fn find_clean_actor_spawn(
    scene: &Scene,
    runtimes: &[ActorRuntime],
    idx: usize,
    preferred_dist: f32,
    full_body: bool,
) -> Option<PlayerController> {
    let rt = runtimes.get(idx)?;
    let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(20.0);
    let center = if full_body {
        Vec3::new(
            (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
            (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
            rt.world_aabb.min.z + h * 0.54,
        )
    } else if scene.is_interior {
        Vec3::new(
            (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
            (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
            rt.world_aabb.min.z + h * 0.72,
        )
    } else {
        rt.world_aabb.center()
    };

    // Creatures face local `+Y` (`(sin(yaw), cos(yaw))`), while humanoid idle poses face local `-X`
    // (`(-cos(yaw), sin(yaw))`) relative to refr yaw; probe that front cone first, then wider fan angles.
    let (face_x, face_y) = if scene.actors[idx].is_creature {
        (rt.yaw_rad.sin(), rt.yaw_rad.cos())
    } else {
        (-rt.yaw_rad.cos(), rt.yaw_rad.sin())
    };
    let base_angle = face_x.atan2(face_y);
    let angle_offsets_deg: &[f32] = &[
        0.0, 18.0, -18.0, 35.0, -35.0, 55.0, -55.0, 80.0, -80.0, 110.0, -110.0, 145.0, -145.0,
        180.0,
    ];
    let dists: &[f32] = &[preferred_dist, preferred_dist + 26.0, preferred_dist - 22.0];

    for &dist in dists {
        for &off_deg in angle_offsets_deg {
            let ang = base_angle + off_deg.to_radians();
            let dx = ang.sin();
            let dy = ang.cos();
            let px = rt.pos.x + dx * dist;
            let py = rt.pos.y + dy * dist;

            // Probe downward from +96u (matching `spawn_grounded`) so any bed/chair/table above
            // the floor is immediately caught and rejected!
            let probe_top = if scene.is_interior {
                rt.pos.z + 96.0
            } else {
                rt.pos.z + 180.0
            };
            let Some((gz, _)) = scene
                .collider
                .ground_height_below(px, py, probe_top, 360.0)
                .or_else(|| {
                    scene
                        .collider
                        .terrain()
                        .sample(px, py)
                        .map(|z| (z, Vec3::Z))
                })
            else {
                continue;
            };
            if scene.is_interior && (gz - rt.pos.z).abs() > 5.5 {
                continue;
            }

            // Reject any point overlapping chairs, beds, tables, or walls.
            let cand = Vec3::new(px, py, gz);
            let resolved = scene.collider.resolve_capsule_horizontal(
                cand,
                PLAYER_RADIUS + 4.0,
                PLAYER_STAND_HEIGHT,
                PLAYER_STEP_HEIGHT,
            );
            let push_sq = (resolved.x - cand.x).powi(2) + (resolved.y - cand.y).powi(2);
            if push_sq > 3.0 * 3.0 {
                continue;
            }

            // Verify clear sightline from standing eye to actor upper chest/face.
            let eye = Vec3::new(px, py, gz + PLAYER_STAND_EYE);
            let to_actor = center.sub(eye);
            let dlen = to_actor.length();
            if dlen < 40.0 {
                continue;
            }
            let aim = to_actor.normalize_or_z();
            let blocked = scene
                .collider
                .raycast_distance(eye, aim, dlen - 22.0)
                .is_some();
            if !blocked {
                let yaw = aim.x.atan2(aim.y).to_degrees();
                let pitch = aim.z.clamp(-0.85, 0.85).asin().to_degrees();
                return Some(PlayerController::spawn_grounded(
                    cand,
                    yaw,
                    pitch,
                    true,
                    true,
                    &scene.collider,
                ));
            }
        }
    }
    None
}

/// Helper for `--aim-actor <SUBSTRING>`: place camera grounded cleanly in front of the matching actor.
fn position_camera_for_actor(
    scene: &Scene,
    runtimes: &[ActorRuntime],
    query: &str,
    full_body: bool,
) -> Option<PlayerController> {
    let q = query.to_ascii_lowercase();
    let idx = scene.actors.iter().position(|a| {
        a.name.to_ascii_lowercase().contains(&q) || a.edid.to_ascii_lowercase().contains(&q)
    })?;
    let dist = if scene.is_interior {
        if full_body { 162.0 } else { 134.0 }
    } else {
        220.0
    };
    if let Some(p) = find_clean_actor_spawn(scene, runtimes, idx, dist, full_body) {
        return Some(p);
    }
    let rt = &runtimes[idx];
    let center = rt.world_aabb.center();
    let px = rt.pos.x;
    let py = rt.pos.y - dist;
    let eye = Vec3::new(px, py, rt.pos.z + PLAYER_STAND_EYE);
    let aim = center.sub(eye).normalize_or_z();
    Some(PlayerController::spawn_grounded(
        Vec3::new(px, py, rt.pos.z),
        aim.x.atan2(aim.y).to_degrees(),
        aim.z.clamp(-0.9, 0.9).asin().to_degrees(),
        true,
        true,
        &scene.collider,
    ))
}

/// Format active `IMAD` FormIDs concisely for diagnostic logging.
fn format_imad_entry(esm: &EsmIndex, id: u32) -> String {
    if let Some(rec) = esm.imads.get(&id) {
        let mode = if rec.animatable {
            format!("anim {:.1}s", rec.duration)
        } else if rec.is_blackout {
            "static blackout".to_string()
        } else {
            "static".to_string()
        };
        format!("{} (0x{id:08x}, {mode})", rec.edid)
    } else {
        format!("0x{id:08x}")
    }
}

/// Print `[IMAD]` transitions whenever the active `ImageSpaceModifierState` stack changes.
fn log_imad_transitions(prev: &mut Vec<u32>, current: &[u32], esm: &EsmIndex) {
    if prev.as_slice() == current {
        return;
    }
    let mut parts = Vec::new();
    for &id in current {
        if !prev.contains(&id) {
            parts.push(format!("+{}", format_imad_entry(esm, id)));
        }
    }
    for &id in prev.iter() {
        if !current.contains(&id) {
            parts.push(format!("-{}", format_imad_entry(esm, id)));
        }
    }
    if !parts.is_empty() {
        println!("[IMAD] {}", parts.join(" | "));
    }
    prev.clear();
    prev.extend_from_slice(current);
}

#[derive(Default)]
struct RuntimeDiagTracker {
    prev_controls: openbryo_world::script::PlayerControlFlags,
    prev_overlay: String,
    prev_quest_stages: std::collections::HashMap<u32, i16>,
    prev_seated: Option<u32>,
    initialized: bool,
}

impl RuntimeDiagTracker {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn overlay_tag(overlay: &AppOverlay) -> String {
        match overlay {
            AppOverlay::None => "None".to_string(),
            AppOverlay::MainMenu(_) => "MainMenu".to_string(),
            AppOverlay::IntroCinematic(_) => "IntroCinematic".to_string(),
            AppOverlay::IntroVideo(_) => "IntroVideo".to_string(),
            AppOverlay::Pause(_) => "Pause".to_string(),
            AppOverlay::MessageBox(mb) => format!("MessageBox(btns={})", mb.buttons.len()),
            AppOverlay::Dialogue(s) => format!(
                "Dialogue(spk=0x{:08x},pages={},choices={})",
                s.speaker_ref_id,
                s.current_pages.len(),
                s.choices.len()
            ),
            AppOverlay::CharGen(cg) => format!("CharGen(step={},hook={:?})", cg.step, cg.hook_mode),
            AppOverlay::PipBoy(_) => "PipBoy".to_string(),
            AppOverlay::LevelUp(_) => "LevelUp".to_string(),
            AppOverlay::Barter { .. } => "Barter".to_string(),
            AppOverlay::NpcRepair(_) => "NpcRepair".to_string(),
            AppOverlay::Pickpocket(_) => "Pickpocket".to_string(),
            AppOverlay::Lockpick(_) => "Lockpick".to_string(),
            AppOverlay::Terminal(_) => "Terminal".to_string(),
            AppOverlay::Vats { .. } => "Vats".to_string(),
            AppOverlay::SleepWait(_) => "SleepWait".to_string(),
            AppOverlay::Craft(_) => "Craft".to_string(),
            AppOverlay::SaveLoad(_) => "SaveLoad".to_string(),
            AppOverlay::Settings(_) => "Settings".to_string(),
            AppOverlay::Death(_) => "Death".to_string(),
            AppOverlay::Ending(_) => "Ending".to_string(),
            AppOverlay::Cheats(_) => "Cheats".to_string(),
            AppOverlay::Caravan(_) => "Caravan".to_string(),
            AppOverlay::Casino { .. } => "Casino".to_string(),
            _ => "Other".to_string(),
        }
    }

    fn log_changes(
        &mut self,
        controls: openbryo_world::script::PlayerControlFlags,
        overlay: &AppOverlay,
        rpg: &RpgState,
        seated_ref: Option<u32>,
    ) {
        if !self.initialized {
            self.prev_controls = controls;
            self.prev_overlay = Self::overlay_tag(overlay);
            self.prev_seated = seated_ref;
            self.prev_quest_stages = rpg.quests.iter().map(|q| (q.quest_id, q.stage)).collect();
            self.initialized = true;
            return;
        }
        if controls != self.prev_controls {
            let names = [
                ("move", controls.movement_disabled),
                ("pipboy", controls.pipboy_disabled),
                ("fight", controls.fighting_disabled),
                ("pov", controls.pov_disabled),
                ("look", controls.looking_disabled),
                ("activate", controls.activate_disabled),
                ("sneak", controls.sneaking_disabled),
                ("journal", controls.journal_disabled),
            ];
            let active: Vec<&str> = names.iter().filter(|(_, v)| *v).map(|(k, _)| *k).collect();
            println!("[CTRL] disabled=[{}]", active.join(","));
            self.prev_controls = controls;
        }
        let ov_tag = Self::overlay_tag(overlay);
        if ov_tag != self.prev_overlay {
            println!("[UI] {} -> {}", self.prev_overlay, ov_tag);
            self.prev_overlay = ov_tag;
        }
        if seated_ref != self.prev_seated {
            match seated_ref {
                Some(fid) => println!(
                    "[SIT] enter furn=0x{fid:08x} move_dis={}",
                    controls.movement_disabled
                ),
                None => println!("[SIT] stand move_dis={}", controls.movement_disabled),
            }
            self.prev_seated = seated_ref;
        }
        for q in &rpg.quests {
            let prev = self.prev_quest_stages.insert(q.quest_id, q.stage);
            if prev.is_some_and(|p| p != q.stage) || (prev.is_none() && q.stage > 0) {
                let ed = if q.edid.is_empty() { "?" } else { q.edid.as_str() };
                println!("[QUEST] {ed} (0x{:08x}) {:?} -> {}", q.quest_id, prev, q.stage);
            }
        }
    }
}

/// Generically fast-forward a static opaque `IMAD` hold (such as the post-`PlayBink` 3s silent
/// blackout while waiting for an intro cutscene to conclude) in `0.25s` script ticks until the
/// hold lifts or an interactive prompt/speech starts. Keeps `ScriptDirector::start_new_game` pure.
fn fast_forward_static_blackout(
    aw: &mut ActiveWorld,
    esm: &EsmIndex,
    rpg: &mut RpgState,
    hour: f32,
    out: &mut DirectorTickOutput,
    reason: &str,
) -> usize {
    if !aw.director.imad_state.has_static_opaque_imad(esm) {
        return 0;
    }
    const STEP_DT: f32 = 0.25;
    const MAX_STEPS: usize = 32; // up to 8.0s simulated script time
    let mut ticks = 0usize;
    let mut stop_reason = "cleared";
    while ticks < MAX_STEPS && aw.director.imad_state.has_static_opaque_imad(esm) {
        let rad_ev = aw.radiant.step(
            STEP_DT,
            hour,
            aw.player.foot_pos,
            false,
            None,
            &aw.scene,
            esm,
            rpg,
            &mut aw.runtimes,
        );
        let rad_out = aw.director.apply_radiant_events(
            &rad_ev,
            &aw.scene,
            esm,
            rpg,
            &mut aw.radiant,
            &mut aw.runtimes,
            aw.player.foot_pos,
            hour,
        );
        let step_out = aw.director.step(
            STEP_DT,
            hour,
            aw.player.foot_pos,
            &aw.scene,
            esm,
            rpg,
            &mut aw.radiant,
            &mut aw.runtimes,
        );
        let movement = if step_out.player_moved_to.is_some() { &step_out } else { &rad_out };
        if let Some(mp) = movement.player_moved_to {
            aw.player = PlayerController::spawn_grounded(
                mp,
                movement.marker_yaw_deg(&aw.scene).unwrap_or(aw.player.yaw_deg),
                aw.player.pitch_deg,
                true,
                aw.player.walk_mode,
                &aw.scene.collider,
            );
        }
        // Drain any duplicate intro PlayBink queued while still inside the post-bink blackout.
        while aw.director.pop_bink_request().is_some() {}
        out.merge(rad_out);
        out.merge(step_out);
        ticks += 1;
        if aw.director.has_blocking_modal_prompt(esm) {
            stop_reason = "modal-prompt";
            break;
        }
    }
    if ticks >= MAX_STEPS && aw.director.imad_state.has_static_opaque_imad(esm) {
        stop_reason = "max-steps";
    }
    if ticks > 0 {
        let active: Vec<String> = aw
            .director
            .imad_state
            .active_ids()
            .into_iter()
            .map(|id| format_imad_entry(esm, id))
            .collect();
        let mesg_desc: Vec<String> = aw
            .director
            .pending_mesg_queue
            .iter()
            .map(|(id, _)| {
                let edid = esm
                    .messages
                    .get(id)
                    .map(|m| m.edid.as_str())
                    .unwrap_or("?");
                format!("{edid}(0x{id:08x})")
            })
            .collect();
        println!(
            "[OPENING] Fast-forwarded static blackout ({reason}, {stop_reason}) by {:.2}s ({ticks} ticks) | speech={} fg={} mesg=[{}] hooks={:?} -> active IMADs: [{}]",
            ticks as f32 * STEP_DT,
            out.speech_starts.len(),
            aw.director.pending_force_greets.len(),
            mesg_desc.join(", "),
            aw.director.pending_chargen_hooks,
            active.join(", "),
        );
    }
    ticks
}

struct BootDataResult {
    packed: Option<PackedDataset>,
    vfs: Vfs,
    esm: EsmIndex,
    source_label: String,
    plugin_logs: Vec<String>,
    pack_ms: f64,
    vfs_ms: f64,
    esm_ms: f64,
    lazy_ms: f64,
    total_ms: f64,
}

fn load_boot_data(
    data_dir: &Path,
    esm_override: Option<&Path>,
    explicit_plugins: &[PathBuf],
    preload_lazy_packs: bool,
) -> Result<BootDataResult, String> {
    let t_all = Instant::now();
    let t_pack = Instant::now();
    let packed = PackedDataset::try_open(data_dir)
        .map_err(|e| format!("error opening packed dataset at {}: {e}", data_dir.display()))?;
    let pack_ms = t_pack.elapsed().as_secs_f64() * 1000.0;

    let extra_vfs_roots: Vec<PathBuf> = packed
        .as_ref()
        .map(|p| p.extra_data_dirs().to_vec())
        .unwrap_or_default();
    let (vfs_res, vfs_ms, lazy_ms, esm_res, esm_ms) = if packed.is_some() && preload_lazy_packs {
        std::thread::scope(|scope| {
            let extra_ref = &extra_vfs_roots;
            let h_vfs = scope.spawn(move || {
                let t = Instant::now();
                let r = Vfs::open_with_extra_roots(data_dir, extra_ref);
                (r, t.elapsed().as_secs_f64() * 1000.0)
            });
            let packed_ref = packed.as_ref();
            let h_lazy = scope.spawn(move || {
                let t = Instant::now();
                if let Some(p) = packed_ref {
                    let _ = p.meshes();
                    let _ = p.anims();
                }
                t.elapsed().as_secs_f64() * 1000.0
            });
            let t_esm = Instant::now();
            let er = load_esm_from_source(data_dir, esm_override, packed_ref, None);
            let e_ms = t_esm.elapsed().as_secs_f64() * 1000.0;
            let (vr, v_ms) = h_vfs
                .join()
                .map_err(|_| "VFS loader thread panicked".to_string())
                .unwrap_or_else(|msg| (Err(openbryo_formats::FormatError::InvalidData(msg)), 0.0));
            let l_ms = h_lazy.join().unwrap_or(0.0);
            (vr, v_ms, l_ms, er, e_ms)
        })
    } else {
        let t_vfs = Instant::now();
        let vr = Vfs::open_with_extra_roots(data_dir, &extra_vfs_roots);
        let v_ms = t_vfs.elapsed().as_secs_f64() * 1000.0;
        let t_esm = Instant::now();
        let er = match vr.as_ref() {
            Ok(v) => load_esm_from_source(data_dir, esm_override, packed.as_ref(), Some(v)),
            Err(_) => Err(String::new()),
        };
        let e_ms = t_esm.elapsed().as_secs_f64() * 1000.0;
        (vr, v_ms, 0.0, er, e_ms)
    };

    let mut vfs = vfs_res.map_err(|e| format!("error opening VFS at {}: {e}", data_dir.display()))?;
    if let Some(ds) = packed.as_ref() {
        ds.attach_to_vfs(&mut vfs);
    }
    let (mut esm, mut source_label) = esm_res?;

    // Standard Bethesda `.esp` plugin load order: auto-discover `Data/plugins.txt` + repeatable `--plugin`.
    let mut plugin_logs = Vec::new();
    let mut plugin_paths = discover_plugins_txt(data_dir);
    for explicit in explicit_plugins {
        let resolved = if explicit.is_file() {
            explicit.clone()
        } else {
            let candidate = data_dir.join(explicit);
            if candidate.is_file() {
                candidate
            } else {
                explicit.clone()
            }
        };
        if !plugin_paths.iter().any(|p| p == &resolved) {
            plugin_paths.push(resolved);
        }
    }
    let plugin_paths = openbryo_formats::esm::sort_plugins_load_order(&plugin_paths);
    for plugin_path in plugin_paths {
        match esm.apply_plugin(&plugin_path) {
            Ok(rep) => {
                plugin_logs.push(format!(
                    "Applied plugin '{}' (slot 0x{:02x}): {} records merged, {} deleted",
                    rep.plugin_name, rep.plugin_slot, rep.records_applied, rep.records_deleted
                ));
                source_label.push_str(&format!(" + {}", rep.plugin_name));
            }
            Err(e) => return Err(format!("error applying plugin {}: {e}", plugin_path.display())),
        }
    }
    vfs.prioritize_bsas_for_plugins(&esm.loaded_plugins);

    Ok(BootDataResult {
        packed,
        vfs,
        esm,
        source_label,
        plugin_logs,
        pack_ms,
        vfs_ms,
        esm_ms,
        lazy_ms,
        total_ms: t_all.elapsed().as_secs_f64() * 1000.0,
    })
}

fn load_esm_from_source(
    data_dir: &Path,
    esm_override: Option<&Path>,
    packed: Option<&PackedDataset>,
    vfs: Option<&Vfs>,
) -> Result<(EsmIndex, String), String> {
    if let Some(esm_ov) = esm_override {
        let resolved = if esm_ov.is_file() {
            esm_ov.to_path_buf()
        } else {
            let rel = data_dir.join(esm_ov);
            if rel.is_file() {
                rel
            } else {
                esm_ov.to_path_buf()
            }
        };
        let esm = EsmIndex::open_at_path(&resolved)
            .map_err(|e| format!("error indexing --esm override {}: {e}", resolved.display()))?;
        let label = format!(
            "ESM override {}",
            resolved
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("esm")
        );
        Ok((esm, label))
    } else if let Some(pack) = packed {
        let esm = pack
            .load_esm_index()
            .map_err(|e| format!("error loading packed index.obidx: {e}"))?;
        let label = format!(
            "PACKED {} (mode={}, {} cells, {} ETC2 tex, {} meshes)",
            pack.manifest().source_plugin,
            pack.manifest().mode,
            pack.manifest().cells.len(),
            pack.manifest().texture_count,
            pack.manifest().mesh_count,
        );
        Ok((esm, label))
    } else {
        let esm_path = vfs
            .and_then(|v| v.find_plugin("FalloutNV.esm"))
            .or_else(|| {
                std::fs::read_dir(data_dir)
                    .ok()?
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| {
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("esm"))
                            .unwrap_or(false)
                    })
            })
            .ok_or_else(|| {
                format!(
                    "error: no .esm master file or .openbryo/pack.json found in {}",
                    data_dir.display()
                )
            })?;
        let esm = EsmIndex::open_at_path(&esm_path)
            .map_err(|e| format!("error indexing ESM {}: {e}", esm_path.display()))?;
        let label = esm_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("esm")
            .to_string();
        Ok((esm, label))
    }
}

fn main() {
    // Subcommand dispatch: `openbryo pack ...` / `openbryo split-assets ...`
    let raw_args: Vec<String> = env::args().collect();
    if raw_args.get(1).map(String::as_str) == Some("pack") {
        pack_cli::run_pack_subcommand(&raw_args[2..]);
        return;
    }
    if raw_args.get(1).map(String::as_str) == Some("split-assets") {
        pack_cli::run_split_assets_subcommand(&raw_args[2..]);
        return;
    }

    let mut args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\nRun with --help for usage.");
            process::exit(2);
        }
    };

    let t_start = Instant::now();
    let mut driver = autoplay::prepare(&mut args).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        process::exit(2);
    });
    let automated = driver.is_some();
    let hidden_run = driver.as_ref().is_some_and(|d| !d.recording_live());
    let is_cli_only = args.is_cli_only();
    let is_screenshot = args.screenshot.is_some();
    let mut benchmark_profile = None;
    if args.bench_frames != 0 {
        if is_cli_only || is_screenshot || args.cheats || args.title_screen {
            eprintln!("--bench-frames requires the normal quick-start path");
            process::exit(2);
        }
        // Do not load personal preferences or overwrite existing autosaves.
        let dir = env::temp_dir().join(format!("openbryo-frames-{}-{}", process::id(), now_unix_secs()));
        if let Err(e) = std::fs::create_dir(&dir) {
            eprintln!("cannot isolate frame sample saves: {e}");
            process::exit(1);
        }
        args.save_path = Some(dir.join("bench-save.json"));
        args.save_dir = Some(dir.clone());
        benchmark_profile = Some(dir);
        args.quick_start = true;
    }
    let is_interactive_gui = !is_cli_only && !is_screenshot && !hidden_run;
    let start_in_title_screen = args.title_screen
        || (!args.quick_start && args.cam_override.is_none() && args.aim_actor.is_none());

    let save_dir = resolve_save_dir(args.save_dir.as_deref(), args.save_path.as_deref());
    let save_path = resolve_quick_load_path(args.save_dir.as_deref(), args.save_path.as_deref());
    let mut settings = UserSettings::load_from_dir(&save_dir);
    if automated { settings.look_sensitivity = 1.0; }
    let mut lang = if args.lang_explicit {
        args.lang
    } else if settings.lang != "auto" {
        UiLang::parse(&settings.lang)
    } else {
        args.lang
    };
    settings.lang = lang.code().to_string();
    let mut render_scale = if args.render_scale_explicit {
        args.render_scale
    } else {
        settings.render_scale
    };
    settings.render_scale = render_scale;
    let initial_render_tier = args
        .tier
        .unwrap_or_else(|| RenderTier::from_graphics_tier(settings.graphics_tier));
    if let Some(t) = args.tier {
        settings.graphics_tier = t.to_graphics_tier();
    }

    // Kick off pure-CPU CJK font parsing on a background thread at t=0 whenever a GUI/screenshot
    // will use TTF typography so it overlaps with packed-dataset loading and window/shader init.
    let mut font_handle = if !is_cli_only && !args.bitmap_font {
        let font_path_bg = args.font_path.clone();
        Some(std::thread::spawn(move || {
            let tf = Instant::now();
            let cfg = FontConfig {
                explicit_path: font_path_bg,
                force_bitmap: false,
            };
            (FontAtlas::from_config(&cfg), tf.elapsed().as_secs_f64() * 1000.0)
        }))
    } else {
        None
    };

    let mut preboot_gui: Option<(SdlWindow, Renderer, AudioEngine, Option<PathBuf>)> = None;
    let mut splash_ms = 0.0f64;
    let mut win_ms = 0.0f64;
    let mut pipes_ms = 0.0f64;
    let mut audio_ms = 0.0f64;
    let mut font_ms = 0.0f64;

    let boot_data = if is_interactive_gui {
        // Load pack + ESM + VFS + lazy archives in parallel while the main thread opens the
        // window, starts MainTitle music, and presents the instant backdrop + loading spinner.
        let data_dir_bg = args.data_dir.clone();
        let esm_ov_bg = args.esm_override.clone();
        let plugins_bg = args.plugins.clone();
        let mut data_handle = Some(std::thread::spawn(move || {
            load_boot_data(&data_dir_bg, esm_ov_bg.as_deref(), &plugins_bg, true)
        }));

        let splash_tex = PackedDataset::try_open_textures(&args.data_dir);
        let preboot_roots = PackedDataset::discover_data_roots(&args.data_dir);
        let main_title_music_path = find_special_music_mp3_in_roots(&preboot_roots, "MainTitle.mp3");
        let empty_vfs = Vfs::empty();
        let splash_bd = resolve_main_backdrop_path(&empty_vfs, splash_tex.as_ref());

        let t_win = Instant::now();
        let mut win_cfg = WindowConfig::new("openbryo", args.width, args.height);
        win_cfg.hidden = args.bench_frames != 0;
        let (window, gpu) =
            match GfxDevice::create_window_and_device(&win_cfg, BackendPreference::Auto) {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("error creating SDL2/GFX window: {e}");
                    process::exit(1);
                }
            };
        win_ms = t_win.elapsed().as_secs_f64() * 1000.0;

        let t_pipes = Instant::now();
        let mut renderer =
            match Renderer::new_with_atlas_and_tier(gpu, FontAtlas::bitmap_only(), initial_render_tier) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error initializing renderer: {e}");
                process::exit(1);
            }
        };
        pipes_ms = t_pipes.elapsed().as_secs_f64() * 1000.0;

        let t_audio = Instant::now();
        let mut audio = if args.enable_audio {
            let mut eng = AudioEngine::try_open(&window);
            apply_settings_volumes(&mut eng, &settings);
            if start_in_title_screen {
                if let Some(p) = main_title_music_path.as_deref() {
                    eng.start_music_file(p, 0.42);
                }
            }
            eng
        } else {
            AudioEngine::disabled()
        };
        audio_ms = t_audio.elapsed().as_secs_f64() * 1000.0;

        let mut loaded_data: Option<BootDataResult> = None;
        let mut font_swapped = font_handle.is_none();
        let mut first_frame_logged = false;
        let splash_start = Instant::now();
        loop {
            while let Some(ev) = window.poll_event() {
                if matches!(ev, SdlEvent::Quit) {
                    process::exit(0);
                }
            }
            if loaded_data.is_none() {
                if data_handle.as_ref().is_some_and(|h| h.is_finished()) {
                    match data_handle.take().unwrap().join() {
                        Ok(Ok(d)) => loaded_data = Some(d),
                        Ok(Err(e)) => {
                            eprintln!("{e}");
                            process::exit(1);
                        }
                        Err(_) => {
                            eprintln!("error: dataset loader thread panicked");
                            process::exit(1);
                        }
                    }
                }
            }
            if !font_swapped {
                if font_handle.as_ref().is_some_and(|h| h.is_finished()) {
                    if let Ok((atlas, fms)) = font_handle.take().unwrap().join() {
                        font_ms = fms;
                        if let Err(e) = renderer.replace_font_atlas(atlas) {
                            eprintln!("warning: failed to install TTF font atlas: {e}");
                        }
                    }
                    font_swapped = true;
                }
            }

            if loaded_data.is_some() && font_swapped {
                break;
            }

            let elapsed = splash_start.elapsed().as_secs_f32();
            let (dw, dh) = window.drawable_size();
            let splash_lang = if renderer.hud_uses_ttf() {
                lang
            } else {
                UiLang::En
            };
            let (tip, progress) = match (loaded_data.is_some(), font_swapped) {
                (false, false) => (
                    splash_lang.pick(
                        "Loading Mojave world index and typography...",
                        "正在加载莫哈韦世界索引与字体...",
                    ),
                    (0.18 + (elapsed * 0.08).min(0.42)),
                ),
                (true, false) => (
                    splash_lang.pick(
                        "Preparing CJK typography...",
                        "正在准备中文字体...",
                    ),
                    (0.68 + (elapsed * 0.04).min(0.24)),
                ),
                (false, true) => (
                    splash_lang.pick(
                        "Loading Mojave world index...",
                        "正在加载莫哈韦世界索引...",
                    ),
                    (0.55 + (elapsed * 0.08).min(0.37)),
                ),
                (true, true) => ("", 1.0),
            };
            let loading_ui = LoadingUiState {
                destination: splash_lang
                    .pick("FALLOUT: NEW VEGAS", "辐射：新维加斯")
                    .to_string(),
                tip: tip.to_string(),
                lore_tag: splash_lang.pick("OPENBRYO", "OPENBRYO 引擎").to_string(),
                progress,
                spinner_phase: elapsed * 3.0,
            };
            renderer.render_loading_screen_art(
                dw,
                dh,
                splash_lang,
                splash_bd,
                &empty_vfs,
                splash_tex.as_ref(),
                loading_ui,
            );
            window.swap();
            audio.pump(&window);
            if !first_frame_logged {
                splash_ms = t_start.elapsed().as_secs_f64() * 1000.0;
                println!("First splash frame rendered in {splash_ms:.1} ms");
                let _ = std::io::Write::flush(&mut std::io::stdout());
                first_frame_logged = true;
            }
            // Pace splash at ~30 Hz so RK3326 cores & memory bandwidth favor font/ESM loaders.
            std::thread::sleep(std::time::Duration::from_millis(33));
        }
        drop(splash_tex);
        preboot_gui = Some((window, renderer, audio, main_title_music_path));
        loaded_data.unwrap()
    } else {
        match load_boot_data(
            &args.data_dir,
            args.esm_override.as_deref(),
            &args.plugins,
            false,
        ) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("{e}");
                process::exit(1);
            }
        }
    };

    let BootDataResult {
        packed,
        vfs,
        esm,
        source_label,
        plugin_logs,
        pack_ms,
        vfs_ms,
        esm_ms,
        lazy_ms,
        total_ms: data_total_ms,
    } = boot_data;
    for line in plugin_logs {
        println!("{line}");
    }
    // New-game start location from data: the opening quest's `player.MoveTo <marker>` target.
    let new_game_start = ScriptDirector::new_game_start_location(&esm);
    match &new_game_start {
        Some(start) => println!(
            "New-game start: marker {:08X} in '{}'{}",
            start.marker_ref,
            start.cell_spec,
            if start.world_edid.is_empty() {
                String::new()
            } else {
                format!(" ({})", start.world_edid)
            }
        ),
        None => eprintln!("warning: no opening-quest start marker found in the loaded ESM"),
    }
    if args.cell.trim().is_empty() {
        if let Some(start) = &new_game_start {
            args.cell = start.cell_spec.clone();
            if args.world.trim().is_empty() && !start.world_edid.is_empty() {
                args.world = start.world_edid.clone();
            }
        }
    }
    let new_game_start_cell: Option<String> = new_game_start.as_ref().map(|s| s.cell_spec.clone());
    if args.world.trim().is_empty() {
        args.world = esm.default_world_edid().to_string();
    } else if let Some(wm) = esm.find_world(&args.world) {
        args.world = wm.edid.clone();
    }
    let startup_ms = data_total_ms;
    println!(
        "Loaded VFS ({} BSAs, {} files) & {} ({} base, {} WEAP, {} ARMO, {} ALCH, {} CONT, {} QUST, {} doors indexed) in {:.1} ms",
        vfs.archive_count(),
        vfs.total_archived_files(),
        source_label,
        esm.base_objects.len(),
        esm.weapons.len(),
        esm.armors.len(),
        esm.alchs.len(),
        esm.containers.len(),
        esm.quests.len(),
        esm.door_owners.len(),
        startup_ms
    );

    if args.bench_pack {
        if let Err(e) = test_drivers::run_bench_pack(
            &args.data_dir,
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            startup_ms,
            args.max_tex,
            args.compact_tex,
        ) {
            eprintln!("Benchmark FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_walk_door {
        if let Err(e) = test_drivers::run_test_walk_door(packed.as_ref(), &vfs, &esm, &args.world) {
            eprintln!("M2 verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_rpg {
        if let Err(e) = test_drivers::run_test_rpg(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_path.as_deref(),
        ) {
            eprintln!("M3 verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m4 {
        if let Err(e) = m4_test::run_test_m4(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_path.as_deref(),
        ) {
            eprintln!("M4 verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m5 {
        if let Err(e) = m5_test::run_test_m5(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_path.as_deref(),
        ) {
            eprintln!("M5 verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_phase_a {
        if let Err(e) = phase_a_test::run_test_phase_a(
            &args.data_dir,
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_path.as_deref(),
        ) {
            eprintln!("Phase A verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_phase_b {
        if let Err(e) = phase_b_test::run_test_phase_b(
            &args.data_dir,
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_path.as_deref(),
        ) {
            eprintln!("Phase B verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_frontend {
        if let Err(e) = frontend_test::run_test_frontend(
            &args.data_dir,
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_dir.as_deref(),
        ) {
            eprintln!("Front-End verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_ch1_complete {
        if let Err(e) = ch1_complete_test::run_test_ch1_complete(
            &args.data_dir,
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            args.save_dir.as_deref(),
            args.save_path.as_deref(),
        ) {
            eprintln!("Chapter 1 component checks FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_living_world {
        if let Err(e) = living_world_test::run_test_living_world(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Living World E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_script_director {
        if let Err(e) = script_director_test::run_test_script_director(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Script director fixtures FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_authentic_polish {
        if let Err(e) = authentic_polish_test::run_test_authentic_polish(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Authentic Polish E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_pr15_authentic {
        if let Err(e) = pr15_authentic_test::run_test_pr15_authentic(
            &args.data_dir,
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("PR #15 Authentic Progression + ESP + ZPack E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_route_a_phase1 {
        if let Err(e) = route_a_phase1_test::run_test_route_a_phase1(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Route A Phase 1 clinic and waypoint fixtures FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_route_a_phase2 {
        if let Err(e) = route_a_phase2_test::run_test_route_a_phase2(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Route A Phase 2 full SCDA + Begin lifecycle + cross-cell portal E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_route_a_phase3 {
        if let Err(e) = route_a_phase3_test::run_test_route_a_phase3(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Route A Phase 3 Layer-3 RPG/Combat/World E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_route_a_phase4 {
        if let Err(e) = route_a_phase4_test::run_test_route_a_phase4(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Route A Phase 4 Mojave World & Companions E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_stage1 {
        if let Err(e) = engine_stage1_test::run_test_engine_stage1(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Generic Engine Stage 1 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_stage2 {
        if let Err(e) = engine_stage2_test::run_test_engine_stage2(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("Generic Engine Stage 2 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_stage3 {
        if let Err(e) = engine_stage3_test::run_test_engine_stage3(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.data_dir,
            &args.world,
        ) {
            eprintln!("Generic Engine Stage 3 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_stage4 {
        if let Err(e) = engine_stage4_test::run_test_engine_stage4(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.data_dir,
            &args.world,
        ) {
            eprintln!("Generic Engine Stage 4 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_b1 {
        if let Err(e) = engine_b1_test::run_test_engine_b1(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.data_dir,
            &args.world,
        ) {
            eprintln!("Engine Phase B.1 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_b2 {
        if let Err(e) = engine_b2_test::run_test_engine_b2(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.data_dir,
            &args.world,
        ) {
            eprintln!("Engine Phase B.2 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.audit_esm {
        if let Err(e) = engine_b3_test::run_audit_esm(&vfs, &esm, &args.data_dir, args.audit_nifs) {
            eprintln!("ESM/NIF static integrity audit FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_engine_b3 {
        if let Err(e) = engine_b3_test::run_test_engine_b3(packed.as_ref(), &vfs, &esm, &args.data_dir)
        {
            eprintln!("Engine Phase B.3 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m7 {
        if let Err(e) = m7_test::run_test_m7(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M7a E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m8a {
        if let Err(e) = m8a_test::run_test_m8a(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M8a E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m7b {
        if let Err(e) = m7b_test::run_test_m7b(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M7b E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m8b {
        if let Err(e) = m8b_test::run_test_m8b(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M8b E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m9a {
        if let Err(e) = m9a_test::run_test_m9a(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M9a E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m9b {
        if let Err(e) = m9b_test::run_test_m9b(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M9b E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m9_1 {
        if let Err(e) = m9_1_test::run_test_m9_1(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M9.1 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m10a {
        if let Err(e) = m10a_test::run_test_m10a(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M10a E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m10b {
        if let Err(e) = m10b_test::run_test_m10b(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M10b E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_m11 {
        if let Err(e) = m11_test::run_test_m11(packed.as_ref(), &vfs, &esm, &args.data_dir) {
            eprintln!("Milestone M11 E2E verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_playthrough {
        if let Err(e) = playthrough_test::run_test_playthrough(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("M6 script and scene checks FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    let tex_pack = packed.as_ref().and_then(PackedDataset::textures);
    let mut anim_lib = AnimLibrary::new();
    let mut actor_skin_bufs: Vec<Vec<Vec<Vertex>>> = Vec::new();
    let mut nif_cache = NifCache::new();

    let t_rpg = Instant::now();
    let mut rpg = RpgState::new_game(&esm);
    let rpg_ms = t_rpg.elapsed().as_secs_f64() * 1000.0;
    if args.hardcore {
        rpg.is_hardcore = true;
        rpg.refresh_modifiers(&esm);
    }
    let apply_weapon_override = |rpg_st: &mut RpgState| {
        if let Some(weap_edid) = args.weapon_override.as_deref() {
            if let Some(w) = esm.find_weapon_by_edid(weap_edid) {
                if rpg_st.item_count(w.form_id) == 0 {
                    rpg_st.add_item(&esm, w.form_id, 1);
                }
                rpg_st.equipped_weapon = Some(w.form_id);
                rpg_st.weapon_holstered = false;
                rpg_st
                    .ammo_in_clip
                    .insert(w.form_id, (w.clip_size as u32).max(5));
            }
        }
    };
    apply_weapon_override(&mut rpg);

    if args.headless_stats {
        let target = CellTarget::parse(&args.cell);
        let (scene, _) = match load_scene_and_streamer(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
            &target,
            args.radius,
            &mut nif_cache,
        ) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("error loading cell '{}': {e}", args.cell);
                process::exit(1);
            }
        };
        run_headless_stats(packed.as_ref(), &vfs, &scene, args.max_tex, args.compact_tex);
        return;
    }

    let t_anim = Instant::now();
    let mesh_pack = packed.as_ref().and_then(PackedDataset::meshes);
    if let Some(pack) = packed.as_ref() {
        pack.populate_anim_library(&mut anim_lib);
    }
    let anim_ms = t_anim.elapsed().as_secs_f64() * 1000.0;

    // Create SDL2 window & RHI device (or reuse the ones already opened for the instant splash).
    let (mut window, mut renderer, preboot_audio, preboot_title_music) =
        if let Some((w, r, a, m)) = preboot_gui.take() {
            (w, r, Some(a), m)
        } else {
            let t_win = Instant::now();
            let mut win_cfg = WindowConfig::new("openbryo", args.width, args.height);
            win_cfg.hidden = is_screenshot || hidden_run || args.bench_frames != 0;
            let (w, gpu) = match GfxDevice::create_window_and_device(&win_cfg, BackendPreference::Auto) {
                Ok(pair) => pair,
                Err(e) => {
                    eprintln!("error creating SDL2/GFX window: {e}");
                    process::exit(1);
                }
            };
            win_ms = t_win.elapsed().as_secs_f64() * 1000.0;
            let t_pipes = Instant::now();
            let r = if let Some(h) = font_handle.take() {
                let (atlas, fms) = match h.join() {
                    Ok(pair) => pair,
                    Err(_) => (FontAtlas::bitmap_only(), 0.0),
                };
                font_ms = fms;
                Renderer::new_with_atlas_and_tier(gpu, atlas, initial_render_tier)
            } else {
                let font_cfg = FontConfig {
                    explicit_path: args.font_path.clone(),
                    force_bitmap: args.bitmap_font,
                };
                let tf = Instant::now();
                let atlas = FontAtlas::from_config(&font_cfg);
                font_ms = tf.elapsed().as_secs_f64() * 1000.0;
                Renderer::new_with_atlas_and_tier(gpu, atlas, initial_render_tier)
            };
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error initializing renderer: {e}");
                    process::exit(1);
                }
            };
            pipes_ms = t_pipes.elapsed().as_secs_f64() * 1000.0;
            (w, r, None, None)
        };
    if renderer.render_tier().is_desktop() {
        if !args.max_tex_explicit {
            args.max_tex = 1024;
        }
        if !args.compact_tex_explicit {
            args.compact_tex = false;
        }
    }
    let (gl_renderer, gl_version) = renderer.gl_info();
    let backend = renderer.gfx_caps().backend;
    println!(
        "GFX: [{backend:?}] {gl_renderer} | {gl_version} | Tier: {} | Tex: {}px{} | Font: {} | Lang: {}",
        renderer.render_tier().as_str(),
        args.max_tex,
        if args.compact_tex { " RGB565" } else { " RGBA8" },
        renderer.hud_font_name(),
        lang.code()
    );

    let mut loading_picker = LoadingScreenPicker::default();

    // Pure front-end backdrop screenshots (no 3D cell load needed!)
    if let Some(shot_path) = args.screenshot.as_ref() {
        if screenshot_stage::run_frontend_screenshot(
            shot_path,
            &args,
            &esm,
            &vfs,
            &packed,
            tex_pack,
            &mut renderer,
            &settings,
            lang,
            &save_dir,
            &mut loading_picker,
        ) {
            return;
        }
    }

    // Session-scoped generic Mojave `XTEL` portal graph & cross-cell actor mesh cache
    let t_portal = Instant::now();
    let portal_graph = Arc::new(CellPortalGraph::from_esm(&esm));
    let portal_ms = t_portal.elapsed().as_secs_f64() * 1000.0;
    let mut actor_templates = ActorTemplateCache::new();

    // Helper closure-style builder for loading a 3D cell into `ActiveWorld` & uploading to GPU
    let is_screenshot_mode = args.screenshot.is_some();
    let load_cell_into_active = |cell_spec: &str,
                                 world_edid: &str,
                                 rpg_st: &mut RpgState,
                                 renderer_ref: &mut Renderer,
                                 nif_cache_ref: &mut NifCache,
                                 anim_lib_ref: &mut AnimLibrary,
                                 skin_bufs_ref: &mut Vec<Vec<Vec<Vertex>>>,
                                 templates_ref: &mut ActorTemplateCache,
                                 use_cli_cam: bool|
     -> Result<ActiveWorld, String> {
        let target = CellTarget::parse(cell_spec);
        let t_scene = Instant::now();
        let (mut scene, world_streamer) = load_scene_and_streamer_filtered(
            packed.as_ref(),
            &vfs,
            &esm,
            world_edid,
            &target,
            args.radius,
            nif_cache_ref,
            Some(rpg_st),
        )
        .map_err(|e| format!("error loading cell '{cell_spec}': {e}"))?;

        let _ = reconcile_scene_actors(
            &mut scene,
            &esm,
            rpg_st,
            templates_ref,
            if packed.is_none() { Some(&vfs) } else { None },
            |aid, bid| {
                packed
                    .as_ref()
                    .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
            },
        );

        // Holster state is player state (`RpgState::weapon_holstered`, saved in `SaveData`); a cell
        // load never changes it.
        println!(
            "Built scene '{}' ({} DC, {} tris, {} actors, {} items, {} conts, {} doors, {} lights) in {:.1} ms",
            scene.display_name,
            scene.stats.draw_calls,
            scene.stats.total_triangles,
            scene.stats.actors_loaded,
            scene.stats.world_items,
            scene.stats.containers,
            scene.stats.doors_interactive,
            scene.stats.point_lights,
            t_scene.elapsed().as_secs_f64() * 1000.0
        );

        skin_bufs_ref.clear();
        let t_up = Instant::now();
        let (eff_max_tex, eff_compact_tex) = effective_tex_opts(
            args.max_tex,
            args.max_tex_explicit,
            args.compact_tex,
            args.compact_tex_explicit,
            renderer_ref.render_tier(),
        );
        upload_scene_and_water(
            renderer_ref,
            &scene,
            &esm,
            &vfs,
            tex_pack,
            eff_max_tex,
            eff_compact_tex,
        );
        renderer_ref.set_viewmodel_weapon(
            &vfs,
            tex_pack,
            mesh_pack,
            active_viewmodel_model(&esm, rpg_st),
            eff_max_tex,
            eff_compact_tex,
        );
        println!(
            "Uploaded GPU resources in {:.1} ms: {} textures, {:.2} MiB VRAM",
            t_up.elapsed().as_secs_f64() * 1000.0,
            renderer_ref.mem_stats.texture_count,
            renderer_ref.mem_stats.total_vram_mib(),
        );

        let mut runtimes = ActorRuntime::from_scene_actors(&scene.actors, rpg_st);
        let player = if use_cli_cam {
            if let Some((pos, yaw, pitch)) = args.cam_override {
                let mut p =
                    PlayerController::spawn_grounded(pos, yaw, pitch, false, false, &scene.collider);
                p.walk_mode = args.walk_mode;
                p
            } else if let Some(actor_q) = args.aim_actor.as_deref() {
                let full_body = args.screenshot_ui.as_deref() == Some("kf-pose");
                position_camera_for_actor(&scene, &runtimes, actor_q, full_body).unwrap_or_else(
                    || {
                        PlayerController::spawn_grounded(
                            scene.default_camera.pos,
                            scene.default_camera.yaw_deg,
                            scene.default_camera.pitch_deg,
                            false,
                            args.walk_mode,
                            &scene.collider,
                        )
                    },
                )
            } else {
                default_cell_spawn(&scene, args.walk_mode)
            }
        } else {
            // Normal loads start at the cell's default spawn; the opening quest's
            // `player.MoveTo <marker>` (`player_moved_to`) then places the player.
            default_cell_spawn(&scene, true)
        };

        apply_kf_animations(
            &scene,
            &mut runtimes,
            anim_lib_ref,
            &vfs,
            renderer_ref,
            skin_bufs_ref,
            player.eye_pos(),
            0.0,
            true,
        );

        let mut radiant = RadiantAiState::new_with_portal_graph(&scene, Some(portal_graph.clone()));
        sync_reconciled_runtimes(&scene, rpg_st, &mut runtimes, &mut radiant);
        if !is_screenshot_mode {
            let gmst_rules = rpg_st.gmst;
            let total_h = rpg_st.total_game_hours;
            let _ = evaluate_scene_cell_respawn(&scene, &esm, &gmst_rules, rpg_st, total_h);
            sync_actor_enable_states(&scene, &esm, rpg_st, &mut runtimes);
        }
        let mut director = ScriptDirector::new();
        let pending_world_events = (!is_screenshot_mode).then(|| {
            Box::new(director.on_enter_cell(
                &scene,
                &esm,
                rpg_st,
                &mut radiant,
                &mut runtimes,
                player.foot_pos,
                args.hour,
            ))
        });
        let resolved_world_edid = if !scene.is_interior {
            world_streamer
                .as_ref()
                .map(|st| st.world_edid.clone())
                .or_else(|| {
                    scene
                        .cell_form_id
                        .and_then(|cid| esm.world_for_cell_id(cid))
                        .map(|w| w.edid.clone())
                })
                .filter(|w| !w.is_empty())
                .unwrap_or_else(|| {
                    if world_edid.is_empty() {
                        esm.default_world_edid().to_string()
                    } else {
                        world_edid.to_string()
                    }
                })
        } else if world_edid.is_empty() {
            esm.default_world_edid().to_string()
        } else {
            world_edid.to_string()
        };
        Ok(ActiveWorld {
            current_cell: cell_spec.to_string(),
            world_edid: resolved_world_edid,
            scene,
            world_streamer,
            runtimes,
            radiant,
            director,
            pending_world_events,
            player,
            third_person: false,
            third_person_dist: 175.0,
            player_actor: None,
            player_actor_key: (false, None, None, true),
            player_anim: ActorAnimState::default(),
            player_skin_bufs: Vec::new(),
            player_last_pos: Vec3::ZERO,
            player_last_pos_valid: false,
            active_radio_station_id: None,
        })
    };

    let mut hour = args.hour;
    rpg.set_game_hour(&esm, hour);
    let time_scale_global = esm.find_global_by_edid("TimeScale").map(|g| g.form_id);
    let mut show_hud = args.show_hud;

    // 3D-scene headless screenshot capture (`--screenshot`): staging lives in `screenshot_stage.rs`.
    if let Some(shot_path) = args.screenshot.clone() {
        screenshot_stage::run_scene_screenshot(
            shot_path,
            &args,
            &esm,
            &vfs,
            &packed,
            tex_pack,
            mesh_pack,
            &portal_graph,
            &settings,
            &save_dir,
            lang,
            hour,
            show_hud,
            render_scale,
            rpg,
            renderer,
            nif_cache,
            anim_lib,
            actor_skin_bufs,
            actor_templates,
            &load_cell_into_active,
        );
        return;
    }

    // Initialize non-blocking SDL2 audio (Main Title + Intro Slideshow + Ambient + Mojave Music Radio)
    let data_roots = effective_data_roots(&args.data_dir, packed.as_ref());
    let main_title_music_path = preboot_title_music
        .or_else(|| find_special_music_mp3_in_roots(&data_roots, "MainTitle.mp3"));
    let intro_music_path =
        find_special_music_mp3_in_roots(&data_roots, "mus_endgameslideshow.mp3");
    let ambient_music_path = find_ambient_music_mp3_in_roots(&data_roots);
    let mojave_radio_tracks = find_mojave_radio_mp3s_in_roots(&data_roots);
    let mut radio_mgr = RadioManager::from_esm(&esm, &mojave_radio_tracks);
    let default_radio_station_id = radio_mgr.all_stations().first().map(|s| s.base_id);
    let mut radio_waiting_for_dj = false;
    let mut world_ambience = WorldAmbienceState::new();
    let mut logged_missing_binks: HashSet<String> = HashSet::new();
    let mut frontend_intro_played = false;
    let mut radio_station = if ambient_music_path.is_some() {
        RadioStation::Ambient
    } else if !mojave_radio_tracks.is_empty() {
        RadioStation::MojaveRadio
    } else {
        RadioStation::Off
    };
    let mut audio = if let Some(mut eng) = preboot_audio {
        apply_settings_volumes(&mut eng, &settings);
        if eng.is_active() {
            println!(
                "Audio active (SDL2 44.1kHz stereo) | title={} | intro={} | radio={} tracks ({} stations)",
                main_title_music_path.is_some(),
                intro_music_path.is_some(),
                mojave_radio_tracks.len(),
                radio_mgr.all_stations().len(),
            );
        }
        eng
    } else if args.enable_audio {
        let t_audio = Instant::now();
        let mut eng = AudioEngine::try_open(&window);
        apply_settings_volumes(&mut eng, &settings);
        audio_ms = t_audio.elapsed().as_secs_f64() * 1000.0;
        if eng.is_active() {
            println!(
                "Audio active (SDL2 44.1kHz stereo) | title={} | intro={} | radio={} tracks ({} stations)",
                main_title_music_path.is_some(),
                intro_music_path.is_some(),
                mojave_radio_tracks.len(),
                radio_mgr.all_stations().len(),
            );
        }
        eng
    } else {
        AudioEngine::disabled()
    };

    println!(
        "Boot phases: splash={splash_ms:.1}ms win={win_ms:.1}ms pipes={pipes_ms:.1}ms audio={audio_ms:.1}ms | data={data_total_ms:.1}ms (pack={pack_ms:.1}ms esm={esm_ms:.1}ms vfs={vfs_ms:.1}ms lazy={lazy_ms:.1}ms) | font={font_ms:.1}ms anim={anim_ms:.1}ms rpg={rpg_ms:.1}ms portal={portal_ms:.1}ms"
    );

    let mut active_world: Option<ActiveWorld> = None;
    let mut world_lod: Option<WorldLodManager> = None;
    let mut prev_imad_ids: Vec<u32> = Vec::new();
    let mut diag_tracker = RuntimeDiagTracker::default();
    // Set when the opening quest's stage-0 scripts applied an image-space modifier (the scripted
    // wake-up blackout/fade); that data, not the cell name, starts the wake-up POV.
    let mut opening_wakeup_pending = false;
    let mut overlay = if start_in_title_screen {
        if audio.current_music_path().is_none() {
            if let Some(p) = main_title_music_path.as_deref().or(ambient_music_path.as_deref()) {
                audio.start_music_file(p, 0.42);
            }
        }
        println!(
            "Booted to Main Title Screen in {:.1} ms (lazy 3D load)",
            t_start.elapsed().as_secs_f64() * 1000.0
        );
        AppOverlay::MainMenu(MainMenuState::open(&save_dir))
    } else {
        show_loading_art(
            true,
            &window,
            &mut renderer,
            &mut loading_picker,
            &esm,
            lang,
            &args.cell,
            &vfs,
            tex_pack,
        );
        match load_cell_into_active(
            &args.cell,
            &args.world,
            &mut rpg,
            &mut renderer,
            &mut nif_cache,
            &mut anim_lib,
            &mut actor_skin_bufs,
            &mut actor_templates,
            true,
        ) {
            Ok(mut aw) => {
                // The initial load is a new game when it lands in the data-derived start cell.
                if new_game_start_cell
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&aw.current_cell))
                {
                    let mut start_out = aw.director.start_new_game(
                        &aw.scene,
                        &esm,
                        &mut rpg,
                        &mut aw.radiant,
                        &mut aw.runtimes,
                        aw.player.foot_pos,
                        hour,
                    );
                    opening_wakeup_pending = !aw.director.imad_state.active_ids().is_empty();
                    if let Some(mp) = start_out.player_moved_to {
                        aw.player = PlayerController::spawn_grounded(
                            mp,
                            start_out.marker_yaw_deg(&aw.scene).unwrap_or(aw.player.yaw_deg),
                            aw.player.pitch_deg,
                            true,
                            aw.player.walk_mode,
                            &aw.scene.collider,
                        );
                    }
                    if let Some(req) = aw.director.pop_bink_request() {
                        if is_intro_bink_filename(&req.filename) {
                            frontend_intro_played = true;
                            fast_forward_static_blackout(
                                &mut aw,
                                &esm,
                                &mut rpg,
                                hour,
                                &mut start_out,
                                "quick-start post-bink",
                            );
                        } else {
                            aw.director.pending_binks.push_front(req);
                        }
                    }
                    log_imad_transitions(&mut prev_imad_ids, &aw.director.imad_state.active_ids(), &esm);
                }
                aw.active_radio_station_id = default_radio_station_id;
                active_world = Some(aw);
                apply_radio_station(
                    radio_station,
                    default_radio_station_id,
                    &mut radio_mgr,
                    ambient_music_path.as_deref(),
                    &mojave_radio_tracks,
                    &mut audio,
                );
                AppOverlay::None
            }
            Err(e) => {
                eprintln!("{e}");
                process::exit(1);
            }
        }
    };

    let pickup_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\items\\generic\\ui_items_generic_up_01.wav",
            "sound\\fx\\ui\\items\\",
            "sound\\fx\\ui\\pipboy\\",
        ],
    );
    let reload_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\wpn\\pistol_9mm\\reload\\",
            "sound\\fx\\wpn\\pistol_10mm\\wpn_pistol10mm_equip.wav",
        ],
    );
    let heal_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\npc\\human\\using\\stimpak\\npc_human_using_stimpak.wav",
            "sound\\fx\\ui\\health\\ui_health_chems_wearoff.wav",
            "sound\\fx\\ui\\items\\stimpak\\",
            "sound\\fx\\ui\\items\\",
        ],
    );
    let lock_unlock_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\lockpicking\\",
            "sound\\fx\\ui\\items\\generic\\ui_items_generic_up_01.wav",
        ],
    );
    let barter_coin_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\items\\bottlecaps\\",
            "sound\\fx\\ui\\items\\generic\\ui_items_generic_up_01.wav",
        ],
    );
    let pipboy_open_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\pipboy\\ui_pipboy_access_up.wav",
            "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
        ],
    );
    let pipboy_close_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\pipboy\\ui_pipboy_access_down.wav",
            "sound\\fx\\ui\\menu\\ui_menu_cancel.wav",
        ],
    );
    let pipboy_tab_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\pipboy\\ui_pipboy_tab.wav",
            "sound\\fx\\ui\\menu\\ui_menu_prevnext.wav",
        ],
    );
    let ui_ok_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_select.wav",
        ],
    );
    let vats_enter_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\vats\\ui_vats_enter.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_access_up.wav",
        ],
    );
    let vats_exit_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\vats\\ui_vats_exit.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_access_down.wav",
        ],
    );
    let vats_select_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\vats\\ui_vats_selecttargetpart.wav",
            "sound\\fx\\ui\\vats\\ui_vats_selecttarget.wav",
            "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
        ],
    );
    let levelup_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\ui_levelup.wav",
            "sound\\fx\\ui\\popup\\ui_popup_experienceup.wav",
        ],
    );
    let radio_click_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\pipboy\\static\\ui_static_c_01.wav",
            "sound\\fx\\obj\\obj_radioknobturn_on.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_tuner.wav",
        ],
    );
    let radio_on_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\obj\\obj_radioknobturn_on.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_tuner.wav",
        ],
    );
    let radio_off_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\obj\\obj_radioknobturn_off.wav",
            "sound\\fx\\obj\\obj_radioknobturn_on.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_tuner.wav",
        ],
    );
    let explosion_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\fx\\explosion\\grenade\\frag\\high\\fx_explosion_grenade_frag_high_01.wav",
            "sound\\fx\\fx\\explosion\\",
        ],
    );
    let dynamite_throw_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\wpn\\dynamite\\wpn_dynamite_throw.wav",
            "sound\\fx\\wpn\\dynamite\\",
        ],
    );
    let explosive_bounce_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\phy\\grenade\\",
            "sound\\fx\\phy\\impact\\metal\\",
            "sound\\fx\\fx\\bullet\\impact\\metal\\",
            "sound\\fx\\fst\\dirt\\walk\\left\\fst_dirt_walk_01.wav",
        ],
    );
    let mine_beep_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\wpn\\mine\\",
            "sound\\fx\\ui\\vats\\ui_vats_selecttarget.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_highlight.wav",
        ],
    );
    let glass_shatter_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\fx\\bullet\\impact\\glass\\fx_bullet_impact_glass_01.wav",
            "sound\\fx\\fx\\bullet\\impact\\glass\\",
        ],
    );
    let term_open_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\obj\\obj_computerterminal_forward.wav",
            "sound\\fx\\ui\\hacking\\char\\enter\\ui_hacking_charenter_01.wav",
        ],
    );
    let term_pass_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\hacking\\ui_hacking_passgood.wav",
            "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
        ],
    );
    let term_fail_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\hacking\\ui_hacking_passbad.wav",
            "sound\\fx\\ui\\menu\\ui_menu_cancel.wav",
        ],
    );
    let term_tick_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\hacking\\char\\single\\ui_hacking_charsingle_01.wav",
            "sound\\fx\\ui\\pipboy\\ui_pipboy_tab.wav",
        ],
    );
    let npc_gunfire_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\wpn\\riflevarmint\\fire_2d\\wpn_varmintriflefire2d_01.wav",
            "sound\\fx\\wpn\\pistol_9mm\\fire_2d\\",
            "sound\\fx\\wpn\\pistol_10mm\\",
        ],
    );
    let quest_done_wav = resolve_sfx_fallback(
        &vfs,
        &[
            "sound\\fx\\ui\\popup\\ui_popup_questcomplete.wav",
            "sound\\fx\\ui\\ui_levelup.wav",
        ],
    );

    let mut running = true;
    let mut mouse_captured = false;
    let mut saved_capture_before_modal = false;
    let mut input = autoplay::input::InputHub::default();
    let mut autoplay_exit = None;
    if automated { input.sim_time = Some(0.0); }
    let mut last_time = input.now_seconds(&window);
    let start_time = last_time;
    let measure_route = hidden_run && args.autoplay.present == 1;
    let mut frame_meter = if measure_route {
        frame_meter::FrameMeter::for_route()
    } else {
        frame_meter::FrameMeter::new(args.bench_frames)
    };
    let mut current_fps = 0.0f64;
    let mut toast_msg: Option<(String, f64)> = None;
    let mut corner_notifs: Vec<(String, f64)> = Vec::new();
    let mut ambient_subtitle: Option<(String, String, f64)> = None;
    let mut bark_speaker: Option<(usize, f64)> = None;
    let mut reputation_banner: Option<(ReputationBannerEvent, f64)> = None;
    let mut play_time_secs = 0.0f64;

    let mut show_telemetry = true;
    let mut show_compact_hint = true;
    let mut crouch_toggled = false;
    let mut menu_stick = MenuStickRepeater::default();
    let mut reload_hold_secs = 0.0f32;
    let mut reload_hold_fired = false;

    // Authentic Doc Mitchell clinic bed wake-up POV (~2.4s: supine +48° -> blink -> rise to bedside).
    let mut wakeup_pov: Option<WakeupPovState> = if !start_in_title_screen
        && !args.no_intro
        && args.cam_override.is_none()
        && args.aim_actor.is_none()
        && opening_wakeup_pending
    {
        if let Some(aw) = active_world.as_mut() {
            let w = WakeupPovState::from_stand_pose(&aw.scene, &aw.player);
            let _ = w.apply_to_player(&mut aw.player);
            Some(w)
        } else {
            None
        }
    } else {
        None
    };
    let mut intro_banner_timer = if wakeup_pov.is_some() {
        WakeupPovState::DURATION_SECS
    } else {
        0.0f32
    };
    let mut scene_fade_timer = if wakeup_pov.is_some() { 0.0f32 } else { 0.0f32 };
    let mut scene_fade_duration = 0.35f32;
    let mut scene_fade_warm = false;
    let mut hint_strip_until = last_time + 10.0;
    let mut hint_dismissed_by_action = false;

    let mut fire_cooldown = 0.0f32;
    let mut perception_delay = 0.0f32;
    let mut vm_anim = ViewmodelAnim::default();
    let mut vm_spring = ViewmodelFeelSpring::default();
    let mut frame_look_delta = [0.0f32; 2];
    let mut reload_timer = 0.0f32;
    let mut reload_duration = 1.1f32;
    let mut equip_timer = 0.0f32;
    let mut melee_swing_timer = 0.0f32;
    let mut fp_rig_key: (bool, Option<u32>, bool) =
        (rpg.player_is_female, rpg.equipped_armor, rpg.has_pipboy);
    let mut fp_rig: Option<FirstPersonRig> = build_fp_rig_for_player(
        packed.as_ref(),
        &vfs,
        &esm,
        rpg.player_is_female,
        rpg.equipped_armor,
        rpg.has_pipboy,
    );
    let mut fp_skin_bufs: Vec<Vec<openbryo_world::Vertex>> = Vec::new();
    let mut last_fp_base_slot: &'static str = "idle";
    let mut last_frame_moving_mag = 0.0f32;
    if let Some(ref mut rig) = fp_rig {
        renderer.set_viewmodel_hands(
            &vfs,
            tex_pack,
            Some(&rig.hands_batches),
            args.max_tex,
            args.compact_tex,
        );
        let pfx = rpg
            .equipped_weapon
            .map(|id| esm.weapon_anim_prefix(id))
            .unwrap_or("h2h");
        let rlet = rpg
            .equipped_weapon
            .and_then(|id| esm.weapons.get(&id))
            .map(|w| w.reload_anim_letter())
            .unwrap_or('a');
        rig.weapon_prefix = pfx.to_string();
        if let Some(k) = FirstPersonRig::resolve_clip(pfx, "idle", rlet, &mut anim_lib, &vfs) {
            rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.0);
        }
        let pose = rig.step_and_skin(0.0, &anim_lib, &mut fp_skin_bufs);
        renderer.update_viewmodel_hands_vertices(&fp_skin_bufs);
        if pose.valid && !rpg.weapon_holstered {
            vm_anim.rig_cam_inv = Some(pose.cam_skel.inverse());
            vm_anim.rig_weapon_world = Some(pose.weapon_skel);
            vm_anim.draw_hands = true;
        }
    }
    let mut last_vm_weapon = rpg.equipped_weapon;
    let mut last_vm_holstered = rpg.weapon_holstered;
    let mut anim_rr_cursor = 0usize;
    let mut damage_flash = 0.0f32;
    let mut hitmarker: Option<(String, bool, bool, f64)> = None;
    let mut live_tracers: Vec<(Vec3, Vec3, [f32; 3], f32, f32)> = Vec::new();
    let mut live_impacts: Vec<(Vec3, Vec3, ImpactKind, f32, f32)> = Vec::new();
    let mut active_dynamites: Vec<ActiveDynamite> = Vec::new();
    let mut placed_explosives: Vec<PlacedExplosive> = active_world
        .as_ref()
        .map(|aw| seed_scene_placed_explosives(&aw.scene, &rpg))
        .unwrap_or_default();
    let mut active_projectiles: Vec<ActiveProjectile> = Vec::new();
    let mut weather_engine = WeatherEngine::from_esm(&esm);
    if let Some(aw) = active_world.as_mut() {
        apply_world_environment(&esm, &aw.scene, &aw.world_edid, &mut weather_engine, &mut aw.director, true);
    }
    let mut music_director = MusicDirector::from_data_dirs(&data_roots);
    let mut active_explosions: Vec<ExplosionEffect> = Vec::new();
    let mut last_npc_gun_sfx = 0.0f64;
    let mut last_script_autosave = -60.0f64;
    let mut pipboy_light_on = false;
    let mut last_frame_movement = StealthMovementKind::Still;
    let mut prev_r2_pressed = false;
    let mut prev_l2_pressed = false;
    let mut dialogue_text_page = 0usize;
    let mut dialogue_text_key: (Option<u32>, usize) = (None, 0);
    let mut mouse_rmb_held = false;
    let mut mouse_fire_held = false;
    let mut trigger_fire_held = false;
    let mut aim_fov = 68.0f32;
    let mut dialogue_cam: Option<DialogueCamState> = None;
    let mut anim_accum = 0.0f32;
    let mut anim_clock = 0.0f32;
    let mut last_frame_sprinting = false;
    let mut decal_ring = DecalRingBuffer::new();
    let mut particle_pool = ParticlePool::new();
    let mut physics_props = PhysicsPropPool::new();
    let mut sticky_look = StickyLookTarget::default();
    let mut kill_cam = KillCamController::new();
    let mut kill_cam_target_idx: Option<usize> = None;
    let mut facegen_tris = FaceGenTriLibrary::new();
    let mut decal_seed: u32 = 0x10B5_A319;
    let mut gib_rng: u32 = 0xD15B_CAFE;

    // Own both paths here so every save operation waits for pending disk writes.
    let mut saves = autosave::SessionSaves::new(save_dir, save_path);
    let mut autosave_error: Option<(String, f64)> = None;
    while running {
        // This boundary follows the entire preceding tick, including every modal
        // pop and the title-screen `continue`. Only the input adapter is writable.
        frame_meter.work = frame_meter::FrameWork::default();
        let input_start = measure_route.then(Instant::now);
        let present = if let Some(driver) = driver.as_mut() {
            let view = || autoplay::View {
                world: active_world.as_ref(), overlay: &overlay, esm: &esm, rpg: &rpg,
                wakeup: wakeup_pov.is_some(), dialogue_camera: dialogue_cam.is_some(),
            };
            match driver.advance(&args.autoplay, &mut input, &window, view()) {
                Ok(Some(present)) => present,
                end => {
                    let save_failure = saves.finish();
                    let error = end.err();
                    let reason = error.as_deref().or(save_failure);
                    autoplay_exit = Some(driver.finish(&args.autoplay, reason, view(), &mut renderer, hour));
                    break;
                }
            }
        } else { true };
        if let Some(start) = input_start {
            frame_meter.work.input = start.elapsed();
        }
        let now = input.now_seconds(&window);
        if let Some(result) = saves.poll() {
            match result {
                Ok(()) if active_world.is_some()
                    && toast_msg.as_ref().is_none_or(|(_, until)| now >= *until) =>
                {
                    toast_msg = Some((lang.pick("Autosaved", "已自动存档").into(), now + 1.8));
                }
                Ok(()) => {}
                Err(error) => {
                    let label = lang.pick("Autosave failed", "自动存档失败");
                    autosave_error = Some((format!("{label}: {error}"), now + 5.0));
                }
            }
        }
        let dt = ((now - last_time) as f32).clamp(0.0001, 0.05);
        last_time = now;
        let elapsed = (now - start_time) as f32;

        // Per-frame input edges
        let mut interact_pressed = false;
        let mut jump_pressed = false;
        let mut toggle_walk = false;
        let mut toggle_third_person = false;
        let mut toggle_pipboy = false;
        let mut open_quests_tab = false;
        let mut open_map_tab = false;
        let mut open_wait_menu = false;
        let mut toggle_pause = false;
        let mut toggle_cheats = false;
        let mut toggle_crouch = false;
        let mut vats_pressed = false;
        let mut vats_execute = false;
        let mut fire_pressed = false;
        let mut quick_stimpak_pressed = false;
        let mut cycle_weapon_delta = 0i32;
        let mut cycle_ammo_pressed = false;
        let mut dpad_down_pressed = false;
        let mut objective_hint_pressed = false;
        let mut quick_save_pressed = false;
        let mut quick_load_pressed = false;
        let mut nav_up = false;
        let mut nav_down = false;
        let mut nav_left = false;
        let mut nav_right = false;
        let mut nav_accept = false;
        let mut nav_back = false;
        let mut nav_take_all = false;
        let mut nav_center_map = false;
        let mut nav_tab_prev = false;
        let mut nav_tab_next = false;
        let mut nav_drop = false;
        let mut nav_page_up = false;
        let mut nav_page_down = false;
        let mut tab_direct: Option<PipBoyTab> = None;
        let mut typed_chars: Vec<char> = Vec::new();
        let mut backspace_pressed = false;
        let mut return_pressed = false;
        let mut skip_wakeup_pressed = false;

        let modal_open = !matches!(overlay, AppOverlay::None) || active_world.is_none();
        let in_vats = matches!(overlay, AppOverlay::Vats { .. });
        let in_lockpick = matches!(overlay, AppOverlay::Lockpick(_));
        let in_pause = matches!(overlay, AppOverlay::Pause(_));
        let in_chargen_name_row = matches!(
            &overlay,
            AppOverlay::CharGen(cg) if cg.step == 2 && (cg.step3_selected == 0 || cg.custom_name_editing)
        );
        let in_frontend_modal = matches!(
            overlay,
            AppOverlay::MainMenu(_)
                | AppOverlay::IntroCinematic(_)
                | AppOverlay::IntroVideo(_)
                | AppOverlay::SaveLoad(_)
                | AppOverlay::Settings(_)
                | AppOverlay::Death(_)
                | AppOverlay::Ending(_)
        );

        while let Some(ev) = input.poll_event(&window) {
            match ev {
                SdlEvent::Quit => running = false,
                SdlEvent::KeyDown { scancode, repeat } => {
                    if modal_open {
                        if in_chargen_name_row {
                            let shift_down = input.key_down(&window, SCANCODE_LSHIFT)
                                || input.key_down(&window, SCANCODE_RSHIFT);
                            if scancode == SCANCODE_BACKSPACE {
                                backspace_pressed = true;
                            } else if let Some(ch) = scancode_to_ascii(scancode, shift_down) {
                                if ch != ' '
                                    || matches!(&overlay, AppOverlay::CharGen(cg) if cg.custom_name_editing)
                                {
                                    typed_chars.push(ch);
                                } else if !repeat {
                                    nav_accept = true;
                                }
                            } else {
                                match scancode {
                                    SCANCODE_UP => nav_up = true,
                                    SCANCODE_DOWN => nav_down = true,
                                    SCANCODE_LEFT if !repeat => nav_left = true,
                                    SCANCODE_RIGHT if !repeat => nav_right = true,
                                    SCANCODE_RETURN if !repeat => {
                                        nav_accept = true;
                                        return_pressed = true;
                                    }
                                    SCANCODE_ESCAPE if !repeat => nav_back = true,
                                    _ => {}
                                }
                            }
                        } else {
                        match scancode {
                            SCANCODE_UP | SCANCODE_W => nav_up = true,
                            SCANCODE_DOWN | SCANCODE_S => nav_down = true,
                            SCANCODE_LEFT | SCANCODE_A if !repeat => nav_left = true,
                            SCANCODE_RIGHT | SCANCODE_D if !repeat => nav_right = true,
                            SCANCODE_RETURN if !repeat => {
                                nav_accept = true;
                                return_pressed = true;
                            }
                            SCANCODE_E if !repeat => {
                                if in_vats {
                                    vats_execute = true;
                                } else {
                                    nav_accept = true;
                                }
                            }
                            SCANCODE_X if !repeat => {
                                if in_vats {
                                    vats_execute = true;
                                } else {
                                    nav_take_all = true;
                                }
                            }
                            SCANCODE_SPACE if !repeat && !in_vats && !in_lockpick => {
                                nav_accept = true
                            }
                            SCANCODE_V if !repeat && in_vats => nav_back = true,
                            SCANCODE_ESCAPE | SCANCODE_BACKSPACE if !repeat => nav_back = true,
                            SCANCODE_TAB | SCANCODE_P if !repeat && !in_pause && !in_frontend_modal => {
                                if matches!(overlay, AppOverlay::Pickpocket(_)) {
                                    nav_tab_next = true;
                                } else {
                                    toggle_pipboy = true;
                                }
                            }
                            SCANCODE_R if !repeat => nav_take_all = true,
                            SCANCODE_Y if !repeat => nav_center_map = true,
                            SCANCODE_G | SCANCODE_DELETE if !repeat => nav_drop = true,
                            SCANCODE_PAGEUP if !repeat => nav_page_up = true,
                            SCANCODE_PAGEDOWN if !repeat => nav_page_down = true,
                            SCANCODE_1 if !repeat => tab_direct = Some(PipBoyTab::Stats),
                            SCANCODE_2 if !repeat => tab_direct = Some(PipBoyTab::Items),
                            SCANCODE_3 if !repeat => tab_direct = Some(PipBoyTab::Data),
                            SCANCODE_4 if !repeat => tab_direct = Some(PipBoyTab::Map),
                            SCANCODE_M if !repeat => match &overlay {
                                AppOverlay::PipBoy(pb) if pb.tab == PipBoyTab::Items => {
                                    nav_center_map = true;
                                }
                                AppOverlay::PipBoy(_) => {
                                    toggle_pipboy = true;
                                }
                                _ => {}
                            },
                            SCANCODE_F5 if !repeat && active_world.is_some() => {
                                quick_save_pressed = true
                            }
                            SCANCODE_F9 if !repeat && active_world.is_some() => {
                                quick_load_pressed = true
                            }
                            SCANCODE_F1 if !repeat && args.cheats && active_world.is_some() => {
                                toggle_cheats = true
                            }
                            _ => {}
                        }
                        }
                    } else if !repeat {
                        match scancode {
                            SCANCODE_ESCAPE => toggle_pause = true,
                            SCANCODE_TAB | SCANCODE_P => toggle_pipboy = true,
                            SCANCODE_J => open_quests_tab = true,
                            SCANCODE_M => open_map_tab = true,
                            SCANCODE_T => open_wait_menu = true,
                            SCANCODE_L => {
                                pipboy_light_on = !pipboy_light_on;
                                toast_msg = Some((
                                    if pipboy_light_on {
                                        lang.pick("Pip-Boy Light ON", "哔哔小子照明：开启")
                                            .to_string()
                                    } else {
                                        lang.pick("Pip-Boy Light OFF", "哔哔小子照明：关闭")
                                            .to_string()
                                    },
                                    now + 1.8,
                                ));
                            }
                            SCANCODE_F1 if args.cheats => toggle_cheats = true,
                            SCANCODE_F2 => {
                                show_compact_hint = !show_compact_hint;
                                show_telemetry = show_compact_hint;
                            }
                            SCANCODE_V => vats_pressed = true,
                            SCANCODE_E => {
                                interact_pressed = true;
                                skip_wakeup_pressed = true;
                            }
                            SCANCODE_RETURN => skip_wakeup_pressed = true,
                            SCANCODE_SPACE => {
                                jump_pressed = true;
                                skip_wakeup_pressed = true;
                            }
                            SCANCODE_C | SCANCODE_LCTRL | SCANCODE_RCTRL => toggle_crouch = true,
                            SCANCODE_CAPSLOCK if args.cheats => toggle_walk = true,
                            SCANCODE_F => toggle_third_person = true,
                            SCANCODE_1 => cycle_weapon_delta = 1,
                            SCANCODE_2 => cycle_ammo_pressed = true,
                            SCANCODE_3 => quick_stimpak_pressed = true,
                            SCANCODE_F5 => quick_save_pressed = true,
                            SCANCODE_F9 => quick_load_pressed = true,
                            SCANCODE_H => show_hud = !show_hud,
                            _ => {}
                        }
                    }
                }
                SdlEvent::MouseButtonDown { button: 1, .. } if !modal_open => {
                    if !mouse_captured {
                        mouse_captured = true;
                        window.set_relative_mouse(true);
                    } else {
                        fire_pressed = true;
                        mouse_fire_held = true;
                    }
                }
                SdlEvent::MouseButtonUp { button: 1, .. } => mouse_fire_held = false,
                SdlEvent::MouseButtonDown { button: 3, .. } if !modal_open => {
                    mouse_rmb_held = true;
                }
                SdlEvent::MouseButtonUp { button: 3, .. } => {
                    mouse_rmb_held = false;
                }
                SdlEvent::MouseMotion {
                    xrel, yrel, state, ..
                } if !modal_open => {
                    if wakeup_pov.is_none() {
                        if let Some(aw) = active_world.as_mut() {
                            if !aw.director.player_controls.looking_disabled
                                && (mouse_captured || (state & 1) != 0)
                            {
                                if xrel.abs() > 1 || yrel.abs() > 1 {
                                    if dialogue_cam.map(|dc| dc.restoring).unwrap_or(false) {
                                        dialogue_cam = None;
                                    }
                                }
                                let sens = 0.18 * settings.look_sensitivity;
                                let dyaw = xrel as f32 * sens;
                                let dpitch = -(yrel as f32 * sens);
                                aw.player.yaw_deg += dyaw;
                                aw.player.pitch_deg =
                                    (aw.player.pitch_deg + dpitch).clamp(-89.0, 89.0);
                                frame_look_delta[0] += dyaw;
                                frame_look_delta[1] += dpitch;
                            }
                        }
                    }
                }
                SdlEvent::ControllerAdded { index } => {
                    window.open_controller(index);
                }
                SdlEvent::ControllerRemoved { .. } => {
                    window.prune_detached_controllers();
                }
                SdlEvent::ControllerButtonDown { button } => {
                    let b = button as i32;
                    // Select + Start held together ALWAYS quits immediately on handhelds!
                    if input.controller_button(&window, CONTROLLER_BUTTON_BACK)
                        && input.controller_button(&window, CONTROLLER_BUTTON_START)
                    {
                        running = false;
                    } else if args.cheats
                        && active_world.is_some()
                        && input.controller_button(&window, CONTROLLER_BUTTON_LEFTSHOULDER)
                        && input.controller_button(&window, CONTROLLER_BUTTON_RIGHTSHOULDER)
                        && input.controller_button(&window, CONTROLLER_BUTTON_BACK)
                    {
                        toggle_cheats = true;
                    } else if modal_open {
                        match b {
                            CONTROLLER_BUTTON_DPAD_UP => nav_up = true,
                            CONTROLLER_BUTTON_DPAD_DOWN => nav_down = true,
                            CONTROLLER_BUTTON_DPAD_LEFT => nav_left = true,
                            CONTROLLER_BUTTON_DPAD_RIGHT => nav_right = true,
                            CONTROLLER_BUTTON_A => nav_accept = true,
                            CONTROLLER_BUTTON_B => nav_back = true,
                            CONTROLLER_BUTTON_X => {
                                if in_vats {
                                    vats_execute = true;
                                } else {
                                    nav_take_all = true;
                                }
                            }
                            CONTROLLER_BUTTON_Y => nav_center_map = true,
                            CONTROLLER_BUTTON_LEFTSTICK => nav_drop = true,
                            CONTROLLER_BUTTON_LEFTSHOULDER => nav_tab_prev = true,
                            CONTROLLER_BUTTON_RIGHTSHOULDER => nav_tab_next = true,
                            CONTROLLER_BUTTON_START => {
                                if in_pause
                                    || matches!(
                                        overlay,
                                        AppOverlay::IntroCinematic(_) | AppOverlay::IntroVideo(_)
                                    )
                                {
                                    nav_back = true;
                                } else if !in_frontend_modal {
                                    toggle_pause = true;
                                }
                            }
                            _ => {}
                        }
                    } else if let Some(aw) = active_world.as_ref() {
                        // Authentic Xbox 360 / Handheld Fallout: New Vegas controls!
                        match b {
                            CONTROLLER_BUTTON_A => {
                                interact_pressed = true;
                                skip_wakeup_pressed = true;
                            }
                            CONTROLLER_BUTTON_B => toggle_pipboy = true,
                            CONTROLLER_BUTTON_Y => jump_pressed = true,
                            CONTROLLER_BUTTON_RIGHTSHOULDER if aw.player.walk_mode => {
                                vats_pressed = true
                            }
                            CONTROLLER_BUTTON_LEFTSTICK => toggle_crouch = true,
                            CONTROLLER_BUTTON_RIGHTSTICK => toggle_third_person = true,
                            CONTROLLER_BUTTON_DPAD_UP => quick_stimpak_pressed = true,
                            CONTROLLER_BUTTON_DPAD_LEFT => cycle_weapon_delta = -1,
                            CONTROLLER_BUTTON_DPAD_RIGHT => cycle_weapon_delta = 1,
                            CONTROLLER_BUTTON_DPAD_DOWN => dpad_down_pressed = true,
                            CONTROLLER_BUTTON_START => toggle_pause = true,
                            CONTROLLER_BUTTON_BACK => {
                                // Select alone opens Pip-Boy directly to Quests (DATA) tab!
                                // (Select + Start held together is checked above and quits immediately.)
                                open_quests_tab = true;
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        // Select + Start held together exits cleanly on handhelds
        if input.controller_button(&window, CONTROLLER_BUTTON_BACK)
            && input.controller_button(&window, CONTROLLER_BUTTON_START)
        {
            break;
        }

        // Left Stick menu navigation with deadzone + repeat debounce (disabled in Lockpick where
        // Left Stick rotates the bobby pin continuously).
        if modal_open && !in_lockpick {
            let lx = input.controller_axis(&window, CONTROLLER_AXIS_LEFTX);
            let ly = input.controller_axis(&window, CONTROLLER_AXIS_LEFTY);
            let (su, sd, sl, sr) = menu_stick.update(dt, lx, ly);
            nav_up |= su;
            nav_down |= sd;
            nav_left |= sl;
            nav_right |= sr;
        } else {
            menu_stick.reset();
        }

        // =========================================================================
        // FRONT-END MODE (Main Title Screen / Opening Story Intro / Load / Settings)
        // Runs with ZERO 3D geometry loaded until Continue, Load, or New Game finishes!
        // =========================================================================
        if active_world.is_none() {
            let mut start_new_game_now = false;
            let mut load_slot_now: Option<SaveSlotId> = None;
            let mut next_fe_overlay: Option<AppOverlay> = None;

            match &mut overlay {
                AppOverlay::MainMenu(mm) => {
                    if nav_up {
                        mm.move_selection(-1);
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.45);
                        }
                    }
                    if nav_down {
                        mm.move_selection(1);
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.45);
                        }
                    }
                    if nav_accept {
                        if let Some(sfx) = ui_ok_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.68);
                        }
                        match mm.current_action() {
                            MainMenuAction::Continue => {
                                if let Some(latest) = &mm.latest_save {
                                    load_slot_now = Some(latest.slot);
                                } else {
                                    mm.status = lang.pick("No save available", "暂无可用存档").into();
                                }
                            }
                            MainMenuAction::NewGame => {
                                if args.no_intro {
                                    start_new_game_now = true;
                                } else {
                                    let vid_path = resolve_cutscene_video_path(
                                        "FNVIntro.bik",
                                        packed.as_ref(),
                                        &args.data_dir,
                                        &mut logged_missing_binks,
                                    );
                                    if let Some(mut vid) = vid_path
                                        .as_deref()
                                        .and_then(|p| IntroVideoState::try_open_with_lang(p, lang.is_zh()))
                                    {
                                        let mut roots: Vec<&Path> = vec![args.data_dir.as_path()];
                                        if let Some(ds) = packed.as_ref() {
                                            roots.extend(ds.data_roots());
                                        }
                                        start_obvid_audio(
                                            &mut vid,
                                            &roots,
                                            intro_music_path.as_deref().or(ambient_music_path.as_deref()),
                                            &mut audio,
                                        );
                                        frontend_intro_played = true;
                                        next_fe_overlay = Some(AppOverlay::IntroVideo(vid));
                                    } else {
                                        if let Some(p) = intro_music_path
                                            .as_deref()
                                            .or(ambient_music_path.as_deref())
                                        {
                                            audio.start_music_file(p, 0.42);
                                        }
                                        frontend_intro_played = true;
                                        next_fe_overlay = Some(AppOverlay::IntroCinematic(
                                            IntroCinematicState::new(),
                                        ));
                                    }
                                }
                            }
                            MainMenuAction::LoadGame => {
                                next_fe_overlay = Some(AppOverlay::SaveLoad(
                                    SaveLoadOverlayState::open(
                                        SaveLoadMode::Load,
                                        OverlayOrigin::MainMenu,
                                        saves.synced_dir(),
                                    ),
                                ));
                            }
                            MainMenuAction::Settings => {
                                next_fe_overlay = Some(AppOverlay::Settings(
                                    SettingsOverlayState::open(OverlayOrigin::MainMenu),
                                ));
                            }
                            MainMenuAction::Quit => running = false,
                        }
                    }
                }
                AppOverlay::IntroCinematic(intro) => {
                    if nav_back {
                        intro.skip();
                    } else if nav_accept {
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.40);
                        }
                        intro.advance_slide();
                    } else {
                        intro.tick(dt);
                    }
                    if intro.finished {
                        start_new_game_now = true;
                    }
                }
                AppOverlay::IntroVideo(vid) => {
                    if nav_back || nav_accept {
                        let _ = vid.try_skip();
                    }
                    if !vid.finished {
                        vid.advance_with_audio_clock(dt, audio.voice_elapsed_secs());
                    }
                    if vid.finished {
                        audio.stop_voice();
                        start_new_game_now = true;
                    }
                }
                AppOverlay::SaveLoad(sl) => {
                    if nav_back {
                        next_fe_overlay = Some(AppOverlay::MainMenu(MainMenuState::open(saves.synced_dir())));
                    } else {
                        if nav_up {
                            sl.move_selection(-1);
                        }
                        if nav_down {
                            sl.move_selection(1);
                        }
                        if nav_take_all {
                            if let Some(sel) = sl.selected_slot().cloned() {
                                if sel.occupied {
                                    if sl.confirm_delete {
                                        match SaveManager::delete_slot(saves.synced_dir(), sel.slot) {
                                            Ok(()) => {
                                                sl.refresh(saves.synced_dir());
                                                sl.status = lang
                                                    .pick("Save deleted", "已删除该存档")
                                                    .into();
                                            }
                                            Err(e) => sl.status = e,
                                        }
                                    } else {
                                        sl.confirm_delete = true;
                                    }
                                }
                            }
                        } else if nav_accept {
                            sl.confirm_delete = false;
                            if let Some(sel) = sl.selected_slot().cloned() {
                                if sel.is_unreadable() {
                                    sl.status = lang.pick("Unreadable save", "存档无法读取").into();
                                } else if sel.occupied {
                                    if let Some(sfx) = ui_ok_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.68);
                                    }
                                    load_slot_now = Some(sel.slot);
                                } else {
                                    sl.status = lang.pick("Slot is empty", "该槽位为空").into();
                                }
                            }
                        }
                    }
                }
                AppOverlay::Settings(st) => {
                    if nav_back {
                        next_fe_overlay = Some(AppOverlay::MainMenu(MainMenuState::open(saves.synced_dir())));
                    } else {
                        if nav_up {
                            st.move_selection(-1);
                        }
                        if nav_down {
                            st.move_selection(1);
                        }
                        let mut changed = false;
                        let delta = if nav_right {
                            1
                        } else if nav_left {
                            -1
                        } else {
                            0
                        };
                        match st.current_row() {
                            SettingsRow::Language if delta != 0 || nav_accept => {
                                lang = if lang.is_zh() { UiLang::En } else { UiLang::Zh };
                                settings.lang = lang.code().to_string();
                                changed = true;
                            }
                            SettingsRow::MasterVolume if delta != 0 => {
                                settings.step_master_volume(delta);
                                apply_settings_volumes(&mut audio, &settings);
                                changed = true;
                            }
                            SettingsRow::MusicVolume if delta != 0 => {
                                settings.step_music_volume(delta);
                                apply_settings_volumes(&mut audio, &settings);
                                changed = true;
                            }
                            SettingsRow::SfxVolume if delta != 0 => {
                                settings.step_sfx_volume(delta);
                                apply_settings_volumes(&mut audio, &settings);
                                changed = true;
                            }
                            SettingsRow::VoiceVolume if delta != 0 => {
                                settings.step_voice_volume(delta);
                                apply_settings_volumes(&mut audio, &settings);
                                changed = true;
                            }
                            SettingsRow::RadioVolume if delta != 0 => {
                                settings.step_radio_volume(delta);
                                apply_settings_volumes(&mut audio, &settings);
                                changed = true;
                            }
                            SettingsRow::LookSensitivity if delta != 0 => {
                                settings.step_look_sensitivity(delta);
                                changed = true;
                            }
                            SettingsRow::RenderScale if delta != 0 || nav_accept => {
                                settings.step_render_scale(if delta != 0 { delta } else { 1 });
                                render_scale = settings.render_scale;
                                changed = true;
                            }
                            SettingsRow::GraphicsTier if delta != 0 || nav_accept => {
                                settings.step_graphics_tier(if delta != 0 { delta } else { 1 });
                                let new_tier = RenderTier::from_graphics_tier(settings.graphics_tier);
                                if let Err(e) = renderer.set_render_tier(new_tier) {
                                    eprintln!("warning: failed to switch render tier: {e}");
                                }
                                changed = true;
                            }
                            SettingsRow::KillCam if nav_accept || delta != 0 => {
                                settings.toggle_kill_cam();
                                changed = true;
                            }
                            SettingsRow::HardcoreMode if nav_accept || delta != 0 => {
                                rpg.is_hardcore = !rpg.is_hardcore;
                                rpg.refresh_modifiers(&esm);
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                                st.status = if rpg.is_hardcore {
                                    lang.pick(
                                        "Hardcore Mode ON (H2O/FOD/SLP, HoT Stimpaks, Ammo Weight)",
                                        "硬核模式已开启（脱水/饥饿/困倦、治疗针缓回、弹药负重）",
                                    )
                                    .into()
                                } else {
                                    lang.pick("Hardcore Mode OFF", "硬核模式已关闭").into()
                                };
                            }
                            SettingsRow::ControlsGuide if nav_accept || delta != 0 => {
                                st.show_controls = !st.show_controls;
                            }
                            _ => {}
                        }
                        if changed {
                            if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.45);
                            }
                            let _ = settings.save_to_dir(saves.synced_dir());
                            st.status = lang
                                .pick("Settings saved", "设置已保存并立即生效")
                                .into();
                        }
                    }
                }
                _ => {
                    next_fe_overlay = Some(AppOverlay::MainMenu(MainMenuState::open(saves.synced_dir())));
                }
            }

            if let Some(next_ov) = next_fe_overlay {
                overlay = next_ov;
            }

            // New game: the start cell/world come from the opening quest's `MoveTo` marker.
            let new_game_target = if start_new_game_now {
                new_game_start.as_ref().map(|st| {
                    let world = if st.world_edid.is_empty() {
                        args.world.clone()
                    } else {
                        st.world_edid.clone()
                    };
                    (st.cell_spec.clone(), world)
                })
            } else {
                None
            };
            if start_new_game_now && new_game_target.is_none() {
                toast_msg = Some((
                    lang.pick(
                        "New Game failed: no start marker in the ESM",
                        "开始新游戏失败：ESM 中没有开局标记",
                    )
                    .into(),
                    now + 3.0,
                ));
                overlay = AppOverlay::MainMenu(MainMenuState::open(saves.synced_dir()));
            } else if let Some((ng_cell, ng_world)) = new_game_target {
                show_loading_art(
                    present,
                    &window,
                    &mut renderer,
                    &mut loading_picker,
                    &esm,
                    lang,
                    &ng_cell,
                    &vfs,
                    tex_pack,
                );
                rpg = RpgState::new_game(&esm);
                if let Some(seed) = args.autoplay.seed {
                    rpg.rng_seed = seed;
                }
                rpg.is_hardcore = args.hardcore;
                rpg.refresh_modifiers(&esm);
                apply_weapon_override(&mut rpg);
                play_time_secs = 0.0;
                hour = args.hour;
                rpg.set_game_hour(&esm, hour);
                match load_cell_into_active(
                    &ng_cell,
                    &ng_world,
                    &mut rpg,
                    &mut renderer,
                    &mut nif_cache,
                    &mut anim_lib,
                    &mut actor_skin_bufs,
                    &mut actor_templates,
                    false,
                ) {
                    Ok(mut aw) => {
                        let mut start_out = aw.director.start_new_game(
                            &aw.scene,
                            &esm,
                            &mut rpg,
                            &mut aw.radiant,
                            &mut aw.runtimes,
                            aw.player.foot_pos,
                            hour,
                        );
                        let opening_wakeup = !aw.director.imad_state.active_ids().is_empty();
                        // Drain any PlayBink from the opening quest when we already played/skipped
                        // the front-end intro, and fast-forward its static post-bink blackout hold
                        // so the player enters directly into the wake-up fade instead of dead black.
                        if let Some(mp) = start_out.player_moved_to {
                            aw.player = PlayerController::spawn_grounded(
                                mp,
                                start_out.marker_yaw_deg(&aw.scene).unwrap_or(aw.player.yaw_deg),
                                aw.player.pitch_deg,
                                true,
                                aw.player.walk_mode,
                                &aw.scene.collider,
                            );
                        }
                        if let Some(req) = aw.director.pop_bink_request() {
                            if is_intro_bink_filename(&req.filename) && (frontend_intro_played || args.no_intro) {
                                fast_forward_static_blackout(
                                    &mut aw,
                                    &esm,
                                    &mut rpg,
                                    hour,
                                    &mut start_out,
                                    "new-game post-bink",
                                );
                            } else {
                                aw.director.pending_binks.push_front(req);
                            }
                        }
                        log_imad_transitions(
                            &mut prev_imad_ids,
                            &aw.director.imad_state.active_ids(),
                            &esm,
                        );
                        diag_tracker.reset();
                        if let Some(sp) = start_out.speech_starts.into_iter().last() {
                            dispatch_scene_speech(
                                sp,
                                &esm,
                                &mut aw.director,
                                packed.as_ref(),
                                &vfs,
                                &mut audio,
                                &mut ambient_subtitle,
                                now,
                            );
                        }
                        let start_listener = AudioListener {
                            pos: aw.player.eye_pos().to_array(),
                            yaw_rad: aw.player.yaw_deg.to_radians(),
                            hour,
                            submerged: aw.player.is_underwater,
                        };
                        for sfx in &start_out.sounds {
                            play_sound_request(&mut audio, &vfs, &esm, sfx, start_listener);
                        }
                        wakeup_pov = if !args.no_intro && opening_wakeup {
                            let w = WakeupPovState::from_stand_pose(&aw.scene, &aw.player);
                            let _ = w.apply_to_player(&mut aw.player);
                            Some(w)
                        } else {
                            None
                        };
                        apply_world_environment(&esm, &aw.scene, &aw.world_edid, &mut weather_engine, &mut aw.director, true);
                        aw.active_radio_station_id = default_radio_station_id;
                        active_world = Some(aw);
                        world_ambience.reset_for_cell(&mut audio);
                        radio_waiting_for_dj = false;
                        apply_radio_station(
                            radio_station,
                            default_radio_station_id,
                            &mut radio_mgr,
                            ambient_music_path.as_deref(),
                            &mojave_radio_tracks,
                            &mut audio,
                        );
                        overlay = AppOverlay::None;
                        crouch_toggled = false;
                        intro_banner_timer = if wakeup_pov.is_some() {
                            WakeupPovState::DURATION_SECS
                        } else {
                            0.0
                        };
                        scene_fade_timer = if args.no_intro { 0.35 } else { 0.0 };
                        scene_fade_duration = 0.35;
                        scene_fade_warm = false;
                        hint_strip_until = now + 10.0;
                        hint_dismissed_by_action = false;
                    }
                    Err(e) => {
                        toast_msg = Some((
                            match lang {
                                UiLang::En => format!("New Game failed: {e}"),
                                UiLang::Zh => format!("开始新游戏失败: {e}"),
                            },
                            now + 3.0,
                        ));
                        overlay = AppOverlay::MainMenu(MainMenuState::open(saves.synced_dir()));
                    }
                }
            } else if let Some(slot_id) = load_slot_now {
                match SaveManager::load_from_slot(saves.synced_dir(), slot_id)
                    .and_then(|sd| sd.for_load_order(&esm.loaded_plugins))
                {
                    Ok(sd) => {
                        let dest_lbl = if !sd.location_name.is_empty() {
                            sd.location_name.as_str()
                        } else {
                            sd.cell_spec.as_str()
                        };
                        show_loading_art(
                            present,
                            &window,
                            &mut renderer,
                            &mut loading_picker,
                            &esm,
                            lang,
                            dest_lbl,
                            &vfs,
                            tex_pack,
                        );
                        let target = CellTarget::parse(&sd.cell_spec);
                        let menu_load_world = if sd.world_edid.trim().is_empty() {
                            esm.default_world_edid().to_string()
                        } else {
                            sd.world_edid.clone()
                        };
                        let loaded_rpg = sd.into_rpg_state(&esm);
                        match load_scene_and_streamer_filtered(
                            packed.as_ref(),
                            &vfs,
                            &esm,
                            &menu_load_world,
                            &target,
                            args.radius,
                            &mut nif_cache,
                            Some(&loaded_rpg),
                        ) {
                            Ok((mut next_scene, next_streamer)) => {
                                rpg = loaded_rpg;
                                rpg.set_game_hour(&esm, sd.hour);
                                let _ = reconcile_scene_actors(
                                    &mut next_scene,
                                    &esm,
                                    &rpg,
                                    &mut actor_templates,
                                    if packed.is_none() { Some(&vfs) } else { None },
                                    |aid, bid| {
                                        packed.as_ref().and_then(|p| {
                                            p.find_actor_instance_in_packed_cells(&esm, aid, bid)
                                        })
                                    },
                                );
                                actor_skin_bufs.clear();
                                upload_scene_and_water(
                                    &mut renderer,
                                    &next_scene,
                                    &esm,
                                    &vfs,
                                    tex_pack,
                                    args.max_tex,
                                    args.compact_tex,
                                );
                                renderer.set_viewmodel_weapon(
                                    &vfs,
                                    tex_pack,
                                    mesh_pack,
                                    active_viewmodel_model(&esm, &rpg),
                                    args.max_tex,
                                    args.compact_tex,
                                );
                                let mut runtimes =
                                    ActorRuntime::from_scene_actors(&next_scene.actors, &rpg);
                                let player = PlayerController::spawn_grounded(
                                    Vec3::new(sd.pos[0], sd.pos[1], sd.pos[2]),
                                    sd.yaw_deg,
                                    sd.pitch_deg,
                                    true,
                                    sd.walk_mode,
                                    &next_scene.collider,
                                );
                                apply_kf_animations(
                                    &next_scene,
                                    &mut runtimes,
                                    &mut anim_lib,
                                    &vfs,
                                    &mut renderer,
                                    &mut actor_skin_bufs,
                                    player.eye_pos(),
                                    anim_clock,
                                    true,
                                );
                                hour = sd.hour;
                                play_time_secs = sd.play_time_secs as f64;
                                let mut radiant = RadiantAiState::new_with_portal_graph(
                                    &next_scene,
                                    Some(portal_graph.clone()),
                                );
                                sync_reconciled_runtimes(
                                    &next_scene,
                                    &rpg,
                                    &mut runtimes,
                                    &mut radiant,
                                );
                                let mut director = ScriptDirector::new();
                                let loaded_world = if sd.world_edid.trim().is_empty() {
                                    esm.default_world_edid().to_string()
                                } else {
                                    sd.world_edid.clone()
                                };
                                apply_world_environment(&esm, &next_scene, &loaded_world, &mut weather_engine, &mut director, true);
                                let dir_init = director.on_enter_cell(
                                    &next_scene,
                                    &esm,
                                    &mut rpg,
                                    &mut radiant,
                                    &mut runtimes,
                                    player.foot_pos,
                                    hour,
                                );
                                active_world = Some(ActiveWorld {
                                    scene: next_scene,
                                    world_streamer: next_streamer,
                                    runtimes,
                                    radiant,
                                    director,
                                    pending_world_events: Some(Box::new(dir_init)),
                                    player,
                                    current_cell: sd.cell_spec,
                                    world_edid: loaded_world,
                                    third_person: false,
                                    third_person_dist: 175.0,
                                    player_actor: None,
                                    player_actor_key: (false, None, None, true),
                                    player_anim: ActorAnimState::default(),
                                    player_skin_bufs: Vec::new(),
                                    player_last_pos: Vec3::ZERO,
                                    player_last_pos_valid: false,
                                    active_radio_station_id: default_radio_station_id,
                                });
                                world_ambience.reset_for_cell(&mut audio);
                                radio_waiting_for_dj = false;
                                apply_radio_station(
                                    radio_station,
                                    default_radio_station_id,
                                    &mut radio_mgr,
                                    ambient_music_path.as_deref(),
                                    &mojave_radio_tracks,
                                    &mut audio,
                                );
                                crouch_toggled = false;
                                wakeup_pov = None;
                                intro_banner_timer = 0.0;
                                scene_fade_timer = 0.35;
                                scene_fade_duration = 0.35;
                                scene_fade_warm = false;
                                overlay = AppOverlay::None;
                                toast_msg = Some((
                                    lang.pick("Game Loaded", "已读取存档").into(),
                                    now + 2.5,
                                ));
                            }
                            Err(e) => {
                                toast_msg = Some((
                                    match lang {
                                        UiLang::En => format!("Load Failed: {e}"),
                                        UiLang::Zh => format!("读档失败: {e}"),
                                    },
                                    now + 3.0,
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        toast_msg = Some((
                                    match lang {
                                        UiLang::En => format!("Load Failed: {e}"),
                                        UiLang::Zh => format!("读档失败: {e}"),
                                    },
                                    now + 3.0,
                                ));
                    }
                }
            }

            audio.pump(&window);
            if active_world.is_none() {
                if !present { continue; }
                let (dw, dh) = window.drawable_size();
                let active_toast = autosave_error
                    .iter()
                    .chain(&toast_msg)
                    .find_map(|(msg, until)| (now < *until).then_some(msg.as_str()));
                let hud_state = build_frontend_hud_state(
                    &overlay,
                    &settings,
                    rpg.is_hardcore,
                    lang,
                    active_toast,
                );
                let mut rendered_video = false;
                if let AppOverlay::IntroVideo(vid) = &mut overlay {
                    if let Some((rgba, vw, vh)) = vid.current_frame_rgba() {
                        renderer.render_rgba_frame_and_hud(rgba, vw, vh, &hud_state, dw, dh);
                        rendered_video = true;
                    }
                }
                if !rendered_video {
                    let (bd_path, pan_phase, darken) = match &overlay {
                        AppOverlay::IntroCinematic(intro) => {
                            (intro.current_artwork(), intro.total_elapsed, 0.12)
                        }
                        AppOverlay::SaveLoad(_) | AppOverlay::Settings(_) => {
                            (resolve_main_backdrop_path(&vfs, tex_pack), elapsed, 0.28)
                        }
                        _ => (resolve_main_backdrop_path(&vfs, tex_pack), elapsed, 0.16),
                    };
                    let bd = BackdropSpec {
                        tex_path: bd_path,
                        pan_phase,
                        darken_alpha: darken,
                    };
                    renderer.render_backdrop_and_hud(Some(&bd), &vfs, tex_pack, &hud_state, dw, dh);
                }
                window.swap();
                continue;
            }
        }

        // =========================================================================
        // IN-GAME MODE (`ActiveWorld` is loaded)
        // =========================================================================
        if matches!(
            overlay,
            AppOverlay::None
                | AppOverlay::Dialogue(_)
                | AppOverlay::Vats { .. }
                | AppOverlay::Lockpick(_)
                | AppOverlay::Terminal(_)
                | AppOverlay::Craft(_)
                | AppOverlay::PipBoy(_)
                | AppOverlay::WeaponMod(_)
                | AppOverlay::Loot(_)
                | AppOverlay::Pickpocket(_)
                | AppOverlay::Barter { .. }
                | AppOverlay::NpcRepair(_)
                | AppOverlay::CharGen(_)
                | AppOverlay::LevelUp(_)
                | AppOverlay::Caravan(_)
                | AppOverlay::Casino { .. }
        ) {
            play_time_secs += dt as f64;
        }

        let mut return_to_main_menu = false;
        let mut pending_load_slot: Option<SaveSlotId> = None;
        let mut trigger_autosave = false;

        {
            let ActiveWorld {
                scene,
                world_streamer,
                runtimes,
                radiant,
                director,
                pending_world_events,
                player,
                current_cell,
                world_edid,
                third_person,
                third_person_dist,
                player_actor,
                player_actor_key,
                player_anim,
                player_skin_bufs,
                player_last_pos,
                player_last_pos_valid,
                active_radio_station_id,
            } = active_world.as_mut().unwrap();

        director.first_person = Some(!*third_person);
        // Smooth scene cross-fade countdown
        if scene_fade_timer > 0.0 {
            scene_fade_timer = (scene_fade_timer - dt).max(0.0);
        }
        let max_decals = if renderer.render_tier().is_desktop() {
            DESKTOP_MAX_DECALS
        } else {
            HANDHELD_MAX_DECALS
        };
        let max_particles = if renderer.render_tier().is_desktop() {
            DESKTOP_MAX_PARTICLES
        } else {
            HANDHELD_MAX_PARTICLES
        };
        let max_gibs = if renderer.render_tier().is_desktop() {
            DESKTOP_MAX_GIBS
        } else {
            HANDHELD_MAX_GIBS
        };
        let max_casings = if renderer.render_tier().is_desktop() {
            DESKTOP_MAX_CASINGS
        } else {
            HANDHELD_MAX_CASINGS
        };
        let max_emit_dist = if renderer.render_tier().is_desktop() {
            2200.0
        } else {
            1100.0
        };
        if kill_cam.is_active()
            && (skip_wakeup_pressed
                || interact_pressed
                || jump_pressed
                || fire_pressed
                || nav_accept
                || nav_back
                || vats_pressed
                || toggle_pause)
        {
            kill_cam.cancel();
            kill_cam_target_idx = None;
            interact_pressed = false;
            jump_pressed = false;
            fire_pressed = false;
            vats_pressed = false;
        }
        let dt_sim = dt * kill_cam.time_scale();
        // Iconic Doc Mitchell Clinic Bed Wake-Up POV (~2.4s supine -> blink -> rise to bedside).
        // Pause the wake-up timer while a static opaque `IMAD` blackout covers the screen so the
        // eyelid animation is never swallowed behind solid black; pressing A/Enter/Space skips both
        // wake-up eyelids and any active heavy `IMAD` fade immediately.
        let mut wakeup_eyelid_alpha = 0.0f32;
        let static_blackout_active = director.imad_state.has_static_opaque_imad(&esm);
        let heavy_anim_fade_active = director.imad_state.has_animatable_fade(&esm, 0.25);
        if matches!(overlay, AppOverlay::None) && skip_wakeup_pressed {
            let skipped_fade = if heavy_anim_fade_active {
                director.imad_state.skip_animatable_fades(&esm)
            } else {
                false
            };
            let skipped_wakeup = wakeup_pov.is_some();
            if skipped_fade || skipped_wakeup {
                interact_pressed = false;
                jump_pressed = false;
            }
            if skipped_fade {
                log_imad_transitions(&mut prev_imad_ids, &director.imad_state.active_ids(), &esm);
            }
        }
        if let Some(wk) = wakeup_pov.as_mut() {
            if matches!(overlay, AppOverlay::None) {
                if skip_wakeup_pressed {
                    wk.skip();
                    let _ = wk.apply_to_player(player);
                    intro_banner_timer = 0.0;
                    let _ = director.imad_state.skip_animatable_fades(&esm);
                } else if static_blackout_active {
                    let sample = wk.sample();
                    wakeup_eyelid_alpha = sample.eyelid_alpha;
                } else {
                    wk.tick(dt);
                    let sample = wk.apply_to_player(player);
                    wakeup_eyelid_alpha = sample.eyelid_alpha;
                }
                if wk.finished {
                    wakeup_pov = None;
                    intro_banner_timer = 0.0;
                }
            }
        }
        let wakeup_active = wakeup_pov.is_some();
        if intro_banner_timer > 0.0 && !static_blackout_active {
            intro_banner_timer = (intro_banner_timer - dt).max(0.0);
        }

        // Analog L2/R2 trigger edges for firing, V.A.T.S. execute, or Pip-Boy Local Map zoom
        let r2_now = input.controller_trigger(&window, CONTROLLER_AXIS_TRIGGERRIGHT) > 0.35;
        let l2_now = input.controller_trigger(&window, CONTROLLER_AXIS_TRIGGERLEFT) > 0.35;
        let in_pipboy_map = matches!(&overlay, AppOverlay::PipBoy(pb) if pb.tab == PipBoyTab::Map);
        if r2_now && !prev_r2_pressed {
            if !modal_open && !wakeup_active {
                trigger_fire_held = true;
                fire_pressed = true;
            } else if in_vats {
                vats_execute = true;
            } else if in_pipboy_map {
                nav_take_all = true;
            } else if modal_open && !in_lockpick {
                nav_page_down = true;
            }
        }
        if l2_now && !prev_l2_pressed {
            if in_pipboy_map {
                nav_take_all = true;
            } else if modal_open && !in_lockpick {
                nav_page_up = true;
            }
        }
        // Require a gameplay press. A held menu/VATS trigger must not fire on exit.
        trigger_fire_held &= r2_now;
        if modal_open || wakeup_active || director.player_controls.fighting_disabled {
            mouse_fire_held = false;
            trigger_fire_held = false;
        }
        if trigger_fire_held || (mouse_fire_held && mouse_captured) {
            fire_pressed |= rpg.equipped_weapon.and_then(|id| esm.weapons.get(&id))
                .is_some_and(|w| w.combat.is_automatic());
        }
        prev_r2_pressed = r2_now;
        prev_l2_pressed = l2_now;

        // Pressing B (`toggle_pipboy`) while seated stands back up cleanly first!
        let raw_stand_attempt = toggle_pipboy || interact_pressed || jump_pressed || toggle_crouch;
        if matches!(overlay, AppOverlay::None) && player.is_seated && toggle_pipboy {
            if !director.player_controls.movement_disabled {
                player.stand_up();
                rpg.player_furniture_ref_id = None;
                crouch_toggled = false;
                toast_msg = Some((lang.pick("Stood up", "已起身").to_string(), now + 1.5));
            }
            toggle_pipboy = false;
        }
        if matches!(overlay, AppOverlay::None)
            && player.is_seated
            && director.player_controls.movement_disabled
            && raw_stand_attempt
            && toast_msg.is_none()
        {
            toast_msg = Some((
                lang.pick(
                    "Please wait for the scene to begin...",
                    "请稍候，等待对话开始...",
                )
                .to_string(),
                now + 2.2,
            ));
        }

        // Enforce authentic 7-flag `DisablePlayerControls` / `EnablePlayerControls` locks!
        let ctrl_flags = director.player_controls;
        if ctrl_flags.fighting_disabled {
            vats_pressed = false;
            fire_pressed = false;
            cycle_weapon_delta = 0;
        }
        if ctrl_flags.pipboy_disabled {
            toggle_pipboy = false;
            open_wait_menu = false;
        }
        if ctrl_flags.pipboy_disabled || ctrl_flags.journal_disabled {
            open_quests_tab = false;
            open_map_tab = false;
        }
        if ctrl_flags.activate_disabled {
            interact_pressed = false;
        }
        if ctrl_flags.sneaking_disabled {
            toggle_crouch = false;
        }
        if ctrl_flags.movement_disabled {
            jump_pressed = false;
        }

        // Open V.A.T.S. (`V` / Handheld `R1` in Walk mode)
        if !modal_open && vats_pressed {
            let cam = camera_from_player(&player, &scene, aim_fov);
            if let Some(mut vats) = VatsSession::try_open(
                cam.pos,
                cam.forward(),
                &esm,
                &scene,
                &runtimes,
                &rpg,
            ) {
                if let Some(pref_ref) = rpg.pending_vats_target.take() {
                    if let Some(ti) = vats
                        .targets
                        .iter()
                        .position(|&aidx| scene.actors.get(aidx).is_some_and(|a| a.form_id == pref_ref))
                    {
                        vats.selected_target = ti;
                    }
                }
                if rpg.draw_weapon() {
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                } else if rpg.equipped_weapon.is_none() && rpg.weapon_holstered {
                    rpg.weapon_holstered = false;
                }
                saved_capture_before_modal = mouse_captured;
                mouse_captured = false;
                window.set_relative_mouse(false);
                if let Some(sfx) = vats_enter_wav.as_deref() {
                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                }
                hint_dismissed_by_action = true;
                overlay = AppOverlay::Vats {
                    session: vats,
                    status: String::new(),
                };
            } else {
                toast_msg = Some((
                    lang.pick("No V.A.T.S. targets in range", "射程内没有 V.A.T.S. 目标").into(),
                    now + 2.0,
                ));
            }
        }

        // Toggle optional `--cheats` Trainer Overlay (`F1` / `L1 + R1 + Select`)
        if args.cheats && toggle_cheats {
            match overlay {
                AppOverlay::Cheats(_) => {
                    overlay = AppOverlay::None;
                    if saved_capture_before_modal {
                        mouse_captured = true;
                        window.set_relative_mouse(true);
                    }
                }
                AppOverlay::Death(_)
                | AppOverlay::SaveLoad(_)
                | AppOverlay::Settings(_)
                | AppOverlay::MessageBox(_)
                | AppOverlay::CharGen(_)
                | AppOverlay::Dialogue(_)
                | AppOverlay::Ending(_)
                | AppOverlay::IntroVideo(_) => {}
                _ => {
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    hint_dismissed_by_action = true;
                    overlay = AppOverlay::Cheats(CheatsOverlayState::default());
                }
            }
        }

        // Toggle Pause Menu (`Start` / `Esc`)
        if toggle_pause {
            match overlay {
                AppOverlay::Pause(_) => {
                    overlay = AppOverlay::None;
                    if saved_capture_before_modal {
                        mouse_captured = true;
                        window.set_relative_mouse(true);
                    }
                }
                AppOverlay::Death(_)
                | AppOverlay::SaveLoad(_)
                | AppOverlay::Settings(_)
                | AppOverlay::MessageBox(_)
                | AppOverlay::CharGen(_)
                | AppOverlay::Dialogue(_)
                | AppOverlay::Ending(_)
                | AppOverlay::IntroVideo(_) => {}
                _ => {
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    hint_dismissed_by_action = true;
                    overlay = AppOverlay::Pause(PauseMenuState::with_cheats(args.cheats));
                }
            }
        }

        // Open Wait Anywhere Modal (`T` hotkey when outdoors/safe)
        if !modal_open && !wakeup_active && open_wait_menu {
            let nearby_hostile = runtimes.iter().any(|rt| {
                rt.is_alive_active()
                    && rt.hostile
                    && rt.pos.sub(player.foot_pos).length() < 900.0
            });
            if nearby_hostile {
                toast_msg = Some((
                    lang.pick(
                        "You cannot wait when enemies are nearby.",
                        "附近有敌人，无法原地等待！",
                    )
                    .to_string(),
                    now + 2.4,
                ));
            } else {
                saved_capture_before_modal = mouse_captured;
                mouse_captured = false;
                window.set_relative_mouse(false);
                overlay = AppOverlay::SleepWait(SleepWaitState::new_wait(
                    &scene.display_name,
                    hour,
                ));
            }
        }

        // Toggle Pip-Boy 3000 (`B` / `Tab` / `P`), open Quests DATA (`Select` / `J`), or Local Map (`M`)
        if toggle_pipboy || open_quests_tab || open_map_tab {
            match overlay {
                AppOverlay::PipBoy(_) if toggle_pipboy => {
                    if let Some(sfx) = pipboy_close_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.65);
                    }
                    overlay = AppOverlay::None;
                    if saved_capture_before_modal {
                        mouse_captured = true;
                        window.set_relative_mouse(true);
                    }
                }
                AppOverlay::PipBoy(ref mut pb) if open_quests_tab => {
                    pb.tab = PipBoyTab::Data;
                }
                AppOverlay::PipBoy(ref mut pb) if open_map_tab => {
                    pb.tab = PipBoyTab::Map;
                }
                AppOverlay::Pause(_)
                | AppOverlay::Cheats(_)
                | AppOverlay::Death(_)
                | AppOverlay::SaveLoad(_)
                | AppOverlay::Settings(_)
                | AppOverlay::MessageBox(_)
                | AppOverlay::CharGen(_)
                | AppOverlay::Dialogue(_)
                | AppOverlay::SleepWait(_)
                | AppOverlay::Ending(_)
                | AppOverlay::IntroVideo(_) => {}
                _ => {
                    if !rpg.has_pipboy {
                        let msg = lang
                            .pick(
                                "You don't have a Pip-Boy yet.",
                                "你还没有哔哔小子",
                            )
                            .to_string();
                        if let Some(sfx) = ui_ok_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.55);
                        }
                        corner_notifs.push((msg.clone(), now + 3.4));
                        toast_msg = Some((msg, now + 3.0));
                    } else {
                        if let Some(sfx) = pipboy_open_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.65);
                        }
                        audio.stop_voice();
                        if let Some(dc) = &mut dialogue_cam {
                            dc.restoring = true;
                        }
                        saved_capture_before_modal = mouse_captured;
                        mouse_captured = false;
                        window.set_relative_mouse(false);
                        hint_dismissed_by_action = true;
                        let mut pb = PipBoyState::default();
                        if open_quests_tab {
                            pb.tab = PipBoyTab::Data;
                            pb.data_selected = 0;
                        } else if open_map_tab {
                            pb.tab = PipBoyTab::Map;
                        }
                        overlay = AppOverlay::PipBoy(pb);
                    }
                }
            }
        }

        // Handle Quick Save (F5)
        if quick_save_pressed {
            let (qtitle, _) = rpg.active_quest_objective_text(&esm);
            let sd = SaveData::from_runtime(
                current_cell,
                world_edid,
                player.foot_pos.to_array(),
                player.yaw_deg,
                player.pitch_deg,
                player.walk_mode,
                hour,
                &rpg,
            )
            .with_live_actors(scene, runtimes, &esm)
            .with_metadata(
                SaveSlotId::Quicksave.label_en(),
                scene.display_name.clone(),
                qtitle,
                play_time_secs as u64,
                now_unix_secs(),
            )
            .with_loaded_plugins(&esm.loaded_plugins);
            let res = SaveManager::quicksave(saves.synced_dir(), args.save_path.as_deref(), &sd);
            match res {
                Ok(_) => {
                    toast_msg = Some((
                        lang.pick("Quick Saved", "已快速存档").into(),
                        now + 2.2,
                    ))
                }
                Err(e) => toast_msg = Some((
                    match lang {
                        UiLang::En => format!("Save Failed: {e}"),
                        UiLang::Zh => format!("存档失败: {e}"),
                    },
                    now + 3.0,
                )),
            }
        }

        // Process active modal overlay controls
        let mut pending_quick_load = quick_load_pressed;
        let mut pending_cheat_teleport: Option<(String, String, String)> = None;
        let mut pending_world_fast_travel: Option<FastTravelDestination> = None;
        let mut close_overlay = false;
        let mut next_overlay_override: Option<AppOverlay> = None;
        let mut pending_unlock_door: Option<usize> = None;
        let mut deferred_dir_out = DirectorTickOutput::default();
        let prev_equipped_weapon = rpg.equipped_weapon;
        match &mut overlay {
            AppOverlay::MessageBox(mb) => {
                let n = mb.buttons.len().max(1);
                if (nav_left || nav_up) && n > 1 {
                    mb.selected = if mb.selected == 0 { n - 1 } else { mb.selected - 1 };
                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                    }
                } else if (nav_right || nav_down) && n > 1 {
                    mb.selected = (mb.selected + 1) % n;
                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                    }
                } else if nav_accept || (nav_back && n == 1) {
                    if let Some(sfx) = ui_ok_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.68);
                    }
                    let button = mb.button_indices.get(mb.selected).copied().unwrap_or(mb.selected as i32);
                    director.notify_mesg_button(button);
                    close_overlay = true;
                }
            }
            AppOverlay::Dialogue(sess) => {
                // Authentic Fallout Dialogue Close-Up Camera + smooth NPC face-turn!
                if let Some(dc) = dialogue_cam {
                    if !dc.restoring && dc.actor_idx < runtimes.len() && dc.actor_idx < scene.actors.len() {
                        let actor = &scene.actors[dc.actor_idx];
                        let rt = &mut runtimes[dc.actor_idx];
                        let tgt = compute_dialogue_camera_target(
                            player.eye_pos(),
                            rt.pos,
                            rt.world_aabb,
                            actor.is_creature,
                        );
                        apply_actor_gaze_toward(rt, actor, player.eye_pos(), dt, 7.5);
                        rt.slew_head_gaze(dt);
                        player.yaw_deg = slew_angle_deg(player.yaw_deg, tgt.cam_yaw_deg, dt * 7.5);
                        player.pitch_deg = (player.pitch_deg
                            + (tgt.cam_pitch_deg - player.pitch_deg) * (dt * 7.5).min(1.0))
                        .clamp(-45.0, 45.0);
                        let focus_boost = (rt.lip_pose.jaw_open * 0.65).clamp(0.0, 0.8);
                        aim_fov += ((tgt.cam_fov_deg - focus_boost) - aim_fov) * (dt * 7.5).min(1.0);
                    }
                }
                if let Some(finished) = audio.take_finished_dialogue() {
                    let current = sess.current_voice_line().map(|(_, _, id, n)| (id, n));
                    if !nav_accept && !nav_back && dialogue_text_page == 0 && !nav_page_down
                        && current == Some(finished) && sess.advance_page()
                    {
                        play_dialogue_voice_line(sess, &esm, packed.as_ref(), &vfs, &mut audio);
                    }
                }
                let cur_dlg_key = (sess.current_info_id, sess.current_page);
                if cur_dlg_key != dialogue_text_key {
                    dialogue_text_key = cur_dlg_key;
                    dialogue_text_page = 0;
                }
                if nav_page_up {
                    dialogue_text_page = dialogue_text_page.saturating_sub(1);
                }
                if nav_page_down {
                    dialogue_text_page = dialogue_text_page.saturating_add(1);
                }
                if nav_back && dialogue_allows_back_exit(sess, director.player_controls) {
                    audio.stop_voice();
                    let end_rep = sess.flush_end_scripts(&esm, &mut rpg, hour);
                    let end_out = director.ingest_external_report(
                        end_rep,
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
                    deferred_dir_out.merge(end_out);
                    close_overlay = true;
                } else if nav_up && !sess.choices.is_empty() {
                    sess.selected = if sess.selected == 0 {
                        sess.choices.len() - 1
                    } else {
                        sess.selected - 1
                    };
                } else if nav_down && !sess.choices.is_empty() {
                    sess.selected = (sess.selected + 1) % sess.choices.len();
                } else if nav_accept {
                    let prev_level = rpg.level;
                    let outcome = sess.choose_selected_with_scripts(&esm, &mut rpg, hour);
                    let xp_awarded = outcome.script_report.xp_awarded;
                    let last_msg = outcome.script_report.messages.last().cloned();
                    let dlg_dir_out = director.ingest_external_report(
                        outcome.script_report,
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
                    deferred_dir_out.merge(dlg_dir_out);
                    for rb in rpg.pending_reputation_banners.drain(..) {
                        reputation_banner = Some((rb, now + 4.5));
                    }
                    if rpg.level > prev_level {
                        if let Some(sfx) = levelup_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.85);
                        }
                    }
                    if let Some(msg) = last_msg {
                        corner_notifs.push((msg.clone(), now + 3.8));
                        toast_msg = Some((msg, now + 3.2));
                    } else if xp_awarded > 0 {
                        let xpm = format!("+{xp_awarded} XP");
                        corner_notifs.push((xpm.clone(), now + 3.0));
                        toast_msg = Some((xpm, now + 2.4));
                    }
                    if let Some(disc) = outcome.open_barter_discount {
                        audio.stop_voice();
                        let end_rep = sess.flush_end_scripts(&esm, &mut rpg, hour);
                        let end_out = director.ingest_external_report(
                            end_rep,
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                            player.foot_pos,
                            hour,
                        );
                        deferred_dir_out.merge(end_out);
                        if let Some(dc) = &mut dialogue_cam {
                            dc.restoring = true;
                        }
                        let b = BarterSession::open(
                            &esm,
                            &mut rpg,
                            sess.speaker_base_id,
                            &sess.speaker_name,
                            disc,
                        );
                        next_overlay_override = Some(AppOverlay::Barter {
                            session: b,
                            status: String::new(),
                            qty: 1,
                        });
                    } else if outcome.open_repair_menu {
                        audio.stop_voice();
                        let end_rep = sess.flush_end_scripts(&esm, &mut rpg, hour);
                        let end_out = director.ingest_external_report(
                            end_rep,
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                            player.foot_pos,
                            hour,
                        );
                        deferred_dir_out.merge(end_out);
                        deferred_dir_out.open_repair_menu = false;
                        if let Some(dc) = &mut dialogue_cam {
                            dc.restoring = true;
                        }
                        let mut nr = NpcRepairSession::open(
                            &esm,
                            sess.speaker_base_id,
                            &sess.speaker_name,
                        );
                        if sess.speaker_base_id == 0 {
                            nr = NpcRepairSession::open_with_cap(0, &sess.speaker_name, 60);
                        }
                        next_overlay_override = Some(AppOverlay::NpcRepair(nr));
                    } else if outcome.closed {
                        audio.stop_voice();
                        let end_rep = sess.flush_end_scripts(&esm, &mut rpg, hour);
                        let end_out = director.ingest_external_report(
                            end_rep,
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                            player.foot_pos,
                            hour,
                        );
                        deferred_dir_out.merge(end_out);
                        close_overlay = true;
                    } else {
                        // Play the voice line for the newly advanced page or topic response!
                        audio.stop_voice();
                        play_dialogue_voice_line(sess, &esm, packed.as_ref(), &vfs, &mut audio);
                    }
                }
            }
            AppOverlay::CharGen(cg) => {
                let hook_mode = cg.hook_mode;
                if cg.step == 0 {
                    if nav_back {
                        close_overlay = true;
                    } else {
                        if nav_up {
                            cg.special_selected = if cg.special_selected == 0 {
                                6
                            } else {
                                cg.special_selected - 1
                            };
                            cg.status.clear();
                        }
                        if nav_down {
                            cg.special_selected = (cg.special_selected + 1) % 7;
                            cg.status.clear();
                        }
                        if nav_left {
                            let v = &mut cg.special[cg.special_selected];
                            if *v > 1 {
                                *v -= 1;
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                            }
                            cg.status.clear();
                        }
                        if nav_right {
                            let rem = cg.points_remaining();
                            let v = &mut cg.special[cg.special_selected];
                            if rem > 0 && *v < 10 {
                                *v += 1;
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                            }
                            cg.status.clear();
                        }
                        if nav_accept {
                            if cg.points_remaining() == 0 {
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.65);
                                }
                                if matches!(hook_mode, Some(CharGenHookRequest::Special { .. })) {
                                    rpg.special = cg.special;
                                    rpg.recompute_derived_vitals();
                                    toast_msg = Some((
                                        lang.pick(
                                            "S.P.E.C.I.A.L. confirmed on Vigor Tester!",
                                            "活力测试机 S.P.E.C.I.A.L. 属性已确认！",
                                        )
                                        .to_string(),
                                        now + 2.6,
                                    ));
                                    close_overlay = true;
                                } else {
                                    cg.step = 1;
                                    cg.status.clear();
                                }
                            } else {
                                cg.status = match lang {
                                    UiLang::En => format!(
                                        "Spend all {} remaining S.P.E.C.I.A.L. points first!",
                                        cg.points_remaining()
                                    ),
                                    UiLang::Zh => format!(
                                        "请先分配完剩余的 {} 点基础属性!",
                                        cg.points_remaining()
                                    ),
                                };
                            }
                        }
                    }
                } else if cg.step == 1 {
                    // Step 2: 3 Tag Skills (pre-populated from `VCG01TestSCRIPT` in hook mode!)
                    if nav_back {
                        if hook_mode.is_some() {
                            rpg.tag_skills = cg.tag_skills;
                            rpg.recompute_derived_vitals();
                            close_overlay = true;
                        } else {
                            cg.step = 0;
                            cg.status.clear();
                        }
                    } else {
                        if nav_up {
                            cg.skill_selected = if cg.skill_selected == 0 {
                                12
                            } else {
                                cg.skill_selected - 1
                            };
                        }
                        if nav_down {
                            cg.skill_selected = (cg.skill_selected + 1) % 13;
                        }
                        if nav_left && cg.skill_selected >= 7 {
                            cg.skill_selected -= 7;
                        }
                        if nav_right && cg.skill_selected < 6 {
                            cg.skill_selected += 7;
                        }
                        let tagged_now = cg.tag_skills.iter().filter(|&&b| b).count();
                        let advance_step3 = nav_take_all || (return_pressed && tagged_now == 3);
                        if nav_accept && !advance_step3 {
                            let idx = cg.skill_selected;
                            if cg.tag_skills[idx] {
                                cg.tag_skills[idx] = false;
                                cg.status.clear();
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                            } else if tagged_now < 3 {
                                cg.tag_skills[idx] = true;
                                cg.status.clear();
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.55);
                                }
                            } else {
                                cg.status = lang
                                    .pick(
                                        "3 Tag Skills chosen! Press [Enter/X] to confirm.",
                                        "已选满 3 项专长! 按 [Enter/X] 确认继续。",
                                    )
                                    .to_string();
                            }
                        }
                        if advance_step3 {
                            let count = cg.tag_skills.iter().filter(|&&b| b).count();
                            if count == 3 {
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.65);
                                }
                                if matches!(hook_mode, Some(CharGenHookRequest::TagSkills { .. })) {
                                    rpg.tag_skills = cg.tag_skills;
                                    rpg.recompute_derived_vitals();
                                    toast_msg = Some((
                                        lang.pick(
                                            "Tag Skills confirmed!",
                                            "专长技能已确认！",
                                        )
                                        .to_string(),
                                        now + 2.4,
                                    ));
                                    close_overlay = true;
                                } else {
                                    cg.step = 2;
                                    cg.status.clear();
                                }
                            } else {
                                cg.status = match lang {
                                    UiLang::En => {
                                        format!("Select {} more Tag Skill(s) first.", 3 - count)
                                    }
                                    UiLang::Zh => {
                                        format!("请再选择 {} 项专长技能。", 3 - count)
                                    }
                                };
                            }
                        }
                    }
                } else {
                    // Step 3: Courier Name (presets + custom typing) & up to 2 classic FNV Traits
                    let name_only_hook = matches!(
                        hook_mode,
                        Some(CharGenHookRequest::Name | CharGenHookRequest::Race)
                    );
                    if backspace_pressed && (cg.step3_selected == 0 || cg.custom_name_editing) {
                        cg.custom_name_editing = true;
                        cg.name_preset_idx = 3;
                        cg.courier_name.pop();
                        cg.status.clear();
                    } else if !typed_chars.is_empty() {
                        if !cg.custom_name_editing {
                            cg.custom_name_editing = true;
                            cg.name_preset_idx = 3;
                            cg.courier_name.clear();
                        }
                        for ch in typed_chars.drain(..) {
                            if cg.courier_name.chars().count() < 24 {
                                cg.courier_name.push(ch);
                            }
                        }
                        cg.status.clear();
                    } else if cg.custom_name_editing {
                        if nav_up {
                            cg.vkbd_cursor = vkbd_move(cg.vkbd_cursor, 0, -1);
                        } else if nav_down {
                            cg.vkbd_cursor = vkbd_move(cg.vkbd_cursor, 0, 1);
                        } else if nav_left {
                            cg.vkbd_cursor = vkbd_move(cg.vkbd_cursor, -1, 0);
                        } else if nav_right {
                            cg.vkbd_cursor = vkbd_move(cg.vkbd_cursor, 1, 0);
                        } else if nav_take_all {
                            cg.custom_name_editing = false;
                        } else if nav_accept {
                            match vkbd_activate(cg.vkbd_cursor, &mut cg.courier_name, 24) {
                                VkbdAction::Confirm => {
                                    cg.custom_name_editing = false;
                                }
                                VkbdAction::Inserted | VkbdAction::Deleted => {
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.38);
                                    }
                                }
                                VkbdAction::NoOp => {}
                            }
                        } else if nav_back {
                            if cg.courier_name.pop().is_none() {
                                cg.custom_name_editing = false;
                            }
                        }
                        cg.status.clear();
                    } else if nav_back {
                        if hook_mode.is_some() {
                            if matches!(hook_mode, Some(CharGenHookRequest::Race)) {
                                let mm_out = director.dispatch_menu_mode(
                                    1036,
                                    dt,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
                                deferred_dir_out.merge(mm_out);
                            }
                            close_overlay = true;
                        } else {
                            cg.step = 1;
                            cg.status.clear();
                        }
                    } else {
                        let total_rows = 1 + cg.trait_rows.len();
                        if !name_only_hook && total_rows > 1 {
                            if nav_up {
                                cg.step3_selected = if cg.step3_selected == 0 {
                                    total_rows - 1
                                } else {
                                    cg.step3_selected - 1
                                };
                                cg.status.clear();
                            }
                            if nav_down {
                                cg.step3_selected = (cg.step3_selected + 1) % total_rows;
                                cg.status.clear();
                            }
                        }
                        let confirm_now = nav_take_all
                            || return_pressed
                            || (name_only_hook && nav_accept && cg.name_preset_idx < 3);
                        if !confirm_now {
                            if cg.step3_selected == 0 {
                                if nav_left {
                                    cg.cycle_name_preset(-1, lang);
                                    cg.vkbd_cursor = 0;
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                                    }
                                }
                                if nav_right {
                                    cg.cycle_name_preset(1, lang);
                                    cg.vkbd_cursor = 0;
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                                    }
                                }
                                if nav_center_map || (nav_accept && cg.name_preset_idx == 3) {
                                    cg.name_preset_idx = 3;
                                    cg.custom_name_editing = true;
                                    cg.vkbd_cursor = 0;
                                } else if nav_accept && !name_only_hook && total_rows > 1 {
                                    cg.step3_selected = 1;
                                }
                            } else if nav_accept {
                                let tid = (cg.step3_selected - 1).min(cg.trait_rows.len().saturating_sub(1));
                                let count = cg.trait_rows.iter().filter(|r| r.picked).count();
                                if let Some(row) = cg.trait_rows.get_mut(tid) {
                                    if row.picked {
                                        row.picked = false;
                                        cg.status.clear();
                                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.45);
                                        }
                                    } else if count < 2 {
                                        row.picked = true;
                                        cg.status.clear();
                                        if let Some(sfx) = ui_ok_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.55);
                                        }
                                    } else {
                                        cg.status = lang
                                            .pick(
                                                "Max 2 Traits selected! Press [Enter/X] to confirm.",
                                                "最多选择 2 项特质! 按 [Enter/X] 确认完成。",
                                            )
                                            .to_string();
                                    }
                                }
                            }
                        }

                        if confirm_now {
                            match hook_mode {
                                Some(CharGenHookRequest::Name) => {
                                    let trimmed = cg.courier_name.trim();
                                    if !trimmed.is_empty() {
                                        rpg.courier_name = trimmed.to_string();
                                    }
                                    if let Some(sfx) = ui_ok_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.72);
                                    }
                                    close_overlay = true;
                                }
                                Some(CharGenHookRequest::Race) => {
                                    let trimmed = cg.courier_name.trim();
                                    if !trimmed.is_empty() {
                                        rpg.courier_name = trimmed.to_string();
                                    }
                                    let mm_out = director.dispatch_menu_mode(
                                        1036,
                                        dt,
                                        scene,
                                        &esm,
                                        &mut rpg,
                                        radiant,
                                        runtimes,
                                        player.foot_pos,
                                        hour,
                                    );
                                    deferred_dir_out.merge(mm_out);
                                    if let Some(sfx) = ui_ok_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.72);
                                    }
                                    close_overlay = true;
                                }
                                Some(CharGenHookRequest::Traits) | None => {
                                    let chosen = cg.chosen_traits();
                                    rpg.apply_chargen_full(
                                        cg.special,
                                        cg.tag_skills,
                                        cg.courier_name.clone(),
                                        chosen,
                                    );
                                    cg.sync_esm_traits(&mut rpg);
                                    if let Some(sfx) = levelup_wav.as_deref().or(ui_ok_wav.as_deref()) {
                                        audio.play_vfs_wav(&vfs, sfx, 0.8);
                                    }
                                    let msg = if let Some(ww) = rpg.wild_wasteland_toast("chargen", lang.is_zh()) {
                                        ww.to_string()
                                    } else if lang.is_zh() {
                                        format!("信使档案「{}」建角完成！属性与特质已生效", rpg.courier_name)
                                    } else {
                                        format!("Courier '{}' Confirmed! S.P.E.C.I.A.L., Tags & Traits active", rpg.courier_name)
                                    };
                                    toast_msg = Some((msg, now + 3.4));
                                    close_overlay = true;
                                }
                                _ => {
                                    close_overlay = true;
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::LevelUp(lu) => {
                if lu.step == 0 {
                    if nav_back {
                        close_overlay = true;
                    } else {
                        if nav_up {
                            lu.skill_selected = if lu.skill_selected == 0 {
                                12
                            } else {
                                lu.skill_selected - 1
                            };
                        }
                        if nav_down {
                            lu.skill_selected = (lu.skill_selected + 1) % 13;
                        }
                        if nav_left {
                            let idx = lu.skill_selected;
                            if lu.added_skills[idx] > 0 {
                                lu.added_skills[idx] -= 1;
                                lu.points_remaining += 1;
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                            }
                        }
                        if nav_right {
                            let idx = lu.skill_selected;
                            let cur = lu.base_skills[idx] as u16 + lu.added_skills[idx] as u16;
                            if lu.points_remaining > 0 && cur < 100 {
                                lu.added_skills[idx] += 1;
                                lu.points_remaining -= 1;
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                            }
                        }
                        if nav_accept {
                            if lu.points_remaining == 0 {
                                if lu.has_pending_perk {
                                    lu.step = 1;
                                    lu.status.clear();
                                    if let Some(sfx) = ui_ok_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.65);
                                    }
                                } else {
                                    let _ = rpg.apply_level_up(lu.added_skills, None);
                                    if let Some(sfx) =
                                        levelup_wav.as_deref().or(ui_ok_wav.as_deref())
                                    {
                                        audio.play_vfs_wav(&vfs, sfx, 0.8);
                                    }
                                    toast_msg = Some((
                                        lang
                                            .pick("Skill Points Applied!", "技能点数分配完成!")
                                            .to_string(),
                                        now + 2.6,
                                    ));
                                    close_overlay = true;
                                }
                            } else {
                                lu.status = match lang {
                                    UiLang::En => format!(
                                        "Allocate {} remaining skill point(s) first.",
                                        lu.points_remaining
                                    ),
                                    UiLang::Zh => format!(
                                        "请先分配剩余的 {} 点技能点。",
                                        lu.points_remaining
                                    ),
                                };
                            }
                        }
                    }
                } else if nav_back {
                    if rpg.pending_skill_points > 0 {
                        lu.step = 0;
                        lu.status.clear();
                    } else {
                        close_overlay = true;
                    }
                } else {
                    let perk_len = if !lu.esm_perks.is_empty() {
                        lu.esm_perks.len()
                    } else {
                        Perk::ALL.len()
                    };
                    if nav_up && perk_len > 0 {
                        lu.perk_selected = if lu.perk_selected == 0 {
                            perk_len - 1
                        } else {
                            lu.perk_selected - 1
                        };
                    }
                    if nav_down && perk_len > 0 {
                        lu.perk_selected = (lu.perk_selected + 1) % perk_len;
                    }
                    if nav_accept {
                        let pname = if let Some(ep) = lu.esm_perks.get(lu.perk_selected) {
                            let _ = rpg.apply_level_up_with_esm(
                                &esm,
                                lu.added_skills,
                                Some(ep.form_id),
                                None,
                            );
                            ep.name.clone()
                        } else {
                            let chosen = Perk::ALL
                                .get(lu.perk_selected)
                                .copied()
                                .unwrap_or(Perk::Toughness);
                            let _ = rpg.apply_level_up_with_esm(
                                &esm,
                                lu.added_skills,
                                None,
                                Some(chosen),
                            );
                            lang.perk_name(chosen.id()).to_string()
                        };
                        if let Some(sfx) = levelup_wav.as_deref().or(ui_ok_wav.as_deref()) {
                            audio.play_vfs_wav(&vfs, sfx, 0.85);
                        }
                        toast_msg = Some((
                            match lang {
                                UiLang::En => format!("Level-Up Complete! Perk: {pname}"),
                                UiLang::Zh => format!("升级加点完成! 获得专长: {pname}"),
                            },
                            now + 3.0,
                        ));
                        close_overlay = true;
                    }
                }
            }
            AppOverlay::PipBoy(pb) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if let Some(t) = tab_direct {
                        pb.tab = t;
                    }
                    if nav_tab_prev {
                        pb.tab = match pb.tab {
                            PipBoyTab::Stats => PipBoyTab::Map,
                            PipBoyTab::Items => PipBoyTab::Stats,
                            PipBoyTab::Data => PipBoyTab::Items,
                            PipBoyTab::Map => PipBoyTab::Data,
                        };
                    }
                    if nav_tab_next {
                        pb.tab = match pb.tab {
                            PipBoyTab::Stats => PipBoyTab::Items,
                            PipBoyTab::Items => PipBoyTab::Data,
                            PipBoyTab::Data => PipBoyTab::Map,
                            PipBoyTab::Map => PipBoyTab::Stats,
                        };
                    }
                    match pb.tab {
                        PipBoyTab::Stats => {
                            if nav_left {
                                pb.stats_sub = if pb.stats_sub == 0 { 4 } else { pb.stats_sub - 1 };
                                pb.stats_selected = 0;
                                pb.status.clear();
                            }
                            if nav_right {
                                pb.stats_sub = (pb.stats_sub + 1) % 5;
                                pb.stats_selected = 0;
                                pb.status.clear();
                            }
                            let sub_len = match pb.stats_sub {
                                0 => rpg.active_effects.iter().filter(|e| e.remaining_secs > 0.0).count(),
                                1 => 7,
                                2 => 13,
                                3 => collect_pipboy_perk_rows(&esm, &rpg, lang).len(),
                                _ => collect_reputation_standings(&esm, &rpg).len(),
                            };
                            if sub_len > 0 {
                                if pb.stats_selected >= sub_len {
                                    pb.stats_selected = sub_len - 1;
                                }
                                if nav_up {
                                    pb.stats_selected = if pb.stats_selected == 0 {
                                        sub_len - 1
                                    } else {
                                        pb.stats_selected - 1
                                    };
                                }
                                if nav_down {
                                    pb.stats_selected = (pb.stats_selected + 1) % sub_len;
                                }
                            } else {
                                pb.stats_selected = 0;
                            }
                            if nav_accept && rpg.has_pending_level_up() {
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.65);
                                }
                                next_overlay_override = Some(AppOverlay::LevelUp(
                                    LevelUpOverlayState::from_rpg_with_esm(
                                        &esm,
                                        &rpg,
                                        scene.cell_form_id,
                                        lang,
                                    ),
                                ));
                            }
                        }
                        PipBoyTab::Items => {
                            let n_cats = ItemCategory::ALL_TABS.len();
                            if nav_left {
                                pb.item_cat_idx = (pb.item_cat_idx + n_cats - 1) % n_cats;
                                pb.item_selected = 0;
                                pb.item_qty = 1;
                                pb.status.clear();
                            }
                            if nav_right {
                                pb.item_cat_idx = (pb.item_cat_idx + 1) % n_cats;
                                pb.item_selected = 0;
                                pb.item_qty = 1;
                                pb.status.clear();
                            }
                            let ids = filtered_inventory_ids(&esm, &rpg, pb.item_cat_idx);
                            if !ids.is_empty() {
                                if pb.item_selected >= ids.len() {
                                    pb.item_selected = ids.len() - 1;
                                }
                                if nav_up {
                                    pb.item_selected = if pb.item_selected == 0 {
                                        ids.len() - 1
                                    } else {
                                        pb.item_selected - 1
                                    };
                                    pb.item_qty = 1;
                                    pb.status.clear();
                                }
                                if nav_down {
                                    pb.item_selected = (pb.item_selected + 1) % ids.len();
                                    pb.item_qty = 1;
                                    pb.status.clear();
                                }
                                let sel_cnt = rpg.item_count(ids[pb.item_selected]).max(1);
                                pb.item_qty = pb.item_qty.clamp(1, sel_cnt);
                                if nav_page_up {
                                    pb.item_qty = step_quantity(pb.item_qty, sel_cnt, -1);
                                }
                                if nav_page_down {
                                    pb.item_qty = step_quantity(pb.item_qty, sel_cnt, 1);
                                }
                                if nav_accept {
                                    let fid = ids[pb.item_selected];
                                    let prev_weapon = rpg.equipped_weapon;
                                    let prev_armor = rpg.equipped_armor;
                                    match rpg.equip_or_use(&esm, fid) {
                                        UseItemOutcome::EquippedWeapon(name) => {
                                            if let Some(old_fid) = prev_weapon.filter(|&id| id != fid) {
                                                let _ = director.on_item_unequip(
                                                    old_fid,
                                                    PLAYER_REF_ID,
                                                    scene,
                                                    &esm,
                                                    &mut rpg,
                                                    radiant,
                                                    runtimes,
                                                    player.foot_pos,
                                                    hour,
                                                );
                                            }
                                            let _ = director.on_item_equip(
                                                fid,
                                                PLAYER_REF_ID,
                                                scene,
                                                &esm,
                                                &mut rpg,
                                                radiant,
                                                runtimes,
                                                player.foot_pos,
                                                hour,
                                            );
                                            renderer.set_viewmodel_weapon(
                                                &vfs,
                                                tex_pack,
                                                mesh_pack,
                                                active_viewmodel_model(&esm, &rpg),
                                                args.max_tex,
                                                args.compact_tex,
                                            );
                                            let eq_sid = esm.weapons.get(&fid).and_then(|w| w.equip_sound_id);
                                            play_soun_or_path(
                                                &mut audio,
                                                &vfs,
                                                &esm,
                                                eq_sid,
                                                None,
                                                None,
                                                false,
                                                0.72,
                                                AudioBus::Sfx,
                                                make_audio_listener(player, hour),
                                            );
                                            let msg = match lang {
                                                UiLang::En => format!("Equipped {name}"),
                                                UiLang::Zh => format!("已装备 {name}"),
                                            };
                                            pb.status = msg.clone();
                                            toast_msg = Some((msg, now + 2.0));
                                        }
                                        UseItemOutcome::UnequippedWeapon(name) => {
                                            let _ = director.on_item_unequip(
                                                fid,
                                                PLAYER_REF_ID,
                                                scene,
                                                &esm,
                                                &mut rpg,
                                                radiant,
                                                runtimes,
                                                player.foot_pos,
                                                hour,
                                            );
                                            renderer.set_viewmodel_weapon(
                                                &vfs,
                                                tex_pack,
                                                mesh_pack,
                                                None,
                                                args.max_tex,
                                                args.compact_tex,
                                            );
                                            let msg = match lang {
                                                UiLang::En => format!("Unequipped {name}"),
                                                UiLang::Zh => format!("已卸下 {name}"),
                                            };
                                            pb.status = msg.clone();
                                            toast_msg = Some((msg, now + 2.0));
                                        }
                                        UseItemOutcome::EquippedArmor(name) => {
                                            if let Some(old_fid) = prev_armor.filter(|&id| id != fid) {
                                                let _ = director.on_item_unequip(
                                                    old_fid,
                                                    PLAYER_REF_ID,
                                                    scene,
                                                    &esm,
                                                    &mut rpg,
                                                    radiant,
                                                    runtimes,
                                                    player.foot_pos,
                                                    hour,
                                                );
                                            }
                                            let _ = director.on_item_equip(
                                                fid,
                                                PLAYER_REF_ID,
                                                scene,
                                                &esm,
                                                &mut rpg,
                                                radiant,
                                                runtimes,
                                                player.foot_pos,
                                                hour,
                                            );
                                            sync_scene_disguise_reactions(
                                                &esm, &mut rpg, scene, runtimes,
                                            );
                                            if let Some(ev) = rpg.take_disguise_event() {
                                                let dmsg = ev.toast(lang.is_zh());
                                                corner_notifs.push((dmsg.clone(), now + 4.2));
                                                toast_msg = Some((dmsg, now + 3.2));
                                            } else {
                                                let msg = match lang {
                                                    UiLang::En => format!("Equipped {name}"),
                                                    UiLang::Zh => format!("已装备 {name}"),
                                                };
                                                pb.status = msg.clone();
                                                toast_msg = Some((msg, now + 2.0));
                                            }
                                        }
                                        UseItemOutcome::UnequippedArmor(name) => {
                                            let _ = director.on_item_unequip(
                                                fid,
                                                PLAYER_REF_ID,
                                                scene,
                                                &esm,
                                                &mut rpg,
                                                radiant,
                                                runtimes,
                                                player.foot_pos,
                                                hour,
                                            );
                                            sync_scene_disguise_reactions(
                                                &esm, &mut rpg, scene, runtimes,
                                            );
                                            if let Some(ev) = rpg.take_disguise_event() {
                                                let dmsg = ev.toast(lang.is_zh());
                                                corner_notifs.push((dmsg.clone(), now + 4.2));
                                                toast_msg = Some((dmsg, now + 3.2));
                                            } else {
                                                let msg = match lang {
                                                    UiLang::En => format!("Unequipped {name}"),
                                                    UiLang::Zh => format!("已卸下 {name}"),
                                                };
                                                pb.status = msg.clone();
                                                toast_msg = Some((msg, now + 2.0));
                                            }
                                        }
                                        UseItemOutcome::Healed {
                                            name,
                                            amount,
                                            hot_heal_total,
                                            rads_delta,
                                            h2o_delta,
                                            fod_delta,
                                            slp_delta,
                                            buffs,
                                            limbs_healed,
                                        } => {
                                            let _ = director.enqueue_script_effects_for_form(
                                                PLAYER_REF_ID,
                                                0x0000_0007,
                                                fid,
                                                &esm,
                                                &mut rpg,
                                            );
                                            let alch_sid = esm
                                                .alchs
                                                .get(&fid)
                                                .and_then(|a| a.withdrawal_effect_id);
                                            play_soun_or_path(
                                                &mut audio,
                                                &vfs,
                                                &esm,
                                                alch_sid,
                                                heal_wav.as_deref(),
                                                None,
                                                false,
                                                0.70,
                                                AudioBus::Sfx,
                                                make_audio_listener(player, hour),
                                            );
                                            let mut parts: Vec<String> = Vec::new();
                                            if amount > 0.5 {
                                                parts.push(format!("+{:.0} HP", amount));
                                            }
                                            if hot_heal_total > 0.5 {
                                                parts.push(if lang.is_zh() {
                                                    format!("+{:.0} HP/6s缓回", hot_heal_total)
                                                } else {
                                                    format!("+{:.0} HP/6s HoT", hot_heal_total)
                                                });
                                            }
                                            if rads_delta < -0.5 {
                                                parts.push(format!("{:.0} RAD", rads_delta));
                                            } else if rads_delta > 0.5 {
                                                parts.push(format!("+{:.0} RAD", rads_delta));
                                            }
                                            if h2o_delta.abs() > 0.5 {
                                                parts.push(format!("{:+.0} H2O", h2o_delta));
                                            }
                                            if fod_delta.abs() > 0.5 {
                                                parts.push(format!("{:+.0} FOD", fod_delta));
                                            }
                                            if slp_delta.abs() > 0.5 {
                                                parts.push(format!("{:+.0} SLP", slp_delta));
                                            }
                                            if !buffs.is_empty() {
                                                parts.push(buffs.join(", "));
                                            }
                                            if limbs_healed {
                                                parts.push(
                                                    lang.pick("Limbs Healed", "肢体恢复")
                                                        .to_string(),
                                                );
                                            }
                                            let detail = if parts.is_empty() {
                                                name
                                            } else {
                                                format!("{name} ({})", parts.join(" · "))
                                            };
                                            pb.status = detail.clone();
                                            toast_msg = Some((detail, now + 2.8));
                                        }
                                        UseItemOutcome::SwappedAmmo(swap) => {
                                            if let Some(sfx) = reload_wav.as_deref() {
                                                audio.play_vfs_wav(&vfs, sfx, 0.65);
                                            }
                                            let amod = ammo_modifiers_summary(
                                                &swap.modifiers,
                                                lang.is_zh(),
                                            );
                                            let lbl = if !swap.short_name.is_empty() {
                                                &swap.short_name
                                            } else {
                                                &swap.full_name
                                            };
                                            let msg = if amod.is_empty() {
                                                if lang.is_zh() {
                                                    format!("已装填弹种: {lbl} ({}/{})", swap.loaded_in_clip, swap.reserve)
                                                } else {
                                                    format!("Loaded {lbl} ({}/{})", swap.loaded_in_clip, swap.reserve)
                                                }
                                            } else if lang.is_zh() {
                                                format!("已装填弹种: {lbl} ({amod})")
                                            } else {
                                                format!("Loaded {lbl} ({amod})")
                                            };
                                            corner_notifs.push((msg.clone(), now + 3.2));
                                            toast_msg = Some((msg, now + 2.6));
                                        }
                                        UseItemOutcome::NoOp(_) => {}
                                    }
                                    let new_len =
                                        filtered_inventory_ids(&esm, &rpg, pb.item_cat_idx).len();
                                    if new_len == 0 {
                                        pb.item_selected = 0;
                                    } else if pb.item_selected >= new_len {
                                        pb.item_selected = new_len - 1;
                                    }
                                } else if nav_take_all {
                                    // Route A Phase 3: `[R]` / `[X]` Pip-Boy Field Repair (`Skill::Repair`)!
                                    let fid = ids[pb.item_selected];
                                    match repair_inventory_item(&esm, &mut rpg, fid) {
                                        RepairOutcome::Repaired {
                                            item_name,
                                            old_cond,
                                            new_cond,
                                            ..
                                        } => {
                                            if let Some(sfx) = ui_ok_wav.as_deref() {
                                                audio.play_vfs_wav(&vfs, sfx, 0.78);
                                            }
                                                let msg = if lang.is_zh() {
                                                    format!(
                                                        "已修理 {item_name}: {:.0}% -> {:.0}%",
                                                        old_cond, new_cond
                                                    )
                                                } else {
                                                    format!(
                                                        "Repaired {item_name}: {:.0}% -> {:.0}%",
                                                        old_cond, new_cond
                                                    )
                                                };
                                                pb.status = msg.clone();
                                                toast_msg = Some((msg, now + 2.6));
                                        }
                                        RepairOutcome::AlreadyFull(item_name) => {
                                            toast_msg = Some((
                                                if lang.is_zh() {
                                                    format!("{item_name} 耐久度已满")
                                                } else {
                                                    format!("{item_name} is at full condition")
                                                },
                                                now + 1.8,
                                            ));
                                        }
                                        RepairOutcome::NoDonorAvailable(item_name) => {
                                            toast_msg = Some((
                                                if lang.is_zh() {
                                                    format!("缺少用于修理 {item_name} 的同款备件")
                                                } else {
                                                    format!("No matching spare item to repair {item_name}")
                                                },
                                                now + 2.2,
                                            ));
                                        }
                                        RepairOutcome::NotRepairable => {}
                                    }
                                    let new_len =
                                        filtered_inventory_ids(&esm, &rpg, pb.item_cat_idx).len();
                                    if new_len == 0 {
                                        pb.item_selected = 0;
                                    } else if pb.item_selected >= new_len {
                                        pb.item_selected = new_len - 1;
                                    }
                                } else if nav_center_map {
                                    // PR #23 Stage 2: `[Y]` / `[M]` opens Weapon Mod Overlay (`WMI1..3`)!
                                    let fid = ids[pb.item_selected];
                                    if weapon_is_moddable(&esm, fid) {
                                        if let Some(sfx) = ui_ok_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.65);
                                        }
                                        let slots = weapon_mod_slots(&esm, &rpg, fid);
                                        let first_ready = slots
                                            .iter()
                                            .position(|s| !s.installed && s.owned_count > 0)
                                            .unwrap_or(0);
                                        next_overlay_override = Some(AppOverlay::WeaponMod(
                                            WeaponModOverlayState {
                                                weapon_id: fid,
                                                selected: first_ready,
                                                status: String::new(),
                                                return_pipboy: pb.clone(),
                                            },
                                        ));
                                    } else if esm.weapons.contains_key(&fid) {
                                        let msg = lang.pick(
                                            "This weapon has no compatible mod slots.",
                                            "该武器没有可改装配件槽。",
                                        )
                                        .to_string();
                                        pb.status = msg.clone();
                                        toast_msg = Some((msg, now + 2.0));
                                    }
                                } else if nav_drop {
                                    let fid = ids[pb.item_selected];
                                    let iname = esm.item_display_name(fid);
                                    if rpg.is_quest_item(fid) {
                                        let msg = if lang.is_zh() {
                                            format!("{iname} 为任务物品，无法丢弃")
                                        } else {
                                            format!("Cannot drop quest item: {iname}")
                                        };
                                        pb.status = msg.clone();
                                        toast_msg = Some((msg, now + 2.2));
                                    } else {
                                        let was_weap = rpg.equipped_weapon == Some(fid);
                                        let was_armor = rpg.equipped_armor == Some(fid);
                                        let dropped = rpg.drop_item(fid, pb.item_qty.max(1));
                                        if dropped > 0 {
                                            if was_weap && rpg.equipped_weapon != Some(fid) {
                                                renderer.set_viewmodel_weapon(
                                                    &vfs,
                                                    tex_pack,
                                                    mesh_pack,
                                                    None,
                                                    args.max_tex,
                                                    args.compact_tex,
                                                );
                                            }
                                            if was_armor && rpg.equipped_armor != Some(fid) {
                                                sync_scene_disguise_reactions(&esm, &mut rpg, scene, runtimes);
                                            }
                                            let msg = if dropped > 1 {
                                                if lang.is_zh() {
                                                    format!("已丢弃 {iname} x{dropped}")
                                                } else {
                                                    format!("Dropped {iname} x{dropped}")
                                                }
                                            } else if lang.is_zh() {
                                                format!("已丢弃 {iname}")
                                            } else {
                                                format!("Dropped {iname}")
                                            };
                                            pb.status = msg.clone();
                                            toast_msg = Some((msg, now + 2.0));
                                            pb.item_qty = 1;
                                            let new_len = filtered_inventory_ids(&esm, &rpg, pb.item_cat_idx).len();
                                            if new_len == 0 {
                                                pb.item_selected = 0;
                                            } else if pb.item_selected >= new_len {
                                                pb.item_selected = new_len - 1;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        PipBoyTab::Data => {
                            if nav_left {
                                pb.data_sub = if pb.data_sub == 0 { 3 } else { pb.data_sub - 1 };
                                pb.status.clear();
                            }
                            if nav_right {
                                pb.data_sub = (pb.data_sub + 1) % 4;
                                pb.status.clear();
                            }
                            match pb.data_sub {
                                1 => {
                                    // Notes sub-view
                                    let notes = collect_pipboy_notes(&esm, &rpg, lang);
                                    let nlen = notes.len();
                                    if nlen > 0 {
                                        if pb.note_selected >= nlen {
                                            pb.note_selected = nlen - 1;
                                        }
                                        if nav_up {
                                            pb.note_selected = if pb.note_selected == 0 { nlen - 1 } else { pb.note_selected - 1 };
                                            pb.note_scroll = 0;
                                        }
                                        if nav_down {
                                            pb.note_selected = (pb.note_selected + 1) % nlen;
                                            pb.note_scroll = 0;
                                        }
                                        if nav_page_up {
                                            pb.note_scroll = pb.note_scroll.saturating_sub(3);
                                        }
                                        if nav_page_down {
                                            pb.note_scroll = pb.note_scroll.saturating_add(3);
                                        }
                                    } else {
                                        pb.note_selected = 0;
                                        pb.note_scroll = 0;
                                    }
                                }
                                2 => {
                                    // Radio sub-view (Off / Ambient / ESM stations)
                                    let rrows = collect_pipboy_radio_rows(
                                        &esm,
                                        scene,
                                        world_edid,
                                        player,
                                        &rpg,
                                        &radio_mgr,
                                        radio_station,
                                        *active_radio_station_id,
                                        lang,
                                    );
                                    let rlen = rrows.len();
                                    if rlen > 0 {
                                        if pb.radio_selected >= rlen {
                                            pb.radio_selected = rlen - 1;
                                        }
                                        if nav_up {
                                            pb.radio_selected = if pb.radio_selected == 0 { rlen - 1 } else { pb.radio_selected - 1 };
                                        }
                                        if nav_down {
                                            pb.radio_selected = (pb.radio_selected + 1) % rlen;
                                        }
                                        if nav_accept {
                                            if let Some(row) = rrows.get(pb.radio_selected) {
                                                if !row.in_range && row.mode == 2 {
                                                    pb.status = if lang.is_zh() {
                                                        format!("{} 当前无信号", row.name)
                                                    } else {
                                                        format!("{}: No signal", row.name)
                                                    };
                                                } else {
                                                    match row.mode {
                                                        0 => radio_station = RadioStation::Off,
                                                        1 => radio_station = RadioStation::Ambient,
                                                        _ => {
                                                            if row.active {
                                                                radio_station = RadioStation::Off;
                                                            } else {
                                                                if let Some(sid) = row.station_id {
                                                                    *active_radio_station_id = Some(sid);
                                                                }
                                                                radio_station = RadioStation::MojaveRadio;
                                                            }
                                                        }
                                                    }
                                                    radio_waiting_for_dj = false;
                                                    if let Some(sfx) = radio_click_wav.as_deref() {
                                                        audio.play_vfs_wav(&vfs, sfx, 0.62);
                                                    }
                                                    apply_radio_station(
                                                        radio_station,
                                                        *active_radio_station_id,
                                                        &mut radio_mgr,
                                                        ambient_music_path.as_deref(),
                                                        &mojave_radio_tracks,
                                                        &mut audio,
                                                    );
                                                    let st_name = if radio_station == RadioStation::Off {
                                                        lang.pick("Radio Off", "关闭电台").to_string()
                                                    } else if radio_station == RadioStation::Ambient {
                                                        lang.pick("Ambient Score", "环境配乐").to_string()
                                                    } else {
                                                        row.name.clone()
                                                    };
                                                    pb.status = format!("{}: {st_name}", lang.pick("Radio", "电台"));
                                                }
                                            }
                                        }
                                    }
                                }
                                3 => {
                                    // Challenges sub-view
                                    let (crows, _, _) = collect_pipboy_challenges(&esm, &rpg);
                                    let clen = crows.len();
                                    if clen > 0 {
                                        if pb.challenge_selected >= clen {
                                            pb.challenge_selected = clen - 1;
                                        }
                                        if nav_up {
                                            pb.challenge_selected = if pb.challenge_selected == 0 { clen - 1 } else { pb.challenge_selected - 1 };
                                        }
                                        if nav_down {
                                            pb.challenge_selected = (pb.challenge_selected + 1) % clen;
                                        }
                                    } else {
                                        pb.challenge_selected = 0;
                                    }
                                }
                                _ => {
                            let q_count = rpg.quests.len();
                            let discovered_ft = rpg.discovered_fast_travel_targets(&esm);
                            let total_rows = q_count + 3 + discovered_ft.len();
                            if pb.data_selected >= total_rows && total_rows > 0 {
                                pb.data_selected = total_rows - 1;
                            }
                            if nav_up && total_rows > 0 {
                                pb.data_selected = if pb.data_selected == 0 {
                                    total_rows - 1
                                } else {
                                    pb.data_selected - 1
                                };
                            }
                            if nav_down && total_rows > 0 {
                                pb.data_selected = (pb.data_selected + 1) % total_rows;
                            }
                            if nav_accept && total_rows > 0 {
                                if pb.data_selected < q_count {
                                    let qid = rpg.quests[pb.data_selected].quest_id;
                                    if let Some(qtitle) = rpg.set_tracked_quest(qid) {
                                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.58);
                                        }
                                        let note = match lang {
                                            UiLang::En => format!("Tracked Quest: {qtitle}"),
                                            UiLang::Zh => format!("已追踪任务: {qtitle}"),
                                        };
                                        corner_notifs.push((note.clone(), now + 3.2));
                                        toast_msg = Some((note, now + 2.4));
                                    }
                                } else {
                                    let act_idx = pb.data_selected - q_count;
                                    if act_idx == 0 {
                                        // Cycle Pip-Boy Radio: OFF -> Ambient -> each receivable ESM station -> OFF
                                        let cur_wc = if scene.is_interior {
                                            scene.cell_form_id
                                        } else {
                                            scene
                                                .cell_form_id
                                                .and_then(|cid| esm.world_for_cell_id(cid))
                                                .or_else(|| esm.find_world(world_edid))
                                                .map(|w| w.form_id)
                                        };
                                        let avail_ids: Vec<u32> = radio_mgr
                                            .available_stations(
                                                &esm,
                                                &rpg,
                                                cur_wc,
                                                player.foot_pos.to_array(),
                                            )
                                            .into_iter()
                                            .map(|s| s.base_id)
                                            .collect();
                                        let station_ids: Vec<u32> = if avail_ids.is_empty() {
                                            radio_mgr.all_stations().iter().map(|s| s.base_id).collect()
                                        } else {
                                            avail_ids
                                        };
                                        match radio_station {
                                            RadioStation::Off => {
                                                radio_station = RadioStation::Ambient;
                                            }
                                            RadioStation::Ambient => {
                                                if let Some(&first_id) = station_ids.first() {
                                                    *active_radio_station_id = Some(first_id);
                                                    radio_station = RadioStation::MojaveRadio;
                                                } else if !mojave_radio_tracks.is_empty() {
                                                    radio_station = RadioStation::MojaveRadio;
                                                } else {
                                                    radio_station = RadioStation::Off;
                                                }
                                            }
                                            RadioStation::MojaveRadio => {
                                                let cur_pos = active_radio_station_id
                                                    .and_then(|cid| station_ids.iter().position(|&id| id == cid));
                                                if let Some(pos) = cur_pos {
                                                    if let Some(&next_id) = station_ids.get(pos + 1) {
                                                        *active_radio_station_id = Some(next_id);
                                                    } else {
                                                        radio_station = RadioStation::Off;
                                                    }
                                                } else {
                                                    radio_station = RadioStation::Off;
                                                }
                                            }
                                        }
                                        radio_waiting_for_dj = false;
                                        if let Some(sfx) = radio_click_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.62);
                                        }
                                        apply_radio_station(
                                            radio_station,
                                            *active_radio_station_id,
                                            &mut radio_mgr,
                                            ambient_music_path.as_deref(),
                                            &mojave_radio_tracks,
                                            &mut audio,
                                        );
                                        let st_name = if radio_station == RadioStation::MojaveRadio {
                                            active_radio_station_id
                                                .and_then(|sid| radio_mgr.station(sid))
                                                .map(|s| s.name.clone())
                                                .unwrap_or_else(|| {
                                                    lang.radio_station_name(radio_station.as_u8()).to_string()
                                                })
                                        } else {
                                            lang.radio_station_name(radio_station.as_u8()).to_string()
                                        };
                                        toast_msg = Some((
                                            format!(
                                                "{}: {st_name}",
                                                lang.pick("Radio", "电台")
                                            ),
                                            now + 2.4,
                                        ));
                                    } else if act_idx == 1 {
                                        let (qtitle, _) = rpg.active_quest_objective_text(&esm);
                                        let sd = SaveData::from_runtime(
                                            current_cell,
                                            world_edid,
                                            player.foot_pos.to_array(),
                                            player.yaw_deg,
                                            player.pitch_deg,
                                            player.walk_mode,
                                            hour,
                                            &rpg,
                                        )
                                        .with_live_actors(scene, runtimes, &esm)
                                        .with_metadata(
                                            SaveSlotId::Quicksave.label_en(),
                                            scene.display_name.clone(),
                                            qtitle,
                                            play_time_secs as u64,
                                            now_unix_secs(),
                                        )
                                        .with_loaded_plugins(&esm.loaded_plugins);
                                        let res = SaveManager::quicksave(
                                            saves.synced_dir(),
                                            args.save_path.as_deref(),
                                            &sd,
                                        );
                                        match res {
                                            Ok(_) => {
                                                toast_msg = Some((
                                                    lang.pick("Game Saved", "已快速存档").into(),
                                                    now + 2.2,
                                                ))
                                            }
                                            Err(e) => {
                                                let msg = match lang {
                                                    UiLang::En => format!("Save Failed: {e}"),
                                                    UiLang::Zh => format!("存档失败: {e}"),
                                                };
                                                pb.status = msg.clone();
                                                toast_msg = Some((msg, now + 3.0))
                                            }
                                        }
                                    } else if act_idx == 2 {
                                        if let Some(latest) = SaveManager::latest_slot(saves.synced_dir()) {
                                            pending_load_slot = Some(latest.slot);
                                            close_overlay = true;
                                        } else if SaveData::read_from_file(saves.synced_quick_path()).is_ok() {
                                            pending_quick_load = true;
                                            close_overlay = true;
                                        } else {
                                            toast_msg = Some((
                                                lang.pick("No Save Found", "未找到可用存档").into(),
                                                now + 2.0,
                                            ));
                                        }
                                    } else if let Some(ft) = discovered_ft.get(act_idx - 3) {
                                        let enemies_nearby = runtimes.iter().any(|rt| {
                                            rt.is_alive_active() && rt.hostile
                                                && rt.pos.sub(player.foot_pos).length() < 1600.0
                                        });
                                        match validate_fast_travel_from_world(
                                            &esm, &rpg, world_edid, ft.form_id, player.foot_pos,
                                            scene.is_interior, enemies_nearby,
                                        ) {
                                            Ok(dest) => {
                                                pending_world_fast_travel = Some(dest);
                                                close_overlay = true;
                                            }
                                            Err(reason) => {
                                                let msg = if lang.is_zh() { reason.message_zh() } else { reason.message_en() };
                                                toast_msg = Some((msg.to_string(), now + 2.4));
                                            }
                                        }
                                    }
                                }
                            }
                                }
                            }
                        }
                        PipBoyTab::Map => {
                            if nav_take_all {
                                pb.map_mode = match pb.map_mode {
                                    PipBoyMapMode::Local => {
                                        let wm = WorldMapData::build(
                                            &esm,
                                            &rpg,
                                            world_edid,
                                            player.foot_pos,
                                            player.yaw_deg,
                                            scene.is_interior,
                                            false,
                                        );
                                        pb.world_map_selected = wm.nearest_marker_to_player();
                                        pb.world_map_block_msg = None;
                                        PipBoyMapMode::World
                                    }
                                    PipBoyMapMode::World => PipBoyMapMode::Local,
                                };
                                if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                            } else if pb.map_mode == PipBoyMapMode::World {
                                let enemies_nearby = runtimes.iter().any(|rt| {
                                    rt.is_alive_active()
                                        && rt.hostile
                                        && rt.pos.sub(player.foot_pos).length() < 1600.0
                                });
                                let wm = WorldMapData::build(
                                    &esm,
                                    &rpg,
                                    world_edid,
                                    player.foot_pos,
                                    player.yaw_deg,
                                    scene.is_interior,
                                    enemies_nearby,
                                );
                                let prev_sel = pb.world_map_selected;
                                if nav_left {
                                    pb.world_map_selected =
                                        wm.navigate_direction(pb.world_map_selected, -1.0, 0.0);
                                }
                                if nav_right {
                                    pb.world_map_selected =
                                        wm.navigate_direction(pb.world_map_selected, 1.0, 0.0);
                                }
                                if nav_up {
                                    pb.world_map_selected =
                                        wm.navigate_direction(pb.world_map_selected, 0.0, 1.0);
                                }
                                if nav_down {
                                    pb.world_map_selected =
                                        wm.navigate_direction(pb.world_map_selected, 0.0, -1.0);
                                }
                                if nav_center_map {
                                    pb.world_map_selected = wm.nearest_marker_to_player();
                                }
                                if pb.world_map_selected != prev_sel {
                                    pb.world_map_block_msg = None;
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.35);
                                    }
                                }
                                if nav_accept {
                                    if let Some(mk) = wm.markers.get(pb.world_map_selected) {
                                        match validate_fast_travel_from_world(
                                            &esm,
                                            &rpg,
                                            world_edid,
                                            mk.form_id,
                                            player.foot_pos,
                                            scene.is_interior,
                                            enemies_nearby,
                                        ) {
                                            Ok(dest) => {
                                                pending_world_fast_travel = Some(dest);
                                                close_overlay = true;
                                            }
                                            Err(reason) => {
                                                let msg = if lang.is_zh() {
                                                    reason.message_zh().to_string()
                                                } else {
                                                    reason.message_en().to_string()
                                                };
                                                pb.world_map_block_msg = Some(msg.clone());
                                                toast_msg = Some((msg, now + 2.4));
                                            }
                                        }
                                    }
                                }
                            } else {
                                let pan_step = if scene.is_interior { 90.0 } else { 420.0 }
                                    / pb.map_zoom.max(0.75);
                                if nav_left {
                                    pb.map_pan[0] -= pan_step;
                                }
                                if nav_right {
                                    pb.map_pan[0] += pan_step;
                                }
                                if nav_up {
                                    pb.map_pan[1] += pan_step;
                                }
                                if nav_down {
                                    pb.map_pan[1] -= pan_step;
                                }
                                if nav_accept || nav_center_map {
                                    pb.map_pan = [0.0, 0.0];
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.40);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::WeaponMod(wm) => {
                if nav_back || toggle_pipboy {
                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                    }
                    next_overlay_override = Some(AppOverlay::PipBoy(wm.return_pipboy.clone()));
                } else {
                    let slots = weapon_mod_slots(&esm, &rpg, wm.weapon_id);
                    if !slots.is_empty() {
                        if wm.selected >= slots.len() {
                            wm.selected = slots.len() - 1;
                        }
                        if nav_up {
                            wm.selected = if wm.selected == 0 {
                                slots.len() - 1
                            } else {
                                wm.selected - 1
                            };
                            if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.40);
                            }
                        }
                        if nav_down {
                            wm.selected = (wm.selected + 1) % slots.len();
                            if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.40);
                            }
                        }
                        if nav_accept {
                            let slot = &slots[wm.selected];
                            match install_weapon_mod(&esm, &mut rpg, wm.weapon_id, slot.imod_id) {
                                Ok(out) => {
                                    if let Some(sfx) = ui_ok_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.78);
                                    }
                                    let msg = if lang.is_zh() {
                                        format!("已安装改装配件: {} ({})", out.imod_name, out.weapon_name)
                                    } else {
                                        format!("Installed {} on {}", out.imod_name, out.weapon_name)
                                    };
                                    wm.status = msg.clone();
                                    corner_notifs.push((msg.clone(), now + 3.6));
                                    toast_msg = Some((msg, now + 2.8));
                                }
                                Err(err) => {
                                    wm.status = if slot.installed {
                                        lang.pick("Mod already installed.", "该配件已安装。").into()
                                    } else if slot.owned_count == 0 {
                                        lang.pick("Mod not in inventory.", "背包中缺少该配件。").into()
                                    } else {
                                        err
                                    };
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::SleepWait(sw) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    let prev_h = sw.hours;
                    if nav_left {
                        sw.adjust_hours(-1);
                    }
                    if nav_right {
                        sw.adjust_hours(1);
                    }
                    if nav_tab_prev {
                        sw.adjust_hours(-4);
                    }
                    if nav_tab_next {
                        sw.adjust_hours(4);
                    }
                    if sw.hours != prev_h {
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.40);
                        }
                    }
                    if nav_accept {
                        let out = apply_sleep_or_wait(
                            sw.is_sleep,
                            sw.hours,
                            &mut hour,
                            player.foot_pos,
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                        );
                        deferred_dir_out.merge(director.apply_radiant_events(
                            &out.radiant_events, scene, &esm, &mut rpg, radiant, runtimes,
                            player.foot_pos, hour,
                        ));
                        let _ = simulate_scheduled_portal_transitions(
                            hour,
                            scene,
                            &portal_graph,
                            &esm,
                            &mut rpg,
                        );
                        let (suppressed, spawned) = reconcile_scene_actors(
                            scene,
                            &esm,
                            &rpg,
                            &mut actor_templates,
                            if packed.is_none() { Some(&vfs) } else { None },
                            |aid, bid| {
                                packed
                                    .as_ref()
                                    .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                            },
                        );
                        if suppressed > 0 || spawned > 0 {
                            actor_skin_bufs.clear();
                            upload_scene_and_water(
                                &mut renderer,
                                scene,
                                &esm,
                                &vfs,
                                tex_pack,
                                args.max_tex,
                                args.compact_tex,
                            );
                            *runtimes = WorldStreamer::preserve_actor_runtimes(runtimes, scene, &rpg);
                            *radiant = RadiantAiState::new_with_portal_graph(
                                scene,
                                Some(portal_graph.clone()),
                            );
                            sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                            apply_kf_animations(
                                scene,
                                runtimes,
                                &mut anim_lib,
                                &vfs,
                                &mut renderer,
                                &mut actor_skin_bufs,
                                player.eye_pos(),
                                anim_clock,
                                true,
                            );
                        }
                        if let Some(sfx) = if sw.is_sleep {
                            heal_wav.as_deref().or(ui_ok_wav.as_deref())
                        } else {
                            ui_ok_wav.as_deref()
                        } {
                            audio.play_vfs_wav(&vfs, sfx, 0.65);
                        }
                        let msg = if lang.is_zh() {
                            out.toast_zh
                        } else {
                            out.toast_en
                        };
                        corner_notifs.push((msg.clone(), now + 3.6));
                        let hc_notes = if lang.is_zh() {
                            &out.hardcore_events.notifications_zh
                        } else {
                            &out.hardcore_events.notifications_en
                        };
                        for hn in hc_notes {
                            corner_notifs.push((hn.clone(), now + 4.2));
                        }
                        toast_msg = Some((msg, now + 3.2));
                        scene_fade_timer = 0.75;
                        scene_fade_duration = 0.75;
                        scene_fade_warm = sw.is_sleep;
                        trigger_autosave = true;
                        close_overlay = true;
                    }
                }
            }
            AppOverlay::Loot(loot) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_left || nav_right || nav_tab_prev || nav_tab_next {
                        loot.active_pane = if loot.active_pane == 0 { 1 } else { 0 };
                        loot.qty = 1;
                        loot.status.clear();
                    }
                    let (target_ref_id, is_actor, list_len) = match loot.source {
                        LootSource::Container(idx) => {
                            let cont = &scene.containers[idx];
                            (cont.form_id, false, rpg.ensure_container_initialized(cont).len())
                        }
                        LootSource::Actor(idx) => {
                            let act = &scene.actors[idx];
                            (act.form_id, true, rpg.ensure_actor_loot_initialized(act).len())
                        }
                    };
                    if loot.active_pane == 1 {
                        let plen = rpg.inventory.len();
                        if plen > 0 {
                            if loot.player_selected >= plen {
                                loot.player_selected = plen - 1;
                            }
                            if nav_up {
                                loot.player_selected = if loot.player_selected == 0 { plen - 1 } else { loot.player_selected - 1 };
                                loot.qty = 1;
                            }
                            if nav_down {
                                loot.player_selected = (loot.player_selected + 1) % plen;
                                loot.qty = 1;
                            }
                            let max_cnt = rpg.inventory[loot.player_selected].count.max(1);
                            loot.qty = loot.qty.clamp(1, max_cnt);
                            if nav_page_up {
                                loot.qty = step_quantity(loot.qty, max_cnt, -1);
                            }
                            if nav_page_down {
                                loot.qty = step_quantity(loot.qty, max_cnt, 1);
                            }
                            if nav_accept {
                                let fid = rpg.inventory[loot.player_selected].form_id;
                                let iname = esm.item_display_name(fid);
                                if rpg.is_quest_item(fid) {
                                    loot.status = if lang.is_zh() {
                                        format!("{iname} 为任务物品，无法存放")
                                    } else {
                                        format!("Cannot store quest item: {iname}")
                                    };
                                } else {
                                    let was_weap = rpg.equipped_weapon == Some(fid);
                                    let was_armor = rpg.equipped_armor == Some(fid);
                                    if let LootSource::Container(idx) = loot.source {
                                        let cont = &scene.containers[idx];
                                        if let Some(cell_id) = scene.cell_form_id {
                                            rpg.record_container_looted(cont.form_id, cell_id, cont.base_id);
                                        }
                                    }
                                    let stored = rpg.deposit_into_container(target_ref_id, is_actor, fid, loot.qty.max(1));
                                    if stored > 0 {
                                        if let Some(sfx) = pickup_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.55);
                                        }
                                        if was_weap && rpg.equipped_weapon != Some(fid) {
                                            renderer.set_viewmodel_weapon(&vfs, tex_pack, mesh_pack, None, args.max_tex, args.compact_tex);
                                        }
                                        if was_armor && rpg.equipped_armor != Some(fid) {
                                            sync_scene_disguise_reactions(&esm, &mut rpg, scene, runtimes);
                                        }
                                        loot.status = if stored > 1 {
                                            if lang.is_zh() {
                                                format!("已存入 {iname} x{stored}")
                                            } else {
                                                format!("Stored {iname} x{stored}")
                                            }
                                        } else if lang.is_zh() {
                                            format!("已存入 {iname}")
                                        } else {
                                            format!("Stored {iname}")
                                        };
                                        loot.qty = 1;
                                        let new_plen = rpg.inventory.len();
                                        if new_plen == 0 {
                                            loot.player_selected = 0;
                                        } else if loot.player_selected >= new_plen {
                                            loot.player_selected = new_plen - 1;
                                        }
                                    }
                                }
                            }
                        }
                    } else if list_len > 0 {
                        if loot.selected >= list_len {
                            loot.selected = list_len - 1;
                        }
                        if nav_up {
                            loot.selected = if loot.selected == 0 {
                                list_len - 1
                            } else {
                                loot.selected - 1
                            };
                            loot.qty = 1;
                        }
                        if nav_down {
                            loot.selected = (loot.selected + 1) % list_len;
                            loot.qty = 1;
                        }
                        let sel_cnt = match loot.source {
                            LootSource::Container(idx) => rpg.ensure_container_initialized(&scene.containers[idx])[loot.selected].count,
                            LootSource::Actor(idx) => rpg.ensure_actor_loot_initialized(&scene.actors[idx])[loot.selected].count,
                        }
                        .max(1);
                        loot.qty = loot.qty.clamp(1, sel_cnt);
                        if nav_page_up {
                            loot.qty = step_quantity(loot.qty, sel_cnt, -1);
                        }
                        if nav_page_down {
                            loot.qty = step_quantity(loot.qty, sel_cnt, 1);
                        }
                        if nav_take_all {
                            let theft_owner = match loot.source {
                                LootSource::Container(idx) => {
                                    let c = &scene.containers[idx];
                                    resolve_effective_owner(c.form_id, c.owner_id, scene, &rpg)
                                        .filter(|&id| is_theft_for_owner(Some(id), scene, runtimes))
                                }
                                LootSource::Actor(_) => None,
                            };
                            let cont_name = match loot.source {
                                LootSource::Container(idx) => scene.containers[idx].name.clone(),
                                LootSource::Actor(idx) => scene.actors[idx].name.clone(),
                            };
                            let taken = match loot.source {
                                LootSource::Container(idx) => {
                                    let cont = &scene.containers[idx];
                                    let (cid, cbase) = (cont.form_id, cont.base_id);
                                    if let Some(cell_id) = scene.cell_form_id {
                                        rpg.record_container_looted(cid, cell_id, cbase);
                                    }
                                    std::mem::take(rpg.ensure_container_initialized(cont))
                                }
                                LootSource::Actor(idx) => std::mem::take(
                                    rpg.ensure_actor_loot_initialized(&scene.actors[idx]),
                                ),
                            };
                            let n = taken.len();
                            for it in taken {
                                rpg.add_item(&esm, it.form_id, it.count);
                                let _ = director.on_item_add(
                                    it.form_id,
                                    PLAYER_REF_ID,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
                            }
                            if let Some(sfx) = pickup_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.7);
                            }
                            if theft_owner.is_some() && n > 0 {
                                match commit_theft(
                                    &esm, theft_owner,
                                    &cont_name,
                                    player.crouching,
                                    player.foot_pos,
                                    player.eye_pos(),
                                    scene,
                                    runtimes,
                                    &mut rpg,
                                ) {
                                    TheftOutcome::Silent { item_name } => {
                                        let msg = if lang.is_zh() {
                                            format!("已窃取 {item_name} ({n})")
                                        } else {
                                            format!("Stolen: {item_name} ({n})")
                                        };
                                        toast_msg = Some((msg, now + 2.4));
                                    }
                                    TheftOutcome::Witnessed {
                                        witness_name,
                                        turned_hostile,
                                        ..
                                    } => {
                                        let msg = if turned_hostile {
                                            if lang.is_zh() {
                                                format!("盗窃被发现！{witness_name} 变得敌对！")
                                            } else {
                                                format!("Caught stealing! {witness_name} is now hostile!")
                                            }
                                        } else if lang.is_zh() {
                                            format!("盗窃被 {witness_name} 目击！")
                                        } else {
                                            format!("Theft witnessed by {witness_name}!")
                                        };
                                        toast_msg = Some((msg, now + 3.0));
                                    }
                                }
                            } else {
                                toast_msg = Some((
                                    if lang.is_zh() {
                                        format!("已拿取 {n} 件物品")
                                    } else {
                                        format!("Took {n} item(s)")
                                    },
                                    now + 2.0,
                                ));
                            }
                            close_overlay = true;
                        } else if nav_accept {
                            let theft_owner = match loot.source {
                                LootSource::Container(idx) => {
                                    let c = &scene.containers[idx];
                                    resolve_effective_owner(c.form_id, c.owner_id, scene, &rpg)
                                        .filter(|&id| is_theft_for_owner(Some(id), scene, runtimes))
                                }
                                LootSource::Actor(_) => None,
                            };
                            let take_qty = loot.qty.max(1);
                            let (item_fid, taken_count, removed_row) = match loot.source {
                                LootSource::Container(idx) => {
                                    let cont = &scene.containers[idx];
                                    if let Some(cell_id) = scene.cell_form_id {
                                        rpg.record_container_looted(cont.form_id, cell_id, cont.base_id);
                                    }
                                    let vec = rpg.ensure_container_initialized(cont);
                                    let cur = &mut vec[loot.selected];
                                    let fid = cur.form_id;
                                    let tc = take_qty.min(cur.count);
                                    if tc >= cur.count {
                                        vec.remove(loot.selected);
                                        (fid, tc, true)
                                    } else {
                                        cur.count -= tc;
                                        (fid, tc, false)
                                    }
                                }
                                LootSource::Actor(idx) => {
                                    let vec = rpg.ensure_actor_loot_initialized(&scene.actors[idx]);
                                    let cur = &mut vec[loot.selected];
                                    let fid = cur.form_id;
                                    let tc = take_qty.min(cur.count);
                                    if tc >= cur.count {
                                        vec.remove(loot.selected);
                                        (fid, tc, true)
                                    } else {
                                        cur.count -= tc;
                                        (fid, tc, false)
                                    }
                                }
                            };
                            let iname = esm.item_display_name(item_fid);
                            rpg.add_item(&esm, item_fid, taken_count);
                            let _ = director.on_item_add(
                                item_fid,
                                PLAYER_REF_ID,
                                scene,
                                &esm,
                                &mut rpg,
                                radiant,
                                runtimes,
                                player.foot_pos,
                                hour,
                            );
                            if let Some(sfx) = pickup_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.7);
                            }
                            if theft_owner.is_some() {
                                match commit_theft(
                                    &esm, theft_owner,
                                    &iname,
                                    player.crouching,
                                    player.foot_pos,
                                    player.eye_pos(),
                                    scene,
                                    runtimes,
                                    &mut rpg,
                                ) {
                                    TheftOutcome::Silent { item_name } => {
                                        let msg = if lang.is_zh() {
                                            format!("已窃取 {item_name}")
                                        } else {
                                            format!("Stolen: {item_name}")
                                        };
                                        toast_msg = Some((msg, now + 2.4));
                                    }
                                    TheftOutcome::Witnessed {
                                        witness_name,
                                        turned_hostile,
                                        ..
                                    } => {
                                        let msg = if turned_hostile {
                                            if lang.is_zh() {
                                                format!("盗窃被发现！{witness_name} 变得敌对！")
                                            } else {
                                                format!("Caught stealing! {witness_name} is now hostile!")
                                            }
                                        } else if lang.is_zh() {
                                            format!("盗窃被 {witness_name} 目击！")
                                        } else {
                                            format!("Theft witnessed by {witness_name}!")
                                        };
                                        toast_msg = Some((msg, now + 3.0));
                                    }
                                }
                            } else {
                                let msg = if taken_count > 1 {
                                    if lang.is_zh() {
                                        format!("已获得 {iname} x{taken_count}")
                                    } else {
                                        format!("Added {iname} x{taken_count}")
                                    }
                                } else if lang.is_zh() {
                                    format!("已获得 {iname}")
                                } else {
                                    format!("Added {iname}")
                                };
                                loot.status = msg.clone();
                                toast_msg = Some((msg, now + 2.0));
                            }
                            loot.qty = 1;
                            if removed_row {
                                if list_len <= 1 {
                                    loot.selected = 0;
                                    if rpg.inventory.is_empty() {
                                        close_overlay = true;
                                    }
                                } else if loot.selected >= list_len - 1 {
                                    loot.selected = list_len - 2;
                                }
                            }
                        }
                    } else if nav_accept || nav_take_all {
                        close_overlay = true;
                    }
                }
            }
            AppOverlay::Pickpocket(pp) => {
                if nav_back || pp.actor_idx >= scene.actors.len() {
                    close_overlay = true;
                } else {
                    if nav_left || nav_right || nav_tab_prev || nav_tab_next {
                        pp.mode = pp.mode.toggle();
                        pp.selected = 0;
                        pp.status.clear();
                    }
                    let stealth_now = compute_stealth_state_full(
                        true,
                        player.foot_pos,
                        player.eye_pos(),
                        rpg.skill(Skill::Sneak),
                        hour,
                        scene.is_interior,
                        pipboy_light_on,
                        StealthMovementKind::Still,
                        rpg.equipped_armor_weight(&esm),
                        &rpg.active_noise_events,
                        &rpg.gmst,
                        Some(&esm),
                        &scene.actors,
                        runtimes,
                        &scene.collider,
                    );
                    let rows = build_pickpocket_rows(
                        &esm,
                        &mut rpg,
                        &scene.actors[pp.actor_idx],
                        pp.mode,
                        stealth_now,
                    );
                    let list_len = rows.len();
                    if list_len > 0 {
                        if pp.selected >= list_len {
                            pp.selected = list_len - 1;
                        }
                        if nav_up {
                            pp.selected = if pp.selected == 0 {
                                list_len - 1
                            } else {
                                pp.selected - 1
                            };
                        }
                        if nav_down {
                            pp.selected = (pp.selected + 1) % list_len;
                        }
                        if nav_accept {
                            let outcome = match pp.mode {
                                PickpocketMode::Steal => attempt_pickpocket_steal(
                                    pp.actor_idx,
                                    pp.selected,
                                    stealth_now,
                                    player.foot_pos,
                                    &esm,
                                    scene,
                                    runtimes,
                                    &mut rpg,
                                    None,
                                ),
                                PickpocketMode::Plant => attempt_pickpocket_plant(
                                    pp.actor_idx,
                                    pp.selected,
                                    stealth_now,
                                    player.foot_pos,
                                    &esm,
                                    scene,
                                    runtimes,
                                    &mut rpg,
                                    None,
                                ),
                            };
                            match outcome {
                                PickpocketOutcome::SuccessSteal {
                                    item_id,
                                    item_name,
                                    count,
                                    xp_awarded,
                                    level_up_toast,
                                } => {
                                    let _ = director.on_item_add(
                                        item_id,
                                        PLAYER_REF_ID,
                                        scene,
                                        &esm,
                                        &mut rpg,
                                        radiant,
                                        runtimes,
                                        player.foot_pos,
                                        hour,
                                    );
                                    if let Some(sfx) = pickup_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.55);
                                    }
                                    pp.status = if lang.is_zh() {
                                        format!("已窃取 {item_name} x{count} (+{xp_awarded} XP)")
                                    } else {
                                        format!("Stolen {item_name} x{count} (+{xp_awarded} XP)")
                                    };
                                    if let Some(lu) = level_up_toast {
                                        if let Some(sfx) = levelup_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.85);
                                        }
                                        toast_msg = Some((lu, now + 3.2));
                                    }
                                }
                                PickpocketOutcome::SuccessPlant {
                                    item_name,
                                    planted_live_explosive,
                                    ..
                                } => {
                                    if let Some(sfx) = pickup_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.50);
                                    }
                                    if let Some(expl) = planted_live_explosive {
                                        placed_explosives.push(expl);
                                        let msg = lang
                                            .pick(
                                                "Live Explosive Planted! (3s fuse)",
                                                "已植入引信炸药！（3秒后引爆）",
                                            )
                                            .to_string();
                                        pp.status = msg.clone();
                                        toast_msg = Some((msg, now + 2.8));
                                        close_overlay = true;
                                    } else {
                                        pp.status = if lang.is_zh() {
                                            format!("已悄悄塞入 {item_name}")
                                        } else {
                                            format!("Planted {item_name}")
                                        };
                                    }
                                }
                                PickpocketOutcome::Caught {
                                    target_name,
                                    turned_hostile,
                                    ..
                                } => {
                                    let msg = if turned_hostile {
                                        if lang.is_zh() {
                                            format!("扒窃败露！{target_name} 发动了攻击！")
                                        } else {
                                            format!("Caught pickpocketing! {target_name} turned hostile!")
                                        }
                                    } else if lang.is_zh() {
                                        format!("扒窃被 {target_name} 当场发现！")
                                    } else {
                                        format!("Caught pickpocketing by {target_name}!")
                                    };
                                    toast_msg = Some((msg, now + 3.2));
                                    close_overlay = true;
                                }
                                PickpocketOutcome::BlockedAlreadyCaught { target_name } => {
                                    toast_msg = Some((
                                        if lang.is_zh() {
                                            format!("{target_name} 已经抓到过你扒窃。")
                                        } else {
                                            format!("{target_name} already caught you pickpocketing.")
                                        },
                                        now + 2.6,
                                    ));
                                    close_overlay = true;
                                }
                                PickpocketOutcome::BlockedQuestItem { item_name } => {
                                    pp.status = if lang.is_zh() {
                                        format!("{item_name} 为任务物品，无法操作")
                                    } else {
                                        format!("{item_name} is a quest item")
                                    };
                                }
                                PickpocketOutcome::NothingToTransfer => {}
                            }
                        }
                    } else if nav_accept {
                        close_overlay = true;
                    }
                }
            }
            AppOverlay::Vats { session, status } => {
                // Slow-motion world time (0.05x) while targeting/executing in V.A.T.S.
                let slow_dt = dt * 0.05;
                let _ = step_actors_ai(
                    slow_dt,
                    player.foot_pos,
                    rpg.player_dt(&esm),
                    &scene.actors,
                    runtimes,
                    &scene.collider,
                );
                // Smoothly slew camera toward current V.A.T.S. target & body part
                let (tyaw, tpitch) = session.aim_in_scene(player.eye_pos(), scene, runtimes);
                player.yaw_deg = slew_angle_deg(player.yaw_deg, tyaw, dt * 8.0);
                player.pitch_deg =
                    (player.pitch_deg + (tpitch - player.pitch_deg) * (dt * 8.0).min(1.0))
                        .clamp(-89.0, 89.0);
                aim_fov += (54.0 - aim_fov) * (dt * 8.0).min(1.0);
                let _ = vm_spring.step(dt, 0.0, false, &mut vm_anim);
                vm_anim.muzzle_flash = (vm_anim.muzzle_flash - dt * 12.0).max(0.0);

                if session.executing {
                    let (ev, done) =
                        session.step_execution(dt, &esm, scene, runtimes, &mut rpg);
                    if let Some(shot) = ev {
                        if shot.weapon.is_some_and(|id| openbryo_world::script::has_fire_event(&esm, id)) {
                            pending_world_events.get_or_insert_with(Default::default).merge(
                                director.on_weapon_fire(shot.weapon, PLAYER_REF_ID, scene, &esm,
                                    &mut rpg, radiant, runtimes, player.foot_pos, hour));
                        }
                        director.set_vats_shot(&mut rpg, Some(&shot), runtimes, player.foot_pos);
                        let (pfx, edid) = shot
                            .weapon
                            .and_then(|id| esm.weapons.get(&id))
                            .map(|w| (w.anim_prefix(), w.edid.as_str()))
                            .unwrap_or(("h2h", ""));
                        let cls_scale =
                            ViewmodelFeelSpring::weapon_class_scale(pfx, edid, session.is_melee);
                        let _ = vm_spring.trigger_shot(cls_scale, session.is_melee);
                        if !session.is_melee {
                            vm_anim.muzzle_flash = 1.0;
                            let vcam = camera_from_player(player, scene, aim_fov);
                            let (muzzle_w, eject_w) =
                                renderer.viewmodel_muzzle_and_eject_world(&vcam, vm_anim);
                            particle_pool.spawn_muzzle_flash(
                                muzzle_w,
                                vcam.forward(),
                                max_particles,
                            );
                            if weapon_ejects_brass(&esm, shot.weapon) {
                                physics_props.spawn_shell_casing(
                                    eject_w,
                                    vcam.right(),
                                    vcam.up(),
                                    vcam.forward(),
                                    max_casings,
                                );
                            }
                        }
                        let shot_wav = resolve_weapon_fire_wav(&vfs, &esm, shot.weapon);
                        audio.play_vfs_wav(&vfs, &shot_wav, 0.88);
                        if shot.hit {
                            {
                                let hit_pt = shot.hit_point;
                                let hit_n = player.eye_pos().sub(hit_pt).normalize_or_z();
                                live_impacts.push((
                                    hit_pt,
                                    hit_n,
                                    ImpactKind::Blood,
                                    0.32,
                                    0.32,
                                ));
                                particle_pool.spawn_impact_sparks(hit_pt, hit_n, true, max_particles);
                                decal_seed = decal_seed.wrapping_add(1);
                                let blood_imp = resolve_impact(
                                    &esm,
                                    shot.weapon,
                                    IMPACT_MAT_ORGANIC,
                                    decal_seed,
                                );
                                let blood_dir = hit_pt.sub(player.eye_pos()).normalize_or_z();
                                let (dpos, dn) = scene
                                    .collider
                                    .raycast_hit_with_mat(hit_pt, blood_dir, 140.0)
                                    .or_else(|| {
                                        scene
                                            .collider
                                            .raycast_hit_with_mat(hit_pt, Vec3::new(0.0, 0.0, -1.0), 140.0)
                                    })
                                    .map(|(p, n, _, _)| (p, n))
                                    .unwrap_or((hit_pt, hit_n));
                                decal_ring.push(
                                    SurfaceDecal::from_impact(dpos, dn, &blood_imp, decal_seed),
                                    max_decals,
                                );
                                if shot.dismemberment.is_dismembered() {
                                    emit_dismemberment_vfx(
                                        &esm,
                                        scene,
                                        hit_pt,
                                        hit_n,
                                        &shot.dismemberment,
                                        &mut particle_pool,
                                        &mut decal_ring,
                                        &mut physics_props,
                                        &mut decal_seed,
                                        &mut gib_rng,
                                        max_particles,
                                        max_decals,
                                        max_gibs,
                                    );
                                }
                                if shot.killed && settings.kill_cam_enabled {
                                    let kind = if session.is_melee {
                                        KillCamKind::MeleeKill
                                    } else {
                                        KillCamKind::VatsLethal
                                    };
                                    if kill_cam.try_trigger_vats(
                                        &esm,
                                        kind,
                                        player.eye_pos(),
                                        hit_pt,
                                        decal_seed,
                                        &scene.collider,
                                        &rpg,
                                    ) {
                                        kill_cam_target_idx = Some(shot.actor_idx);
                                    }
                                }
                            }
                            let label = if shot.crit {
                                format!("VATS CRIT {} -{:.0}", shot.part.label(), shot.damage)
                            } else if shot.crippled_legs {
                                format!("LEGS CRIPPLED -{:.0}", shot.damage)
                            } else {
                                format!("VATS {} -{:.0}", shot.part.label(), shot.damage)
                            };
                            *status = label.clone();
                            hitmarker = Some((
                                label,
                                shot.part == VatsBodyPart::Head || shot.crit,
                                shot.crit,
                                now + 0.7,
                            ));
                            if shot.quest_toast.is_some() {
                                trigger_autosave = true;
                            }
                            if let Some(act) = scene.actors.get(shot.actor_idx) {
                                let _ = director.on_hit_with_limb(
                                    act.form_id,
                                    act.base_id,
                                    openbryo_world::script::PLAYER_REF_ID,
                                    shot.weapon,
                                    Some(shot.part.to_limb()),
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
                                if shot.killed {
                                    let _ = director.dispatch_pending_deaths(
                                        scene,
                                        &esm,
                                        &mut rpg,
                                        radiant,
                                        runtimes,
                                        player.foot_pos,
                                        hour,
                                    );
                                }
                            }
                            for rb in rpg.pending_reputation_banners.drain(..) {
                                reputation_banner = Some((rb, now + 4.5));
                            }
                            if let Some(lvl) = shot.level_up_toast {
                                if let Some(sfx) = levelup_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.85);
                                }
                                toast_msg = Some((lvl, now + 3.2));
                            } else if let Some(qt) = shot.quest_toast {
                                toast_msg = Some((qt, now + 3.2));
                            } else if shot.killed {
                                toast_msg = Some((
                                    match lang {
                                        UiLang::En => format!(
                                            "V.A.T.S. Killed {} (+{} XP)",
                                            shot.actor_name, shot.xp_awarded
                                        ),
                                        UiLang::Zh => format!(
                                            "V.A.T.S. 击杀 {} (+{} XP)",
                                            shot.actor_name, shot.xp_awarded
                                        ),
                                    },
                                    now + 2.6,
                                ));
                            }
                        } else {
                            *status = format!("MISSED {}!", shot.part.label());
                            hitmarker = Some(("MISS".into(), false, false, now + 0.45));
                        }
                    }
                    if done {
                        director.set_vats_shot(&mut rpg, None, runtimes, player.foot_pos);
                        close_overlay = true;
                    }
                } else {
                    if nav_up {
                        session.cycle_part(-1);
                        status.clear();
                    }
                    if nav_down {
                        session.cycle_part(1);
                        status.clear();
                    }
                    if nav_left || nav_tab_prev {
                        session.cycle_target(-1);
                        status.clear();
                    }
                    if nav_right || nav_tab_next {
                        session.cycle_target(1);
                        status.clear();
                    }
                    if nav_accept {
                        match session.queue_selected_with_esm(Some(&esm), player.eye_pos(), &scene, &runtimes, &rpg) {
                            Ok(q) => {
                                *status =
                                    format!("Queued {} ({}%)", q.part.label(), q.hit_chance);
                                if let Some(sfx) = vats_select_wav.as_deref().or(pickup_wav.as_deref()) {
                                    audio.play_vfs_wav(&vfs, sfx, 0.55);
                                }
                            }
                            Err(msg) => *status = msg.to_string(),
                        }
                    }
                    if nav_back {
                        if !session.pop_last_shot() {
                            if let Some(sfx) = vats_exit_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.65);
                            }
                            close_overlay = true;
                        } else {
                            *status = "Removed queued shot".to_string();
                        }
                    }
                    if vats_execute {
                        if session.queued.is_empty() {
                            let _ =
                                session.queue_selected_with_esm(Some(&esm), player.eye_pos(), &scene, &runtimes, &rpg);
                        }
                        if !session.start_execution() {
                            *status = "Not enough AP to fire".to_string();
                        }
                    }
                }
            }
            AppOverlay::Barter { session, status, qty } => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_left || nav_right || nav_tab_prev || nav_tab_next {
                        session.toggle_pane();
                        *qty = 1;
                        status.clear();
                    }
                    if nav_up {
                        session.move_selection(-1, &rpg);
                        *qty = 1;
                        status.clear();
                    }
                    if nav_down {
                        session.move_selection(1, &rpg);
                        *qty = 1;
                        status.clear();
                    }
                    let max_cnt = match session.active_pane {
                        BarterPane::Player => rpg.inventory.get(session.player_selected).map(|i| i.count),
                        BarterPane::Merchant => session.merchant_stock(&rpg).get(session.merchant_selected).map(|i| i.count),
                    }
                    .unwrap_or(1)
                    .max(1);
                    *qty = (*qty).clamp(1, max_cnt);
                    if nav_page_up {
                        *qty = step_quantity(*qty, max_cnt, -1);
                    }
                    if nav_page_down {
                        *qty = step_quantity(*qty, max_cnt, 1);
                    }
                    if (nav_center_map || nav_take_all) && npc_offers_repair(&esm, session.merchant_base_id) {
                        if let Some(sfx) = ui_ok_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.6);
                        }
                        next_overlay_override = Some(AppOverlay::NpcRepair(NpcRepairSession::open(
                            &esm,
                            session.merchant_base_id,
                            &session.merchant_name,
                        )));
                    } else if nav_accept {
                        let req_q = (*qty).max(1);
                        match session.trade_selected_qty(&esm, &mut rpg, req_q) {
                            BarterActionOutcome::Bought { item_name, price } => {
                                if let Some(sfx) = barter_coin_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                *status = match lang {
                                    UiLang::En => format!("Bought {item_name} for {price} Caps"),
                                    UiLang::Zh => format!("已购买 {item_name}（花费 {price} 瓶盖）"),
                                };
                                *qty = 1;
                            }
                            BarterActionOutcome::Sold { item_name, price } => {
                                if let Some(sfx) = barter_coin_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                *status = match lang {
                                    UiLang::En => format!("Sold {item_name} for {price} Caps"),
                                    UiLang::Zh => format!("已出售 {item_name}（获得 {price} 瓶盖）"),
                                };
                                *qty = 1;
                            }
                            BarterActionOutcome::InsufficientPlayerCaps { needed, have } => {
                                *status = match lang {
                                    UiLang::En => format!("Need {needed} Caps (have {have})"),
                                    UiLang::Zh => format!("瓶盖不足：需要 {needed}（当前 {have}）"),
                                };
                            }
                            BarterActionOutcome::InsufficientMerchantCaps { needed, have } => {
                                *status = match lang {
                                    UiLang::En => format!("Vendor lacks Caps ({have}/{needed})"),
                                    UiLang::Zh => format!("商人瓶盖不足（{have}/{needed}）"),
                                };
                            }
                            BarterActionOutcome::Empty => {
                                *status = lang.pick("Nothing to trade", "没有可交易的物品").to_string();
                            }
                        }
                    }
                }
            }
            AppOverlay::NpcRepair(nr) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_up {
                        nr.move_selection(-1, &esm, &rpg);
                        nr.status.clear();
                    }
                    if nav_down {
                        nr.move_selection(1, &esm, &rpg);
                        nr.status.clear();
                    }
                    if nav_accept {
                        match nr.repair_selected(&esm, &mut rpg) {
                            NpcRepairOutcome::Repaired {
                                item_name,
                                old_cond,
                                new_cond,
                                cost,
                            } => {
                                if let Some(sfx) = barter_coin_wav.as_deref().or(ui_ok_wav.as_deref()) {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                nr.status = match lang {
                                    UiLang::En => format!(
                                        "Repaired {item_name}: {:.0}% -> {:.0}% (-{cost} Caps)",
                                        old_cond, new_cond
                                    ),
                                    UiLang::Zh => format!(
                                        "已修理 {item_name}: {:.0}% -> {:.0}%（-{cost} 瓶盖）",
                                        old_cond, new_cond
                                    ),
                                };
                            }
                            NpcRepairOutcome::InsufficientCaps { needed, have } => {
                                nr.status = match lang {
                                    UiLang::En => format!("Need {needed} Caps (have {have})"),
                                    UiLang::Zh => format!("瓶盖不足：需要 {needed}（当前 {have}）"),
                                };
                            }
                            NpcRepairOutcome::AlreadyAtMax { item_name, cap } => {
                                nr.status = match lang {
                                    UiLang::En => format!("{item_name} is already at max ({cap}%)"),
                                    UiLang::Zh => format!("{item_name} 已达修理上限 ({cap}%)"),
                                };
                            }
                            NpcRepairOutcome::Empty => {
                                nr.status = lang
                                    .pick("No repairable equipment.", "没有需要修理的装备。")
                                    .to_string();
                            }
                        }
                    }
                }
            }
            AppOverlay::Lockpick(lp) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    let mut rot_axis = input.controller_axis(&window, CONTROLLER_AXIS_LEFTX);
                    if input.key_down(&window, SCANCODE_A) || input.key_down(&window, SCANCODE_LEFT) {
                        rot_axis -= 1.0;
                    }
                    if input.key_down(&window, SCANCODE_D) || input.key_down(&window, SCANCODE_RIGHT) {
                        rot_axis += 1.0;
                    }
                    let turning = input.key_down(&window, SCANCODE_W)
                        || input.key_down(&window, SCANCODE_SPACE)
                        || input.controller_trigger(&window, CONTROLLER_AXIS_TRIGGERRIGHT) > 0.35
                        || input.controller_button(&window, CONTROLLER_BUTTON_A);
                    match lp.step_localized(dt, rot_axis.clamp(-1.0, 1.0), turning, &esm, &mut rpg, lang.is_zh()) {
                        LockpickOutcome::InProgress => {}
                        LockpickOutcome::Unlocked { xp_awarded } => {
                            if let Some(sfx) = lock_unlock_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.82);
                            }
                            toast_msg = Some((
                                if lang.is_zh() {
                                    format!("已解锁 {} (+{} XP)", lp.target_name, xp_awarded)
                                } else {
                                    format!("Unlocked {} (+{} XP)", lp.target_name, xp_awarded)
                                },
                                now + 2.6,
                            ));
                            match lp.target {
                                LockpickTargetKind::Container(cidx) => {
                                    next_overlay_override = Some(AppOverlay::Loot(LootOverlayState::new(
                                        LootSource::Container(cidx),
                                    )));
                                }
                                LockpickTargetKind::Door(didx) => {
                                    pending_unlock_door = Some(didx);
                                    close_overlay = true;
                                }
                                LockpickTargetKind::SwingDoor(sidx) => {
                                    if let Some(sd) = scene.swing_doors.get_mut(sidx) {
                                        sd.set_player_open(&mut rpg, true);
                                        if let Some(sfx) = sd.open_sound_path.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.72);
                                        }
                                    }
                                    close_overlay = true;
                                }
                            }
                        }
                        LockpickOutcome::PinBroken { pins_left } => {
                            toast_msg = Some((
                                if lang.is_zh() {
                                    format!("发卡折断！（剩余 {pins_left} 根）")
                                } else {
                                    format!("Bobby Pin snapped! ({pins_left} left)")
                                },
                                now + 2.0,
                            ));
                        }
                        LockpickOutcome::OutOfPins => {
                            toast_msg = Some((
                                lang.pick("Out of Bobby Pins!", "发卡已用尽！").into(),
                                now + 2.2,
                            ));
                            close_overlay = true;
                        }
                    }
                }
            }
            AppOverlay::Terminal(term) => {
                if nav_back {
                    close_overlay = !term.back(&esm, &rpg, scene.cell_form_id);
                } else {
                    if nav_up {
                        term.move_selection(-1);
                        if let Some(sfx) = term_tick_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.42);
                        }
                    }
                    if nav_down {
                        term.move_selection(1);
                        if let Some(sfx) = term_tick_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.42);
                        }
                    }
                    if term.unlocked {
                        if nav_page_up {
                            term.body_scroll = term.body_scroll.saturating_sub(3);
                        }
                        if nav_page_down {
                            term.body_scroll = term.body_scroll.saturating_add(3);
                        }
                    }
                    if nav_accept {
                        if term.unlocked {
                            if let Some(out) = director.activate_terminal_entry(
                                term, scene, &esm, &mut rpg, radiant, runtimes, player.foot_pos, hour,
                            ) {
                                if let Some(sfx) = term_pass_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                close_overlay = director.has_blocking_modal_prompt(&esm)
                                    || director.pending_terminal.is_some()
                                    || !rpg.is_ref_enabled(&esm, term.terminal_ref_id)
                                    || rpg.destroyed_refs.contains(&term.terminal_ref_id)
                                    || out.player_teleport.is_some()
                                    || !out.spawn_requests.is_empty()
                                    || !out.weapon_fires.is_empty()
                                    || !out.detonate_explosives.is_empty();
                                if close_overlay {
                                    // Hand world-only effects to the normal tick on resume.
                                    pending_world_events.get_or_insert_with(Default::default).merge(out);
                                } else {
                                    deferred_dir_out.merge(out);
                                }
                                trigger_autosave = true;
                            }
                        } else if term.locked_out {
                            close_overlay = true;
                        } else {
                            let prev_lvl = rpg.level;
                            match term.submit_guess(&mut rpg) {
                                TerminalGuessOutcome::Unlocked { xp_awarded } => {
                                    term.refresh_menu(&esm, &rpg, scene.cell_form_id);
                                    if let Some(sfx) = term_pass_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                    if rpg.level > prev_lvl {
                                        if let Some(sfx) = levelup_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.85);
                                        }
                                    }
                                    let msg = if lang.is_zh() {
                                        format!("终端破解成功 (+{xp_awarded} XP)")
                                    } else {
                                        format!("Terminal Hacked (+{xp_awarded} XP)")
                                    };
                                    toast_msg = Some((msg, now + 3.0));
                                    trigger_autosave = true;
                                }
                                TerminalGuessOutcome::Wrong { .. } => {
                                    if let Some(sfx) = term_fail_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.72);
                                    }
                                }
                                TerminalGuessOutcome::LockedOut => {
                                    if let Some(sfx) = term_fail_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                    toast_msg = Some((
                                        lang.pick("Terminal Locked Out!", "终端已锁定！").into(),
                                        now + 2.4,
                                    ));
                                }
                                TerminalGuessOutcome::AlreadyUnlocked => {}
                            }
                        }
                    }
                }
            }
            AppOverlay::Craft(craft) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_up {
                        craft.move_selection(-1);
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.45);
                        }
                    }
                    if nav_down {
                        craft.move_selection(1);
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.45);
                        }
                    }
                    if nav_accept {
                        let prev_lvl = rpg.level;
                        match craft.craft_selected_localized(&esm, &mut rpg, lang.is_zh()) {
                            CraftOutcome::Crafted {
                                quest_completed,
                                toast,
                                ..
                            } => {
                                if quest_completed {
                                    if let Some(sfx) =
                                        quest_done_wav.as_deref().or(levelup_wav.as_deref())
                                    {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                    trigger_autosave = true;
                                } else if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.75);
                                }
                                if rpg.level > prev_lvl {
                                    if let Some(sfx) = levelup_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                }
                                toast_msg = Some((toast, now + 3.2));
                            }
                            CraftOutcome::MissingIngredients(_)
                            | CraftOutcome::SurvivalTooLow { .. } => {
                                if let Some(sfx) = term_fail_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.55);
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::Pause(pm) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_up {
                        pm.move_selection(-1);
                        pm.status.clear();
                    }
                    if nav_down {
                        pm.move_selection(1);
                        pm.status.clear();
                    }
                    if nav_left || nav_right {
                        if pm.current_action() == PauseAction::Controls {
                            pm.show_controls = !pm.show_controls;
                        }
                    }
                    if nav_accept {
                        if let Some(sfx) = ui_ok_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.58);
                        }
                        match pm.current_action() {
                            PauseAction::Resume => close_overlay = true,
                            PauseAction::SaveGame => {
                                next_overlay_override = Some(AppOverlay::SaveLoad(
                                    SaveLoadOverlayState::open(
                                        SaveLoadMode::Save,
                                        OverlayOrigin::Pause,
                                        saves.synced_dir(),
                                    ),
                                ));
                            }
                            PauseAction::LoadGame => {
                                next_overlay_override = Some(AppOverlay::SaveLoad(
                                    SaveLoadOverlayState::open(
                                        SaveLoadMode::Load,
                                        OverlayOrigin::Pause,
                                        saves.synced_dir(),
                                    ),
                                ));
                            }
                            PauseAction::QuickSave => {
                                let (qtitle, _) = rpg.active_quest_objective_text(&esm);
                                let sd = SaveData::from_runtime(
                                    current_cell,
                                    world_edid,
                                    player.foot_pos.to_array(),
                                    player.yaw_deg,
                                    player.pitch_deg,
                                    player.walk_mode,
                                    hour,
                                    &rpg,
                                )
                                .with_live_actors(scene, runtimes, &esm)
                                .with_metadata(
                                    SaveSlotId::Quicksave.label_en(),
                                    scene.display_name.clone(),
                                    qtitle,
                                    play_time_secs as u64,
                                    now_unix_secs(),
                                )
                                .with_loaded_plugins(&esm.loaded_plugins);
                                let res = SaveManager::quicksave(
                                    saves.synced_dir(),
                                    args.save_path.as_deref(),
                                    &sd,
                                );
                                match res {
                                    Ok(_) => {
                                        pm.status = lang
                                            .pick("Saved to Quicksave", "已保存到快速存档")
                                            .to_string();
                                        toast_msg = Some((
                                            lang.pick("Quick Saved", "已快速存档").into(),
                                            now + 2.2,
                                        ));
                                    }
                                    Err(e) => {
                                        pm.status = format!("Save Failed: {e}");
                                        toast_msg = Some((pm.status.clone(), now + 3.0));
                                    }
                                }
                            }
                            PauseAction::Settings => {
                                next_overlay_override = Some(AppOverlay::Settings(
                                    SettingsOverlayState::open(OverlayOrigin::Pause),
                                ));
                            }
                            PauseAction::Controls => {
                                pm.show_controls = !pm.show_controls;
                            }
                            PauseAction::ToggleFreeFly => {
                                player.toggle_walk_mode(&scene.collider);
                                crouch_toggled = false;
                                pm.status = if player.walk_mode {
                                    lang.pick("Mode: WALK", "模式：行走").to_string()
                                } else {
                                    lang.pick("Mode: FREE-FLY", "模式：自由飞行").to_string()
                                };
                                toast_msg = Some((pm.status.clone(), now + 2.0));
                            }
                            PauseAction::LevelUp => {
                                if rpg.has_pending_level_up() {
                                    next_overlay_override = Some(AppOverlay::LevelUp(
                                        LevelUpOverlayState::from_rpg_with_esm(
                                            &esm,
                                            &rpg,
                                            scene.cell_form_id,
                                            lang,
                                        ),
                                    ));
                                } else {
                                    next_overlay_override = Some(AppOverlay::PipBoy(PipBoyState {
                                        tab: PipBoyTab::Stats,
                                        ..Default::default()
                                    }));
                                }
                            }
                            PauseAction::Wait => {
                                let nearby_hostile = runtimes.iter().any(|rt| {
                                    rt.is_alive_active()
                                        && rt.hostile
                                        && rt.pos.sub(player.foot_pos).length() < 900.0
                                });
                                if nearby_hostile {
                                    pm.status = lang
                                        .pick(
                                            "Cannot wait: enemies nearby!",
                                            "附近有敌人，无法等待！",
                                        )
                                        .to_string();
                                } else {
                                    next_overlay_override = Some(AppOverlay::SleepWait(
                                        SleepWaitState::new_wait(&scene.display_name, hour),
                                    ));
                                }
                            }
                            PauseAction::MainMenu => {
                                return_to_main_menu = true;
                            }
                            PauseAction::Quit => {
                                running = false;
                            }
                            PauseAction::Cheats => {
                                if args.cheats {
                                    next_overlay_override =
                                        Some(AppOverlay::Cheats(CheatsOverlayState::default()));
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::Cheats(ch) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_up {
                        ch.move_selection(-1);
                    }
                    if nav_down {
                        ch.move_selection(1);
                    }
                    if nav_left {
                        if ch.selected == 8 {
                            ch.cycle_teleport(-1);
                        } else if ch.selected == 9 {
                            ch.cycle_quest(-1);
                        }
                    }
                    if nav_right {
                        if ch.selected == 8 {
                            ch.cycle_teleport(1);
                        } else if ch.selected == 9 {
                            ch.cycle_quest(1);
                        }
                    }
                    if nav_accept {
                        if let Some(sfx) = ui_ok_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.58);
                        }
                        match ch.selected {
                            0 => {
                                rpg.god_mode = !rpg.god_mode;
                                if rpg.god_mode {
                                    rpg.hp = rpg.max_hp;
                                    rpg.ap = rpg.max_ap;
                                }
                                ch.status = if rpg.god_mode {
                                    lang.pick(
                                        "God Mode (TGM) ENABLED: Inf HP / AP / Ammo.",
                                        "无敌模式 (TGM) 已开启：无限生命 / AP / 弹药。",
                                    )
                                    .to_string()
                                } else {
                                    lang.pick("God Mode (TGM) DISABLED.", "无敌模式 (TGM) 已关闭。")
                                        .to_string()
                                };
                            }
                            1 => {
                                let was_has_pb = rpg.has_pipboy;
                                cheats::grant_cheat_weapon_kit(&mut rpg, &esm);
                                rpg.has_pipboy = true;
                                rpg.char_created = true;
                                rpg.destroyed_refs.clear();
                                if let Some(q) = esm.find_quest_by_edid("VCG01") {
                                    rpg.set_quest_stage(&esm, q.form_id, 130);
                                    rpg.complete_quest(q.form_id);
                                }
                                if let Some(q2) = esm.find_quest_by_edid("VCG02") {
                                    rpg.set_quest_stage(&esm, q2.form_id, 5);
                                }
                                director.player_controls = Default::default();
                                renderer.set_viewmodel_weapon(
                                    &vfs,
                                    tex_pack,
                                    mesh_pack,
                                    active_viewmodel_model(&esm, &rpg),
                                    args.max_tex,
                                    args.compact_tex,
                                );
                                ch.status = if !was_has_pb {
                                    lang.pick(
                                        "Clinic skipped: Pip-Boy 3000 + Starter Kit granted!",
                                        "已跳过诊所：获得哔哔小子 3000 与全套新手装备！",
                                    )
                                    .to_string()
                                } else {
                                    lang.pick(
                                        "Starter kit already granted; clinic exit unlocked.",
                                        "新手装备已领取，诊所大门已解锁。",
                                    )
                                    .to_string()
                                };
                            }
                            2 => {
                                let mut cg = CharGenOverlayState::from_rpg_with_lang(&rpg, lang);
                                cg.populate_traits(&esm, &rpg, lang);
                                next_overlay_override = Some(AppOverlay::CharGen(cg));
                            }
                            3 => {
                                cheats::grant_cheat_weapon_kit(&mut rpg, &esm);
                                renderer.set_viewmodel_weapon(
                                    &vfs,
                                    tex_pack,
                                    mesh_pack,
                                    active_viewmodel_model(&esm, &rpg),
                                    args.max_tex,
                                    args.compact_tex,
                                );
                                ch.status = lang
                                    .pick(
                                        "Granted Full Weapon Kit (9mm/Varmint/10mm/Dyn + 200 Ammo + 10 Stimpaks + 10 Pins)",
                                        "已发放全武器测试包 (9mm/捕兽步枪/10mm/炸药/200弹药/10治疗针/10发卡)",
                                    )
                                    .to_string();
                            }
                            4 => {
                                rpg.caps = rpg.caps.saturating_add(500);
                                ch.status = if lang.is_zh() {
                                    format!("已增加 +500 瓶盖 (当前 {} 瓶盖)", rpg.caps)
                                } else {
                                    format!("Added +500 Caps (now {} Caps)", rpg.caps)
                                };
                            }
                            5 => {
                                let prev_lvl = rpg.level;
                                rpg.award_xp(500);
                                if rpg.level > prev_lvl {
                                    if let Some(sfx) = levelup_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.82);
                                    }
                                }
                                ch.status = if lang.is_zh() {
                                    format!(
                                        "已增加 +500 XP (等级 {}，可在暂停菜单或哔哔小子升级加点)",
                                        rpg.level
                                    )
                                } else {
                                    format!(
                                        "Added +500 XP (Level {}, ready for Level-Up)",
                                        rpg.level
                                    )
                                };
                            }
                            6 => {
                                rpg.hp = rpg.max_hp;
                                rpg.ap = rpg.max_ap;
                                ch.status = lang
                                    .pick(
                                        "Full Heal: HP & AP restored to 100%.",
                                        "满血满 AP：生命与行动点已完全恢复。",
                                    )
                                    .to_string();
                            }
                            7 => {
                                let _ = apply_sleep_or_wait(
                                    false,
                                    4,
                                    &mut hour,
                                    player.foot_pos,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                );
                                let hh = (hour.floor() as u32) % 24;
                                let mm = ((hour.fract() * 60.0).round() as u32) % 60;
                                ch.status = if lang.is_zh() {
                                    format!("时间推进 +4 小时 -> 当前时间 {:02}:{:02}", hh, mm)
                                } else {
                                    format!("Time advanced +4h -> {:02}:{:02}", hh, mm)
                                };
                            }
                            8 => {
                                if let Some(ft) = FAST_TRAVEL_LOCATIONS.get(ch.teleport_idx) {
                                    pending_cheat_teleport = Some((
                                        ft.cell_spec.to_string(),
                                        ft.world_edid.to_string(),
                                        ft.label.to_string(),
                                    ));
                                    close_overlay = true;
                                }
                            }
                            9 => {
                                if !rpg.has_pipboy {
                                    cheats::grant_cheat_weapon_kit(&mut rpg, &esm);
                                    rpg.has_pipboy = true;
                                }
                                let q_msg = match ch.quest_idx % CHEATS_QUEST_PRESET_COUNT {
                                    0 => {
                                        let _ = cheats::debug_run_quest_stage(&esm, &mut rpg, "VCG02", 10);
                                        lang.pick(
                                            "Sunny Smiles tutorial active (VCG02)!",
                                            "已开启桑妮射击教学 (VCG02)！",
                                        )
                                        .to_string()
                                    }
                                    1 => {
                                        let _ = cheats::debug_run_quest_stage(&esm, &mut rpg, "VMS16", 70);
                                        lang.pick(
                                            "Ghost Town Gunfight (VMS16) started!",
                                            "已开启鬼镇枪战 (VMS16)，清泉镇守卫战即刻打响！",
                                        )
                                        .to_string()
                                    }
                                    _ => {
                                        let _ = cheats::debug_run_quest_stage(&esm, &mut rpg, "VMS16b", 70);
                                        lang.pick(
                                            "Run Goodsprings Run (VMS16b) started!",
                                            "已开启邪恶路线：占领清泉镇 (VMS16b)！",
                                        )
                                        .to_string()
                                    }
                                };
                                sync_actor_enable_states(scene, &esm, &rpg, runtimes);
                                renderer.set_viewmodel_weapon(
                                    &vfs,
                                    tex_pack,
                                    mesh_pack,
                                    active_viewmodel_model(&esm, &rpg),
                                    args.max_tex,
                                    args.compact_tex,
                                );
                                ch.status = q_msg.clone();
                                toast_msg = Some((q_msg, now + 3.2));
                            }
                            _ => {}
                        }
                    }
                }
            }
            AppOverlay::SaveLoad(sl) => {
                if nav_back {
                    match sl.origin {
                        OverlayOrigin::Death => {
                            next_overlay_override = Some(AppOverlay::Death(
                                DeathOverlayState::open_with_delay(
                                saves.synced_dir(),
                                &scene.display_name,
                                esm.gmst_float("fPlayerDeathReloadTime", DEFAULT_PLAYER_DEATH_RELOAD_SECS),
                            ),
                            ));
                        }
                        OverlayOrigin::Ending => {
                            next_overlay_override = Some(AppOverlay::Ending(build_ending_state(
                                &esm,
                                &rpg,
                                play_time_secs as u64,
                            )));
                        }
                        OverlayOrigin::Pause | OverlayOrigin::MainMenu => {
                            next_overlay_override =
                                Some(AppOverlay::Pause(PauseMenuState::with_cheats(args.cheats)));
                        }
                    }
                } else {
                    if nav_up {
                        sl.move_selection(-1);
                    }
                    if nav_down {
                        sl.move_selection(1);
                    }
                    if nav_take_all {
                        if let Some(sel) = sl.selected_slot().cloned() {
                            if sel.occupied {
                                if sl.confirm_delete {
                                    match SaveManager::delete_slot(saves.synced_dir(), sel.slot) {
                                        Ok(()) => {
                                            sl.refresh(saves.synced_dir());
                                            sl.status =
                                                lang.pick("Save deleted", "已删除该存档").into();
                                        }
                                        Err(e) => sl.status = e,
                                    }
                                } else {
                                    sl.confirm_delete = true;
                                }
                            }
                        }
                    } else if nav_accept {
                        sl.confirm_delete = false;
                        if let Some(sel) = sl.selected_slot().cloned() {
                            match sl.mode {
                                _ if sel.is_unreadable() => {
                                    sl.status = lang.pick("Unreadable save", "存档无法读取").into();
                                }
                                SaveLoadMode::Save => {
                                    if !sel.slot.is_manual_writable() {
                                        sl.status = lang
                                            .pick(
                                                "Autosave is automatic; choose Quicksave or Slot 1-6",
                                                "自动存档位由系统自动维护，请选择快速存档或手动存档 1-6",
                                            )
                                            .into();
                                    } else {
                                        let (qtitle, _) = rpg.active_quest_objective_text(&esm);
                                        let sd = SaveData::from_runtime(
                                            current_cell,
                                            world_edid,
                                            player.foot_pos.to_array(),
                                            player.yaw_deg,
                                            player.pitch_deg,
                                            player.walk_mode,
                                            hour,
                                            &rpg,
                                        )
                                        .with_live_actors(scene, runtimes, &esm)
                                        .with_metadata(
                                            sel.slot.label_en(),
                                            scene.display_name.clone(),
                                            qtitle,
                                            play_time_secs as u64,
                                            now_unix_secs(),
                                        )
                                        .with_loaded_plugins(&esm.loaded_plugins);
                                        match SaveManager::save_to_slot(saves.synced_dir(), sel.slot, &sd) {
                                            Ok(_) => {
                                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                                }
                                                sl.refresh(saves.synced_dir());
                                                let lbl = match lang {
                                                    UiLang::En => sel.slot.label_en(),
                                                    UiLang::Zh => sel.slot.label_zh(),
                                                };
                                                sl.status = match lang {
                                                    UiLang::En => format!("Saved to {lbl}"),
                                                    UiLang::Zh => format!("已保存至 {lbl}"),
                                                };
                                                toast_msg = Some((sl.status.clone(), now + 2.4));
                                            }
                                            Err(e) => {
                                                sl.status = match lang {
                                                    UiLang::En => format!("Save Failed: {e}"),
                                                    UiLang::Zh => format!("存档失败: {e}"),
                                                }
                                            }
                                        }
                                    }
                                }
                                SaveLoadMode::Load => {
                                    if sel.occupied {
                                        if let Some(sfx) = ui_ok_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.72);
                                        }
                                        pending_load_slot = Some(sel.slot);
                                    } else {
                                        sl.status =
                                            lang.pick("Slot is empty", "该存档槽位为空").into();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::Settings(st) => {
                if nav_back {
                    match st.origin {
                        OverlayOrigin::MainMenu => return_to_main_menu = true,
                        OverlayOrigin::Death => {
                            next_overlay_override = Some(AppOverlay::Death(
                                DeathOverlayState::open_with_delay(
                                saves.synced_dir(),
                                &scene.display_name,
                                esm.gmst_float("fPlayerDeathReloadTime", DEFAULT_PLAYER_DEATH_RELOAD_SECS),
                            ),
                            ));
                        }
                        OverlayOrigin::Ending => {
                            next_overlay_override = Some(AppOverlay::Ending(build_ending_state(
                                &esm,
                                &rpg,
                                play_time_secs as u64,
                            )));
                        }
                        OverlayOrigin::Pause => {
                            next_overlay_override =
                                Some(AppOverlay::Pause(PauseMenuState::with_cheats(args.cheats)));
                        }
                    }
                } else {
                    if nav_up {
                        st.move_selection(-1);
                    }
                    if nav_down {
                        st.move_selection(1);
                    }
                    let mut changed = false;
                    let delta = if nav_right {
                        1
                    } else if nav_left {
                        -1
                    } else {
                        0
                    };
                    match st.current_row() {
                        SettingsRow::Language if delta != 0 || nav_accept => {
                            lang = if lang.is_zh() { UiLang::En } else { UiLang::Zh };
                            settings.lang = lang.code().to_string();
                            changed = true;
                        }
                        SettingsRow::MasterVolume if delta != 0 => {
                            settings.step_master_volume(delta);
                            apply_settings_volumes(&mut audio, &settings);
                            changed = true;
                        }
                        SettingsRow::MusicVolume if delta != 0 => {
                            settings.step_music_volume(delta);
                            apply_settings_volumes(&mut audio, &settings);
                            changed = true;
                        }
                        SettingsRow::SfxVolume if delta != 0 => {
                            settings.step_sfx_volume(delta);
                            apply_settings_volumes(&mut audio, &settings);
                            changed = true;
                        }
                        SettingsRow::VoiceVolume if delta != 0 => {
                            settings.step_voice_volume(delta);
                            apply_settings_volumes(&mut audio, &settings);
                            changed = true;
                        }
                        SettingsRow::RadioVolume if delta != 0 => {
                            settings.step_radio_volume(delta);
                            apply_settings_volumes(&mut audio, &settings);
                            changed = true;
                        }
                        SettingsRow::LookSensitivity if delta != 0 => {
                            settings.step_look_sensitivity(delta);
                            changed = true;
                        }
                        SettingsRow::RenderScale if delta != 0 || nav_accept => {
                            settings.step_render_scale(if delta != 0 { delta } else { 1 });
                            render_scale = settings.render_scale;
                            changed = true;
                        }
                        SettingsRow::GraphicsTier if delta != 0 || nav_accept => {
                            settings.step_graphics_tier(if delta != 0 { delta } else { 1 });
                            let new_tier = RenderTier::from_graphics_tier(settings.graphics_tier);
                            match renderer.set_render_tier(new_tier) {
                                Ok(tier_changed) => {
                                    if tier_changed {
                                        let (eff_max_tex, eff_compact_tex) = effective_tex_opts(
                                            args.max_tex,
                                            args.max_tex_explicit,
                                            args.compact_tex,
                                            args.compact_tex_explicit,
                                            renderer.render_tier(),
                                        );
                                        actor_skin_bufs.clear();
                                        upload_scene_and_water(
                                            &mut renderer,
                                            scene,
                                            &esm,
                                            &vfs,
                                            tex_pack,
                                            eff_max_tex,
                                            eff_compact_tex,
                                        );
                                        if let Some(pa) = player_actor.as_ref() {
                                            renderer.set_player_actor(
                                                &vfs,
                                                tex_pack,
                                                Some(pa),
                                                eff_max_tex,
                                                eff_compact_tex,
                                            );
                                        }
                                    }
                                }
                                Err(e) => eprintln!("warning: failed to switch render tier: {e}"),
                            }
                            changed = true;
                        }
                        SettingsRow::KillCam if nav_accept || delta != 0 => {
                            settings.toggle_kill_cam();
                            changed = true;
                        }
                        SettingsRow::HardcoreMode if nav_accept || delta != 0 => {
                            rpg.is_hardcore = !rpg.is_hardcore;
                            rpg.refresh_modifiers(&esm);
                            if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.45);
                            }
                            st.status = if rpg.is_hardcore {
                                lang.pick(
                                    "Hardcore Mode ON (H2O/FOD/SLP, HoT Stimpaks, Ammo Weight)",
                                    "硬核模式已开启（脱水/饥饿/困倦、治疗针缓回、弹药负重）",
                                )
                                .into()
                            } else {
                                lang.pick("Hardcore Mode OFF", "硬核模式已关闭").into()
                            };
                        }
                        SettingsRow::ControlsGuide if nav_accept || delta != 0 => {
                            st.show_controls = !st.show_controls;
                        }
                        _ => {}
                    }
                    if changed {
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.45);
                        }
                        let _ = settings.save_to_dir(saves.synced_dir());
                        st.status = lang
                            .pick("Settings saved", "设置已保存并立即生效")
                            .into();
                    }
                }
            }
            AppOverlay::Death(d) => {
                if nav_up {
                    d.move_selection(-1);
                }
                if nav_down {
                    d.move_selection(1);
                }
                // FNV: after the death screen's reload delay the most recent save loads by
                // itself (main menu when there is none); confirming acts immediately.
                let chosen = if nav_accept {
                    if let Some(sfx) = ui_ok_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.68);
                    }
                    Some(d.current_action())
                } else {
                    d.tick(dt)
                };
                if let Some(action) = chosen {
                    match action {
                        DeathAction::LoadLatest => {
                            if let Some(latest) = &d.latest_save {
                                pending_load_slot = Some(latest.slot);
                            } else {
                                toast_msg = Some((
                                    lang.pick("No save available", "暂无可用存档").into(),
                                    now + 2.2,
                                ));
                            }
                        }
                        DeathAction::LoadMenu => {
                            next_overlay_override = Some(AppOverlay::SaveLoad(
                                SaveLoadOverlayState::open(
                                    SaveLoadMode::Load,
                                    OverlayOrigin::Death,
                                    saves.synced_dir(),
                                ),
                            ));
                        }
                        DeathAction::MainMenu => {
                            return_to_main_menu = true;
                        }
                    }
                }
            }
            AppOverlay::Ending(end) => {
                if end.show_credits {
                    end.tick_credits(dt);
                    if nav_up {
                        end.scroll_credits(-3);
                    }
                    if nav_down {
                        end.scroll_credits(3);
                    }
                    if nav_back || nav_accept {
                        end.show_credits = false;
                    }
                } else {
                    if nav_up {
                        end.move_selection(-1);
                    }
                    if nav_down {
                        end.move_selection(1);
                    }
                    if nav_accept {
                        match end.current_action() {
                            EndingAction::ReturnToMainMenu => {
                                return_to_main_menu = true;
                            }
                            EndingAction::LoadSave => {
                                next_overlay_override = Some(AppOverlay::SaveLoad(
                                    SaveLoadOverlayState::open(
                                        SaveLoadMode::Load,
                                        OverlayOrigin::Ending,
                                        saves.synced_dir(),
                                    ),
                                ));
                            }
                            EndingAction::Credits => {
                                let mut roots: Vec<&Path> = vec![args.data_dir.as_path()];
                                if let Some(ds) = packed.as_ref() {
                                    roots.extend(ds.data_roots());
                                }
                                end.load_credits_if_needed(&roots);
                                end.credits_scroll = 0;
                                end.show_credits = true;
                            }
                        }
                    }
                }
            }
            AppOverlay::CompanionWheel(cw) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    let prev_slot = cw.selected_slot;
                    if nav_right || nav_down {
                        cw.selected_slot = (cw.selected_slot + 1) % 8;
                    } else if nav_left || nav_up {
                        cw.selected_slot = (cw.selected_slot + 7) % 8;
                    }
                    if cw.selected_slot != prev_slot {
                        if let Some(sfx) = pipboy_tab_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.35);
                        }
                    }
                    if nav_accept {
                        let action = CompanionWheelAction::from_index(cw.selected_slot);
                        let outcome = rpg.companions.apply_wheel_action(
                            cw.companion_ref_id,
                            action,
                            &esm,
                            &mut rpg.inventory,
                            &mut rpg.world_actors,
                            &mut rpg.player_teammates,
                        );
                        if let Some(sfx) = ui_ok_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.55);
                        }
                        match outcome {
                            CompanionWheelOutcome::Toggled {
                                message_en,
                                message_zh,
                            } => {
                                cw.status = if lang.is_zh() { message_zh } else { message_en };
                                if let Some(aidx) = cw.actor_idx {
                                    if let (Some(rt), Some(c)) = (
                                        runtimes.get_mut(aidx),
                                        rpg.companions.get(cw.companion_ref_id),
                                    ) {
                                        rt.following_player = !c.stance_wait && !c.is_unconscious();
                                        rt.state = if rt.following_player {
                                            ActorAiState::Follow
                                        } else {
                                            ActorAiState::Idle
                                        };
                                        openbryo_world::portal::record_companion_position(
                                            scene, &esm, &mut rpg, aidx, rt,
                                        );
                                    }
                                }
                            }
                            CompanionWheelOutcome::Healed {
                                hp_restored,
                                new_hp,
                                max_hp,
                            } => {
                                cw.status = if lang.is_zh() {
                                    format!("已使用治疗针：+{hp_restored:.0} HP ({new_hp:.0}/{max_hp:.0})")
                                } else {
                                    format!("Stimpak applied: +{hp_restored:.0} HP ({new_hp:.0}/{max_hp:.0})")
                                };
                                if let Some(aidx) = cw.actor_idx {
                                    if let Some(rt) = runtimes.get_mut(aidx) {
                                        rt.hp = new_hp;
                                        rt.state = ActorAiState::Follow;
                                    }
                                }
                            }
                            CompanionWheelOutcome::NoStimpak => {
                                cw.status = lang
                                    .pick("No Stimpaks in inventory.", "背包中没有治疗针。")
                                    .into();
                            }
                            CompanionWheelOutcome::AlreadyFullHealth => {
                                cw.status = lang
                                    .pick("Companion is already at full health.", "同伴当前已满血。")
                                    .into();
                            }
                            CompanionWheelOutcome::OpenTransfer(ref_id) => {
                                next_overlay_override = Some(AppOverlay::CompanionTransfer(
                                    CompanionTransferOverlayState {
                                        companion_ref_id: ref_id,
                                        actor_idx: cw.actor_idx,
                                        active_pane: 0,
                                        player_selected: 0,
                                        companion_selected: 0,
                                        status: String::new(),
                                    },
                                ));
                            }
                            CompanionWheelOutcome::OpenDialogue(ref_id) => {
                                if let Some(aidx) = cw
                                    .actor_idx
                                    .or_else(|| scene.actors.iter().position(|a| a.form_id == ref_id))
                                {
                                    let actor = &scene.actors[aidx];
                                    let (sess, greet_rep) = DialogueSession::start_interactive(
                                        &esm,
                                        &mut rpg,
                                        actor.form_id,
                                        actor.base_id,
                                        &actor.name,
                                        actor.race_id,
                                        actor.is_creature,
                                        scene.cell_form_id,
                                        hour,
                                    );
                                    let _ = director.ingest_external_report(
                                        greet_rep,
                                        scene,
                                        &esm,
                                        &mut rpg,
                                        radiant,
                                        runtimes,
                                        player.foot_pos,
                                        hour,
                                    );
                                    play_dialogue_voice_line(
                                        &sess,
                                        &esm,
                                        packed.as_ref(),
                                        &vfs,
                                        &mut audio,
                                    );
                                    next_overlay_override = Some(AppOverlay::Dialogue(sess));
                                }
                            }
                            CompanionWheelOutcome::Dismissed {
                                name,
                                home_cell_name,
                            } => {
                                if let Some(aidx) = cw.actor_idx {
                                    if let Some(rt) = runtimes.get_mut(aidx) {
                                        rt.following_player = false;
                                        rt.state = ActorAiState::Idle;
                                    }
                                }
                                let msg = if lang.is_zh() {
                                    format!("{name} 已解散，正在返回 {home_cell_name}。")
                                } else {
                                    format!("{name} has been dismissed back to {home_cell_name}.")
                                };
                                toast_msg = Some((msg, now + 3.0));
                                close_overlay = true;
                            }
                            CompanionWheelOutcome::NotFound => close_overlay = true,
                        }
                    }
                }
            }
            AppOverlay::CompanionTransfer(ct) => {
                if nav_back {
                    next_overlay_override = Some(AppOverlay::CompanionWheel(
                        CompanionWheelOverlayState {
                            companion_ref_id: ct.companion_ref_id,
                            actor_idx: ct.actor_idx,
                            selected_slot: CompanionWheelAction::OpenInventory as usize,
                            status: String::new(),
                        },
                    ));
                } else {
                    if nav_left {
                        ct.active_pane = 0;
                    }
                    if nav_right {
                        ct.active_pane = 1;
                    }
                    let comp_len = rpg
                        .companions
                        .get(ct.companion_ref_id)
                        .map(|c| c.inventory.len())
                        .unwrap_or(0);
                    if ct.active_pane == 0 {
                        let n = rpg.inventory.len();
                        if n > 0 {
                            if nav_up {
                                ct.player_selected = ct.player_selected.saturating_sub(1);
                            }
                            if nav_down {
                                ct.player_selected = (ct.player_selected + 1).min(n - 1);
                            }
                            if nav_accept {
                                if let Some(fid) =
                                    rpg.inventory.get(ct.player_selected).map(|i| i.form_id)
                                {
                                    let iname = esm.item_display_name(fid);
                                    if rpg.companions.transfer_to_companion(
                                        ct.companion_ref_id,
                                        fid,
                                        1,
                                        &esm,
                                        &mut rpg.inventory,
                                        &mut rpg.equipped_weapon,
                                        &mut rpg.equipped_armor,
                                    ) {
                                        ct.status = if lang.is_zh() {
                                            format!("已交付：{iname}")
                                        } else {
                                            format!("Gave: {iname}")
                                        };
                                        ct.player_selected = ct
                                            .player_selected
                                            .min(rpg.inventory.len().saturating_sub(1));
                                    }
                                }
                            }
                        }
                    } else if comp_len > 0 {
                        if nav_up {
                            ct.companion_selected = ct.companion_selected.saturating_sub(1);
                        }
                        if nav_down {
                            ct.companion_selected = (ct.companion_selected + 1).min(comp_len - 1);
                        }
                        if nav_accept {
                            if let Some(fid) = rpg
                                .companions
                                .get(ct.companion_ref_id)
                                .and_then(|c| c.inventory.get(ct.companion_selected))
                                .map(|i| i.form_id)
                            {
                                let iname = esm.item_display_name(fid);
                                if rpg.companions.transfer_from_companion(
                                    ct.companion_ref_id,
                                    fid,
                                    1,
                                    &esm,
                                    &mut rpg.inventory,
                                ) {
                                    ct.status = if lang.is_zh() {
                                        format!("已取回：{iname}")
                                    } else {
                                        format!("Took: {iname}")
                                    };
                                    let new_len = rpg
                                        .companions
                                        .get(ct.companion_ref_id)
                                        .map(|c| c.inventory.len())
                                        .unwrap_or(0);
                                    ct.companion_selected = ct
                                        .companion_selected
                                        .min(new_len.saturating_sub(1));
                                }
                            }
                        }
                    }
                }
            }
            AppOverlay::Caravan(cvn) => {
                if cvn.is_finished() {
                    if nav_accept || nav_back {
                        let delta = cvn.settle(&mut rpg);
                        let msg = if matches!(cvn.phase, CaravanPhase::Finished(CaravanOutcome::PlayerWon)) {
                            if lang.is_zh() {
                                format!("大篷车胜利！获得 {delta} 瓶盖")
                            } else {
                                format!("Caravan Victory! +{delta} Caps")
                            }
                        } else {
                            lang.pick("Caravan match ended.", "大篷车牌局结束。").to_string()
                        };
                        toast_msg = Some((msg, now + 2.8));
                        close_overlay = true;
                    }
                } else if nav_back {
                    cvn.forfeit();
                } else {
                    if nav_tab_prev && !cvn.player_hand.is_empty() {
                        cvn.selected_hand = if cvn.selected_hand == 0 {
                            cvn.player_hand.len() - 1
                        } else {
                            cvn.selected_hand - 1
                        };
                    }
                    if nav_tab_next && !cvn.player_hand.is_empty() {
                        cvn.selected_hand = (cvn.selected_hand + 1) % cvn.player_hand.len();
                    }
                    if nav_left {
                        cvn.target_track = (cvn.target_track + 2) % 3;
                    }
                    if nav_right {
                        cvn.target_track = (cvn.target_track + 1) % 3;
                    }
                    if nav_up {
                        cvn.target_side = CaravanSide::Opponent;
                    }
                    if nav_down {
                        cvn.target_side = CaravanSide::Player;
                    }
                    if nav_take_all {
                        let holding_face = cvn
                            .player_hand
                            .get(cvn.selected_hand)
                            .is_some_and(|c| c.is_face());
                        if holding_face || cvn.phase == CaravanPhase::Opening {
                            cvn.target_side = match cvn.target_side {
                                CaravanSide::Player => CaravanSide::Opponent,
                                CaravanSide::Opponent => CaravanSide::Player,
                            };
                        } else if cvn.target_side == CaravanSide::Player {
                            if cvn.disband_player_track(cvn.target_track).is_ok()
                                && !cvn.player_turn
                            {
                                cvn.take_ai_turn();
                            }
                        } else {
                            cvn.target_side = CaravanSide::Player;
                        }
                    }
                    if nav_center_map && !cvn.player_hand.is_empty() {
                        if cvn.discard_player_card(cvn.selected_hand).is_ok() && !cvn.player_turn {
                            cvn.take_ai_turn();
                        }
                    } else if nav_accept && !cvn.player_hand.is_empty() {
                        let tgt = CaravanTarget {
                            side: cvn.target_side,
                            track: cvn.target_track,
                            stack_idx: None,
                        };
                        if let Err(err) = cvn.play_player_card(cvn.selected_hand, tgt) {
                            cvn.status_en = format!("Cannot play there: {err}");
                            cvn.status_zh = "无法在该商路打出此牌（请检查花色/点数方向）。".into();
                        } else if !cvn.is_finished() && !cvn.player_turn {
                            cvn.take_ai_turn();
                        }
                    }
                }
            }
            AppOverlay::Casino {
                session,
                cashier_selected,
            } => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_tab_prev && session.bj_phase != BlackjackPhase::PlayerTurn {
                        session.active_game = session.active_game.prev();
                    }
                    if nav_tab_next && session.bj_phase != BlackjackPhase::PlayerTurn {
                        session.active_game = session.active_game.next();
                    }
                    let step = session.min_bet.max(5) as i32;
                    match session.active_game {
                        CasinoGame::Blackjack => {
                            if session.bj_phase != BlackjackPhase::PlayerTurn {
                                if nav_left {
                                    session.adjust_bet(-step);
                                }
                                if nav_right {
                                    session.adjust_bet(step);
                                }
                                if nav_accept {
                                    session.bj_deal(&mut rpg, &esm);
                                }
                            } else if nav_accept {
                                session.bj_hit(&mut rpg, &esm);
                            } else if nav_take_all {
                                session.bj_stand(&mut rpg, &esm);
                            } else if nav_center_map {
                                session.bj_double(&mut rpg, &esm);
                            }
                        }
                        CasinoGame::Slots => {
                            if nav_left {
                                session.adjust_bet(-step);
                            }
                            if nav_right {
                                session.adjust_bet(step);
                            }
                            if nav_accept {
                                session.slots_spin(&mut rpg, &esm);
                            }
                        }
                        CasinoGame::Roulette => {
                            if nav_left {
                                session.roulette_select_delta(-1);
                            }
                            if nav_right {
                                session.roulette_select_delta(1);
                            }
                            if nav_up {
                                session.adjust_bet(step);
                            }
                            if nav_down {
                                session.adjust_bet(-step);
                            }
                            if nav_accept {
                                session.roulette_spin(&mut rpg, &esm);
                            }
                        }
                        CasinoGame::Cashier => {
                            if nav_up {
                                *cashier_selected = if *cashier_selected == 0 {
                                    4
                                } else {
                                    *cashier_selected - 1
                                };
                            }
                            if nav_down {
                                *cashier_selected = (*cashier_selected + 1) % 5;
                            }
                            if nav_accept {
                                match *cashier_selected {
                                    0 => {
                                        session.buy_chips(&mut rpg, 100);
                                    }
                                    1 => {
                                        session.buy_chips(&mut rpg, 500);
                                    }
                                    2 => {
                                        session.buy_chips(&mut rpg, 2_000);
                                    }
                                    3 => {
                                        session.cash_out_chips(&mut rpg, 100);
                                    }
                                    _ => {
                                        let all = session.standing(&rpg).chips;
                                        session.cash_out_chips(&mut rpg, all);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(banner) = if lang.is_zh() {
                        session.last_comp_banner_zh.clone()
                    } else {
                        session.last_comp_banner_en.clone()
                    } {
                        corner_notifs.push((banner, now + 4.5));
                    }
                }
            }
            AppOverlay::IntroVideo(vid) => {
                if nav_back || nav_accept {
                    let _ = vid.try_skip();
                }
                if !vid.finished {
                    vid.advance_with_audio_clock(dt, audio.voice_elapsed_secs());
                }
                if vid.finished {
                    audio.stop_voice();
                    radio_waiting_for_dj = false;
                    apply_radio_station(
                        radio_station,
                        *active_radio_station_id,
                        &mut radio_mgr,
                        ambient_music_path.as_deref(),
                        &mojave_radio_tracks,
                        &mut audio,
                    );
                    close_overlay = true;
                }
            }
            AppOverlay::MainMenu(_) | AppOverlay::IntroCinematic(_) => {}
            AppOverlay::None => {}
        }

        // Keep the current response synchronized even while gameplay is paused for dialogue.
        director.sample_dialogue(&mut rpg, match &overlay {
            AppOverlay::Dialogue(session) if !close_overlay => Some(session),
            _ => None,
        });
        // Tick `Begin MenuMode` scripts (quests + enabled scene objects/actors) with real `dt` while open.
        if let Some(menu_id) = overlay.menu_mode_id() {
            let mm_out = director.dispatch_menu_mode(
                menu_id,
                dt,
                scene,
                &esm,
                &mut rpg,
                radiant,
                runtimes,
                player.foot_pos,
                hour,
            );
            deferred_dir_out.merge(mm_out);
        }

        // Both a result script and MenuMode can force multiple back steps in one frame.
        if let AppOverlay::Terminal(term) = &mut overlay {
            for _ in 0..deferred_dir_out.terminal_back_steps {
                if !term.back(&esm, &rpg, scene.cell_form_id) {
                    close_overlay = true;
                    break;
                }
            }
        }
        let deferred_move_yaw = deferred_dir_out.marker_yaw_deg(scene);
        // Apply side effects emitted by dialogue, terminal and character creation scripts.
        for &(door_ref, open) in &deferred_dir_out.open_state_changes {
            if let Some(door) = scene.swing_doors.iter_mut().find(|d| d.refr_form_id == door_ref) {
                door.is_open = open;
            }
        }
        for sp in deferred_dir_out.speech_starts {
            dispatch_scene_speech(
                sp,
                &esm,
                director,
                packed.as_ref(),
                &vfs,
                &mut audio,
                &mut ambient_subtitle,
                now,
            );
        }
        let deferred_listener = make_audio_listener(player, hour);
        for sfx in &deferred_dir_out.sounds {
            play_sound_request(&mut audio, &vfs, &esm, sfx, deferred_listener);
        }
        for rb in deferred_dir_out.reputation_banners {
            reputation_banner = Some((rb, now + 4.8));
        }
        for msg in deferred_dir_out.toasts {
            corner_notifs.push((msg.clone(), now + 3.6));
            if toast_msg.is_none() {
                toast_msg = Some((msg, now + 2.8));
            }
        }
        for warn in deferred_dir_out.warning_messages {
            let wmsg = format!("{}: {warn}", lang.pick("Warning", "提示"));
            corner_notifs.push((wmsg.clone(), now + 4.2));
            toast_msg = Some((wmsg, now + 3.4));
        }
        if let Some(track) = deferred_dir_out.music_changes.last() {
            if !music_director.push_script_music(track, Some(&esm), 0.0) {
                let p = args.data_dir.join(track.replace('\\', "/"));
                if p.is_file() {
                    audio.start_music_file(&p, 0.42);
                }
            }
        }
        if let Some((deck_id, _flags, mult)) = deferred_dir_out.open_caravan_menu {
            let opp_name = scene
                .actors
                .iter()
                .zip(runtimes.iter())
                .filter(|(a, rt)| !a.is_creature && rt.is_alive_active())
                .min_by(|(_, a), (_, b)| {
                    a.pos
                        .sub(player.foot_pos)
                        .length_sq()
                        .partial_cmp(&b.pos.sub(player.foot_pos).length_sq())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(a, _)| a.name.clone())
                .unwrap_or_else(|| lang.pick("Caravan Opponent", "大篷车对手").to_string());
            let wager = 50u32.min(rpg.caps);
            let mut sess = CaravanSession::new_from_esm(
                &esm,
                &rpg,
                deck_id,
                &opp_name,
                wager,
                mult,
                (now * 1000.0) as u64 ^ u64::from(deck_id),
            );
            sess.escrow_wager(&mut rpg);
            next_overlay_override = Some(AppOverlay::Caravan(sess));
        } else if let Some((casino_id, game_u8)) = deferred_dir_out.open_casino_menu {
            let luck = rpg.special[6].clamp(1, 10);
            let cs = CasinoSession::new_from_esm(
                &esm,
                casino_id,
                CasinoGame::from_u8(game_u8),
                luck,
                (now * 1000.0) as u64 ^ u64::from(casino_id),
            );
            next_overlay_override = Some(AppOverlay::Casino {
                session: cs,
                cashier_selected: 0,
            });
        } else if deferred_dir_out.open_repair_menu {
            let (bid, bname) = nearest_repair_npc(scene, runtimes, player.foot_pos, lang);
            let nr = if bid != 0 {
                NpcRepairSession::open(&esm, bid, &bname)
            } else {
                NpcRepairSession::open_with_cap(0, &bname, 60)
            };
            next_overlay_override = Some(AppOverlay::NpcRepair(nr));
        } else if deferred_dir_out.open_barber_menu || deferred_dir_out.open_plastic_surgeon_menu {
            let is_barber = deferred_dir_out.open_barber_menu;
            let mut cg = CharGenOverlayState::from_hook(CharGenHookRequest::Race, &rpg, lang);
            cg.populate_traits(&esm, &rpg, lang);
            cg.custom_title = Some(
                if is_barber {
                    lang.pick("BARBER · APPEARANCE", "理发服务 · 外观与姓名")
                } else {
                    lang.pick("RECONSTRUCTION · APPEARANCE", "外观重塑 · 外观与姓名")
                }
                .to_string(),
            );
            next_overlay_override = Some(AppOverlay::CharGen(cg));
        }
        if let Some(teleport) = deferred_dir_out.player_teleport.take() {
            let events = pending_world_events.get_or_insert_with(Default::default);
            events.player_teleport = Some(teleport);
            events.player_move_target = deferred_dir_out.player_move_target;
            events.player_moved_to = None;
        } else if let Some(mp) = deferred_dir_out.player_moved_to {
            *player = PlayerController::spawn_grounded(
                mp,
                deferred_move_yaw.unwrap_or(player.yaw_deg),
                player.pitch_deg,
                true,
                player.walk_mode,
                &scene.collider,
            );
        }
        if deferred_dir_out.request_exit_game {
            mouse_captured = false;
            window.set_relative_mouse(false);
            if let Some(p) = find_special_music_mp3_in_roots(&data_roots, "EndCredits.mp3") {
                audio.set_radio_mode(false);
                audio.start_music_file(&p, 0.42);
            }
            next_overlay_override = Some(AppOverlay::Ending(build_ending_state(
                &esm,
                &rpg,
                play_time_secs as u64,
            )));
        }
        if rpg.equipped_weapon != prev_equipped_weapon {
            renderer.set_viewmodel_weapon(
                &vfs,
                tex_pack,
                mesh_pack,
                active_viewmodel_model(&esm, &rpg),
                args.max_tex,
                args.compact_tex,
            );
        }

        if let Some(next_ov) = next_overlay_override {
            overlay = next_ov;
        } else if close_overlay {
            if matches!(overlay, AppOverlay::Dialogue(_)) {
                audio.stop_voice();
                if let Some(dc) = &mut dialogue_cam {
                    dc.restoring = true;
                }
            } else if let AppOverlay::Loot(ref loot_st) = overlay {
                if let LootSource::Container(cidx) = loot_st.source {
                    if let Some(cont) = scene.containers.get(cidx) {
                        let close_cand = cont.open_sound_path.as_deref().and_then(|p| {
                            let swapped = p.replace("open", "close").replace("OPEN", "CLOSE");
                            if swapped != p && vfs.exists(&swapped) {
                                Some(swapped)
                            } else {
                                None
                            }
                        });
                        if let Some(sfx) = close_cand.as_deref().or(cont.open_sound_path.as_deref()) {
                            let (gl, gr) = compute_spatial_gains(
                                player.eye_pos().to_array(),
                                player.yaw_deg.to_radians(),
                                cont.aabb.center().to_array(),
                                80.0,
                                900.0,
                                0.50,
                            );
                            audio.play_vfs_sound_random(&vfs, sfx, gl, gr, 0.92, AudioBus::Sfx);
                        }
                    }
                }
            }
            overlay = AppOverlay::None;
            if saved_capture_before_modal {
                mouse_captured = true;
                window.set_relative_mouse(true);
            }
        }

        // Handle Multi-Slot Load OR Quick Load (F9)
        let load_data_opt: Option<(SaveData, String)> = if let Some(slot_id) = pending_load_slot {
            match SaveManager::load_from_slot(saves.synced_dir(), slot_id)
                .and_then(|sd| sd.for_load_order(&esm.loaded_plugins))
            {
                Ok(sd) => {
                    let lbl = match lang {
                        UiLang::En => slot_id.label_en(),
                        UiLang::Zh => slot_id.label_zh(),
                    };
                    Some((
                        sd,
                        match lang {
                            UiLang::En => format!("Loaded {lbl}"),
                            UiLang::Zh => format!("已读取：{lbl}"),
                        },
                    ))
                }
                Err(e) => {
                    toast_msg = Some((
                                    match lang {
                                        UiLang::En => format!("Load Failed: {e}"),
                                        UiLang::Zh => format!("读档失败: {e}"),
                                    },
                                    now + 3.0,
                                ));
                    None
                }
            }
        } else if pending_quick_load {
            let loaded = SaveManager::load_from_slot(saves.synced_dir(), SaveSlotId::Quicksave)
                .or_else(|slot_err| {
                    // A committed legacy backup can outlive its primary file.
                    SaveData::read_from_file(saves.synced_quick_path()).map_err(|_| slot_err)
                })
                .and_then(|sd| sd.for_load_order(&esm.loaded_plugins));
            match loaded {
                Ok(sd) => Some((sd, lang.pick("Quick Loaded", "已读取快速存档").into())),
                Err(e) => {
                    let message = format!("{}: {e}", lang.pick("Load Failed", "读档失败"));
                    if let AppOverlay::Pause(pm) = &mut overlay {
                        pm.status = message.clone();
                    }
                    toast_msg = Some((message, now + 2.2));
                    None
                }
            }
        } else {
            None
        };

        if let Some((sd, loaded_toast)) = load_data_opt {
            let dest_lbl = if !sd.location_name.is_empty() {
                sd.location_name.as_str()
            } else {
                sd.cell_spec.as_str()
            };
            show_loading_art(
                present,
                &window,
                &mut renderer,
                &mut loading_picker,
                &esm,
                lang,
                dest_lbl,
                &vfs,
                tex_pack,
            );
            let next_target = CellTarget::parse(&sd.cell_spec);
            let load_world = if sd.world_edid.trim().is_empty() {
                esm.default_world_edid().to_string()
            } else {
                sd.world_edid.clone()
            };
            let loaded_rpg = sd.into_rpg_state(&esm);
            match load_scene_and_streamer_filtered(
                packed.as_ref(),
                &vfs,
                &esm,
                &load_world,
                &next_target,
                args.radius,
                &mut nif_cache,
                Some(&loaded_rpg),
            ) {
                Ok((mut next_scene, next_streamer)) => {
                    rpg = loaded_rpg;
                    rpg.set_game_hour(&esm, sd.hour);
                    let _ = reconcile_scene_actors(
                        &mut next_scene,
                        &esm,
                        &rpg,
                        &mut actor_templates,
                        if packed.is_none() { Some(&vfs) } else { None },
                        |aid, bid| {
                            packed
                                .as_ref()
                                .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                        },
                    );
                    *scene = next_scene;
                    *world_streamer = next_streamer;
                    *radiant =
                        RadiantAiState::new_with_portal_graph(scene, Some(portal_graph.clone()));
                    actor_skin_bufs.clear();
                    upload_scene_and_water(
                        &mut renderer,
                        scene,
                        &esm,
                        &vfs,
                        tex_pack,
                        args.max_tex,
                        args.compact_tex,
                    );
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                    *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                    sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        Vec3::new(sd.pos[0], sd.pos[1], sd.pos[2]),
                        anim_clock,
                        true,
                    );
                    *player = PlayerController::spawn_grounded(
                        Vec3::new(sd.pos[0], sd.pos[1], sd.pos[2]),
                        sd.yaw_deg,
                        sd.pitch_deg,
                        true,
                        sd.walk_mode,
                        &scene.collider,
                    );
                    hour = sd.hour;
                    play_time_secs = sd.play_time_secs as f64;
                    *current_cell = sd.cell_spec;
                    *world_edid = if sd.world_edid.trim().is_empty() {
                        esm.default_world_edid().to_string()
                    } else {
                        sd.world_edid
                    };
                    let _ = renderer.evict_unreferenced_textures(true);
                    *director = ScriptDirector::new();
                    apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, true);
                    let dir_load = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
                    audio.stop_voice();
                    world_ambience.reset_for_cell(&mut audio);
                    prev_imad_ids.clear();
                    diag_tracker.reset();
                    corner_notifs.clear();
                    ambient_subtitle = None;
                    bark_speaker = None;
                    reputation_banner = None;
                    wakeup_pov = None;
                    damage_flash = 0.0;
                    live_tracers.clear();
                    active_dynamites.clear();
                    placed_explosives = seed_scene_placed_explosives(scene, &rpg);
                    active_projectiles.clear();
                    active_explosions.clear();
                    *pending_world_events = Some(Box::new(dir_load));
                    crouch_toggled = false;
                    intro_banner_timer = 0.0;
                    scene_fade_timer = 0.35;
                    scene_fade_duration = 0.35;
                    scene_fade_warm = false;
                    live_impacts.clear();
                    decal_ring.clear();
                    particle_pool.clear();
                    physics_props.clear();
                    sticky_look.clear();
                    kill_cam.cancel();
                    kill_cam_target_idx = None;
                    dialogue_cam = None;
                    overlay = AppOverlay::None;
                    toast_msg = Some((loaded_toast, now + 2.5));
                }
                Err(e) => toast_msg = Some((
                    match lang {
                        UiLang::En => format!("Load Failed: {e}"),
                        UiLang::Zh => format!("读档失败: {e}"),
                    },
                    now + 3.0,
                )),
            }
        }

        // If a locked door was just picked open, immediately step through it
        if let Some(didx) = pending_unlock_door {
            if let Some(door) = scene.doors.get(didx).filter(|d| {
                rpg.effective_lock(d.form_id, d.lock).is_none() && rpg.is_ref_enabled(&esm, d.form_id)
                    && !rpg.destroyed_refs.contains(&d.form_id)
            }).cloned() {
                if let Some(dest_target) = &door.dest_target {
                    let dest_lbl = if !door.dest_cell_name.is_empty() {
                        door.dest_cell_name.as_str()
                    } else {
                        "Mojave Wasteland"
                    };
                    show_loading_art(
                        present,
                        &window,
                        &mut renderer,
                        &mut loading_picker,
                        &esm,
                        lang,
                        dest_lbl,
                        &vfs,
                        tex_pack,
                    );
                    if let Ok((mut next_scene, next_streamer)) = load_door_and_streamer_filtered(
                        packed.as_ref(),
                        &vfs,
                        &esm,
                        dest_target,
                        args.radius,
                        &mut nif_cache,
                        Some(&rpg),
                    ) {
                        let _ = transfer_followers_through_portal(
                            scene,
                            runtimes,
                            radiant,
                            &next_scene,
                            door.dest_pos,
                            door.dest_rot[2],
                            &esm,
                            &mut rpg,
                            &mut actor_templates,
                        );
                        let _ = simulate_scheduled_portal_transitions(
                            hour,
                            &next_scene,
                            &portal_graph,
                            &esm,
                            &mut rpg,
                        );
                        let _ = reconcile_scene_actors(
                            &mut next_scene,
                            &esm,
                            &rpg,
                            &mut actor_templates,
                            if packed.is_none() { Some(&vfs) } else { None },
                            |aid, bid| {
                                packed
                                    .as_ref()
                                    .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                            },
                        );
                        *scene = next_scene;
                        let mut next_streamer = next_streamer;
                        if let DoorCellTarget::Exterior { world_edid: dest_w, .. } = dest_target {
                            *world_edid = dest_w.clone();
                        }
                        *radiant = RadiantAiState::new_with_portal_graph(
                            scene,
                            Some(portal_graph.clone()),
                        );
                        actor_skin_bufs.clear();
                        upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
                        let _ = renderer.evict_unreferenced_textures(true);
                        if let Some(st) = next_streamer.as_mut() {
                            st.record_gpu_tex_bytes(renderer.texture_cache_bytes());
                        }
                        *world_streamer = next_streamer;
                        apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, false);
                        *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                        sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                        let keep_walk = player.walk_mode;
                        *player = PlayerController::spawn_grounded(
                            door.dest_pos,
                            door.dest_rot[2].to_degrees(),
                            0.0,
                            true,
                            keep_walk,
                            &scene.collider,
                        );
                        *current_cell = scene.name.clone();
                        let gmst_rules = rpg.gmst;
                        let total_h = rpg.total_game_hours;
                        let respawn_rep =
                            evaluate_scene_cell_respawn(scene, &esm, &gmst_rules, &mut rpg, total_h);
                        if !respawn_rep.actors_respawned.is_empty() {
                            *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                            sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                        }
                        sync_actor_enable_states(scene, &esm, &rpg, runtimes);
                        apply_kf_animations(
                            scene,
                            runtimes,
                            &mut anim_lib,
                            &vfs,
                            &mut renderer,
                            &mut actor_skin_bufs,
                            player.eye_pos(),
                            anim_clock,
                            true,
                        );
                        let dir_unlock = director.on_enter_cell(
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                            player.foot_pos,
                            hour,
                        );
                        *pending_world_events = Some(Box::new(dir_unlock));
                        trigger_autosave = true;
                        scene_fade_timer = 0.35;
                        scene_fade_duration = 0.35;
                        scene_fade_warm = false;
                        live_impacts.clear();
                        decal_ring.clear();
                        particle_pool.clear();
                        physics_props.clear();
                        sticky_look.clear();
                        kill_cam.cancel();
                        kill_cam_target_idx = None;
                    }
                }
            }
        }

        // Execute World Map Fast Travel from Pip-Boy Tab 4 (advancing game clock & transferring companions!)
        if let Some(ft_dest) = pending_world_fast_travel {
            show_loading_art(
                present,
                &window,
                &mut renderer,
                &mut loading_picker,
                &esm,
                lang,
                &ft_dest.name,
                &vfs,
                tex_pack,
            );
            let next_target = CellTarget::Grid(ft_dest.grid.0, ft_dest.grid.1);
            match load_scene_and_streamer_filtered(
                packed.as_ref(),
                &vfs,
                &esm,
                &ft_dest.world_edid,
                &next_target,
                args.radius,
                &mut nif_cache,
                Some(&rpg),
            ) {
                Ok((mut next_scene, mut next_streamer)) => {
                    rpg.advance_world_clock(&esm, &mut hour, ft_dest.travel_hours);
                    let hc_ft = advance_hardcore_needs(
                        &esm,
                        &mut rpg,
                        ft_dest.travel_hours,
                        false,
                        false,
                    );
                    let hc_notes = if lang.is_zh() {
                        &hc_ft.notifications_zh
                    } else {
                        &hc_ft.notifications_en
                    };
                    for hn in hc_notes {
                        corner_notifs.push((hn.clone(), now + 4.2));
                    }
                    let _ = transfer_followers_through_portal(
                        scene,
                        runtimes,
                        radiant,
                        &next_scene,
                        ft_dest.pos,
                        ft_dest.yaw_deg.to_radians(),
                        &esm,
                        &mut rpg,
                        &mut actor_templates,
                    );
                    let _ = simulate_scheduled_portal_transitions(
                        hour,
                        &next_scene,
                        &portal_graph,
                        &esm,
                        &mut rpg,
                    );
                    let _ = reconcile_scene_actors(
                        &mut next_scene,
                        &esm,
                        &rpg,
                        &mut actor_templates,
                        if packed.is_none() { Some(&vfs) } else { None },
                        |aid, bid| {
                            packed
                                .as_ref()
                                .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                        },
                    );
                    *scene = next_scene;
                    *radiant =
                        RadiantAiState::new_with_portal_graph(scene, Some(portal_graph.clone()));
                    actor_skin_bufs.clear();
                    live_tracers.clear();
                    live_impacts.clear();
                    decal_ring.clear();
                    particle_pool.clear();
                    physics_props.clear();
                    sticky_look.clear();
                    kill_cam.cancel();
                    kill_cam_target_idx = None;
                    active_dynamites.clear();
                    placed_explosives = seed_scene_placed_explosives(scene, &rpg);
                    active_projectiles.clear();
                    active_explosions.clear();
                    scene_fade_timer = 0.35;
                    scene_fade_duration = 0.35;
                    scene_fade_warm = false;
                    upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
                    let _ = renderer.evict_unreferenced_textures(true);
                    if let Some(st) = next_streamer.as_mut() {
                        st.record_gpu_tex_bytes(renderer.texture_cache_bytes());
                    }
                    *world_streamer = next_streamer;
                    let gmst_rules = rpg.gmst;
                    let total_h = rpg.total_game_hours;
                    let _ = evaluate_scene_cell_respawn(scene, &esm, &gmst_rules, &mut rpg, total_h);
                    *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                    sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                    sync_actor_enable_states(scene, &esm, &rpg, runtimes);
                    let keep_walk = player.walk_mode;
                    *player = PlayerController::spawn_grounded(
                        ft_dest.pos,
                        ft_dest.yaw_deg,
                        0.0,
                        true,
                        keep_walk,
                        &scene.collider,
                    );
                    *current_cell = ft_dest.cell_spec;
                    *world_edid = ft_dest.world_edid;
                    apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, true);
                    let entry = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
                    scene.sync_object_group_bounds(&director.object_groups);
                    *pending_world_events = Some(Box::new(entry));
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        anim_clock,
                        true,
                    );
                    world_ambience.reset_for_cell(&mut audio);
                    toast_msg = Some((
                        if lang.is_zh() {
                            format!("快速旅行抵达：{} (+{:.1} 小时)", ft_dest.name, ft_dest.travel_hours)
                        } else {
                            format!("Fast Traveled: {} (+{:.1}h)", ft_dest.name, ft_dest.travel_hours)
                        },
                        now + 3.0,
                    ));
                    trigger_autosave = true;
                }
                Err(e) => toast_msg = Some((
                    match lang {
                        UiLang::En => format!("Fast Travel Failed: {e}"),
                        UiLang::Zh => format!("快速旅行失败: {e}"),
                    },
                    now + 3.0,
                )),
            }
        }

        // Trainer teleport only. Both Pip-Boy tabs use the validated marker destination above.
        if let Some((dest_cell, dest_world, dest_label)) = pending_cheat_teleport {
            show_loading_art(
                present,
                &window,
                &mut renderer,
                &mut loading_picker,
                &esm,
                lang,
                &dest_label,
                &vfs,
                tex_pack,
            );
            let next_target = CellTarget::parse(&dest_cell);
            match load_scene_and_streamer_filtered(
                packed.as_ref(),
                &vfs,
                &esm,
                &dest_world,
                &next_target,
                args.radius,
                &mut nif_cache,
                Some(&rpg),
            ) {
                Ok((mut next_scene, next_streamer)) => {
                    let _ = transfer_followers_through_portal(
                        scene,
                        runtimes,
                        radiant,
                        &next_scene,
                        next_scene.default_camera.pos.sub(Vec3::new(0.0, 0.0, PLAYER_STAND_EYE)),
                        next_scene.default_camera.yaw_deg.to_radians(),
                        &esm,
                        &mut rpg,
                        &mut actor_templates,
                    );
                    rpg.advance_world_clock(&esm, &mut hour, 1.0);
                    let _ = simulate_scheduled_portal_transitions(
                        hour,
                        &next_scene,
                        &portal_graph,
                        &esm,
                        &mut rpg,
                    );
                    let _ = reconcile_scene_actors(
                        &mut next_scene,
                        &esm,
                        &rpg,
                        &mut actor_templates,
                        if packed.is_none() { Some(&vfs) } else { None },
                        |aid, bid| {
                            packed
                                .as_ref()
                                .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                        },
                    );
                    *scene = next_scene;
                    *world_streamer = next_streamer;
                    let hc_ft = advance_hardcore_needs(&esm, &mut rpg, 1.0, false, false);
                    let hc_notes = if lang.is_zh() {
                        &hc_ft.notifications_zh
                    } else {
                        &hc_ft.notifications_en
                    };
                    for hn in hc_notes {
                        corner_notifs.push((hn.clone(), now + 4.2));
                    }
                    *radiant =
                        RadiantAiState::new_with_portal_graph(scene, Some(portal_graph.clone()));
                    actor_skin_bufs.clear();
                    live_tracers.clear();
                    live_impacts.clear();
                    decal_ring.clear();
                    particle_pool.clear();
                    physics_props.clear();
                    sticky_look.clear();
                    kill_cam.cancel();
                    kill_cam_target_idx = None;
                    active_dynamites.clear();
                    placed_explosives = seed_scene_placed_explosives(scene, &rpg);
                    active_projectiles.clear();
                    active_explosions.clear();
                    scene_fade_timer = 0.35;
                    scene_fade_duration = 0.35;
                    scene_fade_warm = false;
                    upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                    let gmst_rules = rpg.gmst;
                    let total_h = rpg.total_game_hours;
                    let _ = evaluate_scene_cell_respawn(scene, &esm, &gmst_rules, &mut rpg, total_h);
                    *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                    sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                    sync_actor_enable_states(scene, &esm, &rpg, runtimes);
                    let keep_walk = player.walk_mode;
                    *player = PlayerController::spawn_grounded(
                        scene.default_camera.pos,
                        scene.default_camera.yaw_deg,
                        scene.default_camera.pitch_deg,
                        false,
                        keep_walk,
                        &scene.collider,
                    );
                    *current_cell = dest_cell;
                    *world_edid = dest_world;
                    let _ = renderer.evict_unreferenced_textures(true);
                    apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, true);
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        anim_clock,
                        true,
                    );
                    let dir_ft = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
                    scene.sync_object_group_bounds(&director.object_groups);
                    world_ambience.reset_for_cell(&mut audio);
                    *pending_world_events = Some(Box::new(dir_ft));
                    if let Some(qt) = rpg.on_entered_scene(&scene.name, &scene.display_name) {
                        toast_msg = Some((qt, now + 3.0));
                    } else {
                        toast_msg = Some((
                            match lang {
                                UiLang::En => format!("Arrived: {}", scene.display_name),
                                UiLang::Zh => format!(
                                    "已抵达：{}",
                                    frontend::localized_location_name(&scene.display_name, lang)
                                ),
                            },
                            now + 2.5,
                        ));
                    }
                    trigger_autosave = true;
                }
                Err(e) => toast_msg = Some((
                    match lang {
                        UiLang::En => format!("Travel Failed: {e}"),
                        UiLang::Zh => format!("移动失败: {e}"),
                    },
                    now + 3.0,
                )),
            }
        }

        // Keep animatable IMAD fades/blurs/wobble ticking during interactive overlays (Dialogue/CharGen/MessageBox)
        // while still pausing them during Pause/MainMenu/SaveLoad/Settings/Intro.
        if !matches!(
            overlay,
            AppOverlay::None
                | AppOverlay::Pause(_)
                | AppOverlay::MainMenu(_)
                | AppOverlay::SaveLoad(_)
                | AppOverlay::Settings(_)
                | AppOverlay::IntroCinematic(_)
                | AppOverlay::IntroVideo(_)
                | AppOverlay::Ending(_)
        ) {
            director.imad_state.step(dt.clamp(0.0, 0.25), &esm);
        }

        // World gameplay update (only when no modal overlay is open)
        if matches!(overlay, AppOverlay::None) {
            let mut interaction_events = pending_world_events.take().map(|events| *events).unwrap_or_default();
            if toggle_third_person {
                *third_person = !*third_person;
                director.first_person = Some(!*third_person);
                toast_msg = Some((
                    if *third_person {
                        lang.pick("Camera: 3rd Person", "视角：第三人称").into()
                    } else {
                        lang.pick("Camera: 1st Person", "视角：第一人称").into()
                    },
                    now + 1.6,
                ));
            }
            if toggle_walk {
                player.toggle_walk_mode(&scene.collider);
                toast_msg = Some((
                    if player.walk_mode {
                        lang.pick("Mode: WALK", "模式: 步行").into()
                    } else {
                        lang.pick("Mode: FREE-FLY", "模式: 自由视角").into()
                    },
                    now + 2.0,
                ));
            }

            if input.key_down(&window, SCANCODE_LEFTBRACKET) {
                hour = (hour - 4.0 * dt).rem_euclid(24.0);
            }
            if input.key_down(&window, SCANCODE_RIGHTBRACKET) {
                hour = (hour + 4.0 * dt).rem_euclid(24.0);
            }

            // Smooth Aim/Zoom (Right Mouse or Gamepad L2) + smooth post-dialogue FOV/angle restore
            let aiming =
                mouse_rmb_held || input.controller_trigger(&window, CONTROLLER_AXIS_TRIGGERLEFT) > 0.25;
            let target_aim = if aiming { 1.0 } else { 0.0 };
            vm_anim.aim_blend += (target_aim - vm_anim.aim_blend) * (dt * 12.0).min(1.0);
            if let Some(dc) = dialogue_cam {
                if dc.restoring {
                    player.yaw_deg = slew_angle_deg(player.yaw_deg, dc.saved_yaw, dt * 9.0);
                    player.pitch_deg = (player.pitch_deg
                        + (dc.saved_pitch - player.pitch_deg) * (dt * 9.0).min(1.0))
                    .clamp(-89.0, 89.0);
                    aim_fov += (dc.saved_fov - aim_fov) * (dt * 9.0).min(1.0);
                    let dyaw = ((dc.saved_yaw - player.yaw_deg + 540.0).rem_euclid(360.0) - 180.0).abs();
                    if dyaw < 0.5 && (dc.saved_pitch - player.pitch_deg).abs() < 0.5 && (dc.saved_fov - aim_fov).abs() < 0.5 {
                        dialogue_cam = None;
                    }
                }
            } else {
                let target_zoom_fov = rpg
                    .equipped_weapon
                    .and_then(|wid| compute_effective_weapon_stats(&esm, &rpg, wid))
                    .and_then(|s| s.zoom_fov_deg)
                    .map(|z| z.clamp(16.0, 50.0))
                    .unwrap_or(50.0);
                aim_fov = 68.0 - (68.0 - target_zoom_fov) * vm_anim.aim_blend;
            }

            // Decay weapon & damage animations (2nd-order damped springs for recoil/sway/land/sprint)
            // Carry the fractional frame on sustained fire so rounding does not slow automatics.
            fire_cooldown = if fire_cooldown > 0.0 && fire_pressed {
                fire_cooldown - dt
            } else {
                (fire_cooldown - dt).max(0.0)
            };
            vm_anim.muzzle_flash = (vm_anim.muzzle_flash - dt * 16.0).max(0.0);
            damage_flash = (damage_flash - dt * 2.2).max(0.0);
            if reload_timer > 0.0 {
                reload_timer = (reload_timer - dt).max(0.0);
                let rd = reload_duration.max(0.25);
                vm_anim.reload_dip = ((reload_timer / rd).clamp(0.0, 1.0) * std::f32::consts::PI)
                    .sin()
                    .max(0.0);
            } else {
                vm_anim.reload_dip = 0.0;
            }
            if equip_timer > 0.0 {
                equip_timer = (equip_timer - dt).max(0.0);
                vm_anim.equip_dip = (equip_timer / 0.32).clamp(0.0, 1.0);
            } else {
                vm_anim.equip_dip = 0.0;
            }
            if melee_swing_timer > 0.0 {
                melee_swing_timer = (melee_swing_timer - dt).max(0.0);
                vm_anim.melee_swing = 1.0 - (melee_swing_timer / 0.34).clamp(0.0, 1.0);
            } else {
                vm_anim.melee_swing = 0.0;
            }
            let desired_fp_key = (rpg.player_is_female, rpg.equipped_armor, rpg.has_pipboy);
            if desired_fp_key != fp_rig_key {
                fp_rig_key = desired_fp_key;
                fp_rig = build_fp_rig_for_player(
                    packed.as_ref(),
                    &vfs,
                    &esm,
                    rpg.player_is_female,
                    rpg.equipped_armor,
                    rpg.has_pipboy,
                );
                fp_skin_bufs.clear();
                renderer.set_viewmodel_hands(
                    &vfs,
                    tex_pack,
                    fp_rig.as_ref().map(|r| r.hands_batches.as_slice()),
                    args.max_tex,
                    args.compact_tex,
                );
                if let Some(ref mut rig) = fp_rig {
                    let pfx = rpg
                        .equipped_weapon
                        .map(|id| esm.weapon_anim_prefix(id))
                        .unwrap_or("h2h");
                    let rlet = rpg
                        .equipped_weapon
                        .and_then(|id| esm.weapons.get(&id))
                        .map(|w| w.reload_anim_letter())
                        .unwrap_or('a');
                    let slot = last_fp_base_slot;
                    rig.weapon_prefix = pfx.to_string();
                    rig.reload_duration = reload_duration;
                    if let Some(k) = FirstPersonRig::resolve_clip(pfx, slot, rlet, &mut anim_lib, &vfs) {
                        rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.0);
                    }
                }
            }
            let weapon_changed =
                rpg.equipped_weapon != last_vm_weapon || rpg.weapon_holstered != last_vm_holstered;
            let aiming_fp = vm_anim.aim_blend > 0.25 && rpg.equipped_weapon.is_some();
            let desired_fp_base_slot: &'static str = if aiming_fp {
                "aim"
            } else if player.walk_mode
                && player.grounded
                && !player.is_seated
                && !wakeup_active
                && last_frame_moving_mag > 0.25
            {
                "move"
            } else {
                "idle"
            };
            if weapon_changed {
                let was_holstered = last_vm_holstered;
                last_vm_weapon = rpg.equipped_weapon;
                last_vm_holstered = rpg.weapon_holstered;
                last_fp_base_slot = desired_fp_base_slot;
                equip_timer = 0.32;
                reload_duration = weapon_reload_duration(&esm, &rpg, &mut anim_lib, &vfs);
                if let Some(ref mut rig) = fp_rig {
                    let pfx = rpg
                        .equipped_weapon
                        .map(|id| esm.weapon_anim_prefix(id))
                        .unwrap_or("h2h");
                    let rlet = rpg
                        .equipped_weapon
                        .and_then(|id| esm.weapons.get(&id))
                        .map(|w| w.reload_anim_letter())
                        .unwrap_or('a');
                    rig.weapon_prefix = pfx.to_string();
                    rig.reload_duration = reload_duration;
                    if let Some(k) = FirstPersonRig::resolve_clip(
                        pfx,
                        desired_fp_base_slot,
                        rlet,
                        &mut anim_lib,
                        &vfs,
                    ) {
                        rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.14);
                    }
                    let slot = if rpg.weapon_holstered {
                        "holster"
                    } else if was_holstered || rpg.equipped_weapon.is_some() {
                        "equip"
                    } else {
                        "equip"
                    };
                    if let Some(k) = FirstPersonRig::resolve_clip(pfx, slot, rlet, &mut anim_lib, &vfs) {
                        rig.anim_state.trigger_upper(&k, false);
                    }
                }
            } else if desired_fp_base_slot != last_fp_base_slot {
                last_fp_base_slot = desired_fp_base_slot;
                if let Some(ref mut rig) = fp_rig {
                    let pfx = rpg
                        .equipped_weapon
                        .map(|id| esm.weapon_anim_prefix(id))
                        .unwrap_or("h2h");
                    let rlet = rpg
                        .equipped_weapon
                        .and_then(|id| esm.weapons.get(&id))
                        .map(|w| w.reload_anim_letter())
                        .unwrap_or('a');
                    if let Some(k) = FirstPersonRig::resolve_clip(
                        pfx,
                        desired_fp_base_slot,
                        rlet,
                        &mut anim_lib,
                        &vfs,
                    ) {
                        rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.12);
                    }
                }
            }
            if let Some(ref mut rig) = fp_rig {
                if !*third_person && !rpg.weapon_holstered {
                    if rig.anim_state.base_clip_key.is_empty() {
                        let pfx = rpg
                            .equipped_weapon
                            .map(|id| esm.weapon_anim_prefix(id))
                            .unwrap_or("h2h");
                        if let Some(k) = FirstPersonRig::resolve_clip(pfx, "idle", 'a', &mut anim_lib, &vfs) {
                            rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.0);
                        }
                    }
                    let pose = rig.step_and_skin(dt, &anim_lib, &mut fp_skin_bufs);
                    renderer.update_viewmodel_hands_vertices(&fp_skin_bufs);
                    if pose.valid {
                        vm_anim.rig_cam_inv = Some(pose.cam_skel.inverse());
                        vm_anim.rig_weapon_world = Some(pose.weapon_skel);
                        vm_anim.draw_hands = true;
                    } else {
                        vm_anim.rig_cam_inv = None;
                        vm_anim.rig_weapon_world = None;
                        vm_anim.draw_hands = false;
                    }
                } else {
                    vm_anim.rig_offset = [0.0; 3];
                    vm_anim.rig_cam_inv = None;
                    vm_anim.rig_weapon_world = None;
                    vm_anim.draw_hands = false;
                }
            } else {
                vm_anim.rig_cam_inv = None;
                vm_anim.rig_weapon_world = None;
                vm_anim.draw_hands = false;
            }
            // Regenerate AP smoothly when not sprinting
            if !last_frame_sprinting {
                rpg.ap = (rpg.ap + dt * 8.0).min(rpg.max_ap);
            }

            // Quick-Use Stimpak (D-Pad Up / Keyboard 3)
            if quick_stimpak_pressed {
                match rpg.quick_use_stimpak(&esm) {
                    StimpakOutcome::Healed { amount, remaining } => {
                        if let Some(sfx) = heal_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.72);
                        }
                        let msg = if rpg.is_hardcore {
                            if lang.is_zh() {
                                format!("注射治疗针 (+{:.0} HP 6秒缓回, 剩余 {remaining})", amount)
                            } else {
                                format!("Used Stimpak (+{:.0} HP over 6s, {remaining} left)", amount)
                            }
                        } else if lang.is_zh() {
                            format!("使用治疗针 (+{:.0} HP, 剩余 {remaining})", amount)
                        } else {
                            format!("Used Stimpak (+{:.0} HP, {remaining} left)", amount)
                        };
                        toast_msg = Some((msg, now + 2.2));
                    }
                    StimpakOutcome::AlreadyFull => {
                        toast_msg = Some((
                            lang.pick("Health already full", "生命值已满").into(),
                            now + 1.6,
                        ));
                    }
                    StimpakOutcome::NoneLeft => {
                        toast_msg = Some((
                            lang.pick("No Stimpaks left", "没有剩余治疗针").into(),
                            now + 1.8,
                        ));
                    }
                }
            }

            // D-Pad Down: Live Special Ammo Swap when >=2 compatible owned ammo variants exist;
            // otherwise falls back to active Quest Objective & Controls Hint!
            if dpad_down_pressed {
                let can_swap_ammo = rpg
                    .equipped_weapon
                    .map(|wid| rpg.compatible_owned_ammo_variants(&esm, wid).len() >= 2)
                    .unwrap_or(false);
                if can_swap_ammo && !rpg.weapon_holstered {
                    cycle_ammo_pressed = true;
                } else {
                    objective_hint_pressed = true;
                }
            }

            // Live Special Ammo Swap (D-Pad Down / Keyboard 2)
            if cycle_ammo_pressed {
                if let Some(swap) = rpg.cycle_weapon_ammo(&esm) {
                    reload_duration = 0.45;
                    reload_timer = 0.45;
                    if let Some(sfx) = reload_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.68);
                    }
                    let amod = ammo_modifiers_summary(&swap.modifiers, lang.is_zh());
                    let lbl = if !swap.short_name.is_empty() {
                        &swap.short_name
                    } else {
                        &swap.full_name
                    };
                    let msg = if amod.is_empty() {
                        if lang.is_zh() {
                            format!("切换弹种: {lbl} ({}/{})", swap.loaded_in_clip, swap.reserve)
                        } else {
                            format!("Ammo: {lbl} ({}/{})", swap.loaded_in_clip, swap.reserve)
                        }
                    } else if lang.is_zh() {
                        format!("切换弹种: {lbl} ({amod})")
                    } else {
                        format!("Ammo: {lbl} ({amod})")
                    };
                    corner_notifs.push((msg.clone(), now + 3.0));
                    toast_msg = Some((msg, now + 2.4));
                } else {
                    toast_msg = Some((
                        lang.pick(
                            "No alternate ammo types in inventory",
                            "背包中没有可切换的其他弹种",
                        )
                        .into(),
                        now + 1.6,
                    ));
                }
            }

            // Quick-Cycle Equipped Weapon (D-Pad Left / Right, Keyboard 1 / 2)
            if cycle_weapon_delta != 0 {
                let (_, wname) = rpg.cycle_weapon(&esm, cycle_weapon_delta);
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    active_viewmodel_model(&esm, &rpg),
                    args.max_tex,
                    args.compact_tex,
                );
                if let Some(sfx) = reload_wav.as_deref() {
                    audio.play_vfs_wav(&vfs, sfx, 0.55);
                }
                toast_msg = Some((
                    match lang {
                        UiLang::En => format!("Equipped: {wname}"),
                        UiLang::Zh => format!("已装备: {wname}"),
                    },
                    now + 1.8,
                ));
            }

            // Show active Quest Objective & Controls Hint (D-Pad Down)
            if objective_hint_pressed {
                let wp = rpg.resolve_quest_waypoint_with_graph(
                    &esm, player.foot_pos, player.yaw_deg, scene, runtimes, world_edid, Some(&portal_graph),
                );
                hint_dismissed_by_action = false;
                hint_strip_until = now + 6.5;
                toast_msg = Some((
                    match lang {
                        UiLang::En => format!("{}  |  [Start] Controls", wp.format_banner()),
                        UiLang::Zh => format!("{}  |  [Start] 按键说明", wp.format_banner()),
                    },
                    now + 3.2,
                ));
            }

            // Reload / Holster / Draw (`X` / `R`: tap = reload or draw/holster; hold ~0.45s = holster/draw)
            let reload_down = !ctrl_flags.fighting_disabled
                && (input.controller_button(&window, CONTROLLER_BUTTON_X) || input.key_down(&window, SCANCODE_R));
            if reload_down {
                reload_hold_secs += dt;
                if !reload_hold_fired && reload_hold_secs >= 0.45 {
                    reload_hold_fired = true;
                    let (holstered, wname) = rpg.toggle_holster(&esm);
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                    if let Some(sfx) = reload_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.55);
                    }
                    let msg = match (holstered, wname) {
                        (true, Some(n)) => format!("Holstered {n}"),
                        (false, Some(n)) => format!("Drew {n}"),
                        _ => "Unarmed".to_string(),
                    };
                    toast_msg = Some((msg, now + 1.6));
                }
            } else if reload_hold_secs > 0.0 {
                if !reload_hold_fired && reload_timer <= 0.0 {
                    if rpg.weapon_holstered && rpg.equipped_weapon.is_some() {
                        rpg.draw_weapon();
                        renderer.set_viewmodel_weapon(
                            &vfs,
                            tex_pack,
                            mesh_pack,
                            active_viewmodel_model(&esm, &rpg),
                            args.max_tex,
                            args.compact_tex,
                        );
                        if let Some(sfx) = reload_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.55);
                        }
                        let wname = rpg
                            .equipped_weapon
                            .map(|id| esm.item_display_name(id))
                            .unwrap_or_else(|| "Weapon".into());
                        toast_msg = Some((
                            match lang {
                                UiLang::En => format!("Drew {wname}"),
                                UiLang::Zh => format!("拔出 {wname}"),
                            },
                            now + 1.6,
                        ));
                    } else {
                        let loaded = rpg.reload_equipped(&esm);
                        if loaded > 0 {
                            reload_duration = weapon_reload_duration(&esm, &rpg, &mut anim_lib, &vfs);
                            reload_timer = reload_duration;
                            if let Some(ref mut rig) = fp_rig {
                                let pfx = rpg.equipped_weapon.map(|id| esm.weapon_anim_prefix(id)).unwrap_or("1hp");
                                let rlet = rpg.equipped_weapon.and_then(|id| esm.weapons.get(&id)).map(|w| w.reload_anim_letter()).unwrap_or('a');
                                if let Some(k) = FirstPersonRig::resolve_clip(pfx, "reload", rlet, &mut anim_lib, &vfs) {
                                    rig.anim_state.trigger_upper(&k, false);
                                }
                            }
                            if let Some(ref pa) = player_actor {
                                if let Some(k) = anim_lib.resolve_for_actor_key(pa, ActorAnimKind::Reload, Some(&esm), &vfs) {
                                    player_anim.trigger_upper(&k, false);
                                }
                            }
                            if let Some(sfx) = reload_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.75);
                            }
                            toast_msg = Some((
                                match lang {
                                    UiLang::En => format!("Reloaded +{loaded}"),
                                    UiLang::Zh => format!("已装弹 +{loaded}"),
                                },
                                now + 1.5,
                            ));
                        } else if rpg.holster_weapon() {
                            renderer.set_viewmodel_weapon(
                                &vfs,
                                tex_pack,
                                mesh_pack,
                                None,
                                args.max_tex,
                                args.compact_tex,
                            );
                            toast_msg = Some((
                                lang.pick("Weapon Holstered", "已收起武器").into(),
                                now + 1.6,
                            ));
                        }
                    }
                }
                reload_hold_secs = 0.0;
                reload_hold_fired = false;
            }

            // Fire weapon / hitscan combat (`R2` / Left Click — auto-draws if holstered!)
            // Sample before making noise so this trigger pull can still earn a sneak critical.
            let firing = fire_pressed && fire_cooldown <= 0.0 && reload_timer <= 0.0;
            perception_delay -= dt;
            if perception_delay <= 0.0 || rpg.player_sneaking != player.crouching || (firing && player.crouching)
                || runtimes.first().is_some_and(|rt| !rt.has_observation())
            {
                rpg.player_sneaking = player.crouching;
                openbryo_world::rpg::sample_player_perception(
                    &esm, &rpg, scene, runtimes, player.foot_pos, player.eye_pos(), hour,
                    last_frame_movement, pipboy_light_on,
                );
                perception_delay = 0.25;
            }
            if firing {
                if rpg.draw_weapon() {
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                } else if rpg.equipped_weapon.is_none() && rpg.weapon_holstered {
                    rpg.weapon_holstered = false;
                }
                let attack = openbryo_world::combat::PlayerAttack::equipped(&esm, &rpg, aiming, last_frame_movement);
                let is_melee = attack.melee;
                if let Some(fired) = director.commit_player_attack(attack, scene, &esm, &mut rpg,
                    radiant, runtimes, player.foot_pos, hour) {
                    interaction_events.merge(fired);
                    fire_cooldown = (fire_cooldown + attack.cooldown).max(0.0);
                    let cam = camera_from_player(&player, &scene, aim_fov);
                    let (shot_pfx, shot_edid) = attack
                        .weapon
                        .and_then(|id| esm.weapons.get(&id))
                        .map(|w| (w.anim_prefix(), w.edid.as_str()))
                        .unwrap_or(("h2h", ""));
                    let cls_scale =
                        ViewmodelFeelSpring::weapon_class_scale(shot_pfx, shot_edid, is_melee);
                    let cam_punch = if attack.pellets == 0 { 0.0 } else { vm_spring.trigger_shot(cls_scale, is_melee) };
                    if cam_punch > 0.0 {
                        player.pitch_deg = (player.pitch_deg + cam_punch).clamp(-89.0, 89.0);
                    }
                    if is_melee {
                        melee_swing_timer = 0.34;
                    }
                    if let Some(ref mut rig) = fp_rig {
                        let pfx = rpg.equipped_weapon.map(|id| esm.weapon_anim_prefix(id)).unwrap_or("h2h");
                        if let Some(k) = FirstPersonRig::resolve_clip(pfx, "attack", 'a', &mut anim_lib, &vfs) {
                            rig.anim_state.trigger_upper(&k, false);
                        }
                    }
                    if let Some(ref pa) = player_actor {
                        let ak = if is_melee { ActorAnimKind::Attack } else { ActorAnimKind::RangedAttack };
                        if let Some(k) = anim_lib.resolve_for_actor_key(pa, ak, Some(&esm), &vfs) {
                            player_anim.trigger_upper(&k, false);
                        }
                    }

                    if attack.pellets == 0 {
                        // Use the device's own sound only. It has no muzzle, shell or physical shot.
                        if let Some(sound) = attack.weapon.and_then(|id| esm.weapons.get(&id)).and_then(|w| w.fire_sound_id) {
                            play_soun_or_path(&mut audio, &vfs, &esm, Some(sound), None, None, false,
                                0.88, AudioBus::Sfx, make_audio_listener(player, hour));
                        }
                    } else if let Some(wid) = attack.explosive_throw(&esm) {
                        let dyn_proj = throw_explosive_from_esm(
                            &esm, wid, PLAYER_REF_ID, cam.pos, cam.forward(), attack.skill,
                        );
                        let toast_text = match dyn_proj.kind {
                            ExplosiveKind::ProximityMine => lang
                                .pick("Proximity Mine Tossed! (arms in 1.5s)", "已投掷感应地雷！(1.5秒后启动)")
                                .to_string(),
                            ExplosiveKind::RemoteCharge => lang
                                .pick("Remote Charge Placed!", "已放置遥控炸药！")
                                .to_string(),
                            ExplosiveKind::TimedGrenade => {
                                let fs = dyn_proj.fuse_remaining;
                                if lang.is_zh() {
                                    format!("已投掷炸药！({fs:.1}秒引信)")
                                } else {
                                    format!("Explosive Thrown! ({fs:.1}s fuse)")
                                }
                            }
                        };
                        active_dynamites.push(dyn_proj);
                        if let Some(sfx) = dynamite_throw_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.88);
                        }
                        toast_msg = Some((toast_text, now + 1.8));
                        // Refresh viewmodel if last dynamite stick was thrown
                        renderer.set_viewmodel_weapon(
                            &vfs,
                            tex_pack,
                            mesh_pack,
                            active_viewmodel_model(&esm, &rpg),
                            args.max_tex,
                            args.compact_tex,
                        );
                    } else {
                        if !is_melee {
                            vm_anim.muzzle_flash = 1.0;
                        }
                        let shot_sid = rpg
                            .equipped_weapon
                            .and_then(|wid| esm.weapons.get(&wid))
                            .and_then(|w| w.fire_sound_id);
                        let shot_wav = resolve_weapon_fire_wav(&vfs, &esm, rpg.equipped_weapon);
                        play_soun_or_path(
                            &mut audio,
                            &vfs,
                            &esm,
                            shot_sid,
                            Some(&shot_wav),
                            None,
                            false,
                            0.85,
                            AudioBus::Sfx,
                            make_audio_listener(player, hour),
                        );

                        let stealth_now = compute_stealth_state_full(
                            player.walk_mode && player.crouching,
                            player.foot_pos,
                            player.eye_pos(),
                            rpg.skill(Skill::Sneak),
                            hour,
                            scene.is_interior,
                            pipboy_light_on,
                            last_frame_movement,
                            rpg.equipped_armor_weight(&esm),
                            &rpg.active_noise_events,
                            &rpg.gmst,
                            Some(&esm),
                            &scene.actors,
                            runtimes,
                            &scene.collider,
                        );
                        let sneak_crit = stealth_now == StealthState::Hidden;
                        let shot_noise =
                            weapon_fire_noise_level(&esm, &rpg, rpg.equipped_weapon, is_melee);
                        rpg.push_noise_event(player.foot_pos, PLAYER_REF_ID, shot_noise, 3.0);
                        if player.crouching { perception_delay = 0.0; }
                        let (muzzle_start, eject_pos) =
                            renderer.viewmodel_muzzle_and_eject_world(&cam, vm_anim);
                        if !is_melee {
                            particle_pool.spawn_muzzle_flash(muzzle_start, cam.forward(), max_particles);
                            if weapon_ejects_brass(&esm, rpg.equipped_weapon) {
                                physics_props.spawn_shell_casing(
                                    eject_pos,
                                    cam.right(),
                                    cam.up(),
                                    cam.forward(),
                                    max_casings,
                                );
                            }
                        }
                        for (aim_dir, outcome) in fire_player_volley(
                            attack, cam.pos, cam.forward(), sneak_crit, &esm, scene, runtimes,
                            &mut rpg, &mut active_projectiles,
                        ) {
                        match outcome {
                            ShotOutcome::Actor(hit) => {
                                if !is_melee {
                                    let col = if hit.critical {
                                        [1.0, 0.78, 0.18]
                                    } else {
                                        [1.0, 0.92, 0.52]
                                    };
                                    live_tracers.push((muzzle_start, hit.hit_point, col, 0.16, 0.16));
                                }
                                live_impacts.push((
                                    hit.hit_point,
                                    cam.forward().scale(-1.0),
                                    ImpactKind::Blood,
                                    0.30,
                                    0.30,
                                ));
                                particle_pool.spawn_impact_sparks(
                                    hit.hit_point,
                                    cam.forward().scale(-1.0),
                                    true,
                                    max_particles,
                                );
                                decal_seed = decal_seed.wrapping_add(1);
                                let blood_imp = resolve_impact(
                                    &esm,
                                    rpg.equipped_weapon,
                                    IMPACT_MAT_ORGANIC,
                                    decal_seed,
                                );
                                let (bpos, bn) = scene
                                    .collider
                                    .raycast_hit_with_mat(hit.hit_point, aim_dir, 140.0)
                                    .or_else(|| {
                                        scene.collider.raycast_hit_with_mat(
                                            hit.hit_point,
                                            Vec3::new(0.0, 0.0, -1.0),
                                            140.0,
                                        )
                                    })
                                    .map(|(p, n, _, _)| (p, n))
                                    .unwrap_or((hit.hit_point, cam.forward().scale(-1.0)));
                                decal_ring.push(
                                    SurfaceDecal::from_impact(bpos, bn, &blood_imp, decal_seed),
                                    max_decals,
                                );
                                if hit.dismemberment.is_dismembered() {
                                    if let Some(rt) = runtimes.get_mut(hit.actor_idx) {
                                        rt.kf_animated = false;
                                    }
                                    emit_dismemberment_vfx(
                                        &esm,
                                        scene,
                                        hit.hit_point,
                                        cam.forward().scale(-1.0),
                                        &hit.dismemberment,
                                        &mut particle_pool,
                                        &mut decal_ring,
                                        &mut physics_props,
                                        &mut decal_seed,
                                        &mut gib_rng,
                                        max_particles,
                                        max_decals,
                                        max_gibs,
                                    );
                                }
                                if hit.killed
                                    && (hit.critical || hit.headshot)
                                    && settings.kill_cam_enabled
                                {
                                    let kind = if is_melee {
                                        KillCamKind::MeleeKill
                                    } else {
                                        KillCamKind::CriticalKill
                                    };
                                    if kill_cam.try_trigger(
                                        &esm,
                                        kind,
                                        cam.pos,
                                        hit.hit_point,
                                        decal_seed,
                                    ) {
                                        kill_cam_target_idx = Some(hit.actor_idx);
                                    }
                                }
                                if let Some(sfx) =
                                    resolve_weapon_impact_wav(&vfs, &esm, &rpg, IMPACT_MAT_ORGANIC)
                                {
                                    play_soun_or_path(
                                        &mut audio,
                                        &vfs,
                                        &esm,
                                        None,
                                        Some(&sfx),
                                        Some(hit.hit_point.to_array()),
                                        true,
                                        0.72,
                                        AudioBus::Sfx,
                                        make_audio_listener(player, hour),
                                    );
                                }
                                let crip_tag = if hit.crippled_limb {
                                    if lang.is_zh() {
                                        format!(" · {}残废!", hit.limb.short_zh())
                                    } else {
                                        format!(" · {} CRIPPLED!", hit.limb.short_en())
                                    }
                                } else {
                                    String::new()
                                };
                                let label = if hit.sneak_crit && hit.headshot {
                                    if lang.is_zh() {
                                        format!("潜行爆头{crip_tag} -{:.0}", hit.damage)
                                    } else {
                                        format!("SNEAK HEADSHOT{crip_tag} -{:.0}", hit.damage)
                                    }
                                } else if hit.sneak_crit {
                                    if lang.is_zh() {
                                        format!("潜行暴击{crip_tag} -{:.0}", hit.damage)
                                    } else {
                                        format!("SNEAK CRIT{crip_tag} -{:.0}", hit.damage)
                                    }
                                } else if hit.critical {
                                    format!("{}{crip_tag} -{:.0}", lang.pick("CRITICAL", "暴击"), hit.damage)
                                } else if hit.headshot {
                                    if lang.is_zh() {
                                        format!("爆头{crip_tag} -{:.0}", hit.damage)
                                    } else {
                                        format!("HEADSHOT{crip_tag} -{:.0}", hit.damage)
                                    }
                                } else if hit.crippled_limb {
                                    format!("{crip_tag} -{:.0}", hit.damage)
                                } else {
                                    format!("-{:.0}", hit.damage)
                                };
                                hitmarker = Some((
                                    label,
                                    hit.headshot || hit.critical,
                                    hit.critical,
                                    now + 0.65,
                                ));
                                if hit.sneak_crit {
                                    if let Some(sfx) = ui_ok_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.78);
                                    }
                                }
                                if hit.quest_toast.is_some() {
                                    trigger_autosave = true;
                                }
                                if let Some(act) = scene.actors.get(hit.actor_idx) {
                                    let dir_hit = director.on_hit_with_limb(
                                        act.form_id,
                                        act.base_id,
                                        openbryo_world::script::PLAYER_REF_ID,
                                        attack.weapon,
                                        Some(hit.limb),
                                        scene,
                                        &esm,
                                        &mut rpg,
                                        radiant,
                                        runtimes,
                                        player.foot_pos,
                                        hour,
                                    );
                                    for rb in dir_hit.reputation_banners {
                                        reputation_banner = Some((rb, now + 4.5));
                                    }
                                    if hit.killed {
                                        let dir_death = director.dispatch_pending_deaths(
                                            scene,
                                            &esm,
                                            &mut rpg,
                                            radiant,
                                            runtimes,
                                            player.foot_pos,
                                            hour,
                                        );
                                        for rb in dir_death.reputation_banners {
                                            reputation_banner = Some((rb, now + 4.5));
                                        }
                                        for sp in dir_death.speech_starts {
                                            dispatch_scene_speech(
                                                sp,
                                                &esm,
                                                director,
                                                packed.as_ref(),
                                                &vfs,
                                                &mut audio,
                                                &mut ambient_subtitle,
                                                now,
                                            );
                                        }
                                    }
                                }
                                for rb in rpg.pending_reputation_banners.drain(..) {
                                    reputation_banner = Some((rb, now + 4.5));
                                }
                                if let Some(lvl) = hit.level_up_toast {
                                    if let Some(sfx) = levelup_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                    toast_msg = Some((lvl, now + 3.2));
                                } else if let Some(qt) = hit.quest_toast {
                                    if let Some(sfx) = quest_done_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                    toast_msg = Some((qt, now + 3.6));
                                } else if hit.sneak_crit {
                                    toast_msg = Some((
                                        if lang.is_zh() {
                                            format!("潜行暴击！(-{:.0})", hit.damage)
                                        } else {
                                            format!("SNEAK ATTACK CRITICAL! (-{:.0})", hit.damage)
                                        },
                                        now + 2.4,
                                    ));
                                } else if hit.killed {
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("Defeated {} (+{} XP)", hit.actor_name, hit.xp_awarded),
                                            UiLang::Zh => format!("击败 {} (+{} XP)", hit.actor_name, hit.xp_awarded),
                                        },
                                        now + 2.5,
                                    ));
                                }
                            }
                            ShotOutcome::Bottle {
                                bottle_ref_id,
                                hit_point,
                                toast,
                            } => {
                                interaction_events.merge(director.on_target_shattered(
                                    bottle_ref_id,
                                    openbryo_world::script::PLAYER_REF_ID,
                                    rpg.equipped_weapon,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                ));
                                if !is_melee {
                                    live_tracers.push((
                                        muzzle_start,
                                        hit_point,
                                        [1.0, 0.92, 0.52],
                                        0.16,
                                        0.16,
                                    ));
                                }
                                live_impacts.push((
                                    hit_point,
                                    cam.forward().scale(-1.0),
                                    ImpactKind::Spark,
                                    0.26,
                                    0.26,
                                ));
                                particle_pool.spawn_impact_sparks(
                                    hit_point,
                                    cam.forward().scale(-1.0),
                                    false,
                                    max_particles,
                                );
                                let bottle_sfx =
                                    resolve_weapon_impact_wav(&vfs, &esm, &rpg, IMPACT_MAT_GLASS);
                                if let Some(sfx) = bottle_sfx.as_deref().or(glass_shatter_wav.as_deref()) {
                                    play_soun_or_path(
                                        &mut audio,
                                        &vfs,
                                        &esm,
                                        None,
                                        Some(sfx),
                                        Some(hit_point.to_array()),
                                        true,
                                        0.88,
                                        AudioBus::Sfx,
                                        make_audio_listener(player, hour),
                                    );
                                }
                                // The object script owns progression. The HUD only reports the impact.
                                let msg = if lang.is_zh() { "目标已击碎".to_string() } else { toast };
                                hitmarker = Some((msg.clone(), false, false, now + 0.55));
                                toast_msg = Some((msg, now + 2.8));
                            }
                            ShotOutcome::Miss { end_point, surface, damage } => {
                                if let Some(reference) = surface.and_then(|hit| hit.reference) {
                                    let hit = openbryo_world::layer3::ObjectHit {
                                        reference, attacker: openbryo_world::script::PLAYER_REF_ID,
                                        weapon: attack.weapon, damage,
                                    };
                                    interaction_events.merge(director.on_object_hit(
                                        hit, scene, &esm, &mut rpg, radiant, runtimes, player.foot_pos, hour,
                                    ));
                                }
                                if !is_melee {
                                    live_tracers.push((
                                        muzzle_start,
                                        end_point,
                                        [1.0, 0.88, 0.42],
                                        0.12,
                                        0.12,
                                    ));
                                    if let Some(hit) = surface {
                                        // Material, decal and script ownership come from the same
                                        // trace, even when an actor or terrain obscures the prop.
                                        let hit_pt = hit.point;
                                        let hit_n = hit.normal;
                                        let impact_mat = scene.collider.terrain()
                                            .sample(hit_pt.x, hit_pt.y)
                                            .filter(|&tz| (hit_pt.z - tz).abs() <= 4.0)
                                            .and_then(|_| scene.collider.terrain().sample_ltex_id(hit_pt.x, hit_pt.y))
                                            .and_then(|lid| esm.land_textures.get(&lid))
                                            .map(|lt| lt.impact_material_index())
                                            .unwrap_or_else(|| openbryo_formats::nif::havok_material_to_impact(hit.material));
                                        live_impacts.push((
                                            hit_pt,
                                            hit_n,
                                            ImpactKind::Spark,
                                            0.24,
                                            0.24,
                                        ));
                                        particle_pool.spawn_impact_sparks(
                                            hit_pt,
                                            hit_n,
                                            false,
                                            max_particles,
                                        );
                                        decal_seed = decal_seed.wrapping_add(1);
                                        let resolved = resolve_impact(
                                            &esm,
                                            rpg.equipped_weapon,
                                            impact_mat,
                                            decal_seed,
                                        );
                                        decal_ring.push(
                                            SurfaceDecal::from_impact(
                                                hit_pt,
                                                hit_n,
                                                &resolved,
                                                decal_seed,
                                            ),
                                            max_decals,
                                        );
                                        let impact_soun = resolved.sound_id.or(resolved.sound2_id);
                                        let impact_wav = resolve_weapon_impact_wav(
                                            &vfs,
                                            &esm,
                                            &rpg,
                                            impact_mat,
                                        );
                                        if impact_soun.is_some() || impact_wav.is_some() {
                                            play_soun_or_path(
                                                &mut audio,
                                                &vfs,
                                                &esm,
                                                impact_soun,
                                                impact_wav.as_deref(),
                                                Some(hit_pt.to_array()),
                                                true,
                                                0.55,
                                                AudioBus::Sfx,
                                                make_audio_listener(player, hour),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        }
                    }
                } else {
                    // Empty clip -> auto-attempt reload!
                    let loaded = rpg.reload_equipped(&esm);
                    if loaded > 0 {
                        reload_duration = weapon_reload_duration(&esm, &rpg, &mut anim_lib, &vfs);
                        reload_timer = reload_duration;
                        if let Some(sfx) = reload_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.75);
                        }
                        toast_msg = Some((
                                match lang {
                                    UiLang::En => format!("Reloaded +{loaded}"),
                                    UiLang::Zh => format!("已装弹 +{loaded}"),
                                },
                                now + 1.5,
                            ));
                    } else {
                        trigger_fire_held = false;
                        mouse_fire_held = false;
                        let dry_sid = rpg
                            .equipped_weapon
                            .and_then(|wid| esm.weapons.get(&wid))
                            .and_then(|w| w.dry_fire_sound_id);
                        play_soun_or_path(
                            &mut audio,
                            &vfs,
                            &esm,
                            dry_sid,
                            Some("sound\\fx\\wpn\\pistol_10mm\\wpn_pistol10mm_firedry.wav"),
                            None,
                            false,
                            0.65,
                            AudioBus::Sfx,
                            make_audio_listener(player, hour),
                        );
                        toast_msg = Some((
                            lang.pick("Out of Ammo!", "弹药耗尽！").into(),
                            now + 1.5,
                        ));
                    }
                }
            }

            // Interaction requires a current hit. Only HUD prompts have sticky grace.
            let pre_cam = if *third_person && dialogue_cam.is_none() && !wakeup_active {
                compute_third_person_camera(&player, &scene, *third_person_dist, aim_fov)
            } else {
                camera_from_player(&player, &scene, aim_fov)
            };
            let mut pre_hit = if wakeup_active || player.is_seated || ctrl_flags.activate_disabled {
                LookHit::None
            } else {
                compute_look_hit_filtered(&pre_cam, &scene, &runtimes, &rpg.picked_up_refs, |rid| {
                    !rpg.destroyed_refs.contains(&rid) && rpg.is_ref_enabled(&esm, rid)
                })
            };
            if player.is_seated
                && !ctrl_flags.movement_disabled
                && (interact_pressed || jump_pressed || toggle_crouch)
            {
                player.stand_up();
                rpg.player_furniture_ref_id = None;
                crouch_toggled = false;
                interact_pressed = false;
                jump_pressed = false;
                toggle_crouch = false;
                toast_msg = Some((
                    lang.pick("Stood up", "已起身").to_string(),
                    now + 1.5,
                ));
            }

            // A script may defer the native portal action until a later tick.
            // Use the normal key, lock, follower and loading path exactly once.
            let requested_door = director.take_player_door(scene, &esm, &rpg);
            if (interact_pressed || requested_door.is_some()) && !wakeup_active {
                if let Some(index) = requested_door {
                    pre_hit = LookHit::Door(index);
                } else if let Some((id, base)) = pre_hit.activation_target(scene, &esm) {
                    let event = director.on_activate(id, base, PLAYER_REF_ID, scene, &esm,
                        &mut rpg, radiant, runtimes, player.foot_pos, hour);
                    if event.activation_consumed || !rpg.is_ref_enabled(&esm, id)
                        || rpg.destroyed_refs.contains(&id) || event.player_teleport.is_some()
                    {
                        hint_dismissed_by_action = true;
                        pre_hit = LookHit::None;
                    }
                    interaction_events.merge(event);
                }
                match pre_hit {
                    LookHit::Door(door_idx) => {
                        let door = scene.doors[door_idx].clone();
                        let locked = rpg.effective_lock(door.form_id, door.lock);
                        let mut blocked_by_lock = false;
                        if let Some(lock) = locked {
                            if let Some(key_id) = lock.key_form_id {
                                if rpg.item_count(key_id) > 0 {
                                    rpg.unlocked_refs.insert(door.form_id);
                                    toast_msg = Some((
                                        lang.pick("Unlocked with Key", "已用钥匙解锁").into(),
                                        now + 2.2,
                                    ));
                                }
                            }
                            if rpg.effective_lock(door.form_id, door.lock).is_some() {
                                blocked_by_lock = true;
                                if lock.requires_key() {
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("{} Requires Key", door.name),
                                            UiLang::Zh => format!("{} 需要钥匙", door.name),
                                        },
                                        now + 2.2,
                                    ));
                                } else if rpg.skill(Skill::Lockpick)
                                    < required_lockpick_skill(lock.level)
                                {
                                    let req = required_lockpick_skill(lock.level);
                                    let cur = rpg.skill(Skill::Lockpick);
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("Requires Lockpick {req} (have {cur})"),
                                            UiLang::Zh => format!("需要开锁技能 {req}（当前 {cur}）"),
                                        },
                                        now + 2.4,
                                    ));
                                } else if rpg.bobby_pin_count(&esm) == 0 {
                                    toast_msg = Some((
                                        lang.pick("Need Bobby Pins to unlock", "需要发卡才能撬锁").into(),
                                        now + 2.2,
                                    ));
                                } else {
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    overlay = AppOverlay::Lockpick(LockpickSession::open_with_skill_localized(
                                        LockpickTargetKind::Door(door_idx),
                                        door.form_id,
                                        &door.name,
                                        lock,
                                        rpg.skill(Skill::Lockpick),
                                        lang.is_zh(),
                                    ));
                                }
                            }
                        }
                        if !blocked_by_lock && rpg.destroyed_refs.contains(&door.form_id) {
                            blocked_by_lock = true;
                            toast_msg = Some((
                                lang.pick(
                                    "This door can't be opened right now.",
                                    "这扇门暂时无法打开。",
                                )
                                .to_string(),
                                now + 2.4,
                            ));
                        }
                        if !blocked_by_lock {
                            if let Some(sfx) = door
                                .open_sound_path
                                .as_deref()
                                .or(Some("sound\\fx\\drs\\drs_woodlight_01_open.wav"))
                            {
                                play_soun_or_path(
                                    &mut audio,
                                    &vfs,
                                    &esm,
                                    None,
                                    Some(sfx),
                                    Some(door.aabb.center().to_array()),
                                    true,
                                    0.78,
                                    AudioBus::Sfx,
                                    make_audio_listener(player, hour),
                                );
                            }
                            if let Some(dest_target) = &door.dest_target {
                                rpg.on_traverse_unlocked_portal(door.dest_door_ref_id);
                                let transition_start = (measure_route || args.bench_frames != 0).then(Instant::now);
                                // Authentic Fallout Loading Screen artwork BEFORE blocking on scene load!
                                let dest_lbl = if !door.dest_cell_name.is_empty() {
                                    door.dest_cell_name.as_str()
                                } else {
                                    "Mojave Wasteland"
                                };
                                show_loading_art(
                                    present,
                                    &window,
                                    &mut renderer,
                                    &mut loading_picker,
                                    &esm,
                                    lang,
                                    dest_lbl,
                                    &vfs,
                                    tex_pack,
                                );

                                let t_door = Instant::now();
                                match load_door_and_streamer_filtered(
                                    packed.as_ref(),
                                    &vfs,
                                    &esm,
                                    dest_target,
                                    args.radius,
                                    &mut nif_cache,
                                    Some(&rpg),
                                ) {
                                    Ok((mut next_scene, next_streamer)) => {
                                        let _ = transfer_followers_through_portal(
                                            scene,
                                            runtimes,
                                            radiant,
                                            &next_scene,
                                            door.dest_pos,
                                            door.dest_rot[2],
                                            &esm,
                                            &mut rpg,
                                            &mut actor_templates,
                                        );
                                        let _ = simulate_scheduled_portal_transitions(
                                            hour,
                                            &next_scene,
                                            &portal_graph,
                                            &esm,
                                            &mut rpg,
                                        );
                                        let _ = reconcile_scene_actors(
                                            &mut next_scene,
                                            &esm,
                                            &rpg,
                                            &mut actor_templates,
                                            if packed.is_none() { Some(&vfs) } else { None },
                                            |aid, bid| {
                                                packed.as_ref().and_then(|p| {
                                                    p.find_actor_instance_in_packed_cells(
                                                        &esm, aid, bid,
                                                    )
                                                })
                                            },
                                        );
                                        *scene = next_scene;
                                        let mut next_streamer = next_streamer;
                                        if let DoorCellTarget::Exterior { world_edid: dest_w, .. } = dest_target {
                                            *world_edid = dest_w.clone();
                                        }
                                        *radiant = RadiantAiState::new_with_portal_graph(
                                            scene,
                                            Some(portal_graph.clone()),
                                        );
                                        actor_skin_bufs.clear();
                                        live_tracers.clear();
                                        live_impacts.clear();
                                        decal_ring.clear();
                                        particle_pool.clear();
                                        physics_props.clear();
                                        sticky_look.clear();
                                        kill_cam.cancel();
                                        kill_cam_target_idx = None;
                                        active_dynamites.clear();
                                        placed_explosives = seed_scene_placed_explosives(scene, &rpg);
                    active_projectiles.clear();
                                        active_explosions.clear();
                                        scene_fade_timer = 0.35;
                                        scene_fade_duration = 0.35;
                                        scene_fade_warm = false;
                                        upload_scene_and_water(
                                            &mut renderer,
                                            scene,
                                            &esm,
                                            &vfs,
                                            tex_pack,
                                            args.max_tex,
                                            args.compact_tex,
                                        );
                                        let _ = renderer.evict_unreferenced_textures(true);
                                        if let Some(st) = next_streamer.as_mut() {
                                            st.record_gpu_tex_bytes(renderer.texture_cache_bytes());
                                        }
                                        *world_streamer = next_streamer;
                                        apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, false);
                                        *runtimes =
                                            ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                                        sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                                        let keep_walk = player.walk_mode;
                                        *player = PlayerController::spawn_grounded(
                                            door.dest_pos,
                                            door.dest_rot[2].to_degrees(),
                                            0.0,
                                            true,
                                            keep_walk,
                                            &scene.collider,
                                        );
                                        *current_cell = scene.name.clone();
                                        let gmst_rules = rpg.gmst;
                                        let total_h = rpg.total_game_hours;
                                        let respawn_rep = evaluate_scene_cell_respawn(
                                            scene,
                                            &esm,
                                            &gmst_rules,
                                            &mut rpg,
                                            total_h,
                                        );
                                        if !respawn_rep.actors_respawned.is_empty() {
                                            *runtimes =
                                                ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                                            sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                                        }
                                        sync_actor_enable_states(scene, &esm, &rpg, runtimes);
                                        apply_kf_animations(
                                            scene,
                                            runtimes,
                                            &mut anim_lib,
                                            &vfs,
                                            &mut renderer,
                                            &mut actor_skin_bufs,
                                            player.eye_pos(),
                                            anim_clock,
                                            true,
                                        );
                                        let dir_door = director.on_enter_cell(
                                            scene,
                                            &esm,
                                            &mut rpg,
                                            radiant,
                                            runtimes,
                                            player.foot_pos,
                                            hour,
                                        );
                                        scene.sync_object_group_bounds(&director.object_groups);
                                        world_ambience.reset_for_cell(&mut audio);
                                        interaction_events.merge(dir_door);
                                        if let Some(start) = transition_start {
                                            frame_meter.work.door = start.elapsed();
                                        }
                                        let door_ms = t_door.elapsed().as_secs_f64() * 1000.0;
                                        let discovered_before = rpg.discovered_locations.clone();
                                        if let Some(qt) = rpg.on_entered_scene(&scene.name, &scene.display_name) {
                                            toast_msg = Some((qt, now + 3.0));
                                        } else {
                                            toast_msg = Some((
                                                match lang {
                                                    UiLang::En => {
                                                        format!("Entered {}", scene.display_name)
                                                    }
                                                    UiLang::Zh => format!(
                                                        "进入：{}",
                                                        frontend::localized_location_name(
                                                            &scene.display_name,
                                                            lang
                                                        )
                                                    ),
                                                },
                                                now + 2.4,
                                            ));
                                        }
                                        let mut newly_discovered: Vec<&String> = rpg
                                            .discovered_locations
                                            .difference(&discovered_before)
                                            .collect();
                                        newly_discovered.sort();
                                        for loc in newly_discovered {
                                            let disc = match lang {
                                                UiLang::En => format!("Discovered: {loc}"),
                                                UiLang::Zh => format!(
                                                    "发现新地点: {}",
                                                    frontend::localized_location_name(loc, lang)
                                                ),
                                            };
                                            corner_notifs.push((disc, now + 4.2));
                                        }
                                        trigger_autosave = true;
                                        println!(
                                            "Door XTEL -> '{}' in {:.1} ms ({} DC, {} actors, {:.1} MiB VRAM)",
                                            scene.display_name,
                                            door_ms,
                                            scene.stats.draw_calls,
                                            scene.stats.actors_loaded,
                                            renderer.mem_stats.total_vram_mib()
                                        );
                                    }
                                    Err(e) => eprintln!("warning: door transition failed: {e}"),
                                }
                            }
                        }
                    }
                    LookHit::SwingDoor(sd_idx) => {
                        let sd = scene.swing_doors[sd_idx].clone();
                        let locked = rpg.effective_lock(sd.refr_form_id, sd.lock).filter(|_| !sd.is_open);
                        let mut blocked_by_lock = false;
                        if let Some(lock) = locked {
                            if let Some(key_id) = lock.key_form_id {
                                if rpg.item_count(key_id) > 0 {
                                    rpg.unlocked_refs.insert(sd.refr_form_id);
                                    toast_msg = Some((
                                        lang.pick("Unlocked with Key", "已用钥匙解锁").into(),
                                        now + 2.2,
                                    ));
                                }
                            }
                            if rpg.effective_lock(sd.refr_form_id, sd.lock).is_some() {
                                blocked_by_lock = true;
                                if lock.requires_key() {
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("{} Requires Key", sd.name),
                                            UiLang::Zh => format!("{} 需要钥匙", sd.name),
                                        },
                                        now + 2.2,
                                    ));
                                } else if rpg.skill(Skill::Lockpick)
                                    < required_lockpick_skill(lock.level)
                                {
                                    let req = required_lockpick_skill(lock.level);
                                    let cur = rpg.skill(Skill::Lockpick);
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("Requires Lockpick {req} (have {cur})"),
                                            UiLang::Zh => format!("需要开锁技能 {req}（当前 {cur}）"),
                                        },
                                        now + 2.4,
                                    ));
                                } else if rpg.bobby_pin_count(&esm) == 0 {
                                    toast_msg = Some((
                                        lang.pick("Need Bobby Pins to unlock", "需要发卡才能撬锁").into(),
                                        now + 2.2,
                                    ));
                                } else {
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    overlay = AppOverlay::Lockpick(LockpickSession::open_with_skill_localized(
                                        LockpickTargetKind::SwingDoor(sd_idx),
                                        sd.refr_form_id,
                                        &sd.name,
                                        lock,
                                        rpg.skill(Skill::Lockpick),
                                        lang.is_zh(),
                                    ));
                                }
                            }
                        }
                        if !blocked_by_lock {
                            let new_open = !sd.is_open;
                            if let Some(slot) = scene.swing_doors.get_mut(sd_idx) {
                                slot.set_player_open(&mut rpg, new_open);
                            }
                            // Opening plays immediately; closing latch sound triggers when leaf reaches `<= 0.06`.
                            if new_open {
                                if let Some(sfx) = sd.open_sound_path.as_deref() {
                                    play_soun_or_path(
                                        &mut audio,
                                        &vfs,
                                        &esm,
                                        None,
                                        Some(sfx),
                                        Some(sd.aabb.center().to_array()),
                                        true,
                                        0.72,
                                        AudioBus::Sfx,
                                        make_audio_listener(player, hour),
                                    );
                                }
                            }
                            toast_msg = Some((
                                if new_open {
                                    format!("{} {}", lang.pick("Opened", "已打开"), sd.name)
                                } else {
                                    format!("{} {}", lang.pick("Closed", "已关闭"), sd.name)
                                },
                                now + 1.4,
                            ));
                        }
                    }
                    LookHit::WorldItem(idx) => {
                        let item = &scene.world_items[idx];
                        let item_base_id = item.base_id;
                        let item_name = item.name.clone();
                        let is_steal = is_item_stealing_with_rpg(item, scene, runtimes, &rpg);
                        rpg.add_item(&esm, item_base_id, 1);
                        rpg.picked_up_refs.insert(item.form_id);
                        let _ = director.on_item_add(
                            item_base_id,
                            PLAYER_REF_ID,
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                            player.foot_pos,
                            hour,
                        );
                        if let Some(sfx) = pickup_wav.as_deref() {
                            audio.play_vfs_wav(&vfs, sfx, 0.72);
                        }
                        if is_steal {
                            match commit_theft(
                                &esm, resolve_effective_owner(item.form_id, item.owner_id, scene, &rpg),
                                &item_name,
                                player.crouching,
                                player.foot_pos,
                                player.eye_pos(),
                                scene,
                                runtimes,
                                &mut rpg,
                            ) {
                                TheftOutcome::Silent { item_name } => {
                                    let msg = if lang.is_zh() {
                                        format!("已窃取 {item_name}")
                                    } else {
                                        format!("Stolen: {item_name}")
                                    };
                                    toast_msg = Some((msg, now + 2.4));
                                }
                                TheftOutcome::Witnessed {
                                    witness_name,
                                    turned_hostile,
                                    ..
                                } => {
                                    let msg = if turned_hostile {
                                        if lang.is_zh() {
                                            format!("盗窃被发现！{witness_name} 变得敌对！")
                                        } else {
                                            format!("Caught stealing! {witness_name} is now hostile!")
                                        }
                                    } else if lang.is_zh() {
                                        format!("盗窃被 {witness_name} 目击！")
                                    } else {
                                        format!("Theft witnessed by {witness_name}!")
                                    };
                                    toast_msg = Some((msg, now + 3.0));
                                }
                            }
                        } else {
                            toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("Added {item_name}"),
                                            UiLang::Zh => format!("已获得 {item_name}"),
                                        },
                                        now + 2.0,
                                    ));
                        }
                    }
                    LookHit::Container(idx) => {
                        let cont = &scene.containers[idx];
                        let locked = rpg.effective_lock(cont.form_id, cont.lock);
                        let mut blocked_by_lock = false;
                        if let Some(lock) = locked {
                            if let Some(key_id) = lock.key_form_id {
                                if rpg.item_count(key_id) > 0 {
                                    rpg.unlocked_refs.insert(cont.form_id);
                                    toast_msg = Some((
                                        lang.pick("Unlocked with Key", "已用钥匙解锁").into(),
                                        now + 2.2,
                                    ));
                                }
                            }
                            if rpg.effective_lock(cont.form_id, cont.lock).is_some() {
                                blocked_by_lock = true;
                                if lock.requires_key() {
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("{} Requires Key", cont.name),
                                            UiLang::Zh => format!("{} 需要钥匙", cont.name),
                                        },
                                        now + 2.2,
                                    ));
                                } else if rpg.skill(Skill::Lockpick)
                                    < required_lockpick_skill(lock.level)
                                {
                                    let req = required_lockpick_skill(lock.level);
                                    let cur = rpg.skill(Skill::Lockpick);
                                    toast_msg = Some((
                                        match lang {
                                            UiLang::En => format!("Requires Lockpick {req} (have {cur})"),
                                            UiLang::Zh => format!("需要开锁技能 {req}（当前 {cur}）"),
                                        },
                                        now + 2.4,
                                    ));
                                } else if rpg.bobby_pin_count(&esm) == 0 {
                                    toast_msg = Some((
                                        lang.pick("Need Bobby Pins to unlock", "需要发卡才能撬锁").into(),
                                        now + 2.2,
                                    ));
                                } else {
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    overlay = AppOverlay::Lockpick(LockpickSession::open_with_skill_localized(
                                        LockpickTargetKind::Container(idx),
                                        cont.form_id,
                                        &cont.name,
                                        lock,
                                        rpg.skill(Skill::Lockpick),
                                        lang.is_zh(),
                                    ));
                                }
                            }
                        }
                        if !blocked_by_lock {
                            let cont_sid = esm.containers.get(&cont.base_id).and_then(|c| c.open_sound_id);
                            play_soun_or_path(
                                &mut audio,
                                &vfs,
                                &esm,
                                cont_sid,
                                cont.open_sound_path.as_deref().or(pickup_wav.as_deref()),
                                Some(cont.aabb.center().to_array()),
                                true,
                                0.70,
                                AudioBus::Sfx,
                                make_audio_listener(player, hour),
                            );
                            saved_capture_before_modal = mouse_captured;
                            mouse_captured = false;
                            window.set_relative_mouse(false);
                            overlay = AppOverlay::Loot(LootOverlayState::new(
                                LootSource::Container(idx),
                            ));
                        }
                    }
                    LookHit::Activator(idx) => {
                        let act = &scene.activators[idx];
                        if act.is_radio() && director.pending_talking_activator != Some(act.form_id) {
                            let now_on = toggle_world_radio(act, &mut rpg);
                            let sfx = if now_on {
                                radio_on_wav.as_deref().or(radio_click_wav.as_deref())
                            } else {
                                radio_off_wav.as_deref().or(radio_click_wav.as_deref())
                            };
                            if let Some(s) = sfx {
                                play_soun_or_path(
                                    &mut audio,
                                    &vfs,
                                    &esm,
                                    None,
                                    Some(s),
                                    Some(act.aabb.center().to_array()),
                                    true,
                                    0.72,
                                    AudioBus::Sfx,
                                    make_audio_listener(player, hour),
                                );
                            }
                            // Tabletop world radios act as 3D proximity looping emitters (via WorldAmbienceState)
                            // without hijacking the player's global Pip-Boy radio station.
                            toast_msg = Some((
                                if now_on {
                                    lang.pick("Radio Turned On", "已开启收音机").to_string()
                                } else {
                                    lang.pick("Radio Turned Off", "已关闭收音机").to_string()
                                },
                                now + 2.2,
                            ));
                        }
                    }
                    LookHit::Terminal(idx) => {
                        // OnActivate already ran. Native access and delayed Activate requests
                        // share the same skill check and menu initialization below.
                        director.pending_terminal = Some(scene.terminals[idx].form_id);
                    }
                    LookHit::Furniture(idx) => {
                        let furn = &scene.furniture[idx];
                        match furn.kind {
                            FurnitureKind::Chair | FurnitureKind::Bench => {
                                let furn_name = furn.name.clone();
                                crouch_toggled = false;
                                seat_player(player, &mut rpg, furn);
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.45);
                                }
                                toast_msg = Some((
                                    if lang.is_zh() {
                                        format!("已坐下：{}（按 A/移动 起身）", furn_name)
                                    } else {
                                        format!("Sitting on {} ([A / Move] to stand)", furn_name)
                                    },
                                    now + 2.4,
                                ));
                            }
                            FurnitureKind::Bed => {
                                if is_bed_owned_with_rpg(furn, scene, runtimes, &rpg) {
                                    toast_msg = Some((
                                        lang.pick(
                                            "You cannot sleep in an owned bed.",
                                            "无法在他人床上睡觉。",
                                        )
                                        .to_string(),
                                        now + 2.4,
                                    ));
                                } else {
                                    let nearby_hostile = runtimes.iter().any(|rt| {
                                        rt.is_alive_active()
                                            && rt.hostile
                                            && rt.pos.sub(player.foot_pos).length() < 900.0
                                    });
                                    if nearby_hostile {
                                        toast_msg = Some((
                                            lang.pick(
                                                "You cannot sleep when enemies are nearby.",
                                                "附近有敌人，无法入睡！",
                                            )
                                            .to_string(),
                                            now + 2.4,
                                        ));
                                    } else {
                                        saved_capture_before_modal = mouse_captured;
                                        mouse_captured = false;
                                        window.set_relative_mouse(false);
                                        hint_dismissed_by_action = true;
                                        overlay = AppOverlay::SleepWait(SleepWaitState::new_sleep(
                                            &furn.name,
                                            hour,
                                        ));
                                    }
                                }
                            }
                            FurnitureKind::Other => {}
                        }
                    }
                    LookHit::Actor { index, dist } if dist <= ACTOR_INTERACT_REACH => {
                        let rt = &runtimes[index];
                        if rt.state == ActorAiState::Dead {
                            saved_capture_before_modal = mouse_captured;
                            mouse_captured = false;
                            window.set_relative_mouse(false);
                            overlay = AppOverlay::Loot(LootOverlayState::new(
                                LootSource::Actor(index),
                            ));
                        } else if !rt.hostile {
                            let actor = &scene.actors[index];
                            let is_comp = rpg.companions.is_companion(actor.form_id)
                                || rpg.player_teammates.contains(&actor.form_id);
                            if is_comp {
                                if !rpg.companions.is_companion(actor.form_id) {
                                    let _ = rpg.companions.recruit(
                                        &esm,
                                        actor.form_id,
                                        actor.base_id,
                                        actor.is_creature,
                                        &actor.edid,
                                        &actor.name,
                                        scene.cell_form_id.unwrap_or(0),
                                        &scene.name,
                                        world_edid,
                                        actor.transform.translation.to_array(),
                                        actor.max_hp,
                                    );
                                }
                                saved_capture_before_modal = mouse_captured;
                                mouse_captured = false;
                                window.set_relative_mouse(false);
                                hint_dismissed_by_action = true;
                                overlay = AppOverlay::CompanionWheel(CompanionWheelOverlayState {
                                    companion_ref_id: actor.form_id,
                                    actor_idx: Some(index),
                                    selected_slot: 0,
                                    status: String::new(),
                                });
                            } else if player.crouching && !actor.is_creature {
                                let disp = rpg.actor_display_name(actor).to_string();
                                if rpg.pickpocket_caught_refs.contains(&actor.form_id) {
                                    toast_msg = Some((
                                        if lang.is_zh() {
                                            format!("{disp} 已经抓到过你扒窃，无法再次下手。")
                                        } else {
                                            format!("{disp} has already caught you pickpocketing.")
                                        },
                                        now + 2.6,
                                    ));
                                } else {
                                    let _ = ensure_npc_pickpocket_inventory(&esm, &mut rpg, actor);
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    hint_dismissed_by_action = true;
                                    overlay = AppOverlay::Pickpocket(PickpocketOverlayState {
                                        actor_idx: index,
                                        mode: PickpocketMode::Steal,
                                        selected: 0,
                                        status: String::new(),
                                    });
                                }
                            } else {
                                let (sess, greet_rep) = DialogueSession::start_interactive(
                                    &esm,
                                    &mut rpg,
                                    actor.form_id,
                                    actor.base_id,
                                    &actor.name,
                                    actor.race_id,
                                    actor.is_creature,
                                    scene.cell_form_id,
                                    hour,
                                );
                                let _ = director.ingest_external_report(
                                    greet_rep,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
                                play_dialogue_voice_line(
                                    &sess,
                                    &esm,
                                    packed.as_ref(),
                                    &vfs,
                                    &mut audio,
                                );
                                dialogue_cam = Some(DialogueCamState {
                                    saved_yaw: player.yaw_deg,
                                    saved_pitch: player.pitch_deg,
                                    saved_fov: aim_fov,
                                    actor_idx: index,
                                    restoring: false,
                                });
                                saved_capture_before_modal = mouse_captured;
                                mouse_captured = false;
                                window.set_relative_mouse(false);
                                hint_dismissed_by_action = true;
                                overlay = AppOverlay::Dialogue(sess);
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Controller look (scaled by live Look Sensitivity setting; respects `looking_disabled`!)
            if !wakeup_active && !ctrl_flags.looking_disabled {
                let rx = input.controller_axis(&window, CONTROLLER_AXIS_RIGHTX);
                let ry = input.controller_axis(&window, CONTROLLER_AXIS_RIGHTY);
                let dyaw = rx * 130.0 * settings.look_sensitivity * dt;
                let dpitch = -(ry * 100.0 * settings.look_sensitivity * dt);
                player.yaw_deg += dyaw;
                player.pitch_deg = (player.pitch_deg + dpitch).clamp(-89.0, 89.0);
                frame_look_delta[0] += dyaw;
                frame_look_delta[1] += dpitch;
            }

            // Movement input (keyboard + controller; respects `movement_disabled`!)
            let mut fwd_in = 0.0f32;
            let mut strafe_in = 0.0f32;
            let mut fly_v = 0.0f32;

            if !ctrl_flags.movement_disabled {
                if input.key_down(&window, SCANCODE_W) {
                    fwd_in += 1.0;
                }
                if input.key_down(&window, SCANCODE_S) {
                    fwd_in -= 1.0;
                }
                if input.key_down(&window, SCANCODE_D) {
                    strafe_in += 1.0;
                }
                if input.key_down(&window, SCANCODE_A) {
                    strafe_in -= 1.0;
                }
                if !player.walk_mode || player.is_swimming {
                    if input.key_down(&window, SCANCODE_SPACE)
                        || input.controller_button(&window, CONTROLLER_BUTTON_Y)
                        || input.controller_button(&window, CONTROLLER_BUTTON_RIGHTSHOULDER)
                    {
                        fly_v += 1.0;
                    }
                    if input.key_down(&window, SCANCODE_LCTRL)
                        || input.key_down(&window, SCANCODE_RCTRL)
                        || input.key_down(&window, SCANCODE_Q)
                        || input.controller_button(&window, CONTROLLER_BUTTON_LEFTSHOULDER)
                    {
                        fly_v -= 1.0;
                    }
                }

                fwd_in -= input.controller_axis(&window, CONTROLLER_AXIS_LEFTY);
                strafe_in += input.controller_axis(&window, CONTROLLER_AXIS_LEFTX);
            }

            let moving_mag = (fwd_in * fwd_in + strafe_in * strafe_in).sqrt().min(1.0);
            last_frame_moving_mag = moving_mag;
            if player.is_seated && !ctrl_flags.movement_disabled && moving_mag > 0.25 {
                player.stand_up();
                rpg.player_furniture_ref_id = None;
                crouch_toggled = false;
            }
            if moving_mag > 0.35 && player.distance_walked > 80.0 {
                hint_dismissed_by_action = true;
            }

            if toggle_crouch && player.walk_mode && !player.is_seated && !wakeup_active {
                crouch_toggled = !crouch_toggled;
            }
            let sprint_held = input.key_down(&window, SCANCODE_LSHIFT)
                || input.key_down(&window, SCANCODE_RSHIFT)
                || (player.walk_mode && input.controller_button(&window, CONTROLLER_BUTTON_LEFTSHOULDER));
            if sprint_held && moving_mag > 0.15 {
                crouch_toggled = false;
            }
            let sprinting_active = sprint_held
                && moving_mag > 0.15
                && !player.is_seated
                && !wakeup_active
                && (!player.walk_mode || rpg.ap > 1.0);
            if sprinting_active && player.walk_mode {
                rpg.spend_ap(dt * 11.0);
            }
            last_frame_sprinting = sprinting_active && player.walk_mode;

            // Posture-scaled walk bob cadence (crouch 0.65x, walk 1.0x, sprint 1.42x) + spring viewmodel feel
            if player.walk_mode && player.grounded && !player.is_seated && !wakeup_active && moving_mag > 0.1 {
                let bob_cadence = if player.crouching {
                    0.65
                } else if sprinting_active {
                    1.42
                } else {
                    1.0
                };
                vm_anim.bob_phase += dt * 7.5 * bob_cadence * moving_mag;
                vm_anim.bob_amount += (moving_mag - vm_anim.bob_amount) * (dt * 8.0).min(1.0);
            } else {
                vm_anim.bob_amount *= (1.0 - dt * 8.0).max(0.0);
            }
            vm_spring.feed_look_delta(frame_look_delta[0], frame_look_delta[1]);
            frame_look_delta = [0.0; 2];
            let cam_pitch_recover = vm_spring.step(
                dt,
                if player.walk_mode && !player.is_seated && !wakeup_active {
                    strafe_in
                } else {
                    0.0
                },
                sprinting_active && player.walk_mode,
                &mut vm_anim,
            );
            if cam_pitch_recover > 0.0 && dialogue_cam.is_none() && !wakeup_active {
                player.pitch_deg = (player.pitch_deg - cam_pitch_recover).clamp(-89.0, 89.0);
            }
            let moving_input = fwd_in.abs() > 0.05 || strafe_in.abs() > 0.05;
            last_frame_movement = if !moving_input || wakeup_active || player.is_seated {
                StealthMovementKind::Still
            } else if last_frame_sprinting {
                StealthMovementKind::Sprint
            } else if player.crouching {
                StealthMovementKind::SneakWalk
            } else {
                StealthMovementKind::Run
            };

            // Route A Phase 3 + Stage 2: Step timed ActiveEffects, Hardcore Survival Needs,
            // Faction Disguise detection & Dynamic WeatherEngine (`WTHR`/`CLMT`)
            rpg.step_active_effects(dt, &esm);
            let scale = time_scale_global.map(|id| rpg.get_global(&esm, id)).unwrap_or(30.0);
            let game_hours_dt = dt * (rpg.time_scale * scale.max(0.0) / 3600.0);
            rpg.advance_world_clock(&esm, &mut hour, game_hours_dt);
            if rpg.is_hardcore {
                let hc_ev = advance_hardcore_needs(&esm, &mut rpg, game_hours_dt, false, false);
                let hc_notes = if lang.is_zh() {
                    &hc_ev.notifications_zh
                } else {
                    &hc_ev.notifications_en
                };
                for hn in hc_notes {
                    corner_notifs.push((hn.clone(), now + 4.2));
                }
            }
            if let Some(ev) = rpg.take_disguise_event() {
                let dmsg = ev.toast(lang.is_zh());
                corner_notifs.push((dmsg.clone(), now + 4.2));
                toast_msg = Some((dmsg, now + 3.0));
            }
            if rpg.active_disguise_faction_id.is_some() {
                sync_scene_disguise_reactions(&esm, &mut rpg, scene, runtimes);
                if let Some(blown) = step_faction_disguise_detection(
                    &esm,
                    &mut rpg,
                    player.foot_pos,
                    player.eye_pos(),
                    scene,
                    runtimes,
                ) {
                    let bmsg = blown.toast(lang.is_zh());
                    corner_notifs.push((bmsg.clone(), now + 4.8));
                    toast_msg = Some((bmsg, now + 3.6));
                }
            }
            if !scene.is_interior && !esm.regions.is_empty() {
                if let Some(w) = scene
                    .cell_form_id
                    .and_then(|cid| esm.world_for_cell_id(cid))
                    .or_else(|| esm.find_world(world_edid))
                {
                    weather_engine.set_region_weather(
                        &esm,
                        w,
                        player.foot_pos.x,
                        player.foot_pos.y,
                        |gid| rpg.get_global(&esm, gid),
                        false,
                    );
                }
            }
            weather_engine.sync_from_rpg(rpg.forced_weather_id);
            weather_engine.step(dt);

            // Keep collider disabled-ref set aligned with script `Disable`/`Enable` & open swinging doors.
            sync_collider_disabled_refs(scene, &esm, &rpg);

            let water_here = scene.water_at(player.foot_pos.x, player.foot_pos.y);
            player.set_water_surface(water_here.map(|w| (w.height, w.water_id)));

            let leg_speed_mult = if player.walk_mode {
                rpg.leg_speed_multiplier()
            } else {
                1.0
            };
            let before_motion = player.foot_pos;
            let was_grounded = player.grounded;
            let step_sfx = if wakeup_active || player.is_seated {
                false
            } else {
                player.step(
                    dt,
                    MoveInput {
                        forward: fwd_in * leg_speed_mult,
                        strafe: strafe_in * leg_speed_mult,
                        fly_vertical: fly_v,
                        sprint: sprinting_active && leg_speed_mult >= 0.95,
                        crouch: crouch_toggled,
                        jump_pressed,
                    },
                    scene.is_interior,
                    &scene.collider,
                )
            };
            director.sample_player_motion(player, before_motion, dt);
            director.raining = weather_engine.is_raining(&esm);
            director.sample_planted_explosives(&placed_explosives);
            director.sample_player_animation(if *third_person {
                player_actor.as_ref().map(|_| &*player_anim)
            } else if !rpg.weapon_holstered {
                fp_rig.as_ref().map(|rig| &rig.anim_state)
            } else {
                None
            });
            world_ambience.player_was_grounded = was_grounded;
            if step_sfx {
                let mode = if player.crouching {
                    "sneak"
                } else if sprinting_active {
                    "run"
                } else {
                    "walk"
                };
                let is_left = world_ambience.player_left_foot;
                world_ambience.player_left_foot = !is_left;
                let fst = footstep_sfx_for_state(
                    &vfs,
                    player.ground_material,
                    mode,
                    is_left,
                    scene.is_interior,
                    player.submerged_depth,
                );
                let gain = if player.crouching {
                    0.12
                } else if sprinting_active {
                    0.30
                } else {
                    0.22
                };
                let rate = audio.random_pitch_jitter(0.05);
                audio.play_vfs_sound_random(&vfs, &fst, gain, gain, rate, AudioBus::Sfx);
                // Skip crouch-stealth dust puffs; spawn dust/water droplets on walk/sprint steps.
                if !player.crouching {
                    let step_int = if sprinting_active { 1.0 } else { 0.65 };
                    particle_pool.spawn_footstep_puff(
                        player.foot_pos,
                        player.ground_material,
                        player.submerged_depth,
                        step_int,
                        max_particles,
                    );
                }
            } else if was_grounded
                && !player.grounded
                && player.vel.z > 40.0
                && !player.is_swimming
                && !wakeup_active
            {
                let fst = footstep_sfx_for_state(
                    &vfs,
                    player.ground_material,
                    "jump",
                    true,
                    scene.is_interior,
                    player.submerged_depth,
                );
                audio.play_vfs_sound_random(&vfs, &fst, 0.24, 0.24, 1.0, AudioBus::Sfx);
            }
            if !player.is_swimming && player.landed_impact_speed > 95.0 && !wakeup_active {
                vm_spring.trigger_landing(player.landed_impact_speed);
            }
            if !player.is_swimming
                && player.landed_impact_speed > 180.0
                && !wakeup_active
                && matches!(overlay, AppOverlay::None)
            {
                let fst = footstep_sfx_for_state(
                    &vfs,
                    player.ground_material,
                    "land",
                    false,
                    scene.is_interior,
                    player.submerged_depth,
                );
                let gain = (player.landed_impact_speed / 500.0).clamp(0.22, 0.55);
                audio.play_vfs_sound_random(&vfs, &fst, gain, gain, 1.0, AudioBus::Sfx);
                let land_int = (player.landed_impact_speed / 260.0).clamp(0.85, 2.0);
                particle_pool.spawn_footstep_puff(
                    player.foot_pos,
                    player.ground_material,
                    player.submerged_depth,
                    land_int,
                    max_particles,
                );
            }

            // Fall damage on landing outside chargen/godmode/swimming.
            if !player.is_swimming
                && player.landed_impact_speed > 550.0
                && !wakeup_active
                && !ctrl_flags.movement_disabled
                && matches!(overlay, AppOverlay::None)
            {
                let fdmg = compute_fall_damage(player.landed_impact_speed);
                if rpg.apply_player_damage(fdmg) > 0.0 {
                    damage_flash = damage_flash.max((fdmg / 60.0).clamp(0.35, 1.0));
                }
            }

            // Underwater breath drain/refill + `WATR` contact damage & radiation.
            if !wakeup_active && matches!(overlay, AppOverlay::None) {
                if rpg.step_breath(&esm, player.is_underwater, dt) {
                    damage_flash = damage_flash.max(0.38);
                }
                if player.submerged_depth > openbryo_world::physics::WATER_CONTACT_DEPTH {
                    if let Some(wid) = player.water_id {
                        if let Some(watr) = esm.waters.get(&wid) {
                            if watr.causes_damage()
                                && watr.damage_per_sec > 0
                                && rpg.apply_player_damage(watr.damage_per_sec as f32 * dt) > 0.0
                            {
                                damage_flash = damage_flash.max(0.28);
                            }
                            if let Some(rate) = watr.radiation_rate(&esm).filter(|r| *r > 0.0 && !rpg.god_mode) {
                                rpg.add_rads(rate * dt, &esm);
                            }
                        }
                    }
                }
                if rpg.hp <= 0.0 {
                    audio.stop_voice();
                    dialogue_cam = None;
                    saved_capture_before_modal = false;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::Death(DeathOverlayState::open_with_delay(
                                saves.synced_dir(),
                                &scene.display_name,
                                esm.gmst_float("fPlayerDeathReloadTime", DEFAULT_PLAYER_DEATH_RELOAD_SECS),
                            ));
                }
            }

            // Lightweight player-vs-actor & actor-vs-actor XZ cylinder separation.
            if !wakeup_active
                && !player.is_seated
                && !ctrl_flags.movement_disabled
                && matches!(overlay, AppOverlay::None)
                && dialogue_cam.is_none()
            {
                let p_h = player.capsule_height();
                for (i, actor) in scene.actors.iter().enumerate() {
                    let Some(rt) = runtimes.get(i) else { continue };
                    if !rt.is_alive_active()
                        || matches!(rt.state, ActorAiState::Sit | ActorAiState::Sleep | ActorAiState::Work)
                    {
                        continue;
                    }
                    let (ar, ah) = actor_capsule_dims(&actor.local_aabb, rt.scale_override, actor.is_creature);
                    if player.foot_pos.z + p_h <= rt.pos.z || rt.pos.z + ah <= player.foot_pos.z {
                        continue;
                    }
                    if let Some((px, py)) = separate_circles_xy(player.foot_pos, PLAYER_RADIUS, rt.pos, ar) {
                        let res = scene.collider.slide_capsule_horizontal(
                            player.foot_pos,
                            px,
                            py,
                            PLAYER_RADIUS,
                            p_h,
                            PLAYER_STEP_HEIGHT,
                        );
                        player.foot_pos.x = res.x;
                        player.foot_pos.y = res.y;
                    }
                }
                let n_act = scene.actors.len().min(runtimes.len());
                for i in 0..n_act {
                    if !runtimes[i].is_alive_active()
                        || matches!(
                            runtimes[i].state,
                            ActorAiState::Sit | ActorAiState::Sleep | ActorAiState::Work
                        )
                    {
                        continue;
                    }
                    let (ri, hi) = actor_capsule_dims(
                        &scene.actors[i].local_aabb,
                        runtimes[i].scale_override,
                        scene.actors[i].is_creature,
                    );
                    for j in (i + 1)..n_act {
                        if !runtimes[j].is_alive_active()
                            || matches!(
                                runtimes[j].state,
                                ActorAiState::Sit | ActorAiState::Sleep | ActorAiState::Work
                            )
                        {
                            continue;
                        }
                        let (rj, hj) = actor_capsule_dims(
                            &scene.actors[j].local_aabb,
                            runtimes[j].scale_override,
                            scene.actors[j].is_creature,
                        );
                        if runtimes[i].pos.z + hi <= runtimes[j].pos.z
                            || runtimes[j].pos.z + hj <= runtimes[i].pos.z
                        {
                            continue;
                        }
                        if let Some((px, py)) = separate_circles_xy(runtimes[i].pos, ri, runtimes[j].pos, rj) {
                            let hx = px * 0.5;
                            let hy = py * 0.5;
                            let pi = scene.collider.slide_capsule_horizontal(
                                runtimes[i].pos,
                                hx,
                                hy,
                                ri,
                                hi,
                                PLAYER_STEP_HEIGHT,
                            );
                            let pj = scene.collider.slide_capsule_horizontal(
                                runtimes[j].pos,
                                -hx,
                                -hy,
                                rj,
                                hj,
                                PLAYER_STEP_HEIGHT,
                            );
                            runtimes[i].pos.x = pi.x;
                            runtimes[i].pos.y = pi.y;
                            runtimes[i].update_aabb_public(&scene.actors[i]);
                            runtimes[j].pos.x = pj.x;
                            runtimes[j].pos.y = pj.y;
                            runtimes[j].update_aabb_public(&scene.actors[j]);
                        }
                    }
                }
            }

            // Seamless exterior worldspace streaming across Mojave cell boundaries (Raw & Packed v13 1×1 tiles)!
            if !scene.is_interior {
                if let Some(streamer) = world_streamer.as_mut() {
                    let stream_start = (measure_route || args.bench_frames != 0).then(Instant::now);
                    let gpu_bytes = renderer.texture_cache_bytes();
                    let stream_res = if streamer.is_packed_mode {
                        if let Some(ds) = packed.as_ref() {
                            let w_edid = world_edid.clone();
                            streamer.update_for_player_with_loader(
                                player.foot_pos,
                                &mut nif_cache,
                                gpu_bytes,
                                |tx, ty| {
                                    ds.load_exterior_chunk_filtered(&w_edid, tx, ty, |rid| {
                                        rpg.is_ref_enabled(&esm, rid)
                                    })
                                },
                            )
                        } else {
                            Ok((openbryo_world::streaming::StreamUpdate::default(), None))
                        }
                    } else {
                        streamer.update_for_player(player.foot_pos, &vfs, &esm, &mut nif_cache)
                    };
                    if let Ok((upd, Some(mut next_scene))) = stream_res {
                        if upd.shifted {
                            prepare_streamed_scene(&mut next_scene, streamer, packed.as_ref(), &vfs, &esm, Some(&rpg));
                            let prev_label = scene.display_name.clone();
                            rpg.world_actors.capture_exterior_walkers(scene, runtimes, &esm);
                            actor_templates.absorb_scene(scene);
                            let _ = reconcile_scene_actors(
                                &mut next_scene,
                                &esm,
                                &rpg,
                                &mut actor_templates,
                                if packed.is_none() { Some(&vfs) } else { None },
                                |aid, bid| {
                                    packed.as_ref().and_then(|p| {
                                        p.find_actor_instance_in_packed_cells(&esm, aid, bid)
                                    })
                                },
                            );
                            *runtimes =
                                WorldStreamer::preserve_actor_runtimes(runtimes, &next_scene, &rpg);
                            sync_actor_enable_states(&next_scene, &esm, &rpg, runtimes);
                            *scene = next_scene;
                            *radiant = RadiantAiState::new_with_portal_graph(
                                scene,
                                Some(portal_graph.clone()),
                            );
                            actor_skin_bufs.clear();
                            upload_scene_and_water(
                                &mut renderer,
                                scene,
                                &esm,
                                &vfs,
                                tex_pack,
                                args.max_tex,
                                args.compact_tex,
                            );
                            let _ = renderer.evict_unreferenced_textures(false);
                            streamer.record_gpu_tex_bytes(renderer.texture_cache_bytes());
                            *current_cell = format!("{},{}", upd.new_center.0, upd.new_center.1);
                            apply_kf_animations(
                                scene,
                                runtimes,
                                &mut anim_lib,
                                &vfs,
                                &mut renderer,
                                &mut actor_skin_bufs,
                                player.eye_pos(),
                                anim_clock,
                                false,
                            );
                            if scene.display_name != prev_label {
                                toast_msg = Some((scene.display_name.clone(), now + 2.2));
                            }
                        }
                    }
                    if let Some(start) = stream_start {
                        frame_meter.work.streaming = start.elapsed();
                    }
                } else if esm.path().is_file() {
                    // Promote packed hybrid exterior into live WorldStreamer if player walks outside loaded grid
                    let cur_grid = world_pos_to_grid(player.foot_pos.x, player.foot_pos.y);
                    if !scene.collider.terrain().cells().contains_key(&cur_grid) {
                        if let Ok((streamer, mut next_scene)) = WorldStreamer::open(
                            &vfs,
                            &esm,
                            world_edid,
                            cur_grid.0,
                            cur_grid.1,
                            args.radius,
                            &mut nif_cache,
                        ) {
                            prepare_streamed_scene(&mut next_scene, &streamer, None, &vfs, &esm, Some(&rpg));
                            rpg.world_actors.capture_exterior_walkers(scene, runtimes, &esm);
                            actor_templates.absorb_scene(scene);
                            reconcile_scene_actors(
                                &mut next_scene, &esm, &rpg, &mut actor_templates, Some(&vfs),
                                |aid, bid| packed.as_ref().and_then(|p| {
                                    p.find_actor_instance_in_packed_cells(&esm, aid, bid)
                                }),
                            );
                            *runtimes =
                                WorldStreamer::preserve_actor_runtimes(runtimes, &next_scene, &rpg);
                            sync_actor_enable_states(&next_scene, &esm, &rpg, runtimes);
                            *scene = next_scene;
                            *world_streamer = Some(streamer);
                            *radiant = RadiantAiState::new(scene, &esm);
                            actor_skin_bufs.clear();
                            upload_scene_and_water(
                                &mut renderer,
                                scene,
                                &esm,
                                &vfs,
                                tex_pack,
                                args.max_tex,
                                args.compact_tex,
                            );
                            *current_cell = format!("{},{}", cur_grid.0, cur_grid.1);
                        }
                    }
                }
                // Live ESM MapMarker proximity discovery (`<= 2200u`, +10 XP + amber banner + chime)!
                if let Some(disc_ev) = check_map_marker_proximity_discovery(
                    &esm,
                    &mut rpg,
                    world_edid,
                    scene.is_interior,
                    player.foot_pos,
                ) {
                    let disc_msg = if lang.is_zh() {
                        format!("发现新地点：{} (+{} XP)", disc_ev.name, disc_ev.xp_gained)
                    } else {
                        format!("Discovered: {} (+{} XP)", disc_ev.name, disc_ev.xp_gained)
                    };
                    if let Some(sfx) = quest_done_wav.as_deref().or(ui_ok_wav.as_deref()) {
                        audio.play_vfs_wav(&vfs, sfx, 0.78);
                    }
                    corner_notifs.push((disc_msg.clone(), now + 4.5));
                    toast_msg = Some((disc_msg, now + 3.5));
                }
            }

            // Step active companion essential unconsciousness & live HP sync
            let in_combat_now = runtimes.iter().any(|rt| {
                rt.is_alive_active() && rt.hostile && rt.pos.sub(player.foot_pos).length() < 1600.0
            });
            for (idx, a) in scene.actors.iter().enumerate() {
                if let (Some(rt), Some(comp)) = (runtimes.get_mut(idx), rpg.companions.get_mut(a.form_id)) {
                    if rt.hp <= 0.0 && !rpg.is_hardcore {
                        comp.hp = 1.0;
                        comp.unconscious_timer = openbryo_world::companion::COMPANION_UNCONSCIOUS_DURATION;
                        rt.hp = 1.0;
                        rt.state = ActorAiState::Idle;
                        rt.following_player = false;
                        let msg = if lang.is_zh() {
                            format!("{} 已陷入昏迷！", comp.name)
                        } else {
                            format!("{} is unconscious!", comp.name)
                        };
                        toast_msg = Some((msg, now + 2.6));
                    } else if comp.unconscious_timer <= 0.0 {
                        comp.hp = rt.hp.clamp(1.0, comp.max_hp);
                    }
                }
            }
            for rec_id in rpg.companions.step_unconscious(dt, in_combat_now) {
                if let Some(idx) = scene.actors.iter().position(|a| a.form_id == rec_id) {
                    if let (Some(rt), Some(comp)) = (runtimes.get_mut(idx), rpg.companions.get(rec_id)) {
                        rt.hp = comp.hp;
                        rt.following_player = !comp.stance_wait;
                        rt.state = if rt.following_player {
                            ActorAiState::Follow
                        } else {
                            ActorAiState::Idle
                        };
                    }
                }
            }

            // Step Hostile, Allied Ranged Gunfire & CSTY Tactical Combat AI
            rpg.player_sneaking = player.crouching;
            let player_dt_now = rpg.player_dt(&esm);
            let ai_events = openbryo_world::rpg::step_actors_ai_rpg(
                dt_sim,
                player.foot_pos,
                player_dt_now,
                &scene.actors,
                runtimes,
                &scene.collider,
                radiant.navmesh.is_empty(),
                Some(&esm),
                &mut rpg,
            );

            for &(shooter, weapon) in &ai_events.scripted_shots {
                interaction_events.merge(director.on_weapon_fire(Some(weapon), shooter, scene, &esm,
                    &mut rpg, radiant, runtimes, player.foot_pos, hour));
            }
            // Dispatch hits before the director drains OnDeath for this tick.
            for hit in &ai_events.npc_hits {
                interaction_events.merge(director.on_hit_with_limb(
                    hit.victim_ref_id, hit.victim_base_id, hit.attacker_ref_id, hit.weapon_id,
                    Some(hit.limb), scene, &esm, &mut rpg, radiant, runtimes, player.foot_pos, hour,
                ));
            }

            // Step generic Radiant AI (`PACK` schedules, `NAVM` A* pathing, `AddScriptPackage`/`evp`,
            // `FURN` sitting, `PACK_TYPE_DIALOGUE` ForceGreet, `Look`/`StopLook`, `HELLO` barks)
            let radiant_events = radiant.step(
                dt,
                hour,
                player.foot_pos,
                modal_open || audio.is_voice_playing(),
                None,
                scene,
                &esm,
                &rpg,
                runtimes,
            );
            let bark_listener = make_audio_listener(player, hour);
            for bark in &radiant_events.barks {
                if director.active_subtitle().is_none() {
                    let ep = runtimes.get(bark.actor_idx).map(|rt| rt.pos.to_array());
                    play_ambient_bark_voice(
                        bark,
                        &esm,
                        packed.as_ref(),
                        &vfs,
                        &mut audio,
                        bark_listener,
                        ep,
                    );
                    bark_speaker = Some((bark.actor_idx, now + 3.6));
                    ambient_subtitle = Some((bark.speaker_name.clone(), bark.text.clone(), now + 3.8));
                }
            }
            let rad_dir_out = director.apply_radiant_events(
                &radiant_events,
                scene,
                &esm,
                &mut rpg,
                radiant,
                runtimes,
                player.foot_pos,
                hour,
            );

            // Step live Bethesda `SCDA` Script Director (`XPRM` TriggerVolumes, 4 Hz `GameMode`,
            // multi-NPC `Say`/`SayTo`/`StartConversation` scenes, `IMAD`, `REPU` banners & `MESG` queue)
            let pre_step_weap = rpg.equipped_weapon;
            let mut dir_out = director.step(
                dt,
                hour,
                player.foot_pos,
                scene,
                &esm,
                &mut rpg,
                radiant,
                runtimes,
            );
            scene.sync_object_group_bounds(&director.object_groups);
            dir_out.merge(rad_dir_out);
            dir_out.merge(interaction_events);
            // Scripted and physical TACT activations use the same dialogue menu.
            // A remote speaker has no local face to move the camera toward. Dispatch
            // the greeting before draining effects so its scripts run exactly once.
            if matches!(overlay, AppOverlay::None) && dir_out.player_teleport.is_none()
                && !director.has_blocking_modal_prompt(&esm) && !director.has_unconsumed_button_press()
            {
                if let Some((session, report)) = director.take_talking_activator_dialogue(
                    scene, &esm, &mut rpg, hour,
                ) {
                    dir_out.merge(director.ingest_external_report(report, scene, &esm, &mut rpg,
                        radiant, runtimes, player.foot_pos, hour));
                    play_dialogue_voice_line(&session, &esm, packed.as_ref(), &vfs, &mut audio);
                    dialogue_cam = None;
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    hint_dismissed_by_action = true;
                    overlay = AppOverlay::Dialogue(session);
                }
            }
            // Milestone M12: `SetOpenState` drives the real in-cell swing doors.
            for &(door_ref, open) in &dir_out.open_state_changes {
                if let Some(sd) = scene.swing_doors.iter_mut().find(|d| d.refr_form_id == door_ref) {
                    sd.is_open = open;
                }
            }
            // Milestone M12: instantiate `PlaceAtMe` / `PlaceLeveledActorAtMe` created refs.
            let mut spawned_any_actor = director.take_pending_arrivals()
                && openbryo_world::portal::materialize_script_arrivals(
                    scene, &esm, &rpg, &mut actor_templates,
                    if packed.is_none() { Some(&vfs) } else { None },
                    |aid, bid| packed.as_ref().and_then(|p| {
                        p.find_actor_instance_in_packed_cells(&esm, aid, bid)
                    }),
                    runtimes, radiant,
                ) > 0;
            for req in std::mem::take(&mut dir_out.spawn_requests) {
                let outcome = openbryo_world::portal::instantiate_spawn_request(
                    &req,
                    scene,
                    runtimes,
                    radiant,
                    &esm,
                    &mut rpg,
                    &mut actor_templates,
                    if packed.is_none() { Some(&vfs) } else { None },
                    player.foot_pos,
                    |aid, bid| {
                        packed
                            .as_ref()
                            .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                    },
                );
                match outcome {
                    openbryo_world::portal::SpawnOutcome::Actor(_) => spawned_any_actor = true,
                    openbryo_world::portal::SpawnOutcome::Explosion { expl_id, pos } => {
                        if let Some(ex) = esm.explosions.get(&expl_id) {
                            let det = openbryo_world::gameplay::detonate_dynamite_with_esm(
                                Some(&esm),
                                pos,
                                ex.radius.max(1.0),
                                ex.damage,
                                ex.force,
                                req.anchor_ref_id,
                                scene,
                                &scene.actors,
                                runtimes,
                                &mut rpg,
                            );
                            active_explosions.push(ExplosionEffect {
                                pos: det.pos,
                                max_radius: det.radius * 0.72,
                                age: 0.0,
                                duration: 0.65,
                            });
                            particle_pool.spawn_explosion_burst(det.pos, det.radius, max_particles);
                        }
                    }
                    other => {
                        eprintln!(
                            "[spawn] PlaceAtMe base 0x{:08x} -> ref 0x{:08x}: {other:?}",
                            req.base_id, req.new_ref_id
                        );
                    }
                }
            }
            if spawned_any_actor {
                actor_skin_bufs.clear();
                upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
                apply_kf_animations(
                    scene,
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    player.eye_pos(),
                    anim_clock,
                    true,
                );
            }
            if rpg.equipped_weapon != pre_step_weap {
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    active_viewmodel_model(&esm, &rpg),
                    args.max_tex,
                    args.compact_tex,
                );
            }
            if let Some((tp_target, tp_pos, tp_yaw_deg, with_fade)) = dir_out.player_teleport.take() {
                if let Ok((mut next_scene, mut next_streamer)) = load_door_and_streamer_filtered(
                    packed.as_ref(),
                    &vfs,
                    &esm,
                    &tp_target,
                    args.radius,
                    &mut nif_cache,
                    Some(&rpg),
                ) {
                    let yaw_deg = tp_yaw_deg.or_else(|| dir_out.marker_yaw_deg(&next_scene))
                        .unwrap_or(player.yaw_deg);
                    let _ = transfer_followers_through_portal(
                        scene,
                        runtimes,
                        radiant,
                        &next_scene,
                        tp_pos,
                        yaw_deg.to_radians(),
                        &esm,
                        &mut rpg,
                        &mut actor_templates,
                    );
                    let _ = reconcile_scene_actors(
                        &mut next_scene,
                        &esm,
                        &rpg,
                        &mut actor_templates,
                        if packed.is_none() { Some(&vfs) } else { None },
                        |aid, bid| {
                            packed
                                .as_ref()
                                .and_then(|p| p.find_actor_instance_in_packed_cells(&esm, aid, bid))
                        },
                    );
                    *scene = next_scene;
                    if let DoorCellTarget::Exterior { world_edid: dest_w, .. } = &tp_target {
                        *world_edid = dest_w.clone();
                    }
                    *radiant =
                        RadiantAiState::new_with_portal_graph(scene, Some(portal_graph.clone()));
                    actor_skin_bufs.clear();
                    upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
                    let _ = renderer.evict_unreferenced_textures(true);
                    if let Some(st) = next_streamer.as_mut() {
                        st.record_gpu_tex_bytes(renderer.texture_cache_bytes());
                    }
                    *world_streamer = next_streamer;
                    let gmst_rules = rpg.gmst;
                    let total_h = rpg.total_game_hours;
                    let _ = evaluate_scene_cell_respawn(scene, &esm, &gmst_rules, &mut rpg, total_h);
                    *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                    sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                    sync_actor_enable_states(scene, &esm, &rpg, runtimes);
                    let keep_walk = player.walk_mode;
                    *player = PlayerController::spawn_grounded(
                        tp_pos,
                        yaw_deg,
                        0.0,
                        true,
                        keep_walk,
                        &scene.collider,
                    );
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        0.0,
                        true,
                    );
                    *current_cell = scene.name.clone();
                    apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, true);
                    world_ambience.reset_for_cell(&mut audio);
                    let entry = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
                    scene.sync_object_group_bounds(&director.object_groups);
                    *pending_world_events = dir_out.merge_cell_entry(entry);
                    if with_fade {
                        scene_fade_timer = 0.35;
                        scene_fade_duration = 0.35;
                        scene_fade_warm = false;
                    }
                }
            } else if let Some(mpos) = dir_out.player_moved_to {
                let keep_walk = player.walk_mode;
                *player = PlayerController::spawn_grounded(
                    mpos,
                    dir_out.marker_yaw_deg(scene).unwrap_or(player.yaw_deg),
                    0.0,
                    true,
                    keep_walk,
                    &scene.collider,
                );
            }
            if let Some(track) = dir_out.music_changes.last() {
                if !music_director.push_script_music(track, Some(&esm), 0.0) {
                    let p = args.data_dir.join(track.replace('\\', "/"));
                    if p.is_file() {
                        audio.play_music_track(&p, 0.36, 0.9, false);
                    }
                }
            }
            for sp in dir_out.speech_starts {
                dispatch_scene_speech(
                    sp,
                    &esm,
                    director,
                    packed.as_ref(),
                    &vfs,
                    &mut audio,
                    &mut ambient_subtitle,
                    now,
                );
            }
            for idle in dir_out.play_idles {
                if idle.actor_ref == PLAYER_REF_ID {
                    if rpg.hp <= 0.0 { continue; }
                    if *third_person {
                        idle.play(&esm, &mut anim_lib, &vfs, player_anim, Some(false));
                    } else if !rpg.weapon_holstered {
                        if let Some(rig) = fp_rig.as_mut() {
                            idle.play(&esm, &mut anim_lib, &vfs, &mut rig.anim_state, Some(true));
                        }
                    }
                } else if let Some(idx) = scene.actors.iter().position(|a| a.form_id == idle.actor_ref) {
                    let rt = &mut runtimes[idx];
                    if rt.is_alive_active() {
                        idle.play(&esm, &mut anim_lib, &vfs, &mut rt.anim, None);
                    }
                }
            }
            let dir_listener = make_audio_listener(player, hour);
            for sfx in &dir_out.sounds {
                play_sound_request(&mut audio, &vfs, &esm, sfx, dir_listener);
            }
            for rb in dir_out.reputation_banners {
                reputation_banner = Some((rb, now + 4.8));
            }
            for rb in rpg.pending_reputation_banners.drain(..) {
                reputation_banner = Some((rb, now + 4.8));
            }
            for msg in dir_out.toasts {
                corner_notifs.push((msg.clone(), now + 3.6));
                if toast_msg.is_none() {
                    toast_msg = Some((msg, now + 2.8));
                }
            }
            for warn in dir_out.warning_messages {
                let wmsg = format!("{}: {warn}", lang.pick("Warning", "提示"));
                corner_notifs.push((wmsg.clone(), now + 4.2));
                toast_msg = Some((wmsg, now + 3.4));
            }
            if let Some(force_snk) = dir_out.player_force_sneak {
                player.crouching = force_snk;
            }
            if dir_out.request_autosave && now - last_script_autosave >= 15.0 {
                last_script_autosave = now;
                trigger_autosave = true;
            }
            if let Some(rcmd) = dir_out.pipboy_radio_cmd {
                match rcmd {
                    PipBoyRadioCommand::Tune {
                        station,
                        station_ref_id,
                    } => {
                        if let Some(sid) = radio_mgr.resolve_station_id(station_ref_id, &station) {
                            *active_radio_station_id = Some(sid);
                        } else if active_radio_station_id.is_none() {
                            *active_radio_station_id = default_radio_station_id;
                        }
                        radio_station = if !mojave_radio_tracks.is_empty()
                            || active_radio_station_id.is_some()
                        {
                            RadioStation::MojaveRadio
                        } else if ambient_music_path.is_some() {
                            RadioStation::Ambient
                        } else {
                            RadioStation::Off
                        };
                    }
                    PipBoyRadioCommand::Off => {
                        radio_station = RadioStation::Off;
                    }
                }
                radio_waiting_for_dj = false;
                apply_radio_station(
                    radio_station,
                    *active_radio_station_id,
                    &mut radio_mgr,
                    ambient_music_path.as_deref(),
                    &mojave_radio_tracks,
                    &mut audio,
                );
            }
            for wf in dir_out.weapon_fires {
                let shooter_pos = if wf.shooter_ref_id == PLAYER_REF_ID {
                    player.eye_pos()
                } else {
                    scene
                        .actors
                        .iter()
                        .zip(runtimes.iter())
                        .find(|(a, _)| a.form_id == wf.shooter_ref_id)
                        .map(|(a, rt)| {
                            Vec3::new(rt.pos.x, rt.pos.y, rt.pos.z + (a.local_height * 0.76).max(60.0))
                        })
                        .unwrap_or(player.eye_pos())
                };
                let target_pos = wf
                    .target_ref_id
                    .and_then(|tid| {
                        if tid == PLAYER_REF_ID {
                            Some(player.eye_pos())
                        } else {
                            scene
                                .actors
                                .iter()
                                .zip(runtimes.iter())
                                .find(|(a, _)| a.form_id == tid)
                                .map(|(_, rt)| rt.world_aabb.center())
                        }
                    })
                    .unwrap_or_else(|| shooter_pos.add(Vec3::new(0.0, 420.0, 0.0)));
                live_tracers.push((shooter_pos, target_pos, [1.0, 0.85, 0.35], 0.14, 0.14));
                if now - last_npc_gun_sfx > 0.12 {
                    let sfx = resolve_weapon_fire_wav(&vfs, &esm, Some(wf.weapon_id));
                    play_soun_or_path(
                        &mut audio,
                        &vfs,
                        &esm,
                        None,
                        Some(&sfx),
                        Some(shooter_pos.to_array()),
                        true,
                        0.68,
                        AudioBus::Sfx,
                        make_audio_listener(player, hour),
                    );
                    last_npc_gun_sfx = now;
                }
            }
            for owner_ref in dir_out.detonate_explosives {
                let mut rem_dets = detonate_placed_explosives_for_owner(
                    owner_ref,
                    &mut placed_explosives,
                    &esm,
                    scene,
                    &scene.actors,
                    runtimes,
                    &mut rpg,
                );
                rem_dets.extend(detonate_active_explosives_for_owner_with_esm(
                    Some(&esm),
                    owner_ref,
                    &mut active_dynamites,
                    scene,
                    &scene.actors,
                    runtimes,
                    &mut rpg,
                ));
                for det in rem_dets {
                    active_explosions.push(ExplosionEffect {
                        pos: det.pos,
                        max_radius: det.radius * 0.72,
                        age: 0.0,
                        duration: 0.65,
                    });
                    particle_pool.spawn_explosion_burst(det.pos, det.radius, max_particles);
                    if let Some((sp, sn, _, _)) = scene.collider.raycast_hit_with_mat(
                        det.pos.add(Vec3::new(0.0, 0.0, 16.0)),
                        Vec3::new(0.0, 0.0, -1.0),
                        140.0,
                    ) {
                        decal_seed = decal_seed.wrapping_add(1);
                        let mut scorch = SurfaceDecal::from_impact(
                            sp,
                            sn,
                            &resolve_impact(&esm, None, IMPACT_MAT_STONE, decal_seed),
                            decal_seed,
                        );
                        scorch.width = (det.radius * 0.24).clamp(24.0, 72.0);
                        scorch.height = scorch.width;
                        scorch.tint = [0.10, 0.09, 0.08, 0.88];
                        decal_ring.push(scorch, max_decals);
                    }
                    if let Some(sfx) = explosion_wav.as_deref() {
                        play_soun_or_path(
                            &mut audio,
                            &vfs,
                            &esm,
                            None,
                            Some(sfx),
                            Some(det.pos.to_array()),
                            true,
                            0.95,
                            AudioBus::Sfx,
                            make_audio_listener(player, hour),
                        );
                    }
                }
            }
            if let Some(mate_ref) = dir_out.open_teammate_container {
                if matches!(overlay, AppOverlay::None) {
                    let aidx = scene.actors.iter().position(|a| a.form_id == mate_ref);
                    if !rpg.companions.is_companion(mate_ref) {
                        let _ = rpg.companions.recruit_from_esm_ref(&esm, mate_ref);
                    }
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::CompanionTransfer(CompanionTransferOverlayState {
                        companion_ref_id: mate_ref,
                        actor_idx: aidx,
                        active_pane: 0,
                        player_selected: 0,
                        companion_selected: 0,
                        status: String::new(),
                    });
                }
            }
            if let Some((deck_id, _flags, mult)) = dir_out.open_caravan_menu {
                if matches!(overlay, AppOverlay::None) {
                    let opp_name = scene
                        .actors
                        .iter()
                        .zip(runtimes.iter())
                        .filter(|(a, rt)| !a.is_creature && rt.is_alive_active())
                        .min_by(|(_, a), (_, b)| {
                            let da = a.pos.sub(player.foot_pos).length_sq();
                            let db = b.pos.sub(player.foot_pos).length_sq();
                            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .map(|(a, _)| a.name.clone())
                        .unwrap_or_else(|| lang.pick("Caravan Opponent", "大篷车对手").to_string());
                    let wager = 50u32.min(rpg.caps);
                    let seed = (now * 1000.0) as u64 ^ u64::from(deck_id);
                    let mut sess = CaravanSession::new_from_esm(
                        &esm,
                        &rpg,
                        deck_id,
                        &opp_name,
                        wager,
                        mult,
                        seed,
                    );
                    sess.escrow_wager(&mut rpg);
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::Caravan(sess);
                }
            }
            if let Some((casino_id, game_u8)) = dir_out.open_casino_menu {
                if matches!(overlay, AppOverlay::None) {
                    let luck = rpg.special[6].clamp(1, 10);
                    let seed = (now * 1000.0) as u64 ^ u64::from(casino_id);
                    let cs = CasinoSession::new_from_esm(
                        &esm,
                        casino_id,
                        CasinoGame::from_u8(game_u8),
                        luck,
                        seed,
                    );
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::Casino {
                        session: cs,
                        cashier_selected: 0,
                    };
                }
            }
            if dir_out.open_repair_menu && matches!(overlay, AppOverlay::None) {
                let (bid, bname) = nearest_repair_npc(scene, runtimes, player.foot_pos, lang);
                let nr = if bid != 0 {
                    NpcRepairSession::open(&esm, bid, &bname)
                } else {
                    NpcRepairSession::open_with_cap(0, &bname, 60)
                };
                saved_capture_before_modal = mouse_captured;
                mouse_captured = false;
                window.set_relative_mouse(false);
                overlay = AppOverlay::NpcRepair(nr);
            } else if (dir_out.open_barber_menu || dir_out.open_plastic_surgeon_menu)
                && matches!(overlay, AppOverlay::None)
            {
                let is_barber = dir_out.open_barber_menu;
                let mut cg = CharGenOverlayState::from_hook(CharGenHookRequest::Race, &rpg, lang);
                cg.populate_traits(&esm, &rpg, lang);
                cg.custom_title = Some(
                    if is_barber {
                        lang.pick("BARBER · APPEARANCE", "理发服务 · 外观与姓名")
                    } else {
                        lang.pick("RECONSTRUCTION · APPEARANCE", "外观重塑 · 外观与姓名")
                    }
                    .to_string(),
                );
                saved_capture_before_modal = mouse_captured;
                mouse_captured = false;
                window.set_relative_mouse(false);
                overlay = AppOverlay::CharGen(cg);
            }
            if dir_out.request_exit_game {
                mouse_captured = false;
                window.set_relative_mouse(false);
                if let Some(p) = find_special_music_mp3_in_roots(&data_roots, "EndCredits.mp3") {
                    audio.set_radio_mode(false);
                    audio.start_music_file(&p, 0.42);
                }
                overlay = AppOverlay::Ending(build_ending_state(
                    &esm,
                    &rpg,
                    play_time_secs as u64,
                ));
            }
            if matches!(overlay, AppOverlay::None) {
                let blackout_hold = director.imad_state.has_static_opaque_imad(&esm);
                let awaiting_btn_consume = director.has_unconsumed_button_press();
                if let Some(bink) = director.pop_bink_request() {
                    let skip_dup_intro =
                        is_intro_bink_filename(&bink.filename) && (frontend_intro_played || args.no_intro);
                    if !skip_dup_intro {
                        if let Some(vpath) = resolve_cutscene_video_path(
                            &bink.filename,
                            packed.as_ref(),
                            &args.data_dir,
                            &mut logged_missing_binks,
                        ) {
                            if let Some(mut vid) =
                                IntroVideoState::try_open_with_lang(&vpath, lang.is_zh())
                            {
                                vid.interruptible = bink.interruptible;
                                vid.mute_audio = bink.mute_audio;
                                vid.pause_audio = bink.pause_audio;
                                vid.is_ingame = true;
                                vid.skip_label_override = Some(
                                    lang.pick("[A/Start] Skip Cutscene", "[A/Start] 跳过过场视频")
                                        .to_string(),
                                );
                                let mut roots: Vec<&Path> = vec![args.data_dir.as_path()];
                                if let Some(ds) = packed.as_ref() {
                                    roots.extend(ds.data_roots());
                                }
                                start_obvid_audio(&mut vid, &roots, None, &mut audio);
                                if is_intro_bink_filename(&bink.filename) {
                                    frontend_intro_played = true;
                                }
                                saved_capture_before_modal = mouse_captured;
                                mouse_captured = false;
                                window.set_relative_mouse(false);
                                overlay = AppOverlay::IntroVideo(vid);
                            }
                        }
                    }
                } else if !awaiting_btn_consume {
                // `hud.rs` draws modal overlays above `imad_fade_rgba`, so allow blocking prompts
                // (CharGen, MessageBox, ForceGreet) to pop even during a static opaque `IMAD` to
                // avoid deadlocking modal-gated `rimod` scripts.
                let next_mesg_is_modal = director
                    .pending_mesg_queue
                    .front()
                    .and_then(|(mid, _)| esm.messages.get(mid).map(|m| m.is_message_box()))
                    .unwrap_or(true);
                if let Some(hook) = director.pop_chargen_hook() {
                    if matches!(hook, CharGenHookRequest::Race) {
                        let _ = director.dispatch_menu_mode(
                            1036,
                            0.0,
                            scene,
                            &esm,
                            &mut rpg,
                            radiant,
                            runtimes,
                            player.foot_pos,
                            hour,
                        );
                    }
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    let mut cg = CharGenOverlayState::from_hook(hook, &rpg, lang);
                    cg.populate_traits(&esm, &rpg, lang);
                    overlay = AppOverlay::CharGen(cg);
                } else if let Some(category) = director.pop_recipe_menu() {
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::Craft(CampfireCraftSession::from_esm(
                        &esm,
                        &rpg,
                        CraftStationKind::from_menu(&esm, category),
                    ));
                } else if (!blackout_hold || next_mesg_is_modal)
                    && !director.pending_mesg_queue.is_empty()
                {
                    let mesg_id = director.pop_pending_mesg().unwrap();
                    let is_modal = esm
                        .messages
                        .get(&mesg_id)
                        .map(|m| m.is_message_box())
                        .unwrap_or(true);
                    if is_modal {
                        saved_capture_before_modal = mouse_captured;
                        mouse_captured = false;
                        window.set_relative_mouse(false);
                        overlay = AppOverlay::MessageBox(build_mesg_from_esm(&esm, mesg_id, lang, &rpg, scene.cell_form_id));
                    } else if let Some(m) = esm.messages.get(&mesg_id) {
                        let text = m.cleaned_desc();
                        let note = if !text.trim().is_empty() {
                            text.trim().to_string()
                        } else {
                            m.title.trim().to_string()
                        };
                        if !note.is_empty() {
                            let dur = (m.display_time as f64).clamp(2.5, 8.0);
                            corner_notifs.push((note, now + dur));
                        }
                    }
                } else if let Some(id) = director.pending_terminal.take() {
                    if let Some(term) = scene.terminals.iter().find(|t| t.form_id == id
                        && rpg.is_ref_enabled(&esm, id) && !rpg.destroyed_refs.contains(&id))
                    {
                        let req = openbryo_world::gameplay::required_science_skill(term.difficulty);
                        let cur = rpg.skill(Skill::Science);
                        if !TerminalHackSession::is_unlocked(term, &rpg) && cur < req {
                            let message = if lang.is_zh() {
                                format!("需要 科学 {req}（当前：{cur}）")
                            } else {
                                format!("Requires Science {req} (current: {cur})")
                            };
                            toast_msg = Some((message, now + 2.6));
                        } else {
                            if let Some(sfx) = term_open_wav.as_deref().or(ui_ok_wav.as_deref()) {
                                audio.play_vfs_wav(&vfs, sfx, 0.72);
                            }
                            saved_capture_before_modal = mouse_captured;
                            mouse_captured = false;
                            window.set_relative_mouse(false);
                            hint_dismissed_by_action = true;
                            overlay = AppOverlay::Terminal(TerminalHackSession::open(
                                term, &esm, &rpg, scene.cell_form_id,
                            ));
                        }
                    }
                } else if let Some((aidx, sess, effects)) = director.take_force_greet_dialogue(
                    scene, &esm, &mut rpg, radiant, runtimes, player.foot_pos, hour,
                ) {
                    // This menu opens after the current tick's world events have
                    // drained. Preserve its greeting and package completion events.
                    pending_world_events.get_or_insert_with(Default::default).merge(effects);
                    println!("[FG] open ref=0x{:08x} ({})", sess.speaker_ref_id, scene.actors[aidx].edid);
                    play_dialogue_voice_line(&sess, &esm, packed.as_ref(), &vfs, &mut audio);
                    dialogue_cam = Some(DialogueCamState {
                        saved_yaw: player.yaw_deg,
                        saved_pitch: player.pitch_deg,
                        saved_fov: aim_fov,
                        actor_idx: aidx,
                        restoring: false,
                    });
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::Dialogue(sess);
                }
                }
            }
            if !ai_events.tracers.is_empty() {
                for tr in &ai_events.tracers {
                    live_tracers.push((tr.start, tr.end, tr.color, 0.16, 0.16));
                    let imp_dir = tr.start.sub(tr.end).normalize_or_z();
                    live_impacts.push((tr.end, imp_dir, ImpactKind::Spark, 0.20, 0.20));
                }
                if now - last_npc_gun_sfx > 0.12 {
                    if let Some((weapon, pos)) = ai_events.tracers.iter()
                        .find_map(|t| t.ordered_weapon.map(|w| (w, t.start)))
                    {
                        let sfx = resolve_weapon_fire_wav(&vfs, &esm, Some(weapon));
                        play_soun_or_path(&mut audio, &vfs, &esm, None, Some(&sfx),
                            Some(pos.to_array()), true, 0.68, AudioBus::Sfx, make_audio_listener(player, hour));
                    } else if let Some(sfx) = npc_gunfire_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.52);
                    }
                    last_npc_gun_sfx = now;
                }
            }
            for &(_, ko_ref) in &ai_events.knocked_out {
                if let Some(a) = scene.actors.iter().find(|a| a.form_id == ko_ref) {
                    let nm = rpg.actor_display_name(a).to_string();
                    let msg = if lang.is_zh() {
                        format!("{nm} 陷入昏迷！")
                    } else {
                        format!("{nm} is unconscious!")
                    };
                    corner_notifs.push((msg.clone(), now + 3.6));
                    toast_msg = Some((msg, now + 3.0));
                }
            }
            if !ai_events.npc_kills.is_empty() || !rpg.pending_deaths.is_empty() {
                let dir_d = director.dispatch_pending_deaths(
                    scene,
                    &esm,
                    &mut rpg,
                    radiant,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                for rb in dir_d.reputation_banners {
                    reputation_banner = Some((rb, now + 4.8));
                }
                for rb in rpg.pending_reputation_banners.drain(..) {
                    reputation_banner = Some((rb, now + 4.8));
                }
            }
            for ph in &ai_events.player_hits {
                // Limb resolved geometrically from the NPC shot's ray vs the player capsule.
                let hit_limb = ph.limb;
                let (taken, newly_crippled) = rpg.apply_weapon_hit(&esm, ph.damage, hit_limb, ph.limb_mult);
                if let Some(attacker) = scene.actors.get(ph.attacker_idx) {
                    let hit = director.on_hit_with_limb(
                        PLAYER_REF_ID, openbryo_world::polish::PLAYER_BASE_ID,
                        attacker.form_id, ph.weapon_id, Some(hit_limb),
                        scene, &esm, &mut rpg, radiant, runtimes, player.foot_pos, hour,
                    );
                    for rb in hit.reputation_banners {
                        reputation_banner = Some((rb, now + 4.5));
                    }
                }
                if taken > 0.0 {
                    damage_flash = 1.0;
                    if newly_crippled {
                        toast_msg = Some((
                            if lang.is_zh() {
                                format!("警告: {}残废!", hit_limb.short_zh())
                            } else {
                                format!("WARNING: {} CRIPPLED!", hit_limb.short_en())
                            },
                            now + 2.8,
                        ));
                    }
                    if let Some(sfx) =
                        resolve_sfx_fallback(&vfs, &["sound\\fx\\phy\\impact\\flesh\\"])
                    {
                        audio.play_vfs_wav(&vfs, &sfx, 0.75);
                    }
                    if rpg.hp <= 0.0 {
                        audio.stop_voice();
                        dialogue_cam = None;
                        saved_capture_before_modal = false;
                        mouse_captured = false;
                        window.set_relative_mouse(false);
                        overlay = AppOverlay::Death(DeathOverlayState::open_with_delay(
                                saves.synced_dir(),
                                &scene.display_name,
                                esm.gmst_float("fPlayerDeathReloadTime", DEFAULT_PLAYER_DEATH_RELOAD_SECS),
                            ));
                    }
                }
            }

            // Route A Phase 3: Step live simulated `PROJ` ballistic/energy projectiles & `EXPL` detonations!
            let proj_impacts = step_active_projectiles(
                dt_sim,
                &mut active_projectiles,
                &esm,
                scene,
                &scene.actors,
                runtimes,
                &mut rpg,
            );
            for imp in proj_impacts {
                if let Some(hit) = imp.object_hit {
                    let effects = director.on_object_hit(
                        hit, scene, &esm, &mut rpg, radiant, runtimes, player.foot_pos, hour,
                    );
                    // Ballistic impacts happen after this frame's normal event drain.
                    pending_world_events.get_or_insert_with(Default::default).merge(effects);
                }
                if imp.exploded {
                    active_explosions.push(ExplosionEffect {
                        pos: imp.pos,
                        max_radius: (imp.explosion_radius * 0.72).clamp(60.0, 260.0),
                        age: 0.0,
                        duration: 0.60,
                    });
                    particle_pool.spawn_explosion_burst(
                        imp.pos,
                        imp.explosion_radius,
                        max_particles,
                    );
                    if let Some(sfx) = explosion_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.90);
                    }
                } else {
                    live_impacts.push((
                        imp.pos,
                        Vec3::Z,
                        if imp.hits.is_empty() {
                            ImpactKind::Spark
                        } else {
                            ImpactKind::Blood
                        },
                        0.28,
                        0.28,
                    ));
                }
                if let Some(first_hit) = imp.hits.first() {
                    let lbl = if first_hit.crippled_limb {
                        if lang.is_zh() {
                            format!("{}残废! -{:.0}", first_hit.limb.short_zh(), first_hit.damage)
                        } else {
                            format!("{} CRIPPLED! -{:.0}", first_hit.limb.short_en(), first_hit.damage)
                        }
                    } else if first_hit.limb == Limb::Head {
                        if lang.is_zh() {
                            format!("爆头 -{:.0}", first_hit.damage)
                        } else {
                            format!("HEADSHOT -{:.0}", first_hit.damage)
                        }
                    } else {
                        format!("-{:.0}", first_hit.damage)
                    };
                    hitmarker = Some((lbl, first_hit.limb == Limb::Head || imp.exploded, imp.exploded, now + 0.65));
                }
                if let Some(lu) = imp.level_up_toast {
                    toast_msg = Some((lu, now + 3.2));
                }
            }

            // Step flying/bouncing explosives, proximity mines & AOE fireball detonations!
            let exp_events = step_explosives_with_esm(
                Some(&esm),
                dt_sim,
                &mut active_dynamites,
                scene,
                &scene.actors,
                runtimes,
                &mut rpg,
            );
            for b in exp_events.bounces {
                if live_impacts.len() < 48 {
                    live_impacts.push((b.pos, b.normal, ImpactKind::Dust, 0.38, 0.38));
                }
                if let Some(sfx) = explosive_bounce_wav.as_deref() {
                    let g = (b.speed / 360.0).clamp(0.18, 0.65);
                    audio.play_vfs_wav(&vfs, sfx, g);
                }
            }
            for _pos in exp_events.mine_armed.into_iter().chain(exp_events.mine_beeps) {
                if let Some(sfx) = mine_beep_wav.as_deref() {
                    audio.play_vfs_wav(&vfs, sfx, 0.42);
                }
            }
            let mut detonations = exp_events.detonations;
            detonations.extend(step_placed_explosives(
                dt_sim,
                &mut placed_explosives,
                &esm,
                scene,
                &scene.actors,
                runtimes,
                &mut rpg,
            ));
            for det in detonations {
                active_explosions.push(ExplosionEffect {
                    pos: det.pos,
                    max_radius: det.radius * 0.72,
                    age: 0.0,
                    duration: 0.65,
                });
                particle_pool.spawn_explosion_burst(det.pos, det.radius, max_particles);
                if let Some((sp, sn, _, _)) = scene.collider.raycast_hit_with_mat(
                    det.pos.add(Vec3::new(0.0, 0.0, 16.0)),
                    Vec3::new(0.0, 0.0, -1.0),
                    140.0,
                ) {
                    decal_seed = decal_seed.wrapping_add(1);
                    let mut scorch = SurfaceDecal::from_impact(
                        sp,
                        sn,
                        &resolve_impact(&esm, None, IMPACT_MAT_STONE, decal_seed),
                        decal_seed,
                    );
                    scorch.width = (det.radius * 0.24).clamp(24.0, 72.0);
                    scorch.height = scorch.width;
                    scorch.tint = [0.10, 0.09, 0.08, 0.88];
                    decal_ring.push(scorch, max_decals);
                }
                if let Some(sfx) = explosion_wav.as_deref() {
                    audio.play_vfs_wav(&vfs, sfx, 0.95);
                }
                if !det.hits.is_empty() {
                    let top_dmg = det
                        .hits
                        .iter()
                        .map(|(_, _, d, _)| *d)
                        .fold(0.0f32, f32::max);
                    hitmarker = Some((
                        if lang.is_zh() {
                            format!("炸药爆破 -{:.0} x{}", top_dmg, det.hits.len())
                        } else {
                            format!("DYNAMITE -{:.0} x{}", top_dmg, det.hits.len())
                        },
                        true,
                        true,
                        now + 0.75,
                    ));
                }
                if det.quest_toast.is_some() {
                    trigger_autosave = true;
                }
                if let Some(lvl) = det.level_up_toast {
                    if let Some(sfx) = levelup_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                    }
                    toast_msg = Some((lvl, now + 3.4));
                } else if let Some(qt) = det.quest_toast {
                    if let Some(sfx) = quest_done_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.90);
                    }
                    toast_msg = Some((qt, now + 4.5));
                } else if !det.hits.is_empty() {
                    toast_msg = Some((
                        if lang.is_zh() {
                            format!("炸药引爆！命中 {} 个目标！", det.hits.len())
                        } else {
                            format!("Dynamite hit {} target(s)!", det.hits.len())
                        },
                        now + 2.4,
                    ));
                }
            }
        } else {
            reload_hold_secs = 0.0;
            reload_hold_fired = false;
            last_frame_sprinting = false;
            last_frame_movement = StealthMovementKind::Still;
        }

        // Advance active tracer, impact & explosion visual decay (slowed cleanly during Kill-Cam)
        for tr in &mut live_tracers {
            tr.3 -= dt_sim;
        }
        live_tracers.retain(|tr| tr.3 > 0.0);
        for imp in &mut live_impacts {
            imp.3 -= dt_sim;
        }
        live_impacts.retain(|imp| imp.3 > 0.0);
        for ex in &mut active_explosions {
            ex.age += dt_sim;
        }
        active_explosions.retain(|ex| ex.age < ex.duration);
        decal_ring.enforce_cap(max_decals);
        decal_ring.step(dt_sim);

        // Capture all simulation state here. Only the durable write runs off-thread.
        if trigger_autosave && !return_to_main_menu && rpg.hp > 0.0 {
            let (qtitle, _) = rpg.active_quest_objective_text(&esm);
            let sd = SaveData::from_runtime(
                current_cell,
                world_edid,
                player.foot_pos.to_array(),
                player.yaw_deg,
                player.pitch_deg,
                player.walk_mode,
                hour,
                &rpg,
            )
            .with_live_actors(scene, runtimes, &esm)
            .with_metadata(
                SaveSlotId::Autosave.label_en(),
                scene.display_name.clone(),
                qtitle,
                play_time_secs as u64,
                now_unix_secs(),
            )
            .with_loaded_plugins(&esm.loaded_plugins);
            saves.autosave(sd);
        }

        // Step expressive NPC speaking motion (head-nod + upper-body conversational cadence)
        // during Dialogue, Script Director `SayTo` scenes, and ambient `HELLO` / theft barks!
        let dialogue_speaking_idx = if matches!(overlay, AppOverlay::Dialogue(_))
            && audio.is_voice_playing()
        {
            dialogue_cam
                .as_ref()
                .filter(|dc| !dc.restoring)
                .map(|dc| dc.actor_idx)
        } else {
            None
        };
        let director_speaker_ref = director.active_speaker_ref_id();
        let active_bark_idx = bark_speaker.and_then(|(idx, until)| (now < until).then_some(idx));
        for (i, (actor, rt)) in scene.actors.iter().zip(runtimes.iter_mut()).enumerate() {
            let is_speaking = rt.is_alive_active()
                && (dialogue_speaking_idx == Some(i)
                    || director_speaker_ref == Some(actor.form_id)
                    || active_bark_idx == Some(i));
            let _ = step_speaking_motion(
                is_speaking,
                dt,
                &mut rt.speaking_level,
                &mut rt.speaking_phase,
            );
            if is_speaking {
                let primary = dialogue_speaking_idx.map_or(
                    director_speaker_ref == Some(actor.form_id), |speaker| speaker == i,
                );
                let mut pose = LipPose::default();
                // Real speech has a paired track or a PCM envelope. A playing
                // sound-only reply has neither and should keep a neutral mouth.
                if primary && (audio.active_lip_track().is_some() || audio.is_voice_playing()) {
                    pose = audio.sample_voice_lip_pose(rt.speaking_phase);
                } else {
                    let p = rt.speaking_phase;
                    pose.jaw_open = ((p * 8.2).sin().abs() * 0.62 * rt.speaking_level).clamp(0.0, 1.0);
                    pose.lip_round = ((p * 4.7).cos().abs() * 0.30 * rt.speaking_level).clamp(0.0, 1.0);
                    pose.lip_wide = ((p * 6.3).sin().abs() * 0.30 * rt.speaking_level).clamp(0.0, 1.0);
                    pose.active = rt.speaking_level > 0.05;
                }
                pose.blink = pose.blink.max(periodic_eye_blink(anim_clock, actor.phase));
                rt.lip_pose = rt.lip_pose.approach(pose, dt);
            } else if rt.is_alive_active() && !actor.is_creature {
                // Gate non-speaking eye blinks to nearby NPCs (< 520u) so distant NPCs stay 100% on GPU skinning!
                let dist_sq = rt.pos.sub(player.eye_pos()).length_sq();
                if dist_sq < 520.0 * 520.0 {
                    let rest = LipPose {
                        blink: periodic_eye_blink(anim_clock, actor.phase),
                        ..LipPose::default()
                    };
                    rt.lip_pose = rt.lip_pose.approach(rest, dt);
                    // Subtle organic idle micro-gaze drift (±3.5° yaw, ±1.5° pitch) when not tracking the player.
                    if matches!(
                        rt.state,
                        ActorAiState::Idle | ActorAiState::Sit | ActorAiState::Work
                    ) && rt.target_head_yaw_rad.abs() < 1e-4
                        && rt.target_head_pitch_rad.abs() < 1e-4
                    {
                        let t = anim_clock + actor.phase * 3.1;
                        rt.target_head_yaw_rad =
                            ((t * 0.42).sin() * 0.65 + (t * 0.19).cos() * 0.35)
                                * 3.5_f32.to_radians();
                        rt.target_head_pitch_rad =
                            ((t * 0.31).cos() * 0.60 + (t * 0.17).sin() * 0.40)
                                * 1.5_f32.to_radians();
                        rt.slew_head_gaze(dt);
                    }
                } else {
                    rt.lip_pose = LipPose::default();
                }
            } else {
                rt.lip_pose = LipPose::default();
            }
        }

        // Tick CPU `.kf` skeletal animation at ~24 Hz (slow-mo in V.A.T.S. & Kill-Cam, paused in modal overlays)
        let anim_rate = match overlay {
            AppOverlay::None => kill_cam.time_scale(),
            AppOverlay::Dialogue(_) => 1.0,
            AppOverlay::Vats { .. } => 0.05,
            _ => 0.0,
        };
        let mut npc_foot_events: Vec<(u32, [f32; 3], bool, bool)> = Vec::new();
        if anim_rate > 0.0 && !return_to_main_menu {
            anim_clock += dt * anim_rate;
            anim_accum += dt;
            #[cfg(target_os = "macos")]
            let anim_step = 1.0 / 24.0;
            #[cfg(not(target_os = "macos"))]
            let anim_step = 1.0 / 15.0;
            if anim_accum >= anim_step {
                anim_accum = 0.0;
                let talk_idx = dialogue_cam
                    .as_ref()
                    .filter(|dc| !dc.restoring)
                    .map(|dc| dc.actor_idx);
                npc_foot_events = apply_kf_animations_full(
                    scene,
                    Some(&esm),
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    player.eye_pos(),
                    anim_clock,
                    anim_step * anim_rate,
                    false,
                    talk_idx,
                    &mut anim_rr_cursor,
                    Some((&mut facegen_tris, packed.as_ref())),
                );
            }
        }

        // Resolve current world/regions + tick 3D NPC footsteps, placed `SOUN` emitters, `REGN::RDSD`
        // ambience, and proximity tabletop radios (~5 Hz).
        let frame_listener = make_audio_listener(player, hour);
        let cur_world_id = if scene.is_interior {
            0
        } else {
            scene
                .cell_form_id
                .and_then(|cid| esm.world_for_cell_id(cid))
                .or_else(|| esm.find_world(world_edid))
                .map(|w| w.form_id)
                .unwrap_or(0)
        };
        let cur_region_ids: &[u32] = if scene.is_interior {
            scene
                .cell_form_id
                .and_then(|cid| esm.interior_cells.iter().find(|c| c.form_id == cid))
                .map(|c| c.region_ids.as_slice())
                .unwrap_or(&[])
        } else {
            &[]
        };
        if !return_to_main_menu && !matches!(overlay, AppOverlay::IntroVideo(_)) {
            world_ambience.emit_npc_footsteps(
                scene,
                runtimes,
                &npc_foot_events,
                &vfs,
                &mut audio,
                frame_listener,
            );
            // Spawn subtle dust/water puffs for nearby NPC footsteps (< 420u).
            for &(_, pos_arr, _, is_run) in &npc_foot_events {
                let fp = Vec3::new(pos_arr[0], pos_arr[1], pos_arr[2]);
                if fp.sub(player.foot_pos).length_sq() < 420.0 * 420.0 {
                    let sub = scene
                        .water_at(fp.x, fp.y)
                        .map(|w| (w.height - fp.z).max(0.0))
                        .unwrap_or(0.0);
                    let mat = scene
                        .collider
                        .raycast_hit_with_mat(
                            fp.add(Vec3::new(0.0, 0.0, 32.0)),
                            Vec3::new(0.0, 0.0, -1.0),
                            64.0,
                        )
                        .map(|(_, _, _, m)| m)
                        .unwrap_or(if scene.is_interior { 0 } else { 2 });
                    particle_pool.spawn_footstep_puff(
                        fp,
                        mat,
                        sub,
                        if is_run { 0.85 } else { 0.55 },
                        max_particles,
                    );
                }
            }
            world_ambience.tick(
                dt,
                scene,
                &esm,
                &rpg,
                &vfs,
                &mut audio,
                frame_listener,
                cur_region_ids,
                cur_world_id,
                radio_station == RadioStation::MojaveRadio,
                mojave_radio_tracks.first().map(PathBuf::as_path),
            );
        }

        // Dynamic `MUSC` music director update (always ticked so script `PlayMusic` overrides pop even when Off).
        let voice_or_dialogue_active = audio.is_voice_playing()
            || dialogue_speaking_idx.is_some()
            || director_speaker_ref.is_some()
            || matches!(overlay, AppOverlay::Dialogue(_));
        if !music_director.catalog().is_empty() && !matches!(overlay, AppOverlay::IntroVideo(_)) {
            let (combat_hostiles, combat_hp) = count_active_combat_hostiles(runtimes);
            let mut passive_hostiles = 0usize;
            let mut friendly_count = 0usize;
            for rt in runtimes.iter() {
                if !rt.is_alive_active() {
                    continue;
                }
                if rt.hostile {
                    passive_hostiles += 1;
                } else {
                    friendly_count += 1;
                }
            }
            let cell_musc = scene
                .cell_form_id
                .and_then(|cid| esm.cell_music_type_id(cid))
                .or_else(|| esm.cell_music_type_by_edid(&scene.name));
            let world_musc = if scene.is_interior {
                None
            } else {
                esm.world_music_type_id(world_edid)
            };
            let regns = if cur_world_id != 0 && cur_region_ids.is_empty() {
                esm.regions_at_world_pos(cur_world_id, player.foot_pos.x, player.foot_pos.y)
            } else {
                esm.regions_at(cur_world_id, cur_region_ids, player.foot_pos.x, player.foot_pos.y)
            };
            let regn_edids: Vec<&str> = regns.iter().map(|r| r.edid.as_str()).collect();
            let is_urban = is_urban_context(&scene.name, world_edid, &regn_edids);
            let explore_intensity = compute_explore_intensity(
                scene.is_interior,
                &scene.name,
                &regn_edids,
                passive_hostiles,
            );
            let mctx = MusicContext {
                in_title: return_to_main_menu,
                radio_active: radio_station == RadioStation::MojaveRadio,
                any_hostile_in_combat: combat_hostiles > 0,
                in_danger: combat_hostiles > 0,
                hostile_count: combat_hostiles,
                hostile_total_hp: combat_hp,
                voice_playing: voice_or_dialogue_active,
                is_interior: scene.is_interior,
                cell_edid: scene.name.clone(),
                cell_music_type_id: cell_musc,
                world_music_type_id: world_musc,
                is_settlement: !scene.is_interior && friendly_count >= 2,
                is_urban,
                game_hour: hour,
                explore_intensity,
                track_finished: audio.is_music_finished(),
            };
            let mdec = music_director.update(dt, &mctx, Some(&esm));
            if radio_station == RadioStation::Ambient {
                audio.set_music_ducking(mdec.duck_multiplier);
                if let Some(trk) = mdec.track {
                    audio.play_music_track(&trk, mdec.gain, mdec.crossfade_secs, mdec.looping);
                } else if mdec.mute_ambient || mdec.category == MusicCategory::Silence {
                    audio.fade_out_music(mdec.crossfade_secs);
                }
            } else if radio_station == RadioStation::Off {
                audio.set_music_ducking(if voice_or_dialogue_active { 0.35 } else { 1.0 });
                if mdec.category == MusicCategory::ScriptOverride {
                    if let Some(trk) = mdec.track {
                        audio.play_music_track(&trk, mdec.gain, mdec.crossfade_secs, mdec.looping);
                    }
                }
            } else {
                // Duck Pip-Boy radio during dialogue / active voice / DJ.
                let radio_duck = if voice_or_dialogue_active {
                    0.28
                } else if radio_waiting_for_dj {
                    0.30
                } else {
                    1.0
                };
                audio.set_music_ducking(radio_duck);
            }
        } else {
            audio.set_music_ducking(if voice_or_dialogue_active { 0.30 } else { 1.0 });
        }

        // Advance active Pip-Boy radio station (next track + quest-reactive DJ commentary).
        if radio_station == RadioStation::MojaveRadio
            && !return_to_main_menu
            && !matches!(overlay, AppOverlay::IntroVideo(_) | AppOverlay::Ending(_))
        {
            if let Some(sid) = (*active_radio_station_id).or(default_radio_station_id) {
                tick_active_radio_station(
                    sid,
                    &mut radio_mgr,
                    &esm,
                    &rpg,
                    packed.as_ref(),
                    &vfs,
                    &mut audio,
                    scene.cell_form_id,
                    &mut radio_waiting_for_dj,
                    &mut ambient_subtitle,
                    now,
                );
            }
        }

        audio.pump(&window);

        let mut rendered_ingame_video = false;
        if present && !return_to_main_menu {
            if let AppOverlay::IntroVideo(vid) = &mut overlay {
                let (dw, dh) = window.drawable_size();
                let active_toast = autosave_error
                    .iter()
                    .chain(&toast_msg)
                    .find_map(|(msg, until)| (now < *until).then_some(msg.as_str()));
                let vid_hud = HudState {
                    lang,
                    toast: active_toast.map(ToString::to_string),
                    overlay: UiOverlay::IntroCinematic(vid.to_ui()),
                    ..Default::default()
                };
                if let Some((rgba, vw, vh)) = vid.current_frame_rgba() {
                    renderer.render_rgba_frame_and_hud(rgba, vw, vh, &vid_hud, dw, dh);
                    window.swap();
                    rendered_ingame_video = true;
                }
            }
        }

        if !return_to_main_menu && !rendered_ingame_video {
            sync_world_lod_for_scene(
                &mut world_lod,
                &mut renderer,
                &esm,
                scene,
                world_edid,
                player.foot_pos,
                &vfs,
                packed.as_ref().and_then(PackedDataset::world_lod),
                packed.is_some(),
            );
            if let Some(streamer) = world_streamer.as_mut() {
                if let Some(mgr) = world_lod.as_ref() {
                    streamer.record_lod_bytes(mgr.stats.memory_bytes.max(renderer.lod_vram_bytes()));
                }
                if let Some(ds) = packed.as_ref() {
                    if let Some(st) = ds.statics() {
                        streamer.record_statics_lru_bytes(st.cached_bytes());
                    }
                    streamer.record_index_bytes(ds.manifest().index_bytes as usize);
                }
            }
            let (swing_door_progress, door_sfx_events) =
                advance_swing_doors(scene, &esm, &rpg, runtimes, player.foot_pos, dt);
            for (sfx, pos) in door_sfx_events {
                play_soun_or_path(
                    &mut audio,
                    &vfs,
                    &esm,
                    None,
                    Some(&sfx),
                    Some(pos),
                    true,
                    0.70,
                    AudioBus::Sfx,
                    make_audio_listener(player, hour),
                );
            }
            let imad = director.sample_imad(&esm);
            let mut camera = if *third_person && dialogue_cam.is_none() && !wakeup_active {
                compute_third_person_camera(player, scene, *third_person_dist, aim_fov)
            } else {
                camera_from_player(player, scene, aim_fov)
            };
            let show_third_person_mesh = *third_person && dialogue_cam.is_none() && !wakeup_active;
            vm_anim.hidden = show_third_person_mesh;
            if show_third_person_mesh {
                let desired_key = (
                    rpg.player_is_female,
                    rpg.equipped_armor,
                    rpg.equipped_weapon,
                    rpg.weapon_holstered,
                );
                if player_actor.is_none() || *player_actor_key != desired_key {
                    *player_actor_key = desired_key;
                    let armors: Vec<u32> = rpg.equipped_armor.into_iter().collect();
                    *player_actor = build_player_actor(
                        &vfs,
                        &esm,
                        rpg.player_is_female,
                        None,
                        &armors,
                        rpg.equipped_weapon,
                        rpg.weapon_holstered,
                        &openbryo_world::terrain::TerrainHeightMap::default(),
                    );
                    renderer.set_player_actor(
                        &vfs,
                        tex_pack,
                        player_actor.as_ref(),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                if let Some(ref pa) = player_actor {
                    let delta_xy = if *player_last_pos_valid && dt > 1e-4 {
                        Vec3::new(
                            player.foot_pos.x - player_last_pos.x,
                            player.foot_pos.y - player_last_pos.y,
                            0.0,
                        )
                    } else {
                        Vec3::ZERO
                    };
                    *player_last_pos = player.foot_pos;
                    *player_last_pos_valid = true;
                    let spd = delta_xy.length() / dt.max(1e-4);
                    let yaw_r = player.yaw_deg.to_radians();
                    let fwd = Vec3::new(yaw_r.sin(), yaw_r.cos(), 0.0);
                    let right = Vec3::new(yaw_r.cos(), -yaw_r.sin(), 0.0);
                    let f_dot = delta_xy.dot(fwd);
                    let r_dot = delta_xy.dot(right);
                    let pkind = if rpg.hp <= 0.0 {
                        ActorAnimKind::Death
                    } else if player.is_seated {
                        ActorAnimKind::Sit
                    } else if player.is_swimming {
                        if spd > 18.0 { ActorAnimKind::SwimForward } else { ActorAnimKind::SwimIdle }
                    } else if !player.grounded && player.walk_mode {
                        ActorAnimKind::Jump
                    } else if spd > 18.0 {
                        if player.crouching {
                            ActorAnimKind::SneakWalk
                        } else if f_dot < -r_dot.abs() * 0.7 {
                            ActorAnimKind::Back
                        } else if r_dot.abs() > f_dot.abs() * 1.1 {
                            if r_dot > 0.0 { ActorAnimKind::StrafeRight } else { ActorAnimKind::StrafeLeft }
                        } else if spd > openbryo_world::physics::PLAYER_RUN_THRESHOLD {
                            ActorAnimKind::Run
                        } else {
                            ActorAnimKind::Walk
                        }
                    } else if player.crouching {
                        ActorAnimKind::SneakIdle
                    } else if rpg.equipped_weapon.is_some() && !rpg.weapon_holstered {
                        ActorAnimKind::Aim
                    } else {
                        ActorAnimKind::Idle
                    };
                    player_anim.speed_scale = if spd > 18.0 { (spd / 140.0).clamp(0.6, 1.8) } else { 1.0 };
                    if player_anim.base_kind != pkind || player_anim.base_clip_key.is_empty() {
                        if let Some(k) = anim_lib.resolve_for_actor_key(pa, pkind, Some(&esm), &vfs) {
                            player_anim.set_base_clip(pkind, &k, pkind != ActorAnimKind::Death, 0.16);
                        }
                    }
                    let _ = player_anim.advance(dt, &anim_lib);
                    let pbones = if pkind == ActorAnimKind::Death && (player_anim.base_kind != ActorAnimKind::Death || player_anim.base_clip_key.is_empty()) {
                        if player_anim.base_kind != ActorAnimKind::Death {
                            player_anim.base_kind = ActorAnimKind::Death;
                            player_anim.base_clip_key.clear();
                            player_anim.base_time = 0.0;
                        } else {
                            player_anim.base_time = (player_anim.base_time + dt).min(2.0);
                        }
                        let prog = (player_anim.base_time / 0.72).clamp(0.0, 1.0);
                        let b = openbryo_world::actors::reskin_actor_death_collapse(pa, prog, player_skin_bufs).0;
                        if b > 0 {
                            renderer.update_player_actor_vertices(player_skin_bufs);
                        }
                        b
                    } else if actor_supports_gpu_skinning(pa) {
                        let b = evaluate_actor_pose_blended(
                            pa,
                            player_anim,
                            &anim_lib,
                            openbryo_formats::nif::HeadGazePose::default(),
                        );
                        if b > 0 {
                            if let Some(rig) = pa.skin_rig.as_ref() {
                                let palettes = compute_actor_bone_palettes(pa, rig, &player_anim.pose_buf);
                                renderer.update_player_actor_bone_palettes(&palettes);
                            }
                        }
                        b
                    } else {
                        let b = reskin_actor_blended(
                            pa,
                            player_anim,
                            &anim_lib,
                            openbryo_formats::nif::HeadGazePose::default(),
                            openbryo_formats::lip::LipPose::default(),
                            player_skin_bufs,
                        )
                        .0;
                        if b > 0 {
                            renderer.update_player_actor_vertices(player_skin_bufs);
                        }
                        b
                    };
                    let pa_aabb = openbryo_formats::math::Aabb {
                        min: player.foot_pos.add(pa.local_aabb.min),
                        max: player.foot_pos.add(pa.local_aabb.max),
                    };
                    let mesh_yaw_rad =
                        openbryo_world::radiant::actor_facing_yaw_rad(fwd.x, fwd.y, false);
                    renderer.set_player_actor_pose(Some(ActorRenderPose {
                        translation: player.foot_pos,
                        yaw_rad: mesh_yaw_rad,
                        pitch_rad: 0.0,
                        roll_rad: 0.0,
                        death_pitch: 0.0,
                        scale: 1.0,
                        alpha: 1.0,
                        ash_pile_kind: 0,
                        alive: rpg.hp > 0.0,
                        visible: true,
                        world_aabb: pa_aabb,
                        kf_animated: pbones > 0,
                        speaking_nod: 0.0,
                        speaking_turn: 0.0,
                        speaking_roll: 0.0,
                    }));
                }
            } else {
                renderer.set_player_actor_pose(None);
            }
            if imad.wobble_strength > 0.005 {
                // Lightweight zero-FBO camera wobble sway (e.g., `Addiction01ISFX` / wake-up grogginess).
                camera.yaw_deg += (elapsed * 2.1).sin() * imad.wobble_strength * 3.5;
                camera.pitch_deg =
                    (camera.pitch_deg + (elapsed * 1.5).cos() * imad.wobble_strength * 2.2)
                        .clamp(-89.0, 89.0);
            }
            let mut kill_cam_active_this_frame = false;
            if kill_cam.is_active() && matches!(overlay, AppOverlay::None) {
                let live_anchor = kill_cam_target_idx.and_then(|idx| runtimes.get(idx)).map(|rt| {
                    let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(16.0);
                    Vec3::new(
                        (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
                        (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
                        rt.world_aabb.min.z + h * 0.62,
                    )
                });
                if let Some(kcf) = kill_cam.step(dt, &scene.collider, live_anchor) {
                    camera.pos = kcf.eye;
                    camera.yaw_deg = kcf.yaw_deg;
                    camera.pitch_deg = kcf.pitch_deg;
                    camera.fov_y_deg = kcf.fov_y_deg;
                    vm_anim.hidden = true;
                    kill_cam_active_this_frame = true;
                } else {
                    kill_cam_target_idx = None;
                }
            }
            let raw_look_hit = if wakeup_active || player.is_seated || director.player_controls.activate_disabled {
                LookHit::None
            } else {
                compute_look_hit_filtered(&camera, scene, runtimes, &rpg.picked_up_refs, |rid| {
                    !rpg.destroyed_refs.contains(&rid) && rpg.is_ref_enabled(&esm, rid)
                })
            };
            let look_hit = if wakeup_active || player.is_seated || director.player_controls.activate_disabled {
                sticky_look.clear();
                LookHit::None
            } else {
                sticky_look.update(raw_look_hit, dt, scene, runtimes, &rpg.picked_up_refs)
            };
            let active_toast = autosave_error
                .iter()
                .chain(&toast_msg)
                .find_map(|(msg, until)| (now < *until).then_some(msg.as_str()));
            let active_hitmarker = hitmarker.as_ref().and_then(|(label, hs, sc, until)| {
                if now < *until {
                    Some(HitMarkerState {
                        label: label.clone(),
                        headshot: *hs,
                        sneak_crit: *sc,
                        alpha: ((*until - now) as f32 / 0.55).clamp(0.0, 1.0),
                    })
                } else {
                    None
                }
            });
            let (dw, dh) = window.drawable_size();
            let active_hint = if !wakeup_active && !hint_dismissed_by_action && now < hint_strip_until {
                Some(lang.pick(
                    "[A/E] Talk/Open  [B/Tab] Pip-Boy  [R1/V] V.A.T.S.  [Start] Menu",
                    "[A/E] 互动/对话  [B/Tab] 哔哔小子  [R1/V] V.A.T.S.  [Start] 菜单",
                ))
            } else {
                None
            };
            // Wake-up banner text comes from data: the opening quest chain's `FULL` title and the
            // current cell's display name.
            let active_intro_banner = if intro_banner_timer > 0.0 {
                let quest_title = rpg
                    .quests
                    .iter()
                    .filter(|q| !q.completed && !q.title.is_empty() && q.title != q.edid)
                    .find(|q| Some(q.quest_id) == rpg.tracked_quest_id)
                    .or_else(|| {
                        rpg.quests
                            .iter()
                            .find(|q| !q.completed && !q.title.is_empty() && q.title != q.edid)
                    })
                    .map(|q| q.title.to_uppercase())
                    .unwrap_or_default();
                Some((
                    quest_title,
                    frontend::localized_location_name(&scene.display_name, lang),
                    (intro_banner_timer / 1.20).clamp(0.0, 1.0),
                ))
            } else {
                None
            };
            let mut hud_state = if show_hud || !matches!(overlay, AppOverlay::None) {
                Some(build_hud_state(
                    &esm,
                    &portal_graph,
                    show_compact_hint,
                    scene,
                    world_edid,
                    player,
                    &mut rpg,
                    runtimes,
                    hour,
                    current_fps,
                    renderer.mem_stats.total_vram_mib(),
                    dw,
                    show_telemetry,
                    last_frame_sprinting,
                    pipboy_light_on,
                    last_frame_movement,
                    look_hit,
                    active_hitmarker,
                    damage_flash,
                    active_toast,
                    active_hint,
                    active_intro_banner,
                    &overlay,
                    &settings,
                    lang,
                    &radio_mgr,
                    radio_station,
                    *active_radio_station_id,
                    audio.current_music_track(),
                    dialogue_text_page,
                    audio.is_voice_playing(),
                ))
            } else {
                None
            };
            if let Some(hs) = hud_state.as_mut() {
                log_imad_transitions(&mut prev_imad_ids, &director.imad_state.active_ids(), &esm);
                diag_tracker.log_changes(
                    director.player_controls,
                    &overlay,
                    &rpg,
                    if player.is_seated {
                        rpg.player_furniture_ref_id
                    } else {
                        None
                    },
                );
                if matches!(overlay, AppOverlay::None)
                    && player.is_seated
                    && director.player_controls.movement_disabled
                {
                    hs.prompt = Some(lang.pick("Waiting...", "请稍候...").to_string());
                }
                if let (AppOverlay::Dialogue(sess), UiOverlay::Dialogue(dlg_ui)) =
                    (&overlay, &mut hs.overlay)
                {
                    dlg_ui.can_back_exit =
                        dialogue_allows_back_exit(sess, director.player_controls);
                }
                if imad.active_count > 0 || imad.splatter_alpha > 0.0 {
                    hs.imad_fade_rgba = imad.fade_rgba;
                    hs.imad_tint_rgba = imad.tint_rgba;
                    hs.imad_vignette_alpha = imad
                        .vignette_strength
                        .max(imad.blur_strength * 0.65)
                        .clamp(0.0, 1.0);
                    hs.imad_splatter_alpha = imad.splatter_alpha;
                    if imad.hit_shader_alpha > 0.005 {
                        hs.damage_flash = hs.damage_flash.max(imad.hit_shader_alpha * 0.72);
                    }
                }
                if player.is_underwater {
                    let tint = player
                        .water_id
                        .and_then(|wid| esm.waters.get(&wid))
                        .map(|w| [w.shallow_color[0], w.shallow_color[1], w.shallow_color[2], 95])
                        .unwrap_or([22, 68, 72, 95]);
                    hs.underwater_tint_rgba = Some(tint);
                }
                hs.breath_fraction = rpg.breath_fraction(&esm);
                if matches!(overlay, AppOverlay::None)
                    && (wakeup_active
                        || kill_cam_active_this_frame
                        || director.imad_state.has_animatable_fade(&esm, 0.25))
                {
                    hs.skip_fade_hint = Some(
                        lang.pick("[A / Enter] Skip", "[A / Enter] 跳过")
                            .to_string(),
                    );
                }
                corner_notifs.retain(|(_, until)| now < *until);
                hs.corner_notifications = corner_notifs
                    .iter()
                    .rev()
                    .take(3)
                    .map(|(m, _)| m.clone())
                    .collect();
                hs.ambient_subtitle = director
                    .active_subtitle()
                    .map(|(spk, txt)| (spk.to_string(), txt.to_string()))
                    .or_else(|| {
                        ambient_subtitle.as_ref().and_then(|(spk, txt, until)| {
                            if now < *until {
                                Some((spk.clone(), txt.clone()))
                            } else {
                                None
                            }
                        })
                    });
                hs.reputation_banner = reputation_banner.as_ref().and_then(|(ev, until)| {
                    if now < *until {
                        let rem = (*until - now) as f32;
                        let alpha = (rem / 0.8).clamp(0.0, 1.0);
                        Some(rep_banner_to_ui(ev, lang, alpha))
                    } else {
                        None
                    }
                });
                if wakeup_eyelid_alpha > 0.005 {
                    hs.scene_fade_alpha = wakeup_eyelid_alpha;
                    hs.scene_fade_warm = true;
                } else if scene_fade_timer > 0.0 {
                    hs.scene_fade_alpha =
                        (scene_fade_timer / scene_fade_duration.max(0.05)).clamp(0.0, 1.0);
                    hs.scene_fade_warm = scene_fade_warm;
                }
            }

            let sampled_weather = if !scene.is_interior {
                weather_engine.sample(&esm, hour)
            } else {
                None
            };
            if let Some(hs) = hud_state.as_mut() {
                if let Some(ref w) = sampled_weather {
                    if w.is_dust_storm {
                        hs.weather_badge = Some(
                            lang.pick("DUST STORM (WTHR)", "莫哈韦沙尘暴 (WTHR)")
                                .to_string(),
                        );
                    }
                }
            }
            let live_weather_env = sampled_weather
                .as_ref()
                .map(|w| MojaveEnvironment::from_weather(hour, w));

            let poses: Vec<ActorRenderPose> =
                runtimes.iter().map(ActorRuntime::to_render_pose).collect();
            let hidden_refs = combined_hidden_refs(&rpg, &esm, scene);
            let mut all_tracers: Vec<TracerVfx> = live_tracers
                .iter()
                .map(|&(start, end, color, rem, max_life)| TracerVfx {
                    start,
                    end,
                    color,
                    alpha: (rem / max_life.max(0.01)).clamp(0.0, 1.0),
                })
                .collect();
            for p in &active_projectiles {
                let dir = p.vel.normalize_or_z();
                let tail = p.pos.sub(dir.scale(34.0));
                all_tracers.push(TracerVfx {
                    start: tail,
                    end: p.pos,
                    color: p.color,
                    alpha: 1.0,
                });
            }
            let vfx_frame = WorldVfxFrame {
                tracers: all_tracers,
                dynamites: active_dynamites
                    .iter()
                    .map(|d| DynamiteVfx {
                        pos: d.pos,
                        fuse_frac: if d.max_fuse.is_finite() && d.max_fuse > 0.01 {
                            (d.fuse_remaining / d.max_fuse).clamp(0.0, 1.0)
                        } else {
                            (d.fuse_remaining / DYNAMITE_FUSE_SECS).clamp(0.0, 1.0)
                        },
                        rot_euler: d.rot_euler,
                        is_mine: d.kind == ExplosiveKind::ProximityMine,
                        armed: d.armed,
                        beep_flash: d.beep_flash,
                    })
                    .chain(
                        placed_explosives
                            .iter()
                            .filter(|p| p.attached_actor_ref_id.is_none())
                            .map(|p| DynamiteVfx {
                                pos: p.pos,
                                fuse_frac: 1.0,
                                rot_euler: Vec3::ZERO,
                                is_mine: true,
                                armed: true,
                                beep_flash: ((elapsed * 4.0).sin().max(0.0)),
                            }),
                    )
                    .collect(),
                explosions: active_explosions
                    .iter()
                    .map(|ex| ExplosionVfx {
                        pos: ex.pos,
                        radius: ex.current_radius(),
                        progress: ex.progress(),
                        alpha: ex.alpha(),
                    })
                    .collect(),
                impacts: live_impacts
                    .iter()
                    .map(|&(pos, normal, kind, rem, max_life)| {
                        let frac = (rem / max_life.max(0.01)).clamp(0.0, 1.0);
                        ImpactVfx {
                            pos,
                            normal,
                            kind,
                            progress: 1.0 - frac,
                            alpha: frac,
                        }
                    })
                    .collect(),
            };
            let has_vfx = !vfx_frame.tracers.is_empty()
                || !vfx_frame.dynamites.is_empty()
                || !vfx_frame.explosions.is_empty()
                || !vfx_frame.impacts.is_empty();
            let (actor_efsh, player_efsh) =
                build_actor_efsh_overlays(scene, &director.imad_state, &esm, elapsed);
            let live_post_fx = PostFxParams::from_imad_composite(&imad, 0.45);

            // Step physical bouncing gore gibs & brass shell casings before particle/decal GPU upload.
            physics_props.step(
                dt_sim,
                &scene.collider,
                &mut particle_pool,
                &mut decal_ring,
                &esm,
                &mut decal_seed,
                max_particles,
                max_decals,
            );
            let is_dust_storm = sampled_weather
                .as_ref()
                .map(|w| w.is_dust_storm)
                .unwrap_or(false);
            particle_pool.step_ambient_atmosphere(
                dt_sim,
                camera.pos,
                scene.is_interior,
                is_dust_storm,
                hour,
                max_particles,
            );
            particle_pool.step(
                dt_sim,
                &scene.particle_emitters,
                camera.pos,
                max_particles,
                max_emit_dist,
            );
            let dynamic_prop_draws: Vec<DynamicPropDraw> = physics_props
                .props()
                .iter()
                .map(|p| DynamicPropDraw {
                    model_path: p.model_path.clone(),
                    is_casing: p.kind == PhysicsPropKind::ShellCasing,
                    pos: p.pos,
                    rot_euler: p.rot_euler,
                    scale: p.effective_scale(),
                })
                .collect();
            renderer.prepare_dynamic_props(
                &dynamic_prop_draws,
                &vfs,
                tex_pack,
                mesh_pack,
                args.max_tex,
                args.compact_tex,
            );
            renderer.prepare_decals(
                decal_ring.decals(),
                &vfs,
                tex_pack,
                args.max_tex,
                args.compact_tex,
            );
            renderer.prepare_particles(
                &particle_pool,
                camera.pos,
                &vfs,
                tex_pack,
                args.max_tex,
                args.compact_tex,
            );

            let params = RenderParams {
                time_sec: elapsed,
                hour,
                draw_dist_scale: args.draw_dist,
                render_scale,
                actor_poses: &poses,
                actor_efsh: &actor_efsh,
                player_efsh,
                hidden_refs: &hidden_refs,
                swing_door_progress: &swing_door_progress,
                viewmodel: vm_anim,
                vfx: if has_vfx { Some(&vfx_frame) } else { None },
                hud: hud_state.as_ref(),
                weather_env: live_weather_env,
                post_fx: Some(live_post_fx),
                pipboy_light_on,
                dynamic_props: &dynamic_prop_draws,
            };

            if !present { continue; }
            let profiling = measure_route || args.bench_frames != 0;
            let draw_start = profiling.then(Instant::now);
            renderer.sync_object_groups(&director.object_groups);
            renderer.sync_script_textures(&director.active_swap_textures, &vfs, tex_pack,
                args.max_tex, args.compact_tex);
            let fstats = renderer.render(&camera, dw, dh, &params);
            let swap_start = profiling.then(Instant::now);
            window.swap();
            let presented = Instant::now();
            let fps = if let (Some(draw), Some(swap)) = (draw_start, swap_start) {
                frame_meter.measured_swap(draw, swap, presented,
                    driver.as_ref().map(|d| d.frame_number()), scene.cell_form_id)
            } else {
                frame_meter.presented(presented)
            };

            if let Some(fps) = fps {
                current_fps = fps;
                let title = format!(
                    "openbryo | {} | {} | {:.1} FPS | {} DC | {} tris | {:.1} MiB VRAM",
                    scene.display_name,
                    MojaveEnvironment::format_clock(hour),
                    current_fps,
                    fstats.draw_calls,
                    fstats.triangles,
                    renderer.mem_stats.total_vram_mib()
                );
                window.set_title(&title);
                #[cfg(not(target_os = "macos"))]
                {
                    println!("{title}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
            }
            if frame_meter.done() {
                running = false;
            }
        }
        } // end ActiveWorld borrow scope

        if return_to_main_menu {
            saves.flush();
            if args.bench_frames != 0 {
                running = false;
            }
            frame_meter.reset_window();
            audio.stop_voice();
            world_ambience.reset_for_cell(&mut audio);
            audio.set_radio_mode(false);
            audio.stop_ambient_voices_on_bus(AudioBus::Radio);
            radio_waiting_for_dj = false;
            prev_imad_ids.clear();
            diag_tracker.reset();
            corner_notifs.clear();
            ambient_subtitle = None;
            reputation_banner = None;
            toast_msg = None;
            intro_banner_timer = 0.0;
            scene_fade_timer = 0.0;
            damage_flash = 0.0;
            active_projectiles.clear();
            pipboy_light_on = false;
            live_tracers.clear();
            live_impacts.clear();
            decal_ring.clear();
            particle_pool.clear();
            physics_props.clear();
            sticky_look.clear();
            kill_cam.cancel();
            kill_cam_target_idx = None;
            active_dynamites.clear();
            placed_explosives.clear();
            active_explosions.clear();
            renderer.clear_scene();
            active_world = None;
            dialogue_cam = None;
            wakeup_pov = None;
            bark_speaker = None;
            mouse_captured = false;
            window.set_relative_mouse(false);
            if let Some(p) = main_title_music_path
                .as_deref()
                .or(ambient_music_path.as_deref())
            {
                audio.start_music_file(p, 0.42);
            }
            overlay = AppOverlay::MainMenu(MainMenuState::open(saves.synced_dir()));
        }
    }

    // Join before exit reports, profile cleanup and process::exit (which skips Drop).
    let save_failure = saves.finish();
    if let Some(driver) = driver.as_mut().filter(|_| autoplay_exit.is_none()) {
        let view = autoplay::View {
            world: active_world.as_ref(), overlay: &overlay, esm: &esm, rpg: &rpg,
            wakeup: wakeup_pov.is_some(), dialogue_camera: dialogue_cam.is_some(),
        };
        autoplay_exit = Some(match save_failure {
            Some(error) => driver.finish(&args.autoplay, Some(error), view, &mut renderer, hour),
            None => driver.on_quit(&args.autoplay, view, &mut renderer, hour),
        });
    }
    audio.shutdown(&window);
    if let Some(owned_dir) = benchmark_profile {
        if let Err(e) = std::fs::remove_dir_all(owned_dir) {
            eprintln!("failed to remove isolated benchmark profile: {e}");
        }
        match frame_meter.report() {
            Ok(stats) => println!(
                "{stats} peak_rss_mib={:.2} cached_actor_geometry_mib={:.2}",
                m7b_test::peak_rss_mib(), actor_templates.geometry_bytes() as f64 / 1048576.0,
            ),
            Err(e) => {
                eprintln!("frame benchmark failed: {e}");
                process::exit(1);
            }
        }
    }
    if measure_route {
        match frame_meter.report() {
            Ok(stats) => println!("{stats} peak_rss_mib={:.2} cached_actor_geometry_mib={:.2}",
                m7b_test::peak_rss_mib(), actor_templates.geometry_bytes() as f64 / 1048576.0),
            Err(e) => eprintln!("Route frame sample unavailable: {e}"),
        }
    }
    if let Some(code) = autoplay_exit { process::exit(code); }
    if save_failure.is_some() { process::exit(1); }
}

/// Apply the active exterior worldspace's `CNAM` climate and `INAM` image space (resolving
/// through `WNAM` / `PNAM` inheritance automatically).
fn apply_world_environment(
    esm: &EsmIndex,
    scene: &Scene,
    world_edid: &str,
    weather_engine: &mut WeatherEngine,
    director: &mut ScriptDirector,
    immediate: bool,
) {
    if scene.is_interior {
        director.set_world_image_space(None);
        return;
    }
    let world = scene
        .cell_form_id
        .and_then(|cid| esm.world_for_cell_id(cid))
        .or_else(|| esm.find_world(world_edid));
    if let Some(w) = world {
        let fx = scene.default_camera.pos.x;
        let fy = scene.default_camera.pos.y;
        if !esm.regions.is_empty() {
            weather_engine.set_region_weather(
                esm,
                w,
                fx,
                fy,
                |gid| esm.globals.get(&gid).map(|g| g.value).unwrap_or(0.0),
                immediate,
            );
        } else {
            weather_engine.set_world_climate(esm, w, immediate);
        }
        director.set_world_image_space(esm.resolve_world_image_space(w));
    }
}

/// Lazily synchronize the `WorldLodManager` & GPU 2-pass World LOD cache for the active scene.
/// - Clears GPU LOD immediately when entering an interior cell or switching LOD source worldspaces.
/// - Resolves `PNAM & WORLD_PNAM_USE_LOD` and falls back up the `WNAM` parent chain when a child
///   worldspace has no LOD NIFs of its own (e.g. `TheFortWorld` -> `WastelandNV`).
/// - On packed datasets without `world_lod.oblod` (Pack v13–v15), stays cleanly empty so the
///   renderer keeps the existing procedural horizon skyline.
/// - O(1) no-op on subsequent frames until the player crosses into a new exterior cell.
#[allow(clippy::too_many_arguments)]
fn sync_world_lod_for_scene(
    world_lod: &mut Option<WorldLodManager>,
    renderer: &mut Renderer,
    esm: &EsmIndex,
    scene: &Scene,
    world_edid: &str,
    ref_pos: Vec3,
    vfs: &Vfs,
    lod_pack: Option<&LodPack>,
    is_packed: bool,
) {
    if scene.is_interior || world_edid.trim().is_empty() {
        if renderer.has_world_lod() {
            renderer.clear_world_lod();
        }
        return;
    }
    let cur_world = scene
        .cell_form_id
        .and_then(|cid| esm.world_for_cell_id(cid))
        .or_else(|| esm.find_world(world_edid));
    let (lod_world_lower, query_pos, is_parent_fallback) = if let Some(cw) = cur_world {
        let cw_low = cw.edid.trim().to_ascii_lowercase();
        let fast_match = !cw.use_parent_flag(openbryo_formats::esm::WORLD_PNAM_USE_LOD)
            && world_lod
                .as_ref()
                .map(|m| m.world_edid() == cw_low && m.has_catalog())
                .unwrap_or(false);
        if fast_match {
            (cw_low, ref_pos, false)
        } else {
            let src = esm.resolve_world_lod_source_with(cw, |cand| {
                if let Some(lp) = lod_pack {
                    lp.has_world(&cand.edid)
                } else if is_packed {
                    false
                } else {
                    let cl = cand.edid.trim().to_ascii_lowercase();
                    vfs.exists(&format!("lodsettings\\{cl}.dlodsettings"))
                        || vfs
                            .find_first_with_prefix(&format!("meshes\\landscape\\lod\\{cl}\\"), ".nif")
                            .is_some()
                }
            });
            if let Some(sw) = src {
                let fallback = sw.form_id != cw.form_id;
                let qpos = if fallback {
                    let pxy = esm
                        .project_world_pos_to_ancestor(cw, sw.form_id, [ref_pos.x, ref_pos.y])
                        .unwrap_or([ref_pos.x, ref_pos.y]);
                    Vec3::new(pxy[0], pxy[1], ref_pos.z)
                } else {
                    ref_pos
                };
                (sw.edid.trim().to_ascii_lowercase(), qpos, fallback)
            } else {
                (cw_low, ref_pos, false)
            }
        }
    } else {
        (world_edid.trim().to_ascii_lowercase(), ref_pos, false)
    };
    let needs_init = match world_lod.as_ref() {
        Some(mgr) => mgr.world_edid() != lod_world_lower,
        None => true,
    };
    if needs_init {
        renderer.clear_world_lod();
        let catalog = if let Some(lp) = lod_pack {
            lp.to_catalog(&lod_world_lower)
        } else if is_packed {
            WorldLodCatalog::new(&lod_world_lower)
        } else {
            WorldLodCatalog::discover_from_vfs(vfs, &lod_world_lower)
        };
        if let Some(mgr) = world_lod.as_mut() {
            mgr.switch_catalog(catalog);
        } else {
            *world_lod = Some(WorldLodManager::new(catalog));
        }
    }
    let Some(mgr) = world_lod.as_mut() else {
        return;
    };
    if !mgr.has_catalog() {
        return;
    }
    let player_cell = world_pos_to_grid(query_pos.x, query_pos.y);
    let active_cells: HashSet<(i32, i32)> = if is_parent_fallback {
        HashSet::new()
    } else {
        scene
            .collider
            .terrain()
            .cells()
            .keys()
            .copied()
            .collect()
    };
    let delta = mgr.update_with_catalog_loader(player_cell, &active_cells, |catalog_ref, key| {
        if let Some(lp) = lod_pack {
            lp.read_tile_mesh(&lod_world_lower, key).ok().flatten()
        } else {
            catalog_ref
                .tiles
                .get(&key)
                .and_then(|entry| load_lod_tile_from_vfs(vfs, entry).ok())
        }
    });
    if delta.changed || (!renderer.has_world_lod() && !mgr.active_keys().is_empty()) {
        let vfs_opt = if is_packed && lod_pack.is_some() {
            None
        } else {
            Some(vfs)
        };
        renderer.sync_world_lod(mgr, vfs_opt, lod_pack);
    }
}

fn card_to_ui(c: &CaravanCard, face_down: bool) -> PlayingCardUi {
    PlayingCardUi {
        rank: c.rank.short_label().to_string(),
        suit_code: c.suit.code().to_string(),
        is_red: c.suit.is_red(),
        is_face: c.is_face(),
        face_down,
    }
}

fn build_caravan_ui(sess: &CaravanSession, rpg: &RpgState, lang: UiLang) -> CaravanUiState {
    let (player_sold, opponent_sold) = sess.sold_counts();
    let labels = ["A", "B", "C"];
    let make_track = |i: usize, side: CaravanSide| -> CaravanTrackUi {
        let tr = match side {
            CaravanSide::Player => &sess.player_tracks[i],
            CaravanSide::Opponent => &sess.ai_tracks[i],
        };
        let state_flag = if tr.is_overburdened() {
            2
        } else if sess.lane_winner(i) == Some(side) {
            1
        } else if tr.is_valid_bid() {
            3
        } else {
            0
        };
        CaravanTrackUi {
            label: labels[i].to_string(),
            total: tr.total(),
            direction: tr.direction.arrow().to_string(),
            state_flag,
            stacks: tr
                .stacks
                .iter()
                .map(|st| CaravanStackUi {
                    base: card_to_ui(&st.base, false),
                    effective_value: st.effective_value(),
                    modifiers: st.modifier_tags(),
                })
                .collect(),
        }
    };
    let (phase_label, is_finished, player_won) = match sess.phase {
        CaravanPhase::Opening => (lang.pick("Opening", "开局布牌").to_string(), false, false),
        CaravanPhase::Active => (lang.pick("Active", "对局中").to_string(), false, false),
        CaravanPhase::Finished(CaravanOutcome::PlayerWon) => {
            (lang.pick("Victory", "胜利").to_string(), true, true)
        }
        CaravanPhase::Finished(CaravanOutcome::OpponentWon) => {
            (lang.pick("Defeat", "落败").to_string(), true, false)
        }
    };
    CaravanUiState {
        opponent_name: localized_minigame_default(&sess.opponent_name, lang.is_zh()),
        opponent_deck_name: localized_minigame_default(&sess.opponent_deck_name, lang.is_zh()),
        wager: sess.wager,
        pot: sess.pot,
        player_caps: rpg.caps,
        player_sold,
        opponent_sold,
        player_deck_left: sess.player_deck.len(),
        opponent_deck_left: sess.ai_deck.len(),
        opponent_hand_count: sess.ai_hand.len(),
        phase_label,
        is_finished,
        player_won,
        opponent_tracks: [
            make_track(0, CaravanSide::Opponent),
            make_track(1, CaravanSide::Opponent),
            make_track(2, CaravanSide::Opponent),
        ],
        player_tracks: [
            make_track(0, CaravanSide::Player),
            make_track(1, CaravanSide::Player),
            make_track(2, CaravanSide::Player),
        ],
        player_hand: sess.player_hand.iter().map(|c| card_to_ui(c, false)).collect(),
        selected_hand: sess.selected_hand.min(sess.player_hand.len().saturating_sub(1)),
        target_is_opponent: sess.target_side == CaravanSide::Opponent,
        target_track: sess.target_track.min(2),
        status_line: if lang.is_zh() {
            sess.status_zh.clone()
        } else {
            sess.status_en.clone()
        },
    }
}

fn build_casino_ui(
    sess: &CasinoSession,
    cashier_selected: usize,
    rpg: &RpgState,
    lang: UiLang,
) -> CasinoUiState {
    let st = sess.standing(rpg);
    let payout_label = if (sess.blackjack_payout - 1.5).abs() < 0.05 {
        "3:2".to_string()
    } else if (sess.blackjack_payout - 1.2).abs() < 0.05 {
        "6:5".to_string()
    } else {
        format!("{:.1}:1", sess.blackjack_payout)
    };
    let dealer_cards: Vec<PlayingCardUi> = sess
        .bj_dealer
        .iter()
        .enumerate()
        .map(|(i, c)| card_to_ui(c, i == 1 && !sess.bj_reveal_dealer))
        .collect();
    let dealer_total_label = if sess.bj_dealer.is_empty() {
        "--".to_string()
    } else if !sess.bj_reveal_dealer {
        let up = sess.bj_dealer[0].rank.blackjack_base_value();
        format!("{up} + ?")
    } else {
        let (tot, soft) = CasinoSession::bj_hand_value(&sess.bj_dealer);
        if soft {
            format!("{} ({})", tot, lang.pick("Soft", "软"))
        } else {
            tot.to_string()
        }
    };
    let player_total_label = if sess.bj_player.is_empty() {
        "--".to_string()
    } else {
        let (tot, soft) = CasinoSession::bj_hand_value(&sess.bj_player);
        if soft {
            format!("{} ({})", tot, lang.pick("Soft", "软"))
        } else {
            tot.to_string()
        }
    };
    let slot_reels = [
        if lang.is_zh() { sess.slot_reels[0].label().1 } else { sess.slot_reels[0].label().0 }.to_string(),
        if lang.is_zh() { sess.slot_reels[1].label().1 } else { sess.slot_reels[1].label().0 }.to_string(),
        if lang.is_zh() { sess.slot_reels[2].label().1 } else { sess.slot_reels[2].label().0 }.to_string(),
    ];
    let roulette_bets: Vec<(String, bool)> = RouletteBetKind::presets()
        .iter()
        .enumerate()
        .map(|(i, bk)| {
            let (en, zh) = bk.label();
            (if lang.is_zh() { zh } else { en }, i == sess.roulette_bet_idx)
        })
        .collect();
    CasinoUiState {
        casino_name: localized_minigame_default(&sess.casino_name, lang.is_zh()),
        active_tab: sess.active_game as u8,
        chips: st.chips,
        chip_name: sess.chip_name.clone(),
        chip_icon: sess.chip_icon.clone(),
        caps: rpg.caps,
        net_winnings: st.net_winnings,
        max_winnings: sess.max_winnings,
        comp_tier: st.highest_comp_tier,
        banned: st.banned,
        bet: sess.bet,
        min_bet: sess.min_bet,
        max_bet: sess.max_bet,
        luck: sess.luck,
        blackjack_payout_label: payout_label,
        shoe_remaining: sess.shoe.len(),
        dealer_cards,
        dealer_total_label,
        player_cards: sess.bj_player.iter().map(|c| card_to_ui(c, false)).collect(),
        player_total_label,
        bj_in_round: sess.bj_phase == BlackjackPhase::PlayerTurn,
        bj_can_double: sess.bj_phase == BlackjackPhase::PlayerTurn
            && sess.bj_player.len() == 2
            && !sess.bj_doubled
            && st.chips >= sess.bj_active_bet,
        slot_reels,
        slot_reel_ids: [
            sess.slot_reels[0] as u8,
            sess.slot_reels[1] as u8,
            sess.slot_reels[2] as u8,
        ],
        roulette_last_pocket: sess.roulette_last_pocket,
        roulette_bets,
        cashier_selected,
        status_line: if lang.is_zh() {
            sess.status_zh.clone()
        } else {
            sess.status_en.clone()
        },
        comp_banner: if lang.is_zh() {
            sess.last_comp_banner_zh.clone()
        } else {
            sess.last_comp_banner_en.clone()
        },
    }
}

/// Milestone M11: Seed live cell `PGRE` mines/satchels from `scene.placed_explosives`,
/// skipping any references already disabled, destroyed, or picked up in `rpg`.
fn seed_scene_placed_explosives(scene: &Scene, rpg: &RpgState) -> Vec<PlacedExplosive> {
    scene
        .placed_explosives
        .iter()
        .filter(|pe| {
            pe.ref_form_id.map_or(true, |rid| {
                !rpg.disabled_refs.contains(&rid)
                    && !rpg.destroyed_refs.contains(&rid)
                    && !rpg.picked_up_refs.contains(&rid)
            })
        })
        .cloned()
        .collect()
}

/// Milestone M11: Emit blood-mist + `DEBR` gib particles and `IPDS` blood surface decals
/// when `BPTD` dismemberment triggers on a lethal hitscan / V.A.T.S. / explosive kill.
#[allow(clippy::too_many_arguments)]
fn emit_dismemberment_vfx(
    esm: &EsmIndex,
    scene: &Scene,
    hit_pt: Vec3,
    hit_n: Vec3,
    outcome: &openbryo_world::layer3::DismemberOutcome,
    particle_pool: &mut ParticlePool,
    decal_ring: &mut DecalRingBuffer,
    physics_props: &mut PhysicsPropPool,
    decal_seed: &mut u32,
    gib_rng: &mut u32,
    max_particles: usize,
    max_decals: usize,
    max_gibs: usize,
) {
    use openbryo_world::layer3::DismemberOutcome;
    let (decal_count, debris_count, is_explosion) = match *outcome {
        DismemberOutcome::None => return,
        DismemberOutcome::Severed {
            decal_count,
            debris_count,
            ..
        } => (decal_count, debris_count, false),
        DismemberOutcome::Exploded {
            decal_count,
            debris_count,
            ..
        }
        | DismemberOutcome::BloodyMessFull {
            decal_count,
            debris_count,
            ..
        } => (decal_count, debris_count, true),
    };
    particle_pool.spawn_gore_burst(hit_pt, hit_n, debris_count, is_explosion, max_particles);
    let gib_models = resolve_gib_models(esm, outcome, gib_rng);
    physics_props.spawn_gore_gibs(hit_pt, hit_n, &gib_models, is_explosion, max_gibs);
    let extra_decals = (decal_count as usize).clamp(1, 4);
    let dirs = [
        Vec3::new(0.0, 0.0, -1.0),
        Vec3::new(0.35, 0.25, -0.9).normalize_or_z(),
        Vec3::new(-0.35, -0.25, -0.9).normalize_or_z(),
        Vec3::new(0.2, -0.4, -0.88).normalize_or_z(),
    ];
    for idx in 0..extra_decals {
        *decal_seed = decal_seed.wrapping_add(17);
        let dir = dirs[idx % dirs.len()];
        let (pos, nrm) = scene
            .collider
            .raycast_hit_with_mat(hit_pt, dir, 160.0)
            .map(|(p, n, _, _)| (p, n))
            .unwrap_or((hit_pt, hit_n));
        let imp = resolve_impact(esm, None, IMPACT_MAT_ORGANIC, *decal_seed);
        let mut dec = SurfaceDecal::from_impact(pos, nrm, &imp, *decal_seed);
        dec.width = dec.width.clamp(20.0, 34.0);
        dec.height = dec.height.clamp(20.0, 34.0);
        decal_ring.push(dec, max_decals);
    }
}

#[cfg(test)]
mod autoplay_guard_tests;
#[cfg(test)]
mod door_state_tests;
#[cfg(test)]
mod hotel_exit_tests;
#[cfg(test)]
mod valley_gate_tests;
#[cfg(test)]
mod valley_escort_tests;
#[cfg(test)]
mod activation_tests;
#[cfg(test)]
mod furniture_event_tests;
#[cfg(test)]
mod placed_note_tests;
#[cfg(test)]
mod waypoint_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_stick_repeater_debounces_and_auto_repeats_cleanly() {
        let mut rep = MenuStickRepeater::default();
        // Inside deadzone -> no pulses
        assert_eq!(rep.update(0.016, 0.2, -0.3), (false, false, false, false));
        // Push up past threshold -> immediate single pulse
        assert_eq!(rep.update(0.016, 0.0, -0.8), (true, false, false, false));
        // Holding right after edge -> suppressed during initial delay
        assert_eq!(rep.update(0.10, 0.0, -0.8), (false, false, false, false));
        // Past initial delay (0.34s) -> repeat pulse fires
        assert_eq!(rep.update(0.26, 0.0, -0.8), (true, false, false, false));
        // Release below hysteresis -> resets
        assert_eq!(rep.update(0.016, 0.0, -0.1), (false, false, false, false));
        // Push right -> immediate single right pulse
        assert_eq!(rep.update(0.016, 0.9, 0.0), (false, false, false, true));
    }

    #[test]
    fn cell_load_spawn_uses_cell_default_and_never_identity_or_name() {
        use openbryo_world::physics::SpatialCollider;
        use openbryo_world::scene::{CameraSpawn, SceneStats};

        let make = |name: &str| Scene {
            name: name.into(),
            display_name: name.into(),
            cell_form_id: Some(1),
            cell_owner_id: None,
            acoustic_space_id: None,
            encounter_zone_id: None,
            is_interior: true,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.3; 3],
            sky_color: [0.5; 3],
            ground_color: [0.3; 3],
            fog_color: [0.2; 3],
            fog_near: 100.0,
            fog_far: 2000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            swing_doors: Vec::new(),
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
            placed_explosives: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(),
            collider: SpatialCollider::default(),
            default_camera: CameraSpawn {
                pos: Vec3::new(321.0, -42.0, 64.0),
                yaw_deg: 90.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };
        // The clinic interior and any other cell spawn identically: at the cell's default spawn.
        for name in ["GSDocMitchellHouse", "SomeOtherInterior"] {
            let scene = make(name);
            let p = default_cell_spawn(&scene, true);
            assert!((p.foot_pos.x - 321.0).abs() < 0.5 && (p.foot_pos.y + 42.0).abs() < 0.5, "{name}");
            assert!((p.yaw_deg - 90.0).abs() < 0.01);
        }
    }

    #[test]
    fn cell_load_and_new_game_never_touch_holster_state() {
        // Holster state is player state: it survives save/load and is never reset by cell name.
        let esm_less = RpgState::default();
        let mut rpg = esm_less.clone();
        rpg.weapon_holstered = true;
        let sd = openbryo_world::save::SaveData::from_runtime(
            "AnyCell", "AnyWorld", [0.0; 3], 0.0, 0.0, true, 12.0, &rpg,
        );
        assert!(sd.weapon_holstered);
        rpg.weapon_holstered = false;
        let sd = openbryo_world::save::SaveData::from_runtime(
            "AnyCell", "AnyWorld", [0.0; 3], 0.0, 0.0, true, 12.0, &rpg,
        );
        assert!(!sd.weapon_holstered);
        // The cell-load path in `main` has no holster assignment at all.
        let src = include_str!("main.rs");
        let load_fn = src
            .split("let load_cell_into_active = |")
            .nth(1)
            .and_then(|rest| rest.split("Ok(ActiveWorld {").next())
            .expect("load_cell_into_active closure");
        assert!(!load_fn.contains("weapon_holstered ="), "cell load must not change holster state");
        assert!(!load_fn.contains("scene.name.eq_ignore_ascii_case"), "cell load must not key on cell names");
    }

    #[test]
    fn look_hit_blocks_items_through_solid_walls_and_passes_through_open_swing_doors() {
        use openbryo_formats::math::{Mat3, Transform};
        use openbryo_world::physics::{ColliderTri, SpatialCollider};
        use openbryo_world::scene::{
            CameraSpawn, SceneStats, SwingDoorInstance, SwingDoorPart, WorldItemInstance,
        };
        use openbryo_world::terrain::TerrainHeightMap;
        use openbryo_world::{AlphaMode, MaterialProps, MeshBatch};

        // Build a solid wall across Y = 50 (from X = -100..100, Z = 0..160).
        let wall_tris = vec![
            ColliderTri::from_vertices_tagged(
                Vec3::new(-100.0, 50.0, 0.0),
                Vec3::new(100.0, 50.0, 0.0),
                Vec3::new(100.0, 50.0, 160.0),
                0,
                0,
            ),
            ColliderTri::from_vertices_tagged(
                Vec3::new(-100.0, 50.0, 0.0),
                Vec3::new(100.0, 50.0, 160.0),
                Vec3::new(-100.0, 50.0, 160.0),
                0,
                0,
            ),
        ];
        let collider = SpatialCollider::from_triangles_and_terrain(wall_tris, TerrainHeightMap::default());
        let item_behind_wall = WorldItemInstance {
            form_id: 0xAA01,
            base_id: 0xBB01,
            name: "Nuka-Cola".into(),
            pos: Vec3::new(0.0, 110.0, 80.0),
            aabb: Aabb {
                min: Vec3::new(-8.0, 102.0, 72.0),
                max: Vec3::new(8.0, 118.0, 88.0),
            },
            batches: Vec::new(),
            owner_id: None,
        };
        let mut scene = Scene {
            name: "TestCell".into(),
            display_name: "Test".into(),
            cell_form_id: Some(1),
            cell_owner_id: None,
            acoustic_space_id: None,
            encounter_zone_id: None,
            is_interior: true,
            sun_dir: Vec3::Z,
            sun_color: [1.0; 3],
            ambient_color: [0.3; 3],
            sky_color: [0.5; 3],
            ground_color: [0.3; 3],
            fog_color: [0.2; 3],
            fog_near: 100.0,
            fog_far: 2000.0,
            batches: Vec::new(),
            point_lights: Vec::new(),
            doors: Vec::new(),
            swing_doors: Vec::new(),
            actors: Vec::new(),
            world_items: vec![item_behind_wall],
            containers: Vec::new(),
            activators: Vec::new(),
            terminals: Vec::new(),
            furniture: Vec::new(),
            target_bottles: Vec::new(),
            navmeshes: Vec::new(),
            markers: Vec::new(),
            triggers: Vec::new(),
            sound_emitters: Vec::new(),
            placed_explosives: Vec::new(),
            grass_patches: Vec::new(),
            particle_emitters: Vec::new(),
            building_footprints: Vec::new(),
            water: None,
            extra_water_planes: Vec::new(),
            collider,
            default_camera: CameraSpawn {
                pos: Vec3::new(0.0, 0.0, 80.0),
                yaw_deg: 0.0,
                pitch_deg: 0.0,
            },
            stats: SceneStats::default(),
        };
        let cam = Camera {
            pos: Vec3::new(0.0, 0.0, 80.0),
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            fov_y_deg: 68.0,
            z_near: 2.0,
            z_far: 5000.0,
        };
        let picked = HashSet::new();
        // Item at Y=110 behind solid wall at Y=50 MUST be occluded!
        assert!(matches!(
            compute_look_hit_filtered(&cam, &scene, &[], &picked, |_| true),
            LookHit::None
        ));

        // Now test swinging door dynamic AABB raycast pass-through when open (without wall blocking).
        scene.collider = SpatialCollider::default();
        scene.world_items.clear();
        // Door hinged at X=-40, Y=80; leaf extends X in [0..80] in local pivot space, thickness Y in [-3..3].
        let leaf_batch = MeshBatch {
            vertices: Vec::new(),
            indices: Vec::new(),
            texture_path: None,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: 0,
            aabb: Aabb {
                min: Vec3::new(0.0, -3.0, 0.0),
                max: Vec3::new(80.0, 3.0, 140.0),
            },
            max_draw_dist: 0.0,
            material: MaterialProps::default(),
        };
        let sd = SwingDoorInstance {
            refr_form_id: 0xDD01,
            base_id: 0xDD02,
            name: "Saloon Door".into(),
            pos: Vec3::new(-40.0, 80.0, 0.0),
            rot: [0.0; 3],
            rot_z: 0.0,
            scale: 1.0,
            open_duration: 0.85,
            aabb: Aabb {
                min: Vec3::new(-40.0, 77.0, 0.0),
                max: Vec3::new(40.0, 83.0, 140.0),
            },
            open_sound_path: None,
            close_sound_path: None,
            lock: None,
            owner_id: None,
            is_open: false,
            open_progress: 0.0,
            parts: vec![SwingDoorPart {
                parent_xform: Transform::IDENTITY,
                closed_local: Transform::IDENTITY,
                open_local: Transform {
                    translation: Vec3::ZERO,
                    rotation: Mat3::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2),
                    scale: 1.0,
                },
                batches: vec![leaf_batch],
            }],
        };
        scene.swing_doors.push(sd);
        // Closed (progress=0.0): aiming straight down +Y through doorway center (X=0) hits the door.
        assert!(matches!(
            compute_look_hit_filtered(&cam, &scene, &[], &picked, |_| true),
            LookHit::SwingDoor(0)
        ));
        // Swung open 90 deg (progress=1.0): leaf sits at X=-40, Y in [80..160], so doorway center passes through!
        scene.swing_doors[0].open_progress = 1.0;
        assert!(matches!(
            compute_look_hit_filtered(&cam, &scene, &[], &picked, |_| true),
            LookHit::None
        ));
        // Looking toward the open leaf at (-40, 120, 80) hits SwingDoor(0) cleanly!
        let to_leaf = Vec3::new(-40.0, 120.0, 80.0).sub(cam.pos);
        let cam_leaf = Camera {
            yaw_deg: to_leaf.x.atan2(to_leaf.y).to_degrees(),
            ..cam
        };
        assert!(matches!(
            compute_look_hit_filtered(&cam_leaf, &scene, &[], &picked, |_| true),
            LookHit::SwingDoor(0)
        ));
        // Player overlap guard detects capsule standing inside the doorway AABB.
        assert!(player_overlaps_door_xy(
            Vec3::new(0.0, 80.0, 0.0),
            PLAYER_RADIUS,
            &scene.swing_doors[0].aabb
        ));
        assert!(!player_overlaps_door_xy(
            Vec3::new(0.0, 140.0, 0.0),
            PLAYER_RADIUS,
            &scene.swing_doors[0].aabb
        ));
    }
}
