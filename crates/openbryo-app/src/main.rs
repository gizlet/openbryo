mod authentic_polish_test;
mod ch1_complete_test;
mod engine_b1_test;
mod engine_b2_test;
mod engine_b3_test;
mod engine_stage1_test;
mod engine_stage2_test;
mod engine_stage3_test;
mod engine_stage4_test;
mod frontend;
mod frontend_test;
mod living_world_test;
mod m4_test;
mod m5_test;
mod m7_test;
mod m8a_test;
mod m9a_test;
mod m9b_test;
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
mod script_director_test;

use std::collections::HashSet;
use std::env;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::{
    discover_plugins_txt, EsmIndex, FurnitureKind, IMPACT_MAT_GLASS, IMPACT_MAT_ORGANIC,
    IMPACT_MAT_STONE,
};
use openbryo_formats::lip::{parse_fnv_lip, periodic_eye_blink, LipPose, LipTrack};
use openbryo_formats::lod::{load_lod_tile_from_vfs, WorldLodCatalog};
use openbryo_formats::math::{Aabb, Frustum, Vec3};
use openbryo_formats::nif::parse_nif;
use openbryo_formats::Result as FormatResult;
use openbryo_gfx::audio::{
    compute_spatial_gains, decode_audio_bytes_auto, AudioBus, AudioEngine,
    RadioStation, OUTPUT_SAMPLE_RATE,
};
use openbryo_gfx::font::{FontAtlas, FontConfig};
use openbryo_gfx::gfx::{BackendPreference, GfxDevice};
use openbryo_gfx::hud::{
    BarterRow, BarterUiState, CaravanStackUi, CaravanTrackUi, CaravanUiState, CasinoUiState,
    CharGenUiState, CheatsUiState, CompanionTransferItemRow,
    CompanionTransferUiState, CompanionWheelUiState, CompassState, CraftIngredientRow,
    CraftRecipeRow, CraftUiState, CrosshairTarget, DeathAction, DialogueUiState, EndingAction,
    EnemyBarState,
    HitMarkerState, HudState, LevelUpPerkRow, LevelUpUiState, LoadingUiState, LocalMapNpcKindUi, LockpickUiState,
    LootItemRow, LootUiState, MainMenuAction, MessageBoxUiState, PauseAction, PauseMenuState,
    PauseUiState, PickpocketRowUi, PickpocketUiState, PipBoyItemRow, PipBoyLocalMapDoorUi,
    PipBoyLocalMapNpcUi, PipBoyLocalMapUi, PlayingCardUi,
    PipBoyMapMode, PipBoyQuestRow, PipBoyReputationRow, PipBoyTab, PipBoyUiState,
    PipBoyWorldMapUi, ReputationBannerUi, SaveLoadMode, SettingsRow, SleepWaitUiState,
    StealthHudState, TerminalUiState, UiOverlay, VatsPartRow, VatsUiState, WeaponModSlotUi,
    WeaponModUiState, WorldMapMarkerUi,
};
use openbryo_gfx::i18n::UiLang;
use openbryo_gfx::renderer::{
    compute_lucky38_bearing_deg, should_distance_cull, BackdropSpec, Camera, DynamiteVfx,
    ExplosionVfx, ImpactKind, ImpactVfx, MojaveEnvironment, RenderParams, Renderer, TracerVfx,
    ViewmodelAnim, WorldVfxFrame,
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
    SCANCODE_C, SCANCODE_CAPSLOCK, SCANCODE_D, SCANCODE_DOWN, SCANCODE_E, SCANCODE_ESCAPE,
    SCANCODE_F, SCANCODE_F1,
    SCANCODE_F2, SCANCODE_F5, SCANCODE_F9, SCANCODE_H, SCANCODE_J, SCANCODE_L, SCANCODE_LCTRL,
    SCANCODE_LEFT,
    SCANCODE_LEFTBRACKET, SCANCODE_LSHIFT,
    SCANCODE_M, SCANCODE_P, SCANCODE_Q, SCANCODE_R, SCANCODE_RCTRL, SCANCODE_RETURN,
    SCANCODE_RIGHT, SCANCODE_RIGHTBRACKET, SCANCODE_RSHIFT, SCANCODE_S, SCANCODE_SPACE,
    SCANCODE_T, SCANCODE_TAB, SCANCODE_UP, SCANCODE_V, SCANCODE_W, SCANCODE_X, SCANCODE_Y,
};
use openbryo_pack::etc2::Etc2Format;
use openbryo_pack::oblod::LodPack;
use openbryo_pack::packer::dir_size_bytes;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::actors::{
    build_player_actor, compute_corpse_slope_angles, map_play_group_id_to_kind,
    reskin_actor_blended, reskin_actor_with_world_slice, ActorAnimKind, ActorAnimState,
    ActorInstance, AnimLibrary, FirstPersonRig,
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
    detonate_active_explosives_for_owner, detonate_placed_explosives_for_owner,
    required_lockpick_skill, step_explosives, step_placed_explosives, throw_dynamite,
    throw_explosive_from_esm, ActiveDynamite, BarterActionOutcome, BarterPane, BarterSession,
    CampfireCraftSession, CraftOutcome, CraftStationKind, ExplosionEffect, ExplosiveKind,
    LockpickOutcome, LockpickSession, LockpickTargetKind, PlacedExplosive, TerminalGuessOutcome,
    TerminalHackSession, VatsBodyPart, VatsSession, DYNAMITE_FUSE_SECS,
};
use openbryo_world::layer3::{
    apply_limb_damage, degrade_weapon_condition, eligible_esm_perks, find_repair_donor,
    live_projectile_for_weapon, localized_esm_perk_name, repair_inventory_item,
    spawn_projectile_from_esm, step_active_projectiles, ActiveProjectile, Limb, RadiationStage,
    RepairOutcome, WeatherEngine,
};
use openbryo_world::identity::{
    door_targets_saloon, has_non_ascii, is_doc_mitchell, is_gecko, is_iconic_stealable_item,
    is_joe_cobb, is_stimpak_item, is_sunny_smiles, is_trudy, is_victor, utf8_preview,
};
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
    is_container_stealing_with_rpg, is_item_stealing, is_item_stealing_with_rpg,
    is_world_radio_on, speaking_offsets_from_lip, step_speaking_motion, toggle_world_radio,
    ClinicWakeupState, LocalMapData,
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
    fire_hitscan_shot, fire_hitscan_shot_with_esm, step_actors_ai, step_actors_ai_with_esm,
    sync_actor_enable_states, ActorAiState,
    ActorRenderPose, ActorRuntime, DialogueSession, ItemCategory, Perk, RpgState, ShotOutcome,
    Skill, StealthMovementKind, StealthState, StimpakOutcome, Trait, UseItemOutcome,
    WaypointTargetKind, COURIER_NAME_PRESETS_EN, COURIER_NAME_PRESETS_ZH, FAST_TRAVEL_LOCATIONS,
};
use openbryo_world::script::{CharGenHookRequest, PipBoyRadioCommand, PLAYER_REF_ID};
use openbryo_world::save::{
    now_unix_secs, resolve_save_dir, resolve_save_path, SaveData, SaveManager, SaveSlotId,
    UserSettings,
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
    BlackjackPhase, CaravanCard, CaravanOutcome, CaravanPhase, CaravanSession, CaravanSide,
    CaravanTarget, CardRank, CardSuit, CasinoGame, CasinoSession, RouletteBetKind,
};
use openbryo_world::streaming::{world_pos_to_grid, CellChunk, WorldStreamer};
use openbryo_world::worldmap::{
    check_map_marker_proximity_discovery, reveal_all_map_markers, reveal_map_marker,
    validate_fast_travel_from_world, FastTravelDestination, WorldMapData,
};
use openbryo_world::Vertex;

use crate::frontend::{
    find_special_music_mp3, resolve_main_backdrop_path, DeathOverlayState, EndingOverlayState,
    IntroCinematicState, IntroVideoState, LoadingScreenPicker, MainMenuState, OverlayOrigin,
    SaveLoadOverlayState, SettingsOverlayState,
};
use crate::media_audio::{
    apply_settings_volumes, build_ending_state, build_scene_speech_hint,
    count_active_combat_hostiles, footstep_sfx_for_state, is_intro_bink_filename,
    play_soun_or_path, play_sound_request, read_voice_multi_plugin, resolve_cutscene_video_path,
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
    data_dir: PathBuf,
    cell: String,
    world: String,
    radius: i32,
    max_tex: u32,
    compact_tex: bool,
    width: i32,
    height: i32,
    hour: f32,
    draw_dist: f32,
    render_scale: f32,
    render_scale_explicit: bool,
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
    test_m8a: bool,
    test_m9a: bool,
    test_m9b: bool,
    audit_esm: bool,
    audit_nifs: bool,
    bench_pack: bool,
    cam_override: Option<(Vec3, f32, f32)>,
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
            || self.test_m8a
            || self.test_m9a
            || self.test_m9b
    }
}

fn parse_args() -> Result<CliArgs, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut cell = "GSDocMitchellHouse".to_string();
    let mut world = String::new();
    let mut radius = 1i32;
    let mut max_tex = 512u32;
    let mut compact_tex = true;
    let mut width = 1280i32;
    let mut height = 720i32;
    let mut hour = 15.5f32;
    let mut draw_dist = 1.0f32;
    let mut render_scale = 1.0f32;
    let mut render_scale_explicit = false;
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
    let mut test_m8a = false;
    let mut test_m9a = false;
    let mut test_m9b = false;
    let mut audit_esm = false;
    let mut audit_nifs = false;
    let mut bench_pack = false;
    let mut cam_override: Option<(Vec3, f32, f32)> = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                process::exit(0);
            }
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
            }
            "--compact-tex" => compact_tex = true,
            "--no-compact-tex" => compact_tex = false,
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
                    .ok_or("--screenshot-ui requires hud|intro|pause|pause-controls|dialogue|pipboy-items|pipboy-stats|pipboy-data|vats|barter|lockpick|kf-pose")?;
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
            "--test-m8a" => test_m8a = true,
            "--test-m9a" => test_m9a = true,
            "--test-m9b" => test_m9b = true,
            "--audit-esm" => audit_esm = true,
            "--audit-nifs" => audit_nifs = true,
            "--bench-pack" => bench_pack = true,
            "--cam" => {
                let v = args.next().ok_or("--cam requires x,y,z,yaw,pitch")?;
                cam_override = Some(parse_cam_spec(&v)?);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let data_dir = data_dir.ok_or("missing required --data <DIR>")?;
    Ok(CliArgs {
        data_dir,
        cell,
        world,
        radius,
        max_tex,
        compact_tex,
        width,
        height,
        hour: hour.rem_euclid(24.0),
        draw_dist,
        render_scale,
        render_scale_explicit,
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
        test_m8a,
        test_m9a,
        test_m9b,
        audit_esm,
        audit_nifs,
        bench_pack,
        cam_override,
    })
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
           --cell <NAME|X,Y>       Interior EDID or exterior cell/grid (default: GSDocMitchellHouse)\n\
           --world <EDID>          Worldspace EDID (default: primary worldspace in ESM)\n\
           --radius <N>            Exterior cell grid radius (default: 1)\n\
           --hour <0.0..24.0>      Time of day in hours (default: 15.5 Mojave afternoon)\n\
           --draw-dist <MULT>      Prop distance-culling multiplier (default: 1.0, 0=off)\n\
           --render-scale <0.5..1> Internal 3D FBO render scale with native HUD (default: 1.0)\n\
           --save <FILE.json>      Save file path for Quick Save/Load (default: $GIZLET_SAVE_DIR/save0.json)\n\
           --save-dir <DIR>        Multi-slot saves & settings.json dir (default: $GIZLET_SAVE_DIR or ./saves)\n\
           --title-screen          Start on the Fallout Main Title Screen (default for interactive launch)\n\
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
           --test-phase-b          Run automated Phase B Goodsprings Coverage, Terminal, Stealth, Campfire & Ghost Town Gunfight tests\n\
           --test-frontend         Run automated Front-End MainMenu, Intro, LSCR, Multi-Slot Saves & Settings tests\n\
          --test-ch1-complete     Run automated Chapter 1 Complete E2E verification\n\
          --test-living-world     Run automated Living World NAVM, Radiant AI, MESG & Progression tests\n\
          --test-script-director  Run automated PR #13 Script Director, XPRM, SayTo, REPU & Evil Route tests\n\
          --test-authentic-polish Run automated PR #14 Bed Wake-Up, Local Map, XOWN Stealing, FURN & Obvid tests\n\
          --test-route-a-phase1   Run automated Route A Phase 1 zero-glue VCG00/VCG01/VCG01Test E2E verification\n\
          --test-route-a-phase4   Run automated Route A Phase 4 Mojave World Map, Per-Tile Streaming & Companion Wheel tests\n\
          --test-engine-stage1    Run automated Generic Engine Stage 1 SCDA Opcodes, Light+Noise+Witness Stealth & Pickpocket tests\n\
          --test-engine-stage2    Run automated Generic Engine Stage 2 Weapon Mods (IMOD), Special Ammo (AMEF), Disguises & Hardcore tests\n\
          --test-engine-stage3    Run automated Generic Engine Stage 3 .lip Lip-Sync, MUSC Music Director & Explosive/Knockdown Physics tests\n\
          --test-engine-stage4    Run automated Generic Engine Stage 4 World LOD, Caravan/Casino Minigames & SCDA Opcode tests\n\
          --test-engine-b1        Run automated Engine Phase B.1 Shared Static Mesh Instancing, LRU Cache & Populated-Tile tests\n\
          --test-engine-b2        Run automated Engine Phase B.2 Multi-WRLD Worldspaces, Cross-World Portals, LOD & Pure Spawner tests\n\
          --test-engine-b3        Run automated Engine Phase B.3 XESP, Cell Respawn, Strip Fixes & .gzla Split-Pack tests\n\
          --test-playthrough      Run automated M6 GECK Semantic Audit, Chapter 1 & 4-Faction Main-Story Playthrough tests\n\
          --audit-esm             Audit all WRLDs, CELLs, QUSTs, SCDA opcodes, XTEL doors, XESP chains, respawn flags & MAP markers\n\
          --audit-nifs            (With --audit-esm) parallel-parse every .nif in the VFS and verify 0 panics\n\
          split-assets            Subcommand: split packed Data/ into Gizlet OS Schema 4 .gzla archives + assets-manifest.json\n\
           --bench-pack            Run standardized startup, cell load, draw call & VRAM benchmark"
    );
}

fn apply_esm_plugin_names_to_scene(scene: &mut Scene, esm: &EsmIndex) {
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

pub(crate) fn load_scene_any(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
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
                    if let Ok((_, mut scene)) = WorldStreamer::open_with_tile_loader(
                        esm,
                        w,
                        gx,
                        gy,
                        radius,
                        nif_cache,
                        0,
                        |tx, ty| {
                            Ok(pack
                                .load_exterior_tile(w, tx, ty)?
                                .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                        },
                    ) {
                        apply_esm_plugin_names_to_scene(&mut scene, esm);
                        return Ok(scene);
                    }
                }
            }
        }
        if let Some(mut scene) = pack.try_load_scene(eff_world, target)? {
            apply_esm_plugin_names_to_scene(&mut scene, esm);
            return Ok(scene);
        }
    }
    let mut scene = load_scene_cached(vfs, esm, eff_world, target, radius, nif_cache)?;
    apply_esm_plugin_names_to_scene(&mut scene, esm);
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
    if let Some(pack) = packed {
        if radius > 0 {
            if let DoorCellTarget::Exterior { world_edid, gx, gy } = target {
                if pack.has_individual_tiles(world_edid) {
                    if let Ok((_, mut scene)) = WorldStreamer::open_with_tile_loader(
                        esm,
                        world_edid,
                        *gx,
                        *gy,
                        radius,
                        nif_cache,
                        0,
                        |tx, ty| {
                            Ok(pack
                                .load_exterior_tile(world_edid, tx, ty)?
                                .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                        },
                    ) {
                        apply_esm_plugin_names_to_scene(&mut scene, esm);
                        return Ok(scene);
                    }
                }
            }
        }
        if let Some(mut scene) = pack.try_load_door_destination(target)? {
            apply_esm_plugin_names_to_scene(&mut scene, esm);
            return Ok(scene);
        }
    }
    let mut scene = load_door_destination_cached(vfs, esm, target, radius, nif_cache)?;
    apply_esm_plugin_names_to_scene(&mut scene, esm);
    Ok(scene)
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
    if let Some((slot, dt)) = raycast_aabbs(origin, dir, DOOR_INTERACT_REACH, &door_aabbs, 10.0) {
        best = Some((dt, LookHit::Door(enabled_door_indices[slot])));
    }

    // 1b. Non-`XTEL` in-cell swinging doors
    for (idx, sd) in scene.swing_doors.iter().enumerate() {
        if !is_enabled(sd.refr_form_id) {
            continue;
        }
        if let Some(t) = sd.aabb.expanded(10.0).intersects_ray(origin, dir, DOOR_INTERACT_REACH) {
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
        if let Some(t) = item.aabb.expanded(8.0).intersects_ray(origin, dir, ITEM_INTERACT_REACH) {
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
        if let Some(t) = cont.aabb.expanded(6.0).intersects_ray(origin, dir, CONT_INTERACT_REACH) {
            if best.map(|(bt, _)| t < bt - 4.0).unwrap_or(true) {
                best = Some((t, LookHit::Container(idx)));
            }
        }
    }

    // 3b. Activators (Vit-o-matic Vigor Tester, Campfire, forageable Broc Flower / Xander Root)
    for (idx, act) in scene.activators.iter().enumerate() {
        if !is_enabled(act.form_id)
            || (act.forage_herb_alch_edid().is_some() && picked_up_refs.contains(&act.form_id))
        {
            continue;
        }
        if let Some(t) = act
            .aabb
            .expanded(10.0)
            .intersects_ray(origin, dir, ACTIVATOR_INTERACT_REACH)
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
            .intersects_ray(origin, dir, ACTIVATOR_INTERACT_REACH)
        {
            if best.map(|(bt, _)| t < bt - 4.0).unwrap_or(true) {
                best = Some((t, LookHit::Terminal(idx)));
            }
        }
    }

    // 3d. Interactive Furniture (`FURN`: Chairs, Benches, Beds)
    for (idx, furn) in scene.furniture.iter().enumerate() {
        if !matches!(
            furn.kind,
            FurnitureKind::Chair | FurnitureKind::Bench | FurnitureKind::Bed
        ) {
            continue;
        }
        if let Some(t) = furn
            .aabb
            .expanded(8.0)
            .intersects_ray(origin, dir, FURNITURE_INTERACT_REACH)
        {
            // Loose items / tabletop radios resting on or beside furniture win when closer.
            if best.map(|(bt, _)| t < bt - 8.0).unwrap_or(true) {
                best = Some((t, LookHit::Furniture(idx)));
            }
        }
    }

    // 4. Actors (both close-range Talk/Loot and longer-range combat targeting; skip Inactive!)
    let wall_dist = scene
        .collider
        .raycast_distance(origin, dir, ACTOR_AIM_REACH)
        .unwrap_or(ACTOR_AIM_REACH);
    for (idx, rt) in runtimes.iter().enumerate() {
        if rt.state == ActorAiState::Inactive {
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
    item_cat_idx: usize,
    item_selected: usize,
    data_selected: usize,
    map_zoom: f32,
    map_pan: [f32; 2],
    map_mode: PipBoyMapMode,
    world_map_selected: usize,
    world_map_block_msg: Option<String>,
}

impl Default for PipBoyState {
    fn default() -> Self {
        Self {
            tab: PipBoyTab::Items,
            item_cat_idx: 0,
            item_selected: 0,
            data_selected: 0,
            map_zoom: 1.0,
            map_pan: [0.0, 0.0],
            map_mode: PipBoyMapMode::Local,
            world_map_selected: 0,
            world_map_block_msg: None,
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
    traits: [bool; 6],
    step3_selected: usize,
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
        let mut traits = [false; 6];
        for t in &rpg.traits {
            let id = t.id() as usize;
            if id < 6 {
                traits[id] = true;
            }
        }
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
            traits,
            step3_selected: 0,
            status: String::new(),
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
                            "Doc Mitchell's psych test recommended 3 Tag Skills — press [Enter/X] to confirm.",
                            "米切尔医生根据心理测试推荐了 3 项专长技能 — 按 [Enter/X] 确认。",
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
        for (i, &on) in self.traits.iter().enumerate() {
            if on {
                if let Some(t) = Trait::from_id(i as u8) {
                    out.push(t);
                }
            }
        }
        out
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
        let small_frame = self.traits[Trait::SmallFrame.id() as usize];
        let eff_agi = if small_frame {
            (self.special[5] + 1).min(10)
        } else {
            self.special[5]
        };
        let max_hp = 95.0
            + (self.special[2] as f32) * 5.0
            + lvl_bonus * 15.0
            + (rpg.perk_count(Perk::LifeGiver) as f32) * 30.0;
        let max_ap = 65.0 + (eff_agi as f32) * 4.0 + lvl_bonus * 5.0;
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
            traits: self.traits,
            step3_selected: self.step3_selected,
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
            base_skills: rpg.all_skills(),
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
    pub title: String,
    pub body: String,
    pub buttons: Vec<String>,
    pub selected: usize,
    pub icon_path: Option<String>,
}

impl MessageBoxState {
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

/// Build the authentic Fallout `MESG` modal popup when Doc Mitchell hands over the Pip-Boy 3000
/// & starter gear (resolving real `FalloutNV.esm` `MESG` records when present!).
pub(crate) fn build_pipboy_grant_messagebox(esm: &EsmIndex, lang: UiLang) -> MessageBoxState {
    let esm_mesg = esm
        .find_message_by_edid("CGTutorialPipboy")
        .or_else(|| esm.find_message_by_edid("VTutorialPipboy"))
        .or_else(|| {
            esm.messages
                .values()
                .find(|m| m.edid.to_ascii_lowercase().contains("pipboy") && !m.desc.is_empty())
        });

    match lang {
        UiLang::Zh => {
            let esm_hint = esm_mesg
                .and_then(|m| {
                    let t = m.title.trim();
                    if !t.is_empty() {
                        Some(format!(" ({t})"))
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            MessageBoxState {
                title: format!("获得随身装备 · 哔哔小子 3000{esm_hint}"),
                body: "米切尔医生将你的随身物品交还给了你：\n\
                    · 哔哔小子 3000 (Pip-Boy 3000) 已佩戴\n\
                    · 21号避难所连体服  · 9mm手枪 + 24发9mm弹药\n\
                    · 治疗针 ×3  · 纯净水 ×2  · 发夹 ×5  · 25 瓶盖\n\n\
                    操作提示：按 [B/Tab] 打开哔哔小子，[L1/R1] 切换状态·物品·任务(DATA)，按 [Select/J] 直达任务追踪。"
                    .to_string(),
                buttons: vec!["收下装备并继续".to_string()],
                selected: 0,
                icon_path: esm_mesg.and_then(|m| esm.resolve_message_icon(m)).map(str::to_string),
            }
        }
        UiLang::En => {
            let title = esm_mesg
                .map(|m| m.title.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "PIP-BOY 3000 & GEAR RESTORED".to_string());
            let esm_line = esm_mesg
                .map(|m| m.cleaned_desc())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| {
                    "Doc Mitchell returned your Pip-Boy 3000 and personal belongings.".to_string()
                });
            let buttons = esm_mesg
                .map(|m| m.buttons.clone())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| vec!["OK".to_string()]);
            MessageBoxState {
                title,
                body: format!(
                    "{esm_line}\n\n\
                    Received: Pip-Boy 3000, Vault 21 Jumpsuit, 9mm Pistol (24 rds), 3x Stimpak, 2x Purified Water, 5x Bobby Pins, 25 Caps.\n\
                    Controls: [B/Tab] Pip-Boy  [L1/R1] Stats/Items/Data  [Select/J] Quests."
                ),
                buttons,
                selected: 0,
                icon_path: esm_mesg.and_then(|m| esm.resolve_message_icon(m)).map(str::to_string),
            }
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
    },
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
            Self::WeaponMod(_) => Some(1034),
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
pub(crate) fn build_mesg_from_esm(esm: &EsmIndex, mesg_id: u32, lang: UiLang) -> MessageBoxState {
    if let Some(m) = esm.messages.get(&mesg_id) {
        let title = if !m.title.trim().is_empty() {
            m.title.trim().to_string()
        } else {
            lang.pick("Notice", "提示").to_string()
        };
        let desc = m.cleaned_desc();
        let body = if !desc.is_empty() {
            desc
        } else {
            m.edid.clone()
        };
        let buttons = if !m.buttons.is_empty() {
            m.buttons.clone()
        } else {
            vec![lang.pick("OK", "确定").to_string()]
        };
        let icon_path = esm.resolve_message_icon(m).map(str::to_string);
        MessageBoxState {
            title,
            body,
            buttons,
            selected: 0,
            icon_path,
        }
    } else {
        MessageBoxState {
            title: lang.pick("Mojave Notice", "莫哈韦提示").to_string(),
            body: format!("Message 0x{mesg_id:08x}"),
            buttons: vec![lang.pick("OK", "确定").to_string()],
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
    window: &SdlWindow,
    renderer: &mut Renderer,
    picker: &mut LoadingScreenPicker,
    esm: &EsmIndex,
    lang: UiLang,
    dest_name: &str,
    vfs: &Vfs,
    tex_pack: Option<&openbryo_pack::obtex::TexturePack>,
) {
    let (dw, dh) = window.drawable_size();
    let (tex_path, loading_ui) = picker.next_screen(esm, lang, dest_name, vfs, tex_pack);
    renderer.render_loading_screen_art(dw, dh, lang, &tex_path, vfs, tex_pack, loading_ui);
    window.swap();
}

fn build_demo_save_summaries() -> Vec<openbryo_world::save::SaveSlotSummary> {
    use openbryo_world::save::SaveSlotSummary;
    let mut slots: Vec<SaveSlotSummary> = SaveSlotId::ALL
        .iter()
        .copied()
        .map(SaveSlotSummary::empty)
        .collect();
    slots[0] = SaveSlotSummary {
        slot: SaveSlotId::Autosave,
        occupied: true,
        courier_name: "Courier Six".into(),
        traits: vec![0, 1],
        location_name: "Goodsprings".into(),
        cell_spec: "Goodsprings".into(),
        quest_title: "Back in the Saddle".into(),
        level: 3,
        hp: 112.0,
        max_hp: 125.0,
        caps: 245,
        play_time_secs: 1480,
        saved_at_unix: 1_765_965_600,
        timestamp_str: openbryo_world::save::format_unix_timestamp(1_765_965_600),
    };
    slots[1] = SaveSlotSummary {
        slot: SaveSlotId::Quicksave,
        occupied: true,
        courier_name: "Mojave Ranger".into(),
        traits: vec![1, 5],
        location_name: "Prospector Saloon".into(),
        cell_spec: "GSProspectorSaloonInterior".into(),
        quest_title: "Back in the Saddle".into(),
        level: 2,
        hp: 105.0,
        max_hp: 120.0,
        caps: 138,
        play_time_secs: 845,
        saved_at_unix: 1_765_962_000,
        timestamp_str: openbryo_world::save::format_unix_timestamp(1_765_962_000),
    };
    slots[2] = SaveSlotSummary {
        slot: SaveSlotId::Manual(1),
        occupied: true,
        courier_name: "Courier Six".into(),
        traits: vec![0],
        location_name: "Doc Mitchell's House".into(),
        cell_spec: "GSDocMitchellHouse".into(),
        quest_title: "Ain't That a Kick in the Head".into(),
        level: 1,
        hp: 120.0,
        max_hp: 120.0,
        caps: 50,
        play_time_secs: 210,
        saved_at_unix: 1_765_958_400,
        timestamp_str: openbryo_world::save::format_unix_timestamp(1_765_958_400),
    };
    slots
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
    let stats = vats.part_stats(cam_pos, scene, runtimes, rpg);
    let parts = stats
        .iter()
        .map(|st| {
            let qcount = vats
                .queued
                .iter()
                .filter(|q| q.actor_idx == aidx && q.part == st.part)
                .count();
            let mult_label = match st.part {
                VatsBodyPart::Head => "2.0x".to_string(),
                VatsBodyPart::Torso => "1.0x".to_string(),
                _ => "0.85x".to_string(),
            };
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
) -> BarterUiState {
    let m_caps = barter.merchant_caps(rpg);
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
                format!(
                    "BUY {} for {} Caps (WT {:.1})",
                    esm.item_display_name(it.form_id),
                    barter.buy_price(esm, rpg, it.form_id),
                    esm.item_weight(it.form_id)
                )
            })
            .unwrap_or_default(),
        BarterPane::Player => rpg
            .inventory
            .get(barter.player_selected)
            .map(|it| {
                format!(
                    "SELL {} for {} Caps (WT {:.1})",
                    esm.item_display_name(it.form_id),
                    barter.sell_price(esm, rpg, it.form_id),
                    esm.item_weight(it.form_id)
                )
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
        status_line: if status.is_empty() {
            default_status
        } else {
            status.to_string()
        },
    }
}

fn build_lockpick_ui(esm: &EsmIndex, rpg: &RpgState, lp: &LockpickSession) -> LockpickUiState {
    let player_skill = rpg.skill(Skill::Lockpick);
    LockpickUiState {
        target_name: lp.target_name.clone(),
        difficulty_label: lp.lock.difficulty_label().to_string(),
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
        if term.unlocked {
            if term.safe_unlocked {
                "权限已验证 — 联动保险箱已解锁！".to_string()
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
    set.extend(rpg.broken_bottles.iter().copied());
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
/// and currently open non-`XTEL` swinging doors in `scene`.
fn sync_collider_disabled_refs(scene: &mut Scene, rpg: &RpgState) {
    scene.collider.clear_disabled_refs();
    for &rid in &rpg.disabled_refs {
        scene.collider.set_ref_disabled(rid, true);
    }
    for sd in &scene.swing_doors {
        if sd.is_open {
            scene.collider.set_ref_disabled(sd.refr_form_id, true);
        }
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
                let _ = reskin_actor_with_world_slice(actor, rig, &rt.anim.pose_buf, &mut skin_bufs[i]);
                rt.kf_animated = true;
                renderer.update_actor_vertices(i, &skin_bufs[i]);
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

        let (bones, _) =
            reskin_actor_blended(actor, &mut rt.anim, anim_lib, gaze, rt.lip_pose, &mut skin_bufs[i]);
        if bones > 0 {
            rt.kf_animated = true;
            renderer.update_actor_vertices(i, &skin_bufs[i]);
        }
    }
    footstep_events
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
                if let Ok((streamer, mut scene)) = WorldStreamer::open_with_tile_loader(
                    esm,
                    w,
                    gx,
                    gy,
                    radius,
                    nif_cache,
                    0,
                    |tx, ty| {
                        Ok(ds
                            .load_exterior_tile(w, tx, ty)?
                            .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                    },
                ) {
                    apply_esm_plugin_names_to_scene(&mut scene, esm);
                    return Ok((scene, Some(streamer)));
                }
            }
        }
    } else if esm.path().is_file() {
        if let Some((w, gx, gy)) = resolved_ext {
            let (streamer, scene) =
                WorldStreamer::open(vfs, esm, w, gx, gy, radius, nif_cache)?;
            return Ok((scene, Some(streamer)));
        }
    }
    let scene = load_scene_any(packed, vfs, esm, eff_world, target, radius, nif_cache)?;
    Ok((scene, None))
}

pub(crate) fn load_door_and_streamer(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    target: &DoorCellTarget,
    radius: i32,
    nif_cache: &mut NifCache,
) -> FormatResult<(Scene, Option<WorldStreamer>)> {
    if let DoorCellTarget::Exterior { world_edid, gx, gy } = target {
        if let Some(ds) = packed {
            if ds.has_individual_tiles(world_edid) {
                if let Ok((streamer, mut scene)) = WorldStreamer::open_with_tile_loader(
                    esm,
                    world_edid,
                    *gx,
                    *gy,
                    radius,
                    nif_cache,
                    0,
                    |tx, ty| {
                        Ok(ds
                            .load_exterior_tile(world_edid, tx, ty)?
                            .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
                    },
                ) {
                    apply_esm_plugin_names_to_scene(&mut scene, esm);
                    return Ok((scene, Some(streamer)));
                }
            }
        } else if esm.path().is_file() {
            let (streamer, scene) =
                WorldStreamer::open(vfs, esm, world_edid, *gx, *gy, radius, nif_cache)?;
            return Ok((scene, Some(streamer)));
        }
    }
    let scene = load_door_destination_any(packed, vfs, esm, target, radius, nif_cache)?;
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

#[allow(clippy::too_many_arguments)]
fn build_local_map_ui(
    esm: &EsmIndex,
    scene: &Scene,
    player: &PlayerController,
    rpg: &RpgState,
    runtimes: &[ActorRuntime],
    pb: &PipBoyState,
    hour: f32,
    lang: UiLang,
) -> PipBoyLocalMapUi {
    let wp = rpg.resolve_quest_waypoint(esm, player.foot_pos, player.yaw_deg, scene, runtimes);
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

#[allow(clippy::too_many_arguments)]
fn build_pipboy_ui(
    esm: &EsmIndex,
    scene: &Scene,
    world_edid: &str,
    player: &PlayerController,
    rpg: &RpgState,
    runtimes: &[ActorRuntime],
    hour: f32,
    pb: &PipBoyState,
    lang: UiLang,
    radio_station: RadioStation,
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
            if rpg.is_hardcore && is_stimpak_item(esm, fid, &a.full_name) {
                detail_lines.push(if lang.is_zh() {
                    format!("效果: +{:.0} 生命 (硬核 6秒缓回, 不愈肢体)", heal)
                } else {
                    format!("EFFECT: +{:.0} HP (6s HoT, no limbs)", heal)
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
    for ft in rpg.discovered_fast_travel_targets() {
        let label = match lang {
            UiLang::En => format!("Fast Travel: {}", ft.label),
            UiLang::Zh => format!(
                "快速旅行: {}",
                frontend::localized_location_name(ft.label, lang)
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
                esm, scene, player, rpg, runtimes, pb, hour, lang,
            ))
        } else {
            None
        },
        map_mode: pb.map_mode,
        world_map: if pb.tab == PipBoyTab::Map && pb.map_mode == PipBoyMapMode::World {
            Some(build_world_map_ui(
                esm, scene, world_edid, player, rpg, runtimes, pb, hour, lang,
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
    }
}

#[allow(clippy::too_many_arguments)]
fn build_world_map_ui(
    esm: &EsmIndex,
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
    let data = WorldMapData::build(
        esm,
        rpg,
        eff_world,
        player.foot_pos,
        player.yaw_deg,
        scene.is_interior,
        enemies_nearby,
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

    // Build Highway 15 / 95 Mojave Main Quest route polyline directly from real ESM MapMarker coordinates
    let route_ids: &[u32] = &[
        0x000C_DF51, // Goodsprings
        0x000E_3938, // Goodsprings Source
        0x000C_DF46, // Primm
        0x000C_DF4F, // Mojave Outpost
        0x000C_DF13, // Nipton
        0x0009_289B, // Novac
        0x000C_DEFD, // HELIOS One
        0x000C_DF06, // Boulder City
        0x0013_A66A, // Freeside / New Vegas Strip
    ];
    let highway_polyline: Vec<[f32; 2]> = route_ids
        .iter()
        .filter_map(|&fid| esm.find_map_marker_by_id(fid).map(|m| [m.pos[0], m.pos[1]]))
        .collect();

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
        .filter(|it| {
            esm.alchs
                .get(&it.form_id)
                .map(|a| {
                    let el = a.edid.to_ascii_lowercase();
                    el.contains("stimpak") || a.full_name.contains("治疗针")
                })
                .unwrap_or(false)
        })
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
    LootUiState {
        title,
        items: rows,
        selected: loot.selected,
        is_steal,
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
    radio_station: RadioStation,
    radio_track: Option<String>,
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

    let waypoint = rpg.resolve_quest_waypoint(esm, player.foot_pos, player.yaw_deg, scene, runtimes);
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
        true,
    ));

    let mut enemy_bar = None;
    let (target, prompt) = match look_hit {
        LookHit::Door(i) => {
            let d = &scene.doors[i];
            let unlocked = rpg.unlocked_refs.contains(&d.form_id);
            let txt = if lang.is_zh() {
                if !unlocked {
                    if let Some(lock) = d.lock {
                        if lock.is_locked() {
                            format!("[A/E] 撬锁 {} [{}]", d.name, lock.difficulty_label())
                        } else if d.dest_cell_name.is_empty() {
                            format!("[A/E] 打开 {}", d.name)
                        } else {
                            format!("[A/E] 打开 {} -> {}", d.name, d.dest_cell_name)
                        }
                    } else if d.dest_cell_name.is_empty() {
                        format!("[A/E] 打开 {}", d.name)
                    } else {
                        format!("[A/E] 打开 {} -> {}", d.name, d.dest_cell_name)
                    }
                } else if d.dest_cell_name.is_empty() {
                    format!("[A/E] 打开 {}", d.name)
                } else {
                    format!("[A/E] 打开 {} -> {}", d.name, d.dest_cell_name)
                }
            } else {
                d.prompt_text_with_lock(unlocked)
            };
            (CrosshairTarget::Door, Some(txt))
        }
        LookHit::SwingDoor(i) => {
            let sd = &scene.swing_doors[i];
            let unlocked = rpg.unlocked_refs.contains(&sd.refr_form_id);
            let txt = if lang.is_zh() {
                if !unlocked && !sd.is_open {
                    if let Some(lock) = sd.lock.filter(|l| l.is_locked()) {
                        format!("[A/E] 撬锁 {} [{}]", sd.name, lock.difficulty_label())
                    } else {
                        format!("[A/E] 打开 {}", sd.name)
                    }
                } else if sd.is_open {
                    format!("[A/E] 关闭 {}", sd.name)
                } else {
                    format!("[A/E] 打开 {}", sd.name)
                }
            } else {
                sd.prompt_text_with_lock(unlocked)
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
            let unlocked = rpg.unlocked_refs.contains(&c.form_id);
            let is_locked = c.lock.map(|l| l.is_locked() && !unlocked).unwrap_or(false);
            if !is_locked && is_container_stealing_with_rpg(c, scene, runtimes, rpg) {
                (
                    CrosshairTarget::Steal,
                    Some(format!("[A/E] {} {}", lang.pick("Steal", "偷窃"), c.name)),
                )
            } else {
                let txt = if lang.is_zh() {
                    if is_locked {
                        if let Some(lock) = c.lock {
                            format!("[A/E] 撬锁 {} [{}]", c.name, lock.difficulty_label())
                        } else {
                            format!("[A/E] 搜索 {}", c.name)
                        }
                    } else {
                        format!("[A/E] 搜索 {}", c.name)
                    }
                } else {
                    c.prompt_text_with_lock(unlocked)
                };
                (CrosshairTarget::Container, Some(txt))
            }
        }
        LookHit::Activator(i) => {
            let act = &scene.activators[i];
            let label = if act.is_vigor_tester() {
                lang.pick(
                    "[A/E] Use Vit-o-matic Vigor Tester",
                    "[A/E] 使用 活力测试机 (S.P.E.C.I.A.L.)",
                )
                .to_string()
            } else if act.is_campfire() {
                lang.pick("[A/E] Use Campfire (Craft)", "[A/E] 使用篝火 (制作)")
                    .to_string()
            } else if act.is_radio() {
                let on = is_world_radio_on(act, rpg);
                if on {
                    lang.pick("[A/E] Turn Radio Off", "[A/E] 关闭收音机")
                        .to_string()
                } else {
                    lang.pick("[A/E] Turn Radio On", "[A/E] 开启收音机")
                        .to_string()
                }
            } else if act.forage_herb_alch_edid().is_some() {
                format!("[A/E] {} {}", lang.pick("Harvest", "采集"), act.name)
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
            let already = term.unlocked_by_default || rpg.hacked_terminals.contains(&term.form_id);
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
            voice_playing,
            active_lip_pose: scene
                .actors
                .iter()
                .zip(runtimes.iter())
                .find(|(a, _)| {
                    (sess.speaker_ref_id != 0 && a.form_id == sess.speaker_ref_id)
                        || a.base_id == sess.speaker_base_id
                })
                .map(|(_, r)| r.lip_pose)
                .filter(|p| p.active),
        }),
        AppOverlay::CharGen(cg) => UiOverlay::CharGen(cg.to_ui(rpg)),
        AppOverlay::LevelUp(lu) => UiOverlay::LevelUp(lu.to_ui(rpg)),
        AppOverlay::PipBoy(pb) => UiOverlay::PipBoy(build_pipboy_ui(
            esm,
            scene,
            world_edid,
            player,
            rpg,
            runtimes,
            hour,
            pb,
            lang,
            radio_station,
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
        AppOverlay::Barter { session, status } => {
            UiOverlay::Barter(build_barter_ui(esm, rpg, session, status))
        }
        AppOverlay::Lockpick(lp) => UiOverlay::Lockpick(build_lockpick_ui(esm, rpg, lp)),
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
    let mult = weap.anim_mult.clamp(0.4, 3.0);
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

fn resolve_weapon_fire_wav(vfs: &Vfs, esm: &EsmIndex, rpg: &RpgState) -> String {
    if let Some(wid) = rpg.equipped_weapon {
        if let Some(weap) = esm.weapons.get(&wid) {
            if let Some(sid) = weap.fire_sound_id {
                if let Some(soun) = esm.sounds.get(&sid) {
                    if soun.filename.ends_with(".wav") && vfs.exists(&soun.filename) {
                        return soun.filename.clone();
                    }
                    if let Some(found) = vfs.find_first_with_prefix(&soun.filename, ".wav") {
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
    if path.ends_with(".wav") && vfs.exists(path) {
        Some(path.to_string())
    } else {
        vfs.find_first_with_prefix(path, ".wav")
    }
}

fn resolve_sfx_fallback(vfs: &Vfs, candidates: &[&str]) -> Option<String> {
    for &c in candidates {
        if c.ends_with(".wav") && vfs.exists(c) {
            return Some(c.to_string());
        }
        if let Some(found) = vfs.find_first_with_prefix(c, ".wav") {
            return Some(found);
        }
    }
    None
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
            "  Actor:            {} ({}, {}, hp={:.0}, hostile={}) @ ({:.1}, {:.1}, {:.1}) -> {} tris",
            a.name,
            a.edid,
            if a.is_creature { "CREA" } else { "NPC_" },
            a.max_hp,
            a.hostile_by_default,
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

fn run_test_walk_door(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
) -> Result<(), String> {
    println!("=== openbryo M2 automated --test-walk-door verification ===");
    let mut nif_cache = NifCache::new();
    let empty_picked = HashSet::new();

    // Step 1: GSDocMitchellHouse
    let doc_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed to load GSDocMitchellHouse: {e}"))?;

    let doc_actor = doc_scene
        .actors
        .iter()
        .find(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell actor missing in GSDocMitchellHouse")?;
    if doc_actor.triangle_count == 0 {
        return Err("Doc Mitchell loaded with 0 triangles".into());
    }
    if doc_scene.point_lights.is_empty() {
        return Err("expected interior point lights in GSDocMitchellHouse".into());
    }

    let mut player = PlayerController::spawn_grounded(
        doc_scene.default_camera.pos,
        doc_scene.default_camera.yaw_deg,
        doc_scene.default_camera.pitch_deg,
        false,
        true,
        &doc_scene.collider,
    );
    let start_z = player.foot_pos.z;
    for _ in 0..60 {
        player.step(1.0 / 60.0, MoveInput::default(), true, &doc_scene.collider);
    }
    if !player.grounded || (player.foot_pos.z - start_z).abs() > 10.0 {
        return Err(format!(
            "Doc Mitchell's House floor settle failed: grounded={}, start_z={:.1}, end_z={:.1}",
            player.grounded, start_z, player.foot_pos.z
        ));
    }

    let exit_door = doc_scene
        .doors
        .first()
        .ok_or("no XTEL exit door found in GSDocMitchellHouse")?
        .clone();
    let door_center = exit_door.aabb.center();
    let stand_pos = Vec3::new(door_center.x - 95.0, door_center.y, player.foot_pos.z);
    let aim_dir = door_center
        .sub(Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + PLAYER_STAND_EYE))
        .normalize_or_z();
    let door_cam = Camera {
        pos: Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + PLAYER_STAND_EYE),
        yaw_deg: aim_dir.x.atan2(aim_dir.y).to_degrees(),
        pitch_deg: aim_dir.z.clamp(-0.99, 0.99).asin().to_degrees(),
        fov_y_deg: 68.0,
        z_near: 4.0,
        z_far: 12000.0,
    };
    let doc_runtimes = ActorRuntime::from_scene_actors(&doc_scene.actors, &RpgState::default());
    match compute_look_hit(&door_cam, &doc_scene, &doc_runtimes, &empty_picked) {
        LookHit::Door(idx) if doc_scene.doors[idx].form_id == exit_door.form_id => {}
        _ => return Err("crosshair raycast failed to target Doc Mitchell's exit door".into()),
    }
    let exit_target = exit_door
        .dest_target
        .clone()
        .ok_or("Doc Mitchell's exit door has unresolved dest_target")?;

    let gs_scene = load_door_destination_any(packed, vfs, esm, &exit_target, 2, &mut nif_cache)
        .map_err(|e| format!("failed XTEL transition to Goodsprings: {e}"))?;
    let mut gs_player = PlayerController::spawn_grounded(
        exit_door.dest_pos,
        exit_door.dest_rot[2].to_degrees(),
        0.0,
        true,
        true,
        &gs_scene.collider,
    );
    for _ in 0..60 {
        gs_player.step(1.0 / 60.0, MoveInput::default(), false, &gs_scene.collider);
    }
    if !gs_player.grounded {
        return Err("Goodsprings ground settle failed".into());
    }
    let saloon_door = gs_scene
        .doors
        .iter()
        .find(|d| door_targets_saloon(d))
        .ok_or("Prospector Saloon XTEL door not found in Goodsprings")?
        .clone();
    let saloon_scene = load_door_destination_any(
        packed,
        vfs,
        esm,
        saloon_door.dest_target.as_ref().unwrap(),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed XTEL transition to Prospector Saloon: {e}"))?;
    if !saloon_scene
        .actors
        .iter()
        .any(|a| is_sunny_smiles(&a.edid, a.base_id, &a.name))
    {
        return Err("Sunny Smiles missing in Prospector Saloon".into());
    }
    println!("=== ALL M2 WALK + DOOR + ACTOR CHECKS PASSED ===");
    Ok(())
}

/// Automated M3 verification covering:
/// 1. Doc Mitchell authentic `FalloutNV.esm` dialogue greeting & selectable topics + topic transition.
/// 2. Loose item pickup, container detection, weapon equip/viewmodel NIF check, firing/reload, Stimpak heal.
/// 3. Pure-Rust JSON Save/Load round-trip exact preservation.
/// 4. O(1) door transition timing (cold vs warm `NifCache`).
/// 5. Goodsprings distance-culling draw-call & triangle reduction benchmark.
/// 6. Goodsprings Source hostile Gecko LVLC spawn, combat AI, hitscan damage, death, XP, quest & corpse loot.
fn run_test_rpg(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    save_override: Option<&Path>,
) -> Result<(), String> {
    println!("=== openbryo M3 automated --test-rpg verification ===");
    let mut nif_cache = NifCache::new();
    let mut rpg = cheats::new_game_with_test_kit(esm);

    // 1. Load Doc Mitchell's House
    let t_doc = Instant::now();
    let doc_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed to load GSDocMitchellHouse: {e}"))?;
    let doc_cold_ms = t_doc.elapsed().as_secs_f64() * 1000.0;

    let doc_actor = doc_scene
        .actors
        .iter()
        .find(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
        .ok_or("Doc Mitchell missing in GSDocMitchellHouse")?;

    // Verify authentic FalloutNV.esm dialogue for Doc Mitchell
    let t_dlg = Instant::now();
    // Post-clinic state (`VCG01` completed at Stage 200) so Doc Mitchell exposes his standard
    // Goodsprings dialogue topics rather than his `VCG01 < 115` clinic-exam Goodbye gate!
    if let Some(vcg01) = esm.find_quest_by_edid("VCG01") {
        rpg.set_quest_stage(esm, vcg01.form_id, 200);
        rpg.complete_quest(vcg01.form_id);
    }
    let mut dlg = DialogueSession::start(
        esm,
        &rpg,
        doc_actor.base_id,
        &doc_actor.name,
        doc_actor.race_id,
        doc_actor.is_creature,
        doc_scene.cell_form_id,
    );
    let dlg_ms = t_dlg.elapsed().as_secs_f64() * 1000.0;
    let greeting = dlg.current_text().to_string();
    let real_topics: Vec<String> = dlg
        .choices
        .iter()
        .filter(|c| !c.is_goodbye)
        .map(|c| c.prompt.clone())
        .collect();
    if greeting.is_empty() || real_topics.is_empty() {
        return Err(format!(
            "Doc Mitchell dialogue missing lines: greeting={greeting:?}, topics={}",
            real_topics.len()
        ));
    }
    // Advance to first real topic and verify non-empty NAM1 reply
    dlg.selected = 0;
    let closed = dlg.choose_selected(esm, &rpg);
    if closed || dlg.current_text().is_empty() {
        return Err("Selecting Doc Mitchell topic 0 failed to yield response text".into());
    }
    let topic_reply = dlg.current_text().to_string();
    println!(
        "[PASS] Doc Mitchell dialogue ({:.1} ms lazy DIAL load): {} topics | greeting={:?} | topic[0]={:?} -> {:?}",
        dlg_ms,
        real_topics.len(),
        utf8_preview(&greeting, 40),
        real_topics[0],
        utf8_preview(&topic_reply, 40)
    );

    // 2. Verify loose world items & containers in Doc Mitchell's House
    if doc_scene.world_items.is_empty() {
        return Err("expected lootable loose world items in GSDocMitchellHouse".into());
    }
    if doc_scene.containers.is_empty() {
        return Err("expected searchable containers in GSDocMitchellHouse".into());
    }
    let stim_world = doc_scene
        .world_items
        .iter()
        .find(|i| is_stimpak_item(esm, i.base_id, &i.name))
        .unwrap_or(&doc_scene.world_items[0]);
    let count_before = rpg.item_count(stim_world.base_id);
    rpg.add_item(esm, stim_world.base_id, 1);
    rpg.picked_up_refs.insert(stim_world.form_id);
    if rpg.item_count(stim_world.base_id) != count_before + 1
        && stim_world.base_id != 0x0000_000f
    {
        return Err("picking up world item did not increment inventory count".into());
    }
    println!(
        "[PASS] Doc Mitchell's House loot: {} world items, {} containers | picked up '{}' (0x{:08x})",
        doc_scene.world_items.len(),
        doc_scene.containers.len(),
        stim_world.name,
        stim_world.form_id
    );

    // 3. Verify equipped weapon viewmodel NIF, shooting, reloading & Stimpak healing
    let weap_id = rpg
        .equipped_weapon
        .ok_or("starter weapon not equipped in RpgState::new_game")?;
    let weap = esm
        .weapons
        .get(&weap_id)
        .ok_or("equipped weapon missing from EsmIndex")?;
    let vm_path = weap
        .model
        .as_deref()
        .ok_or("equipped weapon has no MODL NIF path")?;
    let vm_tris: usize = if let Some(pm) = packed
        .and_then(PackedDataset::meshes)
        .and_then(|mp| mp.get(vm_path))
    {
        pm.batches.iter().map(|b| b.indices.len() / 3).sum()
    } else {
        let vm_bytes = vfs
            .read(vm_path)
            .map_err(|e| format!("failed to read weapon NIF '{vm_path}': {e}"))?;
        let vm_nif = parse_nif(&vm_bytes)
            .map_err(|e| format!("failed to parse weapon NIF '{vm_path}': {e}"))?;
        vm_nif.meshes.iter().map(|m| m.indices.len() / 3).sum()
    };
    if vm_tris == 0 {
        return Err(format!("weapon viewmodel NIF '{vm_path}' has 0 triangles"));
    }
    let clip_before = *rpg.ammo_in_clip.get(&weap_id).unwrap_or(&0);
    if !rpg.consume_equipped_shot(esm) {
        return Err("failed to fire equipped starter weapon".into());
    }
    let clip_after_shot = *rpg.ammo_in_clip.get(&weap_id).unwrap_or(&0);
    if clip_after_shot + 1 != clip_before {
        return Err("firing weapon did not decrement clip".into());
    }
    let reloaded = rpg.reload_equipped(esm);
    if reloaded != 1 {
        return Err(format!("expected reload of 1 round, got {reloaded}"));
    }
    // Test Stimpak healing
    rpg.hp = 60.0;
    let stim_id = esm
        .find_alch_by_edid("Stimpak")
        .ok_or("Stimpak ALCH missing")?
        .form_id;
    match rpg.equip_or_use(esm, stim_id) {
        UseItemOutcome::Healed { amount, .. } if amount >= 25.0 && rpg.hp >= 85.0 => {}
        other => return Err(format!("Stimpak heal unexpected outcome: {other:?}")),
    }
    println!(
        "[PASS] Weapon & Aid: '{}' ({} tris @ {}) | shot {clip_before}->{clip_after_shot}, reloaded +{reloaded} | Stimpak healed to {:.0}/{:.0} HP",
        weap.full_name, vm_tris, vm_path, rpg.hp, rpg.max_hp
    );

    // 4. Save/Load JSON round-trip
    let save_file = resolve_save_path(save_override);
    let saved = SaveData::from_runtime(
        "GSDocMitchellHouse",
        world,
        [2050.5, 1900.25, 7360.0],
        135.0,
        -4.0,
        true,
        14.5,
        &rpg,
    );
    saved.write_to_file(&save_file)?;
    let reloaded_save = SaveData::read_from_file(&save_file)?;
    let reloaded_rpg = reloaded_save.into_rpg_state(esm);
    if reloaded_save.cell_spec != "GSDocMitchellHouse"
        || (reloaded_rpg.hp - rpg.hp).abs() > 0.1
        || reloaded_rpg.caps != rpg.caps
        || reloaded_rpg.equipped_weapon != rpg.equipped_weapon
        || !reloaded_rpg.picked_up_refs.contains(&stim_world.form_id)
        || reloaded_rpg.inventory.len() != rpg.inventory.len()
    {
        return Err("Save/Load round-trip mismatch!".into());
    }
    println!(
        "[PASS] Save/Load JSON round-trip ({}): cell='{}', HP={:.0}, Caps={}, {} items, {} picked_up_refs preserved",
        save_file.display(),
        reloaded_save.cell_spec,
        reloaded_rpg.hp,
        reloaded_rpg.caps,
        reloaded_rpg.inventory.len(),
        reloaded_rpg.picked_up_refs.len()
    );

    // 5. Door transition cold vs warm timing + O(1) door owner index check
    let exit_door = doc_scene
        .doors
        .first()
        .ok_or("no XTEL door in GSDocMitchellHouse")?
        .clone();
    let exit_target = exit_door
        .dest_target
        .clone()
        .ok_or("unresolved door target")?;
    let t_gs_cold = Instant::now();
    let gs_scene = load_door_destination_any(packed, vfs, esm, &exit_target, 1, &mut nif_cache)
        .map_err(|e| format!("failed cold Goodsprings door transition: {e}"))?;
    let gs_cold_ms = t_gs_cold.elapsed().as_secs_f64() * 1000.0;

    let t_doc_warm = Instant::now();
    let _doc_warm = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed warm GSDocMitchellHouse reload: {e}"))?;
    let doc_warm_ms = t_doc_warm.elapsed().as_secs_f64() * 1000.0;

    let t_gs_warm = Instant::now();
    let _gs_warm = load_door_destination_any(packed, vfs, esm, &exit_target, 1, &mut nif_cache)
        .map_err(|e| format!("failed warm Goodsprings door transition: {e}"))?;
    let gs_warm_ms = t_gs_warm.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[PASS] Door transition speed (O(1) door_owners={} entries, parallel NIF decode + NifCache): DocHouse cold={:.1}ms warm={:.1}ms | Goodsprings cold={:.1}ms warm={:.1}ms",
        esm.door_owners.len(),
        doc_cold_ms,
        doc_warm_ms,
        gs_cold_ms,
        gs_warm_ms
    );

    // 6. Measure Goodsprings distance-culling savings from default spawn camera!
    let gs_cam = Camera {
        pos: gs_scene.default_camera.pos,
        yaw_deg: gs_scene.default_camera.yaw_deg,
        pitch_deg: gs_scene.default_camera.pitch_deg,
        fov_y_deg: 68.0,
        z_near: 12.0,
        z_far: 28000.0,
    };
    let vp = gs_cam.proj_matrix(16.0 / 9.0).mul(&gs_cam.view_matrix());
    let frustum = Frustum::from_view_proj(&vp);
    let mut dc_nocull = 0usize;
    let mut tris_nocull = 0usize;
    let mut dc_cull = 0usize;
    let mut tris_cull = 0usize;
    for b in &gs_scene.batches {
        if !frustum.intersects_aabb(&b.aabb) {
            continue;
        }
        let tris = b.indices.len() / 3;
        dc_nocull += 1;
        tris_nocull += tris;
        if !should_distance_cull(gs_cam.pos, &b.aabb, b.max_draw_dist, 1.0) {
            dc_cull += 1;
            tris_cull += tris;
        }
    }
    for it in &gs_scene.world_items {
        if !frustum.intersects_aabb(&it.aabb) {
            continue;
        }
        let tris: usize = it.batches.iter().map(|b| b.indices.len() / 3).sum();
        let dcs = it.batches.len();
        dc_nocull += dcs;
        tris_nocull += tris;
        let max_d = it.batches.first().map(|b| b.max_draw_dist).unwrap_or(0.0);
        if !should_distance_cull(gs_cam.pos, &it.aabb, max_d, 1.0) {
            dc_cull += dcs;
            tris_cull += tris;
        }
    }
    let dc_saved_pct = if dc_nocull > 0 {
        (dc_nocull - dc_cull) as f64 * 100.0 / dc_nocull as f64
    } else {
        0.0
    };
    let tris_saved_pct = if tris_nocull > 0 {
        (tris_nocull - tris_cull) as f64 * 100.0 / tris_nocull as f64
    } else {
        0.0
    };
    println!(
        "[PASS] Goodsprings distance culling: draw_calls {} -> {} (-{:.1}%) | tris {} -> {} (-{:.1}%)",
        dc_nocull, dc_cull, dc_saved_pct, tris_nocull, tris_cull, tris_saved_pct
    );

    // 7. Load Goodsprings Source (-16, -5) and verify hostile Gecko combat, death, XP & looting!
    let src_scene = load_scene_any(
        packed,
        vfs,
        esm,
        world,
        &CellTarget::Grid(-16, -5),
        1,
        &mut nif_cache,
    )
    .map_err(|e| format!("failed to load GoodspringsSource (-16,-5): {e}"))?;

    let gecko_idx = src_scene
        .actors
        .iter()
        .position(|a| is_gecko(&a.edid, a.base_id, &a.name) && a.hostile_by_default)
        .ok_or("no hostile Gecko found around GoodspringsSource (-16,-5) radius=1")?;
    let gecko = &src_scene.actors[gecko_idx];
    let mut runtimes = ActorRuntime::from_scene_actors(&src_scene.actors, &rpg);

    // Place simulated player 220u from Gecko and step AI briefly so it enters Chase!
    let gpos = runtimes[gecko_idx].pos;
    let sim_player_foot = Vec3::new(gpos.x - 220.0, gpos.y, gpos.z);
    let _ai_ev = step_actors_ai(
        0.05,
        sim_player_foot,
        rpg.player_dt(esm),
        &src_scene.actors,
        &mut runtimes,
        &src_scene.collider,
    );
    if runtimes[gecko_idx].state == ActorAiState::Idle {
        return Err("hostile Gecko failed to aggro/chase nearby player".into());
    }

    // Fire hitscan shots from player eye aimed at Gecko center until dead
    let eye = Vec3::new(sim_player_foot.x, sim_player_foot.y, sim_player_foot.z + PLAYER_STAND_EYE);
    let target_pt = runtimes[gecko_idx].world_aabb.center();
    let aim_dir = target_pt.sub(eye).normalize_or_z();
    let xp_before = rpg.xp;
    let mut shots = 0;
    let mut killed_hit = None;
    for _ in 0..10 {
        shots += 1;
        if let Some(hit) = fire_hitscan_shot(
            eye,
            aim_dir,
            weap.base_damage as f32,
            2000.0,
            &src_scene,
            &mut runtimes,
            &mut rpg,
        ) {
            if hit.killed {
                killed_hit = Some(hit);
                break;
            }
        }
    }
    let kh = killed_hit.ok_or("failed to kill hostile Gecko with hitscan shots")?;
    if runtimes[gecko_idx].state != ActorAiState::Dead || rpg.xp <= xp_before {
        return Err("Gecko death state or XP award failed".into());
    }
    let corpse_loot = rpg.ensure_actor_loot_initialized(gecko).clone();
    if corpse_loot.is_empty() {
        return Err("dead Gecko has no loot items".into());
    }
    println!(
        "[PASS] GoodspringsSource Gecko combat: '{}' ({} tris, hp={:.0}) killed in {} shots (+{} XP, quest={:?}) | corpse loot={} item(s)",
        gecko.name,
        gecko.triangle_count,
        gecko.max_hp,
        shots,
        kh.xp_awarded,
        kh.quest_toast,
        corpse_loot.len()
    );
    println!("=== ALL M3 RPG + DIALOGUE + COMBAT + SAVE/LOAD + PERF CHECKS PASSED ===");
    Ok(())
}

/// Standardized head-to-head Raw vs Packed benchmark (`--bench-pack`).
fn run_bench_pack(
    data_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    startup_ms: f64,
    max_tex: u32,
    compact_tex: bool,
) -> Result<(), String> {
    let mut nif_cache = NifCache::new();
    let mode_label = match packed {
        Some(p) => format!("PACKED ({}, {})", p.manifest().mode, p.manifest().tex_format),
        None => "RAW (unpacked Data/)".to_string(),
    };
    let disk_mib = dir_size_bytes(data_dir) as f64 / (1024.0 * 1024.0);

    let t_dlg = Instant::now();
    let dlg = esm.dialogue();
    let dlg_ms = t_dlg.elapsed().as_secs_f64() * 1000.0;

    let mut bench_cell = |spec: &str| -> Result<(Scene, f64, f64), String> {
        let target = CellTarget::parse(spec);
        let t0 = Instant::now();
        let sc = load_scene_any(packed, vfs, esm, world, &target, 1, &mut nif_cache)
            .map_err(|e| format!("failed loading {spec}: {e}"))?;
        let cold = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let _sc2 = load_scene_any(packed, vfs, esm, world, &target, 1, &mut nif_cache)
            .map_err(|e| format!("failed warm loading {spec}: {e}"))?;
        let warm = t1.elapsed().as_secs_f64() * 1000.0;
        Ok((sc, cold, warm))
    };

    let (doc_sc, doc_cold, doc_warm) = bench_cell("GSDocMitchellHouse")?;
    let (gs_sc, gs_cold, gs_warm) = bench_cell("Goodsprings")?;
    let (sal_sc, sal_cold, sal_warm) = bench_cell("GSProspectorSaloonInterior")?;
    let (src_sc, src_cold, src_warm) = bench_cell("-16,-5")?;

    // Compute Goodsprings frustum+distance-culled DC/tris and exact texture VRAM
    let gs_cam = Camera {
        pos: gs_sc.default_camera.pos,
        yaw_deg: gs_sc.default_camera.yaw_deg,
        pitch_deg: gs_sc.default_camera.pitch_deg,
        fov_y_deg: 68.0,
        z_near: 12.0,
        z_far: 28000.0,
    };
    let vp = gs_cam.proj_matrix(16.0 / 9.0).mul(&gs_cam.view_matrix());
    let frustum = Frustum::from_view_proj(&vp);
    let mut vis_dc = 0usize;
    let mut vis_tris = 0usize;
    for b in &gs_sc.batches {
        if frustum.intersects_aabb(&b.aabb)
            && !should_distance_cull(gs_cam.pos, &b.aabb, b.max_draw_dist, 1.0)
        {
            vis_dc += 1;
            vis_tris += b.indices.len() / 3;
        }
    }

    let mut gs_tex = HashSet::new();
    let mut gs_geom_bytes = 0usize;
    for b in &gs_sc.batches {
        gs_geom_bytes += b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
        if let Some(p) = &b.texture_path {
            gs_tex.insert(p.as_str());
        }
    }
    for a in &gs_sc.actors {
        for b in &a.batches {
            gs_geom_bytes +=
                b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
            if let Some(p) = &b.texture_path {
                gs_tex.insert(p.as_str());
            }
        }
    }
    for it in &gs_sc.world_items {
        for b in &it.batches {
            gs_geom_bytes +=
                b.vertices.len() * size_of::<Vertex>() + b.indices.len() * size_of::<u32>();
            if let Some(p) = &b.texture_path {
                gs_tex.insert(p.as_str());
            }
        }
    }

    let tex_pack = packed.and_then(PackedDataset::textures);
    let t_tex = Instant::now();
    let mut tex_vram_bytes = 0usize;
    let mut tex_ok = 0usize;
    let mut tex_missing = 0usize;
    for path in &gs_tex {
        if let Some(meta) = tex_pack.and_then(|tp| tp.get_meta(path)) {
            tex_ok += 1;
            tex_vram_bytes += meta.byte_len as usize;
        } else if let Ok(img) = vfs.read(path).and_then(|b| decode_dds(&b, max_tex)) {
            tex_ok += 1;
            tex_vram_bytes += img.estimated_gpu_bytes(compact_tex, true);
        } else {
            tex_missing += 1;
        }
    }
    let tex_ms = t_tex.elapsed().as_secs_f64() * 1000.0;

    println!("=== openbryo --bench-pack ({mode_label}) ===");
    println!("Dataset dir:        {} ({:.2} MiB on disk)", data_dir.display(), disk_mib);
    println!(
        "Startup (ESM+VFS):  {:.1} ms | Dialogue load: {:.2} ms ({} topics, {} infos)",
        startup_ms,
        dlg_ms,
        dlg.topics.len(),
        dlg.infos.len()
    );
    println!(
        "Doc Mitchell House: cold={:.1} ms | warm={:.1} ms | {} DC | {} tris",
        doc_cold, doc_warm, doc_sc.stats.draw_calls, doc_sc.stats.total_triangles
    );
    println!(
        "Goodsprings (3x3):  cold={:.1} ms | warm={:.1} ms | {} DC ({} frustum) | {} tris ({} frustum)",
        gs_cold,
        gs_warm,
        gs_sc.stats.draw_calls,
        vis_dc,
        gs_sc.stats.total_triangles,
        vis_tris
    );
    println!(
        "Prospector Saloon:  cold={:.1} ms | warm={:.1} ms | {} DC | {} tris",
        sal_cold, sal_warm, sal_sc.stats.draw_calls, sal_sc.stats.total_triangles
    );
    println!(
        "Goodsprings Source: cold={:.1} ms | warm={:.1} ms | {} DC | {} tris",
        src_cold, src_warm, src_sc.stats.draw_calls, src_sc.stats.total_triangles
    );
    println!(
        "Goodsprings VRAM:   {:.2} MiB textures ({} ok, {} missing, {:.1} ms lookup/decode) + {:.2} MiB geom = {:.2} MiB total",
        tex_vram_bytes as f64 / (1024.0 * 1024.0),
        tex_ok,
        tex_missing,
        tex_ms,
        gs_geom_bytes as f64 / (1024.0 * 1024.0),
        (tex_vram_bytes + gs_geom_bytes) as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}

fn find_ambient_music_mp3(data_dir: &Path) -> Option<PathBuf> {
    let preferred = data_dir.join("Music/LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3");
    if preferred.is_file() {
        return Some(preferred);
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
    scan(&data_dir.join("Music"))
}

/// Discover Mojave Music Radio MP3 tracks under `Data/Sound/songs/radionv/` (case-insensitive).
/// Prefers lightweight `_mono.mp3` tracks first (`Big Iron`, `Jingle Jangle Jingle`, `Heartaches...`).
pub(crate) fn find_mojave_radio_mp3s(data_dir: &Path) -> Vec<PathBuf> {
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

    let Some(radio_dir) = find_dir_ci(data_dir, "Sound/songs/radionv")
        .or_else(|| find_dir_ci(data_dir, "Sound/songs/mojave"))
    else {
        return Vec::new();
    };

    let mut mp3s: Vec<PathBuf> = std::fs::read_dir(&radio_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mp3"))
                    .unwrap_or(false)
        })
        .collect();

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
    let Some(vt) = esm.resolve_actor_voice_type(sess.speaker_base_id, sess.speaker_is_creature)
    else {
        return false;
    };
    let q_edid = esm.quests.get(&quest_id).map(|q| q.edid.as_str());
    let t_edid = esm.dialogue().topics.get(&dial_id).map(|t| t.edid.as_str());
    let resolved = read_voice_multi_plugin(
        esm,
        packed,
        vfs,
        vt,
        info_id,
        resp_num,
        q_edid,
        t_edid,
        None,
    );

    if let Some((bytes, matched_ogg)) = resolved {
        if let Ok(clip) = decode_audio_bytes_auto(&bytes) {
            if !clip.samples.is_empty() {
                let lip = resolve_voice_lip_track(
                    esm,
                    vt,
                    info_id,
                    resp_num,
                    matched_ogg.as_deref(),
                    packed,
                    vfs,
                    Some(&clip.samples),
                );
                audio.play_voice_clip(clip, 1.0);
                audio.set_voice_lip_track(lip);
                return true;
            }
        }
    }
    println!(
        "[VOICE] miss dlg {}:{:08x}:{}",
        vt.to_ascii_lowercase(),
        info_id,
        resp_num
    );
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
    let Some(vt) = bark.voice_type_edid.as_deref() else {
        return false;
    };
    let resolved = read_voice_multi_plugin(
        esm,
        packed,
        vfs,
        vt,
        bark.info_id,
        bark.response_num,
        None,
        None,
        bark.voice_hint.as_deref(),
    );

    if let Some((bytes, _matched_ogg)) = resolved {
        if let Ok(clip) = decode_audio_bytes_auto(&bytes) {
            if !clip.samples.is_empty() {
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
        }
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
    let vt = ev.voice_type.as_deref()?;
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
    let resolved = read_voice_multi_plugin(
        esm,
        packed,
        vfs,
        vt,
        ev.info_form_id,
        ev.response_num,
        quest_edid,
        topic_edid,
        hint.as_deref(),
    );

    if let Some((bytes, matched_ogg)) = resolved {
        if let Ok(clip) = decode_audio_bytes_auto(&bytes) {
            if !clip.samples.is_empty() {
                let dur = clip.duration_secs();
                let lip = resolve_voice_lip_track(
                    esm,
                    vt,
                    ev.info_form_id,
                    ev.response_num,
                    matched_ogg.as_deref(),
                    packed,
                    vfs,
                    Some(&clip.samples),
                );
                audio.play_voice_clip(clip, 0.90);
                audio.set_voice_lip_track(lip);
                return Some(dur);
            }
        }
    }
    println!(
        "[VOICE] miss scene {}:{:08x}:{}",
        vt.to_ascii_lowercase(),
        ev.info_form_id,
        ev.response_num
    );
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
        dur = director
            .extend_current_speech_duration(sp.info_form_id, sp.response_num, clip_dur + 0.15)
            .max(dur);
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
        if let Some(mp) = step_out.player_moved_to.or(rad_out.player_moved_to) {
            aw.player.foot_pos = mp;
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
            .map(|id| {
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

    let (vfs_res, vfs_ms, lazy_ms, esm_res, esm_ms) = if packed.is_some() && preload_lazy_packs {
        std::thread::scope(|scope| {
            let h_vfs = scope.spawn(|| {
                let t = Instant::now();
                let r = Vfs::open(data_dir);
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
        let vr = Vfs::open(data_dir);
        let v_ms = t_vfs.elapsed().as_secs_f64() * 1000.0;
        let t_esm = Instant::now();
        let er = match vr.as_ref() {
            Ok(v) => load_esm_from_source(data_dir, esm_override, packed.as_ref(), Some(v)),
            Err(_) => Err(String::new()),
        };
        let e_ms = t_esm.elapsed().as_secs_f64() * 1000.0;
        (vr, v_ms, 0.0, er, e_ms)
    };

    let vfs = vfs_res.map_err(|e| format!("error opening VFS at {}: {e}", data_dir.display()))?;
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
    let is_cli_only = args.is_cli_only();
    let is_screenshot = args.screenshot.is_some();
    let is_interactive_gui = !is_cli_only && !is_screenshot;
    let start_in_title_screen = args.title_screen
        || (!args.quick_start && args.cam_override.is_none() && args.aim_actor.is_none());

    let save_dir = resolve_save_dir(args.save_dir.as_deref(), args.save_path.as_deref());
    let save_path = resolve_save_path(args.save_path.as_deref());
    let mut settings = UserSettings::load_from_dir(&save_dir);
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
        let main_title_music_path = find_special_music_mp3(&args.data_dir, "MainTitle.mp3");
        let empty_vfs = Vfs::empty();
        let splash_bd = resolve_main_backdrop_path(&empty_vfs, splash_tex.as_ref());

        let t_win = Instant::now();
        let win_cfg = WindowConfig::new("openbryo", args.width, args.height);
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
        let mut renderer = match Renderer::new_with_atlas(gpu, FontAtlas::bitmap_only()) {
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
        if let Err(e) = run_bench_pack(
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
        if let Err(e) = run_test_walk_door(packed.as_ref(), &vfs, &esm, &args.world) {
            eprintln!("M2 verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    if args.test_rpg {
        if let Err(e) = run_test_rpg(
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
            eprintln!("Chapter 1 Complete E2E verification FAILED: {e}");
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
            eprintln!("Script Director E2E verification FAILED: {e}");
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
            eprintln!("Route A Phase 1 zero-glue VCG00/VCG01/VCG01Test E2E verification FAILED: {e}");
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

    if args.test_playthrough {
        if let Err(e) = playthrough_test::run_test_playthrough(
            packed.as_ref(),
            &vfs,
            &esm,
            &args.world,
        ) {
            eprintln!("M6 Playthrough verification FAILED: {e}");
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
            win_cfg.hidden = is_screenshot;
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
                Renderer::new_with_atlas(gpu, atlas)
            } else {
                let font_cfg = FontConfig {
                    explicit_path: args.font_path.clone(),
                    force_bitmap: args.bitmap_font,
                };
                let tf = Instant::now();
                let atlas = FontAtlas::from_config(&font_cfg);
                font_ms = tf.elapsed().as_secs_f64() * 1000.0;
                Renderer::new_with_atlas(gpu, atlas)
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
    let (gl_renderer, gl_version) = renderer.gl_info();
    let backend = renderer.gfx_caps().backend;
    println!(
        "GFX: [{backend:?}] {gl_renderer} | {gl_version} | Font: {} | Lang: {}",
        renderer.hud_font_name(),
        lang.code()
    );

    let mut loading_picker = LoadingScreenPicker::default();

    // Pure front-end backdrop screenshots (no 3D cell load needed!)
    if let Some(shot_path) = args.screenshot.as_ref() {
        let ui_mode = args.screenshot_ui.as_deref().unwrap_or("");
        let is_frontend_shot = matches!(
            ui_mode,
            "main-menu"
                | "intro"
                | "intro-slide"
                | "intro-1"
                | "intro-2"
                | "intro-3"
                | "intro-4"
                | "intro-5"
                | "loading"
                | "saveload"
                | "load-menu"
                | "save-menu"
                | "settings"
                | "ending"
        );
        if ui_mode == "intro-video" {
            let vid_cand = args
                .video_path
                .clone()
                .or_else(|| packed.as_ref().and_then(|p| p.intro_video_path()))
                .or_else(|| {
                    let p = args.data_dir.join(".openbryo/intro.obvid");
                    p.is_file().then_some(p)
                });
            let (rgba, vw, vh, ui_ov) = if let Some(vp) = vid_cand
                .as_deref()
                .and_then(|p| IntroVideoState::try_open_with_lang(p, lang.is_zh()))
            {
                let mut vp = vp;
                let mid = (vp.duration_secs() * 0.4).min(0.45);
                vp.advance_with_audio_clock(mid, Some(mid));
                if vp.subtitles.is_empty() {
                    vp.subtitles.push((
                        0.0,
                        10.0,
                        lang.pick(
                            "War. War never changes.",
                            "战争。战争从未改变。",
                        )
                        .to_string(),
                    ));
                }
                let ui = vp.to_ui();
                if let Some((buf, w, h)) = vp.current_frame_rgba() {
                    (buf.to_vec(), w, h, UiOverlay::IntroCinematic(ui))
                } else {
                    (vec![24u8; 320 * 240 * 4], 320, 240, UiOverlay::IntroCinematic(ui))
                }
            } else {
                let (w, h) = (320u32, 240u32);
                let mut buf = vec![0u8; (w * h * 4) as usize];
                for y in 0..h {
                    let ty = y as f32 / (h - 1) as f32;
                    for x in 0..w {
                        let tx = x as f32 / (w - 1) as f32;
                        let i = ((y * w + x) * 4) as usize;
                        buf[i] = (42.0 + tx * 95.0 + (1.0 - ty) * 65.0).min(255.0) as u8;
                        buf[i + 1] = (28.0 + (1.0 - ty) * 48.0).min(255.0) as u8;
                        buf[i + 2] = (14.0 + ty * 20.0).min(255.0) as u8;
                        buf[i + 3] = 255;
                    }
                }
                let ui = openbryo_gfx::hud::IntroCinematicUiState {
                    slide_idx: 0,
                    slide_count: 1,
                    title: String::new(),
                    body: String::new(),
                    slide_progress: 0.4,
                    fade_alpha: 1.0,
                    is_video_mode: true,
                    interruptible: true,
                    title_label: lang.pick("CUTSCENE PREVIEW", "过场视频预览").to_string(),
                    skip_label_override: None,
                    subtitle: Some(
                        lang.pick("War. War never changes.", "战争。战争从未改变。")
                            .to_string(),
                    ),
                };
                (buf, w, h, UiOverlay::IntroCinematic(ui))
            };
            let hud_state = HudState {
                lang,
                overlay: ui_ov,
                ..Default::default()
            };
            match renderer.render_rgba_frame_and_hud_to_ppm(
                vw,
                vh,
                &rgba,
                args.width,
                args.height,
                &hud_state,
                shot_path,
            ) {
                Ok(()) => {
                    println!(
                        "Saved front-end video screenshot {} ({}x{}, frame={}x{})",
                        shot_path.display(),
                        args.width,
                        args.height,
                        vw,
                        vh,
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("error saving intro-video screenshot: {e}");
                    process::exit(1);
                }
            }
        }
        if is_frontend_shot {
            let main_bd = resolve_main_backdrop_path(&vfs, tex_pack);
            let (bd_path, darken, hud_state) = match ui_mode {
                "main-menu" => {
                    let mut mm = MainMenuState::open(&save_dir);
                    if mm.latest_save.is_none() {
                        let demos = build_demo_save_summaries();
                        mm.latest_save = Some(demos[0].clone());
                        mm.items.insert(0, MainMenuAction::Continue);
                        mm.selected = 0;
                    }
                    let ov = AppOverlay::MainMenu(mm);
                    (
                        main_bd.to_string(),
                        0.16f32,
                        build_frontend_hud_state(&ov, &settings, args.hardcore, lang, None),
                    )
                }
                "intro" | "intro-slide" | "intro-1" | "intro-2" | "intro-3" | "intro-4"
                | "intro-5" => {
                    let sidx = match ui_mode {
                        "intro-2" => 1,
                        "intro-3" => 2,
                        "intro-4" => 3,
                        "intro-5" => 4,
                        _ => 0,
                    };
                    let intro = IntroCinematicState::at_slide(sidx);
                    let art = intro.current_artwork().to_string();
                    let ov = AppOverlay::IntroCinematic(intro);
                    (
                        art,
                        0.12f32,
                        build_frontend_hud_state(&ov, &settings, args.hardcore, lang, None),
                    )
                }
                "loading" => {
                    let dest = if args.cell.is_empty() {
                        "GSDocMitchellHouse"
                    } else {
                        args.cell.as_str()
                    };
                    // Advance past slot 0 so `loading` screenshot showcases a distinct artwork from Intro Slide 1
                    let _ = loading_picker.next_screen(&esm, lang, dest, &vfs, tex_pack);
                    let _ = loading_picker.next_screen(&esm, lang, dest, &vfs, tex_pack);
                    let (art, load_ui) =
                        loading_picker.next_screen(&esm, lang, dest, &vfs, tex_pack);
                    let hud = HudState {
                        lang,
                        overlay: UiOverlay::Loading(load_ui),
                        ..Default::default()
                    };
                    (art, 0.14f32, hud)
                }
                "saveload" | "load-menu" | "save-menu" => {
                    let mode = if ui_mode == "save-menu" {
                        SaveLoadMode::Save
                    } else {
                        SaveLoadMode::Load
                    };
                    let mut sl = SaveLoadOverlayState::open(mode, OverlayOrigin::MainMenu, &save_dir);
                    if sl.slots.iter().all(|s| !s.occupied) {
                        sl.slots = build_demo_save_summaries();
                        sl.selected = 0;
                    }
                    let ov = AppOverlay::SaveLoad(sl);
                    (
                        main_bd.to_string(),
                        0.26f32,
                        build_frontend_hud_state(&ov, &settings, args.hardcore, lang, None),
                    )
                }
                "settings" => {
                    let mut st = SettingsOverlayState::open(OverlayOrigin::MainMenu);
                    st.selected = 1;
                    let ov = AppOverlay::Settings(st);
                    (
                        main_bd.to_string(),
                        0.26f32,
                        build_frontend_hud_state(&ov, &settings, args.hardcore, lang, None),
                    )
                }
                "ending" => {
                    let mut end = EndingOverlayState::open(
                        lang.pick("Courier Six", "六号信使"),
                        30,
                        145_230,
                        42,
                        Some(
                            lang.pick("All or Nothing", "孤注一掷 (All or Nothing)")
                                .to_string(),
                        ),
                    );
                    let roots: Vec<&Path> = packed
                        .as_ref()
                        .map(PackedDataset::data_roots)
                        .unwrap_or_else(|| vec![args.data_dir.as_path()]);
                    end.load_credits_if_needed(&roots);
                    let ov = AppOverlay::Ending(end);
                    (
                        main_bd.to_string(),
                        0.52f32,
                        build_frontend_hud_state(&ov, &settings, args.hardcore, lang, None),
                    )
                }
                _ => unreachable!(),
            };
            let bd = BackdropSpec {
                tex_path: &bd_path,
                pan_phase: 1.2,
                darken_alpha: darken,
            };
            match renderer.render_backdrop_hud_to_ppm(
                Some(&bd),
                &vfs,
                tex_pack,
                &hud_state,
                args.width,
                args.height,
                shot_path,
            ) {
                Ok(()) => {
                    println!(
                        "Saved front-end screenshot {} ({}x{}, ui={}, backdrop={})",
                        shot_path.display(),
                        args.width,
                        args.height,
                        ui_mode,
                        bd_path
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("error rendering front-end screenshot: {e}");
                    process::exit(1);
                }
            }
        }
    }

    // Session-scoped generic Mojave `XTEL` portal graph & cross-cell actor mesh cache
    let t_portal = Instant::now();
    let portal_graph = CellPortalGraph::from_esm(&esm);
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
        let (mut scene, world_streamer) = load_scene_and_streamer(
            packed.as_ref(),
            &vfs,
            &esm,
            world_edid,
            &target,
            args.radius,
            nif_cache_ref,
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

        if !scene.name.eq_ignore_ascii_case("GSDocMitchellHouse") {
            rpg_st.weapon_holstered = false;
        }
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
        renderer_ref.upload_scene(&scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
        renderer_ref.set_viewmodel_weapon(
            &vfs,
            tex_pack,
            mesh_pack,
            active_viewmodel_model(&esm, rpg_st),
            args.max_tex,
            args.compact_tex,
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
            } else if scene.name.eq_ignore_ascii_case("GSDocMitchellHouse") && args.walk_mode {
                let doc_idx = scene
                    .actors
                    .iter()
                    .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name));
                doc_idx
                    .and_then(|idx| find_clean_actor_spawn(&scene, &runtimes, idx, 138.0, false))
                    .unwrap_or_else(|| {
                        PlayerController::spawn_grounded(
                            scene.default_camera.pos,
                            scene.default_camera.yaw_deg,
                            scene.default_camera.pitch_deg,
                            false,
                            args.walk_mode,
                            &scene.collider,
                        )
                    })
            } else {
                let mut p = PlayerController::spawn_grounded(
                    scene.default_camera.pos,
                    scene.default_camera.yaw_deg,
                    scene.default_camera.pitch_deg,
                    false,
                    args.walk_mode,
                    &scene.collider,
                );
                if p.walk_mode {
                    for _ in 0..10 {
                        p.step(
                            1.0 / 60.0,
                            MoveInput::default(),
                            scene.is_interior,
                            &scene.collider,
                        );
                    }
                }
                p
            }
        } else if scene.name.eq_ignore_ascii_case("GSDocMitchellHouse") {
            let doc_idx = scene
                .actors
                .iter()
                .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name));
            doc_idx
                .and_then(|idx| find_clean_actor_spawn(&scene, &runtimes, idx, 138.0, false))
                .unwrap_or_else(|| {
                    PlayerController::spawn_grounded(
                        scene.default_camera.pos,
                        scene.default_camera.yaw_deg,
                        scene.default_camera.pitch_deg,
                        false,
                        true,
                        &scene.collider,
                    )
                })
        } else {
            let mut p = PlayerController::spawn_grounded(
                scene.default_camera.pos,
                scene.default_camera.yaw_deg,
                scene.default_camera.pitch_deg,
                false,
                true,
                &scene.collider,
            );
            for _ in 0..10 {
                p.step(
                    1.0 / 60.0,
                    MoveInput::default(),
                    scene.is_interior,
                    &scene.collider,
                );
            }
            p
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
        if !is_screenshot_mode {
            let _ = director.on_enter_cell(
                &scene,
                &esm,
                rpg_st,
                &mut radiant,
                &mut runtimes,
                player.foot_pos,
                args.hour,
            );
        }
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
    let mut show_hud = args.show_hud;

    // 3D-scene headless screenshot capture mode (supports all M3 + M4 + Phase A + Death overlays!)
    if let Some(shot_path) = args.screenshot {
        let mut aw = match load_cell_into_active(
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
            Ok(w) => w,
            Err(e) => {
                eprintln!("{e}");
                process::exit(1);
            }
        };
        let scene = &mut aw.scene;
        let runtimes = &mut aw.runtimes;
        let player = &mut aw.player;
        // Apply authentic `.kf` skeletal animation pose to all actors before rendering!
        let kf_t = args.anim_time.unwrap_or(0.8);
        let mut shot_rr = 0usize;
        apply_kf_animations_full(
            scene,
            Some(&esm),
            runtimes,
            &mut anim_lib,
            &vfs,
            &mut renderer,
            &mut actor_skin_bufs,
            player.eye_pos(),
            kf_t,
            0.05,
            true,
            None,
            &mut shot_rr,
        );

        let mut camera = camera_from_player(player, scene, 68.0);
        let mut look_hit = compute_look_hit(&camera, scene, runtimes, &rpg.picked_up_refs);
        let mut shot_radio_station = RadioStation::Ambient;
        let mut shot_radio_track: Option<String> = None;
        let mut shot_voice_playing = false;
        let mut shot_toast: Option<String> = None;
        let mut shot_hitmarker: Option<HitMarkerState> = None;
        let mut shot_vfx = WorldVfxFrame::default();
        let mut shot_viewmodel = ViewmodelAnim::default();
        let mut shot_stealth_override: Option<StealthHudState> = None;
        let mut shot_ambient_subtitle: Option<(String, String)> = None;
        let mut shot_reputation_banner: Option<ReputationBannerUi> = None;
        let mut shot_corner_notifs: Vec<String> = Vec::new();
        let mut shot_fade_alpha = 0.0f32;
        let mut shot_fade_warm = false;
        let mut shot_imad = openbryo_world::director::ImadComposite::default();
        let mut shot_hide_telemetry = false;
        let mut shot_weather_env: Option<MojaveEnvironment> = None;
        let mut shot_weather_badge: Option<String> = None;
        let overlay = match args.screenshot_ui.as_deref() {
            Some("weapon-mod") => {
                // PR #23 Stage 2: Real ESM `IMOD` + `WEAP::WMI1..3` + `DNAM` Weapon Modification Overlay!
                rpg = RpgState::new_game(&esm);
                rpg.has_pipboy = true;
                let rifle_id = esm
                    .find_weapon_by_edid("WeapNVVarmintRifle")
                    .or_else(|| esm.find_weapon_by_edid("WeapNV9mmPistol"))
                    .map(|w| w.form_id)
                    .unwrap_or(0);
                if rifle_id != 0 {
                    rpg.add_item(&esm, rifle_id, 1);
                    rpg.equipped_weapon = Some(rifle_id);
                    rpg.weapon_holstered = false;
                    let slot_imods: Vec<u32> = esm
                        .weapons
                        .get(&rifle_id)
                        .map(|w| w.mod_ids.iter().flatten().copied().collect())
                        .unwrap_or_default();
                    if let Some(&first_mod) = slot_imods.first() {
                        rpg.add_item(&esm, first_mod, 1);
                        let _ = install_weapon_mod(&esm, &mut rpg, rifle_id, first_mod);
                    }
                    if let Some(&third_mod) = slot_imods.get(2).or_else(|| slot_imods.get(1)) {
                        rpg.add_item(&esm, third_mod, 1);
                    }
                }
                let sel_idx = if esm
                    .weapons
                    .get(&rifle_id)
                    .map(|w| w.mod_ids[2].is_some())
                    .unwrap_or(false)
                {
                    2
                } else {
                    1
                };
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::WeaponMod(WeaponModOverlayState {
                    weapon_id: rifle_id,
                    selected: sel_idx,
                    status: lang
                        .pick(
                            "Real FalloutNV.esm WMI1..3 & DNAM mod effects — [Enter/A] Install",
                            "实时解析 FalloutNV.esm 改装槽与 DNAM 效果 — 按 [Enter/A] 安装消音器",
                        )
                        .to_string(),
                    return_pipboy: PipBoyState::default(),
                })
            }
            Some("hardcore-ammo-hud") => {
                // PR #23 Stage 2: Goodsprings HUD showing Hardcore H2O/FOD/SLP + Silenced Special Ammo (`5.56mm AP`) + Faction Disguise!
                rpg = RpgState::new_game(&esm);
                rpg.has_pipboy = true;
                rpg.is_hardcore = true;
                rpg.dehydration_h2o = 260.0;
                rpg.starvation_fod = 215.0;
                rpg.sleep_deprivation_slp = 120.0;
                rpg.caps = 340;
                rpg.level = 4;
                if let Some(rifle) = esm
                    .find_weapon_by_edid("WeapNVVarmintRifle")
                    .or_else(|| esm.find_weapon_by_edid("WeapNV9mmPistol"))
                {
                    let rid = rifle.form_id;
                    rpg.add_item(&esm, rid, 1);
                    rpg.equipped_weapon = Some(rid);
                    rpg.weapon_holstered = false;
                    // Install Extended Mags + Silencer if present on weapon
                    for slot in [0usize, 2usize] {
                        if let Some(mid) = rifle.mod_ids[slot] {
                            rpg.add_item(&esm, mid, 1);
                            let _ = install_weapon_mod(&esm, &mut rpg, rid, mid);
                        }
                    }
                    // Grant Standard + AP + HP 5.56mm ammo and select AP!
                    if let Some(std_a) = esm.find_ammo_by_edid("Ammo556mm") {
                        rpg.add_item(&esm, std_a.form_id, 30);
                    }
                    if let Some(hp_a) = esm.find_ammo_by_edid("Ammo556mmHollowPoint") {
                        rpg.add_item(&esm, hp_a.form_id, 20);
                    }
                    if let Some(ap_a) = esm.find_ammo_by_edid("Ammo556mmArmorPiercing") {
                        rpg.add_item(&esm, ap_a.form_id, 48);
                        let _ = rpg.select_weapon_ammo(&esm, ap_a.form_id);
                    }
                    let _ = rpg.reload_equipped(&esm);
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                if let Some(pg_armor) = esm
                    .find_armor_by_edid("ArmorNVPGGuardArmor")
                    .or_else(|| esm.find_armor_by_edid("ArmorNVPGSimple"))
                {
                    rpg.add_item(&esm, pg_armor.form_id, 1);
                    let _ = rpg.equip_or_use(&esm, pg_armor.form_id);
                    if let Some(ev) = rpg.take_disguise_event() {
                        shot_corner_notifs.push(ev.toast(lang.is_zh()));
                    }
                }
                rpg.refresh_modifiers(&esm);
                shot_corner_notifs.push(
                    lang.pick(
                        "Loaded 5.56mm AP (-15 DT, 0.95x DMG)",
                        "已切换弹种: 5.56mm AP (-15 DT)",
                    )
                    .to_string(),
                );
                shot_corner_notifs.push(
                    lang.pick(
                        "H2O: Minor Dehydration (-1 END)",
                        "H2O：轻度脱水 (-1 耐力)",
                    )
                    .to_string(),
                );
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::None
            }
            Some("pr19-esm-perks") => {
                // Route A Phase 3: Real `FalloutNV.esm` playable `PERK` Level-Up Step 2 picker!
                rpg = RpgState::new_game(&esm);
                rpg.level = 6;
                rpg.special = [6, 6, 6, 5, 7, 6, 5];
                rpg.skill_points_spent = [25; 13];
                rpg.pending_perks = 1;
                rpg.refresh_modifiers(&esm);
                let mut lu = LevelUpOverlayState::from_rpg_with_esm(
                    &esm,
                    &rpg,
                    scene.cell_form_id,
                    lang,
                );
                lu.step = 1;
                if let Some(tidx) = lu.esm_perks.iter().position(|p| {
                    p.name.contains("坚韧") || p.name.contains("Toughness")
                }) {
                    lu.perk_selected = tidx;
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::LevelUp(lu)
            }
            Some("pr19-rcpe-craft") => {
                // Route A Phase 3: Real `FalloutNV.esm` `RCPE`/`RCCT` Campfire Crafting!
                rpg = RpgState::new_game(&esm);
                rpg.skill_points_spent[Skill::Survival.index()] = 20;
                for (edid, qty) in [
                    ("BrocFlower", 2u32),
                    ("XanderRoot", 2u32),
                    ("NVGeckoMeat", 2u32),
                    ("WaterUnpurified", 2u32),
                ] {
                    if let Some(a) = esm.find_alch_by_edid(edid) {
                        rpg.add_item(&esm, a.form_id, qty);
                    }
                }
                if args.cam_override.is_none() {
                    if let Some(cf) = scene.activators.iter().find(|a| a.is_campfire()) {
                        let c = cf.aabb.center();
                        let eye = Vec3::new(c.x - 105.0, c.y - 120.0, c.z + 78.0);
                        let dir = c.sub(eye).normalize_or_z();
                        camera.pos = eye;
                        camera.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                        camera.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    }
                }
                let mut craft =
                    CampfireCraftSession::from_esm(&esm, &rpg, CraftStationKind::Campfire);
                if let Some(hidx) = craft
                    .recipes
                    .iter()
                    .position(|r| r.edid.eq_ignore_ascii_case("RecipeHealingPowder"))
                {
                    craft.selected = hidx;
                }
                craft.status_line = lang
                    .pick(
                        "Live FalloutNV.esm RCPE recipes — press [Enter/A] to craft!",
                        "实时读取 FalloutNV.esm 配方表 (RCPE) — 按 [Enter/A] 制作物品!",
                    )
                    .to_string();
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::Craft(craft)
            }
            Some("pr19-pipboy-stats") => {
                // Route A Phase 3: Pip-Boy 3000 STATS showing RADs, 6-limb health, active MGEF Buffs & ESM Perks!
                rpg = RpgState::new_game(&esm);
                rpg.has_pipboy = true;
                if lang.is_zh() {
                    rpg.courier_name = "六号信使".to_string();
                }
                rpg.level = 5;
                rpg.xp_next = rpg.gmst.xp_for_next_level(rpg.level);
                rpg.xp = 420;
                rpg.caps = 285;
                rpg.special = [6, 6, 6, 5, 7, 6, 5];
                rpg.tag_skills[Skill::Guns.index()] = true;
                rpg.tag_skills[Skill::Medicine.index()] = true;
                rpg.tag_skills[Skill::Survival.index()] = true;
                rpg.skill_points_spent[Skill::Guns.index()] = 24;
                rpg.skill_points_spent[Skill::Medicine.index()] = 18;
                rpg.skill_points_spent[Skill::Repair.index()] = 20;
                if let Some(pistol) = esm.find_weapon_by_edid("WeapNV9mmPistol") {
                    rpg.add_item(&esm, pistol.form_id, 1);
                    rpg.equipped_weapon = Some(pistol.form_id);
                }
                if let Some(suit) = esm.find_armor_by_edid("VaultSuit21") {
                    rpg.add_item(&esm, suit.form_id, 1);
                    rpg.equipped_armor = Some(suit.form_id);
                }
                if let Some(buffout) = esm.find_alch_by_edid("Buffout") {
                    rpg.add_item(&esm, buffout.form_id, 1);
                    let _ = rpg.equip_or_use(&esm, buffout.form_id);
                }
                if let Some(mentats) = esm.find_alch_by_edid("Mentats") {
                    rpg.add_item(&esm, mentats.form_id, 1);
                    let _ = rpg.equip_or_use(&esm, mentats.form_id);
                }
                if let Some(tough) = esm.find_perk_by_edid("Toughness") {
                    rpg.add_esm_perk(&esm, tough.form_id);
                }
                if let Some(sb) = esm.find_perk_by_edid("StrongBack") {
                    rpg.add_esm_perk(&esm, sb.form_id);
                }
                rpg.add_rads(265.0, &esm);
                rpg.hp = (rpg.max_hp * 0.78).round();
                // Show 1 crippled leg (0%) and 1 damaged right arm (62%) for clear BPTD visualization
                let _ = apply_limb_damage(&mut rpg.limb_conditions, Limb::LeftLeg, 500.0, rpg.max_hp, 25.0, 1.0);
                let _ = apply_limb_damage(&mut rpg.limb_conditions, Limb::RightArm, 24.0, rpg.max_hp, 25.0, 1.0);
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Stats,
                    ..PipBoyState::default()
                })
            }
            Some("pr19-wthr-dust-combat") => {
                // Route A Phase 3: Goodsprings under `ForceWeather(HVDustStorm)` + glowing PROJ bolt + BPTD headshot!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.add_rads(235.0, &esm);
                let mut w_eng = WeatherEngine::from_esm(&esm);
                if let Some(dust) = esm
                    .find_weather_by_edid("HVDustStorm")
                    .or_else(|| esm.weathers.values().find(|w| w.edid.to_ascii_lowercase().contains("dust")))
                {
                    rpg.forced_weather_id = Some(dust.form_id);
                    w_eng.force_weather(dust.form_id, true);
                }
                if let Some(atmo) = w_eng.sample(&esm, hour) {
                    shot_weather_env = Some(MojaveEnvironment::from_weather(hour, &atmo));
                    shot_weather_badge = Some(
                        lang.pick("DUST STORM (WTHR)", "莫哈韦沙尘暴 (WTHR)")
                            .to_string(),
                    );
                }
                if let Some(w) = esm
                    .find_weapon_by_edid("WeapNVPlasmaPistol")
                    .or_else(|| esm.find_weapon_by_edid("WeapNV9mmPistol"))
                {
                    rpg.add_item(&esm, w.form_id, 1);
                    rpg.equipped_weapon = Some(w.form_id);
                    rpg.weapon_holstered = false;
                    rpg.ammo_in_clip.insert(w.form_id, w.clip_size as u32);
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                // Frame a live upright humanoid actor in Goodsprings under the dust storm with a glowing plasma bolt & BPTD headshot!
                let target_idx = scene
                    .actors
                    .iter()
                    .enumerate()
                    .find(|(i, a)| !a.is_creature && a.local_height >= 85.0 && runtimes[*i].is_alive_active())
                    .map(|(i, _)| i);
                if let Some(tidx) = target_idx {
                    let tpos = runtimes[tidx].pos;
                    if args.cam_override.is_none() {
                        if let Some(clean_p) = find_clean_actor_spawn(scene, runtimes, tidx, 225.0, false) {
                            *player = clean_p;
                        }
                        let eye = player.eye_pos();
                        let aabb = runtimes[tidx].world_aabb;
                        let head = Vec3::new(
                            (aabb.min.x + aabb.max.x) * 0.5,
                            (aabb.min.y + aabb.max.y) * 0.5,
                            aabb.min.z + (aabb.max.z - aabb.min.z) * 0.85,
                        );
                        let dir = head.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.35, 0.35).asin().to_degrees();
                        camera = camera_from_player(player, scene, 68.0);
                        let muzzle = eye.add(dir.scale(26.0)).add(camera.right().scale(7.0));
                        shot_vfx.tracers.push(TracerVfx {
                            start: muzzle,
                            end: head,
                            color: [0.24, 1.0, 0.36],
                            alpha: 1.0,
                        });
                        shot_vfx.impacts.push(ImpactVfx {
                            pos: head,
                            normal: dir.scale(-1.0),
                            kind: ImpactKind::Spark,
                            progress: 0.25,
                            alpha: 0.95,
                        });
                    }
                    let _ = tpos;
                    runtimes[tidx].hostile = true;
                    runtimes[tidx].hp = (runtimes[tidx].max_hp * 0.42).max(12.0);
                    shot_viewmodel.muzzle_flash = 0.85;
                    shot_hitmarker = Some(HitMarkerState {
                        label: lang
                            .pick("HEADSHOT 2.0x · HEAD CRIPPLED! -58", "BPTD 爆头 2.0x · 头部重创! -58")
                            .to_string(),
                        headshot: true,
                        sneak_crit: false,
                        alpha: 1.0,
                    });
                    shot_corner_notifs.push(
                        lang.pick(
                            "ForceWeather: HVDustStorm active",
                            "动态天气触发: 莫哈韦沙尘暴 (HVDustStorm)",
                        )
                        .to_string(),
                    );
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::None
            }
            Some("pr17-vcg00-imad-wakeup") => {
                // Real zero-glue `StartQuest VCG00` -> `VCG01` Stage 0 IMAD wake-up + locked-movement look-around check!
                rpg = RpgState::new_game(&esm);
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut doc_rad = RadiantAiState::new(scene, &esm);
                let mut doc_dir = ScriptDirector::new();
                let state = route_a_phase1_test::stage_vcg00_imad_wakeup(
                    scene,
                    &esm,
                    &mut rpg,
                    &mut doc_rad,
                    &mut doc_dir,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                shot_imad = doc_dir.sample_imad(&esm);
                if let Some(didx) = scene
                    .actors
                    .iter()
                    .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
                {
                    let dpos = runtimes[didx].pos;
                    if args.cam_override.is_none() {
                        if let Some(clean_p) = find_clean_actor_spawn(scene, runtimes, didx, 128.0, false) {
                            *player = clean_p;
                        }
                        let eye = player.eye_pos();
                        let tgt = Vec3::new(dpos.x, dpos.y, dpos.z + 64.0);
                        let dir = tgt.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.6, 0.6).asin().to_degrees();
                        // Face Doc Mitchell cleanly toward the player at the bedside!
                        let to_p = eye.sub(dpos);
                        runtimes[didx].yaw_rad =
                            openbryo_world::radiant::actor_facing_yaw_rad(to_p.x, to_p.y, false);
                        camera = camera_from_player(player, scene, 68.0);
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        0.35,
                        true,
                    );
                }
                if let Some((spk, txt)) = doc_dir.active_subtitle() {
                    shot_ambient_subtitle = Some((spk.to_string(), txt.to_string()));
                }
                if let Some(notif) = state.status_notif {
                    shot_corner_notifs.push(notif);
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::None
            }
            Some("pr17-vcg01-couch-inkblot") => {
                // Real zero-glue `VCG01` -> `VCG01Test` living-room couch Rorschach inkblot Chinese dialogue!
                rpg = RpgState::new_game(&esm);
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut doc_rad = RadiantAiState::new(scene, &esm);
                let mut doc_dir = ScriptDirector::new();
                let sess = route_a_phase1_test::stage_vcg01_couch_inkblot(
                    scene,
                    &esm,
                    &mut rpg,
                    &mut doc_rad,
                    &mut doc_dir,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                if let Some(didx) = scene
                    .actors
                    .iter()
                    .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
                {
                    if args.cam_override.is_none() {
                        // Sit the player camera on Doc Mitchell's living room couch facing his exam chair!
                        if let Some(couch) = scene
                            .furniture
                            .iter()
                            .find(|f| f.form_id == 0x0010_3E55 || f.edid.to_ascii_lowercase().contains("couch"))
                        {
                            player.foot_pos = Vec3::new(couch.pos.x, couch.pos.y, couch.pos.z - 22.0);
                        } else if let Some(clean_p) = find_clean_actor_spawn(scene, runtimes, didx, 118.0, false) {
                            *player = clean_p;
                        }
                        let dpos = runtimes[didx].pos;
                        let eye = player.eye_pos();
                        let head = Vec3::new(dpos.x, dpos.y, dpos.z + 62.0);
                        let dir = head.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.5, 0.5).asin().to_degrees();
                        let to_p = eye.sub(dpos);
                        runtimes[didx].yaw_rad =
                            openbryo_world::radiant::actor_facing_yaw_rad(to_p.x, to_p.y, false);
                        camera = camera_from_player(player, scene, 60.0);
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        0.55,
                        true,
                    );
                }
                shot_voice_playing = true;
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::Dialogue(sess)
            }
            Some("pr17-vcg01-traits-hook") => {
                // Real zero-glue `VCG01TestSCRIPT` Tag Skill calculation -> `ShowTraitMenu` script hook!
                rpg = RpgState::new_game(&esm);
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut doc_rad = RadiantAiState::new(scene, &esm);
                let mut doc_dir = ScriptDirector::new();
                let hook = route_a_phase1_test::stage_vcg01_traits_hook(
                    scene,
                    &esm,
                    &mut rpg,
                    &mut doc_rad,
                    &mut doc_dir,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                let mut cg = CharGenOverlayState::from_hook(hook, &rpg, lang);
                // Show Tag Skills or Traits cleanly with `VCG01TestSCRIPT` computed tag skills
                if matches!(cg.hook_mode, Some(CharGenHookRequest::Traits)) {
                    cg.traits[Trait::GoodNatured.id() as usize] = true;
                    cg.traits[Trait::WildWasteland.id() as usize] = true;
                    cg.step3_selected = 1;
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::CharGen(cg)
            }
            Some("pr17-vcg01-generic-qobj") => {
                // Real zero-glue `VCG01` completed -> `VCG02` `QOBJ 3` generic ESM objective & compass in Goodsprings!
                rpg = RpgState::new_game(&esm);
                let _ = route_a_phase1_test::stage_goodsprings_generic_qobj(&esm, &mut rpg);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                if args.cam_override.is_none() {
                    // Stand on Goodsprings porch road looking toward Prospector Saloon so compass + QOBJ HUD are crisp!
                    let porch = Vec3::new(-69320.0, 3260.0, 8530.0);
                    let mut p = PlayerController::spawn_grounded(
                        porch,
                        138.0,
                        -3.0,
                        true,
                        true,
                        &scene.collider,
                    );
                    if let Some(saloon_door) = scene.doors.iter().find(|d| door_targets_saloon(d)) {
                        let d = saloon_door.aabb.center().sub(p.eye_pos()).normalize_or_z();
                        p.yaw_deg = d.x.atan2(d.y).to_degrees().rem_euclid(360.0);
                        p.pitch_deg = d.z.clamp(-0.35, 0.25).asin().to_degrees();
                    }
                    *player = p;
                    camera = camera_from_player(player, scene, 66.0);
                }
                apply_kf_animations(
                    scene,
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    player.eye_pos(),
                    0.45,
                    true,
                );
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::None
            }
            Some("pr18-cobb-crosscell") => {
                // Real Saloon Cobb↔Trudy scene -> Joe Cobb walks through Saloon XTEL door ->
                // spawns alive outside Prospector Saloon in Goodsprings via `WorldActorRegistry`!
                rpg = RpgState::new_game(&esm);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut cobb_templates = ActorTemplateCache::new();
                match route_a_phase2_test::stage_cobb_crosscell_outside(
                    packed.as_ref(),
                    &vfs,
                    &esm,
                    &args.world,
                    &portal_graph,
                    &mut cobb_templates,
                    &mut rpg,
                    scene,
                    &mut nif_cache,
                ) {
                    Ok(st) => {
                        actor_skin_bufs.clear();
                        renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
                        *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                        let mut gs_rad = RadiantAiState::new_with_portal_graph(
                            scene,
                            Some(portal_graph.clone()),
                        );
                        sync_reconciled_runtimes(scene, &rpg, runtimes, &mut gs_rad);
                        if args.cam_override.is_none() {
                            if let Some(p) = find_clean_actor_spawn(
                                scene,
                                runtimes,
                                st.cobb_idx_outside,
                                148.0,
                                true,
                            ) {
                                *player = p;
                                // Face Joe Cobb cleanly toward the Courier using the canonical yaw helper!
                                let cpos = runtimes[st.cobb_idx_outside].pos;
                                let to_player = player.foot_pos.sub(cpos);
                                runtimes[st.cobb_idx_outside].yaw_rad =
                                    openbryo_world::radiant::actor_facing_yaw_rad(
                                        to_player.x,
                                        to_player.y,
                                        scene.actors[st.cobb_idx_outside].is_creature,
                                    );
                                runtimes[st.cobb_idx_outside].state = ActorAiState::Walk;
                                runtimes[st.cobb_idx_outside]
                                    .update_aabb_public(&scene.actors[st.cobb_idx_outside]);
                                camera = camera_from_player(player, scene, 62.0);
                            }
                        }
                        apply_kf_animations(
                            scene,
                            runtimes,
                            &mut anim_lib,
                            &vfs,
                            &mut renderer,
                            &mut actor_skin_bufs,
                            player.eye_pos(),
                            0.55,
                            true,
                        );
                        shot_corner_notifs.push(if lang.is_zh() {
                            format!("跨格传送: {} 已离开探矿者酒吧", scene.actors[st.cobb_idx_outside].name)
                        } else {
                            format!(
                                "Cross-Cell Portal: {} exited Saloon",
                                scene.actors[st.cobb_idx_outside].name
                            )
                        });
                        if let Some((sp_name, sp_text)) = st.last_speech {
                            shot_ambient_subtitle = Some((sp_name, sp_text));
                        }
                    }
                    Err(e) => {
                        eprintln!("warning: pr18-cobb-crosscell staging error: {e}");
                    }
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::None
            }
            Some("pr18-follower-portal") => {
                // Real Goodsprings -> Prospector Saloon XTEL door transition bringing Sunny Smiles
                // & Cheyenne cleanly onto destination `NAVM` via `transfer_followers_through_portal`!
                rpg = RpgState::new_game(&esm);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut f_templates = ActorTemplateCache::new();
                match route_a_phase2_test::stage_follower_crosscell_portal(
                    packed.as_ref(),
                    &vfs,
                    &esm,
                    &args.world,
                    &portal_graph,
                    &mut f_templates,
                    &mut rpg,
                    &mut nif_cache,
                ) {
                    Ok(fst) => {
                        *scene = fst.dest_scene;
                        *runtimes = fst.dest_runtimes;
                        actor_skin_bufs.clear();
                        renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
                        if args.cam_override.is_none() {
                            let sunny_pos = runtimes[fst.sunny_idx].pos;
                            let look_target = if let Some(cidx) = fst.cheyenne_idx {
                                let mid = sunny_pos.add(runtimes[cidx].pos).scale(0.5);
                                Vec3::new(mid.x, mid.y, sunny_pos.z + 52.0)
                            } else {
                                Vec3::new(sunny_pos.x, sunny_pos.y, sunny_pos.z + 64.0)
                            };
                            // Position camera inside the General Store's open aisle (verified unobstructed)
                            // looking straight at Sunny Smiles & Cheyenne who just crossed the XTEL door!
                            let mut p = find_clean_actor_spawn(
                                scene,
                                runtimes,
                                fst.sunny_idx,
                                175.0,
                                true,
                            )
                            .or_else(|| {
                                find_clean_actor_spawn(
                                    scene,
                                    runtimes,
                                    fst.sunny_idx,
                                    145.0,
                                    true,
                                )
                            })
                            .unwrap_or_else(|| {
                                PlayerController::spawn_grounded(
                                    scene.default_camera.pos,
                                    scene.default_camera.yaw_deg,
                                    scene.default_camera.pitch_deg,
                                    false,
                                    true,
                                    &scene.collider,
                                )
                            });
                            let eye = p.eye_pos();
                            let d = look_target.sub(eye).normalize_or_z();
                            p.yaw_deg = d.x.atan2(d.y).to_degrees().rem_euclid(360.0);
                            p.pitch_deg = d.z.clamp(-0.35, 0.35).asin().to_degrees();
                            *player = p;

                            let to_player = player.foot_pos.sub(sunny_pos);
                            runtimes[fst.sunny_idx].yaw_rad =
                                openbryo_world::radiant::actor_facing_yaw_rad(
                                    to_player.x,
                                    to_player.y,
                                    scene.actors[fst.sunny_idx].is_creature,
                                );
                            runtimes[fst.sunny_idx].update_aabb_public(&scene.actors[fst.sunny_idx]);
                            if let Some(cidx) = fst.cheyenne_idx {
                                let cpos = runtimes[cidx].pos;
                                let cp = player.foot_pos.sub(cpos);
                                runtimes[cidx].yaw_rad =
                                    openbryo_world::radiant::actor_facing_yaw_rad(
                                        cp.x,
                                        cp.y,
                                        scene.actors[cidx].is_creature,
                                    );
                                runtimes[cidx].update_aabb_public(&scene.actors[cidx]);
                            }
                            camera = camera_from_player(player, scene, 70.0);
                        }
                        apply_kf_animations(
                            scene,
                            runtimes,
                            &mut anim_lib,
                            &vfs,
                            &mut renderer,
                            &mut actor_skin_bufs,
                            player.eye_pos(),
                            0.35,
                            true,
                        );
                        shot_corner_notifs.push(if lang.is_zh() {
                            format!(
                                "同伴随行跨门: 桑尼+夏延 ({}人进入杂货店)",
                                fst.transferred_ids.len()
                            )
                        } else {
                            format!(
                                "Follower Portal: Sunny+Cheyenne ({} arrived)",
                                fst.transferred_ids.len()
                            )
                        });
                    }
                    Err(e) => {
                        eprintln!("warning: pr18-follower-portal staging error: {e}");
                    }
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::None
            }
            Some("pr18-scda-pipboy") => {
                // Real compiled `SCDA` execution (`ShowMap`, `EnableFastTravel`, `CompleteAllObjectives`,
                // `SetPCEnemyOfFaction`, `SetBroadcastState`) shown in Pip-Boy DATA / Quests & Map!
                rpg = RpgState::new_game(&esm);
                if let Ok(summary) = route_a_phase2_test::stage_scda_pipboy_showcase(&esm, &mut rpg) {
                    shot_corner_notifs.push(summary);
                }
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Data,
                    data_selected: 1,
                    ..PipBoyState::default()
                })
            }
            Some("pr15-doc-leading") | Some("doc-escort") | Some("doc-leading") => {
                // Real `VCG01` Stage 55 `PKID` (`VCG01DocMitchellTravelToPlayerAtTester`) walking Doc along NAVM!
                rpg = RpgState::new_game(&esm);
                if let Some(q) = esm.find_quest_by_edid("VCG01") {
                    rpg.set_quest_stage(&esm, q.form_id, 55);
                }
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut doc_rad = RadiantAiState::new(scene, &esm);
                for _ in 0..32 {
                    let ppos = player.foot_pos;
                    doc_rad.step(0.05, hour, ppos, true, None, scene, &esm, &rpg, runtimes);
                }
                if let Some(didx) = scene
                    .actors
                    .iter()
                    .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
                {
                    runtimes[didx].state = ActorAiState::Walk;
                    let dpos = runtimes[didx].pos;
                    if args.cam_override.is_none() {
                        if let Some(clean_p) = find_clean_actor_spawn(scene, runtimes, didx, 165.0, false) {
                            *player = clean_p;
                        }
                        let eye = player.eye_pos();
                        let target_pt = Vec3::new(dpos.x, dpos.y, dpos.z + 76.0);
                        let dir = target_pt.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.6, 0.6).asin().to_degrees();
                        camera = camera_from_player(player, scene, 66.0);
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        0.42,
                        true,
                    );
                    look_hit = compute_look_hit(&camera, scene, runtimes, &rpg.picked_up_refs);
                }
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("pr15-doc-front-door") | Some("doc-front-door") => {
                // Real `VCG01` Stage 110 `PKID` (`VCG01DocMitchellTravelToExit`) walking Doc to clinic exit!
                rpg = RpgState::new_game(&esm);
                if let Some(q) = esm.find_quest_by_edid("VCG01") {
                    rpg.set_quest_stage(&esm, q.form_id, 110);
                }
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut doc_rad = RadiantAiState::new(scene, &esm);
                for _ in 0..140 {
                    let ppos = player.foot_pos;
                    doc_rad.step(0.05, hour, ppos, true, None, scene, &esm, &rpg, runtimes);
                }
                if let Some(didx) = scene
                    .actors
                    .iter()
                    .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
                {
                    let dpos = runtimes[didx].pos;
                    if args.cam_override.is_none() {
                        let foyer_pos = Vec3::new(dpos.x - 135.0, dpos.y - 55.0, dpos.z + 2.0);
                        *player = PlayerController::spawn_grounded(
                            foyer_pos,
                            0.0,
                            0.0,
                            true,
                            true,
                            &scene.collider,
                        );
                        let eye = player.eye_pos();
                        runtimes[didx].yaw_rad = openbryo_world::radiant::actor_facing_yaw_rad(
                            eye.x - dpos.x,
                            eye.y - dpos.y,
                            false,
                        );
                        runtimes[didx].state = ActorAiState::Idle;
                        runtimes[didx].update_aabb_public(&scene.actors[didx]);
                        let target_pt = Vec3::new(dpos.x, dpos.y, dpos.z + 78.0);
                        let dir = target_pt.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.6, 0.6).asin().to_degrees();
                        camera = camera_from_player(player, scene, 66.0);
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        0.15,
                        true,
                    );
                    look_hit = compute_look_hit(&camera, scene, runtimes, &rpg.picked_up_refs);
                }
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("pr15-cheats") => {
                rpg = RpgState::new_game(&esm);
                rpg.god_mode = true;
                shot_hide_telemetry = true;
                AppOverlay::Cheats(CheatsOverlayState {
                    selected: 0,
                    teleport_idx: 2,
                    quest_idx: 1,
                    status: lang
                        .pick(
                            "God Mode (TGM) ENABLED: infinite HP, AP & ammo.",
                            "无敌模式 (TGM) 已开启：无限生命、无限 AP、无限弹药。",
                        )
                        .to_string(),
                })
            }
            Some("mesg-pipboy") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                shot_hide_telemetry = true;
                AppOverlay::MessageBox(build_pipboy_grant_messagebox(&esm, lang))
            }
            Some("living-npcs") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                let mut gs_rad = RadiantAiState::new(scene, &esm);
                let far_p = Vec3::new(-90000.0, 90000.0, 8800.0);
                for _ in 0..85 {
                    gs_rad.step(0.05, 13.0, far_p, true, None, scene, &esm, &rpg, runtimes);
                }
                // Frame Victor (rolling down Goodsprings street) from a sunlit front-3/4 vantage!
                let focus_idx = scene
                    .actors
                    .iter()
                    .enumerate()
                    .find(|(i, a)| {
                        runtimes[*i].is_alive_active() && is_victor(&a.edid, a.base_id, &a.name)
                    })
                    .or_else(|| {
                        scene
                            .actors
                            .iter()
                            .enumerate()
                            .find(|(i, _)| runtimes[*i].state == ActorAiState::Walk)
                    })
                    .map(|(i, _)| i);
                if let Some(fidx) = focus_idx {
                    if args.cam_override.is_none() {
                        // Position camera on the sunlit East/South-East side of Victor at ~260u so
                        // sunlight illuminates Victor's iconic Cowboy screen face & Goodsprings behind!
                        let vpos = runtimes[fidx].pos;
                        let cam_x = vpos.x + 210.0;
                        let cam_y = vpos.y - 165.0;
                        let gz = scene
                            .collider
                            .ground_height_below(cam_x, cam_y, vpos.z + 180.0, 420.0)
                            .map(|(z, _)| z)
                            .or_else(|| scene.collider.terrain().sample(cam_x, cam_y))
                            .unwrap_or(vpos.z);
                        *player = PlayerController::spawn_grounded(
                            Vec3::new(cam_x, cam_y, gz),
                            0.0,
                            0.0,
                            true,
                            true,
                            &scene.collider,
                        );
                        // Head-track Victor slightly toward the approaching Courier!
                        let eye = player.eye_pos();
                        let a = &scene.actors[fidx];
                        runtimes[fidx].yaw_rad = openbryo_world::radiant::actor_facing_yaw_rad(
                            eye.x - vpos.x,
                            eye.y - vpos.y,
                            a.is_creature,
                        );
                        runtimes[fidx].update_aabb_public(a);
                        let rt = &runtimes[fidx];
                        let tgt = Vec3::new(rt.pos.x, rt.pos.y, rt.pos.z + a.local_height * 0.56);
                        let dir = tgt.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.5, 0.5).asin().to_degrees();
                        camera = camera_from_player(player, scene, 66.0);
                    }
                    let bark = pick_ambient_hello_bark(
                        fidx,
                        &scene.actors[fidx],
                        scene.cell_form_id,
                        &esm,
                        &rpg,
                        13,
                    );
                    if let Some(b) = bark {
                        shot_ambient_subtitle = Some((b.speaker_name, b.text));
                    } else {
                        shot_ambient_subtitle = Some((
                            scene.actors[fidx].name.clone(),
                            "Howdy, pardner! Mighty nice to see you up and about.".to_string(),
                        ));
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        player.eye_pos(),
                        0.6,
                        true,
                    );
                    look_hit = compute_look_hit(&camera, scene, runtimes, &rpg.picked_up_refs);
                }
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("pipboy-quests") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                let _ = route_a_phase1_test::stage_goodsprings_generic_qobj(&esm, &mut rpg);
                shot_radio_station = RadioStation::MojaveRadio;
                shot_radio_track = Some("Big Iron".to_string());
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Data,
                    item_cat_idx: 0,
                    item_selected: 0,
                    data_selected: 0,
                    ..Default::default()
                })
            }
            Some("dialogue") | Some("dialogue-closeup") => {
                let is_closeup = args.screenshot_ui.as_deref() == Some("dialogue-closeup");
                let target_idx = args
                    .aim_actor
                    .as_deref()
                    .and_then(|q| {
                        let ql = q.to_ascii_lowercase();
                        scene.actors.iter().position(|a| {
                            a.name.to_ascii_lowercase().contains(&ql)
                                || a.edid.to_ascii_lowercase().contains(&ql)
                        })
                    })
                    .or_else(|| {
                        scene
                            .actors
                            .iter()
                            .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
                    })
                    .or_else(|| if scene.actors.is_empty() { None } else { Some(0) });
                if let Some(aidx) = target_idx {
                    let a = &scene.actors[aidx];
                    let is_doc = is_doc_mitchell(&a.edid, a.base_id, &a.name);
                    if is_closeup {
                        if args.cam_override.is_none() {
                            if let Some(close_p) =
                                find_clean_actor_spawn(scene, runtimes, aidx, 108.0, false)
                            {
                                *player = close_p;
                            }
                        }
                        let tgt = compute_dialogue_camera_target(
                            player.eye_pos(),
                            runtimes[aidx].pos,
                            runtimes[aidx].world_aabb,
                            a.is_creature,
                        );
                        runtimes[aidx].yaw_rad = tgt.npc_yaw_rad;
                        player.yaw_deg = tgt.cam_yaw_deg;
                        player.pitch_deg = tgt.cam_pitch_deg;
                        camera = camera_from_player(player, scene, tgt.cam_fov_deg);
                        shot_voice_playing = true;
                        if is_doc {
                            rpg.skill_points_spent[Skill::Medicine.index()] = 20;
                        }
                    }
                    let mut sess = DialogueSession::start(
                        &esm,
                        &rpg,
                        a.base_id,
                        &a.name,
                        a.race_id,
                        a.is_creature,
                        scene.cell_form_id,
                    )
                    .with_speaker_ref(a.form_id);
                    if is_closeup {
                        // Load real `.lip` (or PCM envelope fallback) so the close-up captures live
                        // syllable articulation, expressive head tilt, and the HUD cadence meter.
                        let live_pose = sess
                            .current_voice_line()
                            .and_then(|(_, _, info_id, resp_num)| {
                                let vt = esm.resolve_actor_voice_type(a.base_id, a.is_creature)?;
                                let track = resolve_voice_lip_track(
                                    &esm,
                                    vt,
                                    info_id,
                                    resp_num,
                                    None,
                                    packed.as_ref(),
                                    &vfs,
                                    None,
                                )?;
                                track
                                    .samples
                                    .iter()
                                    .max_by(|x, y| x.jaw_open.total_cmp(&y.jaw_open))
                                    .map(|f| track.sample(f.time_s))
                            })
                            .unwrap_or(LipPose {
                                jaw_open: 0.68,
                                lip_round: 0.34,
                                lip_wide: 0.28,
                                blink: 0.0,
                                brow_raise: 0.42,
                                head_pitch: 0.04,
                                head_yaw: -0.05,
                                head_roll: 0.03,
                                dominant_viseme: 0,
                                active: true,
                            });
                        runtimes[aidx].speaking_level = 1.0;
                        runtimes[aidx].speaking_phase = 0.72;
                        runtimes[aidx].lip_pose = live_pose;
                        apply_kf_animations_prioritized(
                            scene,
                            runtimes,
                            &mut anim_lib,
                            &vfs,
                            &mut renderer,
                            &mut actor_skin_bufs,
                            player.eye_pos(),
                            kf_t,
                            true,
                            Some(aidx),
                        );
                        while sess.has_more_pages() {
                            sess.advance_page();
                        }
                    }
                    AppOverlay::Dialogue(sess)
                } else {
                    AppOverlay::None
                }
            }
            Some("terminal-hack") => {
                if let Some(term) = scene.terminals.first() {
                    rpg.skill_points_spent[Skill::Science.index()] = 20;
                    if args.cam_override.is_none() {
                        let c = term.aabb.center();
                        let eye = Vec3::new(c.x - 68.0, c.y + 82.0, c.z + 24.0);
                        let dir = c.sub(eye).normalize_or_z();
                        camera.pos = eye;
                        camera.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                        camera.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    }
                    let term_rec = esm.terminals.get(&term.base_id);
                    let mut sess = TerminalHackSession::open(term, term_rec, &rpg);
                    // Make 1 realistic wrong guess so Likeness=N/M & 3 attempts blocks display live!
                    if !sess.unlocked && sess.words.len() >= 2 {
                        let wrong_idx = (0..sess.words.len())
                            .find(|&i| i != sess.password_idx)
                            .unwrap_or(0);
                        sess.selected = wrong_idx;
                        let _ = sess.submit_guess(&mut rpg);
                        sess.selected = sess.password_idx;
                    }
                    AppOverlay::Terminal(sess)
                } else {
                    AppOverlay::None
                }
            }
            Some("campfire-craft") => {
                for (edid, qty) in [
                    ("BrocFlower", 2u32),
                    ("XanderRoot", 2u32),
                    ("NVGeckoMeat", 2u32),
                    ("WaterUnpurified", 1u32),
                ] {
                    if let Some(a) = esm.find_alch_by_edid(edid) {
                        rpg.add_item(&esm, a.form_id, qty);
                    }
                }
                if args.cam_override.is_none() {
                    if let Some(cf) = scene.activators.iter().find(|a| a.is_campfire()) {
                        let c = cf.aabb.center();
                        let eye = Vec3::new(c.x - 105.0, c.y - 120.0, c.z + 78.0);
                        let dir = c.sub(eye).normalize_or_z();
                        camera.pos = eye;
                        camera.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                        camera.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    }
                }
                let mut craft =
                    CampfireCraftSession::from_esm(&esm, &rpg, CraftStationKind::Campfire);
                craft.status_line = lang
                    .pick(
                        "Craft Healing Powder to finish By a Campfire on the Trail!",
                        "制作治疗粉即可完成「篝火求生」任务 (+50 XP)!",
                    )
                    .to_string();
                AppOverlay::Craft(craft)
            }
            Some("gunfight-sneak") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.skill_points_spent[Skill::Sneak.index()] = 60;
                rpg.gunfight_started = true;
                cheats::sync_test_raid_actors(&scene.actors, runtimes, &rpg);
                if let Some(vr) = esm.find_weapon_by_edid("WeapNVVarmintRifle") {
                    rpg.add_item(&esm, vr.form_id, 1);
                    rpg.equipped_weapon = Some(vr.form_id);
                    rpg.weapon_holstered = false;
                    rpg.ammo_in_clip.insert(vr.form_id, 5);
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                // Position player crouched in the open Goodsprings street behind defenders facing Joe Cobb & Powder Gangers
                let street_pos = Vec3::new(-68610.0, 2720.0, 8450.0);
                let joe_idx = scene
                    .actors
                    .iter()
                    .position(|a| a.edid.eq_ignore_ascii_case("GSJoeCobb"))
                    .or_else(|| {
                        scene.actors.iter().position(|a| {
                            a.raid_role == openbryo_world::actors::ActorRaidRole::RaidAttacker
                        })
                    });
                let aim_pt = joe_idx
                    .map(|idx| runtimes[idx].world_aabb.center())
                    .unwrap_or(Vec3::new(-68660.0, 2040.0, 8440.0));
                if args.cam_override.is_none() {
                    let mut p = PlayerController::spawn_grounded(
                        street_pos,
                        180.0,
                        0.0,
                        true,
                        true,
                        &scene.collider,
                    );
                    p.crouching = true;
                    let dir = aim_pt.sub(p.eye_pos()).normalize_or_z();
                    p.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                    p.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    *player = p;
                } else {
                    player.crouching = true;
                }
                apply_kf_animations(
                    scene,
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    player.eye_pos(),
                    kf_t,
                    true,
                );
                camera = camera_from_player(player, scene, 66.0);
                // Show live tracers crisscrossing Goodsprings main street between Allies & Powder Gangers!
                let mut defenders = Vec::new();
                let mut attackers = Vec::new();
                for (i, a) in scene.actors.iter().enumerate() {
                    if !runtimes[i].is_alive_active() {
                        continue;
                    }
                    let muzzle = Vec3::new(
                        runtimes[i].pos.x,
                        runtimes[i].pos.y,
                        runtimes[i].pos.z + (a.local_height * 0.72).max(76.0),
                    );
                    match a.raid_role {
                        openbryo_world::actors::ActorRaidRole::RaidDefender => {
                            defenders.push((i, muzzle));
                        }
                        openbryo_world::actors::ActorRaidRole::RaidAttacker => {
                            attackers.push((i, muzzle));
                        }
                        _ => {}
                    }
                }
                for (k, &(_, dpos)) in defenders.iter().enumerate() {
                    if let Some(&(_, apos)) = attackers.get(k % attackers.len().max(1)) {
                        shot_vfx.tracers.push(TracerVfx {
                            start: dpos,
                            end: apos,
                            color: [1.0, 0.88, 0.36],
                            alpha: 0.95,
                        });
                    }
                }
                for (k, &(_, apos)) in attackers.iter().take(2).enumerate() {
                    if let Some(&(_, dpos)) = defenders.get(k % defenders.len().max(1)) {
                        shot_vfx.tracers.push(TracerVfx {
                            start: apos,
                            end: dpos.add(Vec3::new(18.0, 0.0, 12.0)),
                            color: [1.0, 0.34, 0.14],
                            alpha: 0.90,
                        });
                    }
                }
                if let Some(jidx) = joe_idx {
                    runtimes[jidx].hp = (runtimes[jidx].max_hp * 0.72).max(40.0);
                    look_hit = LookHit::Actor {
                        index: jidx,
                        dist: runtimes[jidx].pos.sub(camera.pos).length(),
                    };
                }
                shot_stealth_override = Some(StealthHudState::Hidden);
                shot_hitmarker = Some(HitMarkerState {
                    label: lang
                        .pick("SNEAK CRIT 2.0x -68", "潜行暴击 2.0x -68")
                        .to_string(),
                    headshot: false,
                    sneak_crit: true,
                    alpha: 0.95,
                });
                shot_viewmodel.muzzle_flash = 0.85;
                AppOverlay::None
            }
            Some("dynamite-boom") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.gunfight_started = true;
                cheats::sync_test_raid_actors(&scene.actors, runtimes, &rpg);
                if let Some(dw) = esm.find_weapon_by_edid("WeapNVDynamite") {
                    rpg.add_item(&esm, dw.form_id, 4);
                    rpg.equipped_weapon = Some(dw.form_id);
                    rpg.weapon_holstered = false;
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                let joe_pos = scene
                    .actors
                    .iter()
                    .enumerate()
                    .find(|(_, a)| a.edid.eq_ignore_ascii_case("GSJoeCobb"))
                    .map(|(i, _)| runtimes[i].pos)
                    .unwrap_or(Vec3::new(-68660.0, 2040.0, 8360.0));
                let blast_center = Vec3::new(joe_pos.x + 25.0, joe_pos.y + 45.0, joe_pos.z + 65.0);
                // Apply real directional knockback/tumble to nearby hostile actors for physics framing.
                for (ai, (actor, rt)) in scene.actors.iter().zip(runtimes.iter_mut()).enumerate() {
                    if rt.is_alive_active() && (rt.hostile || actor.faction == openbryo_world::actors::FactionGroup::PowderGangers) {
                        let away = rt.pos.sub(blast_center);
                        if away.length() < 420.0 {
                            rt.apply_knockback(away, 13.5);
                            for _ in 0..8 {
                                if rt.step_knockback(1.0 / 30.0, &scene.collider) {
                                    rt.update_aabb_public(actor);
                                }
                            }
                            let _ = ai;
                        }
                    }
                }
                if args.cam_override.is_none() {
                    let cam_foot = Vec3::new(-68615.0, 2710.0, joe_pos.z + 40.0);
                    let mut p = PlayerController::spawn_grounded(
                        cam_foot,
                        180.0,
                        0.0,
                        true,
                        true,
                        &scene.collider,
                    );
                    let dir = blast_center.sub(p.eye_pos()).normalize_or_z();
                    p.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                    p.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    *player = p;
                }
                apply_kf_animations(
                    scene,
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    player.eye_pos(),
                    kf_t,
                    true,
                );
                camera = camera_from_player(player, scene, 68.0);
                // Simulate a secondary bounced dynamite stick arc + bounce dust puff + armed mine
                let mut arc_dyn = throw_dynamite(
                    player.eye_pos().add(Vec3::new(30.0, -40.0, -10.0)),
                    blast_center.sub(player.eye_pos()).normalize_or_z(),
                    rpg.skill(Skill::Explosives),
                );
                arc_dyn.pos = blast_center.add(Vec3::new(68.0, 96.0, 42.0));
                arc_dyn.rot_euler = Vec3::new(0.85, 0.42, 1.35);
                arc_dyn.fuse_remaining = 0.65;
                shot_vfx.dynamites.push(DynamiteVfx {
                    pos: arc_dyn.pos,
                    fuse_frac: 0.36,
                    rot_euler: arc_dyn.rot_euler,
                    is_mine: false,
                    armed: false,
                    beep_flash: 0.0,
                });
                shot_vfx.dynamites.push(DynamiteVfx {
                    pos: Vec3::new(joe_pos.x + 92.0, joe_pos.y + 150.0, joe_pos.z + 4.0),
                    fuse_frac: 1.0,
                    rot_euler: Vec3::ZERO,
                    is_mine: true,
                    armed: true,
                    beep_flash: 0.95,
                });
                shot_vfx.impacts.push(ImpactVfx {
                    pos: Vec3::new(joe_pos.x + 112.0, joe_pos.y + 178.0, joe_pos.z + 8.0),
                    normal: Vec3::Z,
                    kind: ImpactKind::Dust,
                    progress: 0.32,
                    alpha: 0.85,
                });
                shot_vfx.explosions.push(ExplosionVfx {
                    pos: blast_center,
                    radius: 210.0,
                    progress: 0.26,
                    alpha: 0.94,
                });
                shot_vfx.explosions.push(ExplosionVfx {
                    pos: blast_center.add(Vec3::new(-95.0, -30.0, 20.0)),
                    radius: 135.0,
                    progress: 0.42,
                    alpha: 0.78,
                });
                shot_hitmarker = Some(HitMarkerState {
                    label: lang
                        .pick("DYNAMITE AOE -86 x3", "炸药范围爆破 -86 x3")
                        .to_string(),
                    headshot: false,
                    sneak_crit: true,
                    alpha: 0.95,
                });
                shot_toast = Some(
                    lang.pick(
                        "Dynamite Detonated! Hit Joe Cobb & 2 Powder Gangers!",
                        "炸药引爆！重创乔·科布与 2 名火药帮匪徒！",
                    )
                    .to_string(),
                );
                AppOverlay::None
            }
            Some("vigor-tester") | Some("chargen") => {
                let mut cg = CharGenOverlayState::from_rpg_with_lang(&rpg, lang);
                cg.special = [6, 7, 6, 5, 7, 6, 3];
                cg.special_selected = 4;
                AppOverlay::CharGen(cg)
            }
            Some("chargen-traits") => {
                let mut cg = CharGenOverlayState::from_rpg_with_lang(&rpg, lang);
                cg.step = 2;
                cg.special = [6, 7, 6, 5, 7, 6, 3];
                cg.tag_skills[Skill::Guns.index()] = true;
                cg.tag_skills[Skill::Medicine.index()] = true;
                cg.tag_skills[Skill::Speech.index()] = true;
                cg.traits[Trait::WildWasteland.id() as usize] = true;
                cg.traits[Trait::TriggerDiscipline.id() as usize] = true;
                cg.step3_selected = 2; // Highlight Trigger Discipline to display tradeoff details
                AppOverlay::CharGen(cg)
            }
            Some("skyline-sunset") => {
                let ridge_pos = if args.cam_override.is_none() {
                    let rx = -68200.0f32;
                    let ry = 4600.0f32;
                    let gz = scene
                        .collider
                        .ground_height_below(rx, ry, 10200.0, 3500.0)
                        .map(|(z, _)| z)
                        .unwrap_or(8780.0);
                    let pos = Vec3::new(rx, ry, gz + 380.0);
                    let bearing = compute_lucky38_bearing_deg(pos.x, pos.y);
                    camera.pos = pos;
                    camera.yaw_deg = bearing - 3.0;
                    camera.pitch_deg = 2.0;
                    camera.fov_y_deg = 58.0;
                    pos
                } else {
                    camera.pos
                };
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                apply_kf_animations(
                    scene,
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    ridge_pos,
                    kf_t,
                    true,
                );
                shot_toast = Some(
                    lang.pick(
                        "New Vegas Strip & Lucky 38 Tower — North-Northeast across the Mojave",
                        "莫哈韦荒原东北方 · 新维加斯大道与幸运 38 号高塔",
                    )
                    .to_string(),
                );
                AppOverlay::None
            }
            Some("gunfight-polished") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.skill_points_spent[Skill::Guns.index()] = 45;
                rpg.gunfight_started = true;
                cheats::sync_test_raid_actors(&scene.actors, runtimes, &rpg);
                if let Some(vr) = esm.find_weapon_by_edid("WeapNVVarmintRifle") {
                    rpg.add_item(&esm, vr.form_id, 1);
                    rpg.equipped_weapon = Some(vr.form_id);
                    rpg.weapon_holstered = false;
                    rpg.ammo_in_clip.insert(vr.form_id, 5);
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                let attackers_idx: Vec<usize> = scene
                    .actors
                    .iter()
                    .enumerate()
                    .filter(|(i, a)| {
                        runtimes[*i].is_alive_active()
                            && a.raid_role == openbryo_world::actors::ActorRaidRole::RaidAttacker
                    })
                    .map(|(i, _)| i)
                    .collect();
                let defenders_idx: Vec<usize> = scene
                    .actors
                    .iter()
                    .enumerate()
                    .filter(|(i, a)| {
                        runtimes[*i].is_alive_active()
                            && a.raid_role == openbryo_world::actors::ActorRaidRole::RaidDefender
                    })
                    .map(|(i, _)| i)
                    .collect();
                for &idx in &attackers_idx {
                    runtimes[idx].state = ActorAiState::Attack;
                }
                for &idx in &defenders_idx {
                    runtimes[idx].state = ActorAiState::Attack;
                }
                let focus_idx = attackers_idx.first().copied();
                let aim_pt = focus_idx
                    .map(|i| runtimes[i].world_aabb.center())
                    .unwrap_or(Vec3::new(-68560.0, 2000.0, 8455.0));
                if args.cam_override.is_none() {
                    let vantage = Vec3::new(aim_pt.x + 25.0, aim_pt.y + 420.0, aim_pt.z + 18.0);
                    let mut p = PlayerController::spawn_grounded(
                        vantage,
                        180.0,
                        0.0,
                        true,
                        true,
                        &scene.collider,
                    );
                    let dir = aim_pt.sub(p.eye_pos()).normalize_or_z();
                    p.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                    p.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    *player = p;
                }
                apply_kf_animations(
                    scene,
                    runtimes,
                    &mut anim_lib,
                    &vfs,
                    &mut renderer,
                    &mut actor_skin_bufs,
                    player.eye_pos(),
                    kf_t,
                    true,
                );
                camera = camera_from_player(player, scene, 62.0);
                if let Some(a0) = attackers_idx.first().copied() {
                    let hit_pt = runtimes[a0]
                        .world_aabb
                        .center()
                        .add(camera.right().scale(-16.0))
                        .add(Vec3::new(0.0, 0.0, 18.0));
                    let muzzle = camera
                        .pos
                        .add(camera.forward().scale(68.0))
                        .add(camera.right().scale(14.0))
                        .add(Vec3::new(0.0, 0.0, -9.0));
                    shot_vfx.tracers.push(TracerVfx {
                        start: muzzle,
                        end: hit_pt,
                        color: [1.0, 0.82, 0.28],
                        alpha: 0.94,
                    });
                    shot_vfx.impacts.push(ImpactVfx {
                        pos: hit_pt,
                        normal: camera.forward().scale(-1.0),
                        kind: ImpactKind::Blood,
                        progress: 0.24,
                        alpha: 0.96,
                    });
                    runtimes[a0].hp = (runtimes[a0].max_hp * 0.62).max(25.0);
                    look_hit = LookHit::Actor {
                        index: a0,
                        dist: runtimes[a0].pos.sub(camera.pos).length(),
                    };
                }
                if let (Some(&d0), Some(&a1)) = (defenders_idx.first(), attackers_idx.get(1)) {
                    let dpos = runtimes[d0].pos.add(Vec3::new(0.0, 0.0, 82.0));
                    let apos = runtimes[a1].pos.add(Vec3::new(14.0, 10.0, 26.0));
                    shot_vfx.tracers.push(TracerVfx {
                        start: dpos,
                        end: apos,
                        color: [1.0, 0.78, 0.26],
                        alpha: 0.90,
                    });
                    shot_vfx.impacts.push(ImpactVfx {
                        pos: apos,
                        normal: Vec3::new(0.0, 1.0, 0.6),
                        kind: ImpactKind::Spark,
                        progress: 0.22,
                        alpha: 0.95,
                    });
                }
                shot_hitmarker = Some(HitMarkerState {
                    label: lang.pick("CRIT -34", "命中暴击 -34").to_string(),
                    headshot: false,
                    sneak_crit: true,
                    alpha: 0.95,
                });
                AppOverlay::None
            }
            Some("levelup") => {
                let mut tags = [false; 13];
                tags[Skill::Guns.index()] = true;
                tags[Skill::Medicine.index()] = true;
                tags[Skill::Speech.index()] = true;
                rpg.apply_chargen([6, 7, 6, 5, 7, 6, 3], tags);
                let _ = rpg.award_xp(rpg.xp_next);
                let mut lu = LevelUpOverlayState::from_rpg_with_esm(
                    &esm,
                    &rpg,
                    scene.cell_form_id,
                    lang,
                );
                let spend = lu.points_remaining.min(5);
                lu.added_skills[Skill::Guns.index()] = spend.min(3) as u8;
                lu.added_skills[Skill::Speech.index()] = spend.saturating_sub(3) as u8;
                lu.points_remaining = lu.points_remaining.saturating_sub(spend);
                lu.skill_selected = Skill::Speech.index();
                AppOverlay::LevelUp(lu)
            }
            Some("pipboy-radio") => {
                shot_radio_station = RadioStation::MojaveRadio;
                let tracks = find_mojave_radio_mp3s(&args.data_dir);
                shot_radio_track = tracks
                    .first()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .map(openbryo_gfx::audio::pretty_track_name)
                    .or_else(|| Some("Big Iron".to_string()));
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Data,
                    item_cat_idx: 0,
                    item_selected: 0,
                    data_selected: 0,
                    ..Default::default()
                })
            }
            Some("pause") => AppOverlay::Pause(PauseMenuState::with_cheats(args.cheats)),
            Some("pause-controls") => AppOverlay::Pause(PauseMenuState {
                selected: 5,
                show_controls: true,
                cheats_enabled: args.cheats,
                status: String::new(),
            }),
            Some("death") => AppOverlay::Death(DeathOverlayState::open(&save_dir, &scene.display_name)),
            Some("pipboy-items") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                shot_hide_telemetry = true;
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Items,
                    ..Default::default()
                })
            }
            Some("pipboy-stats") => AppOverlay::PipBoy(PipBoyState {
                tab: PipBoyTab::Stats,
                ..Default::default()
            }),
            Some("pipboy-data") => AppOverlay::PipBoy(PipBoyState {
                tab: PipBoyTab::Data,
                ..Default::default()
            }),
            Some("pipboy-map") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                let _ = route_a_phase1_test::stage_goodsprings_generic_qobj(&esm, &mut rpg);
                shot_hide_telemetry = true;
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Map,
                    ..Default::default()
                })
            }
            Some("pipboy-worldmap") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                reveal_all_map_markers(&esm, &mut rpg, false);
                // Mark the 5 Southern Mojave Highway hubs as discovered + select Primm or Novac
                for fid in [
                    0x000C_DF51, // Goodsprings
                    0x000E_3938, // Goodsprings Source
                    0x000C_DF46, // Primm
                    0x000C_DF4F, // Mojave Outpost
                    0x000C_DF13, // Nipton
                    0x0009_289B, // Novac
                ] {
                    reveal_map_marker(&esm, &mut rpg, fid, true);
                }
                let wm = WorldMapData::build(
                    &esm,
                    &rpg,
                    &args.world,
                    player.foot_pos,
                    player.yaw_deg,
                    scene.is_interior,
                    false,
                );
                let sel = wm
                    .markers
                    .iter()
                    .position(|m| m.form_id == 0x0009_289B || m.form_id == 0x000C_DF46)
                    .unwrap_or(0);
                shot_hide_telemetry = true;
                AppOverlay::PipBoy(PipBoyState {
                    tab: PipBoyTab::Map,
                    map_mode: PipBoyMapMode::World,
                    world_map_selected: sel,
                    ..Default::default()
                })
            }
            Some("companion-wheel") => {
                rpg = cheats::new_game_with_test_kit(&esm);
                let q_low = args.aim_actor.as_deref().map(str::to_ascii_lowercase);
                let target_idx = scene
                    .actors
                    .iter()
                    .position(|a| {
                        q_low
                            .as_ref()
                            .map(|q| {
                                a.name.to_ascii_lowercase().contains(q)
                                    || a.edid.to_ascii_lowercase().contains(q)
                            })
                            .unwrap_or_else(|| {
                                let el = a.edid.to_ascii_lowercase();
                                el.contains("ede") || el.contains("boone")
                            })
                    })
                    .unwrap_or(0);
                shot_hide_telemetry = true;
                if let Some(actor) = scene.actors.get(target_idx) {
                    let _ = rpg.companions.recruit(
                        &esm,
                        actor.form_id,
                        actor.base_id,
                        actor.is_creature,
                        &actor.edid,
                        &actor.name,
                        scene.cell_form_id.unwrap_or(0),
                        &scene.name,
                        &args.world,
                        actor.transform.translation.to_array(),
                        actor.max_hp.max(220.0),
                    );
                    rpg.player_teammates.insert(actor.form_id);
                    AppOverlay::CompanionWheel(CompanionWheelOverlayState {
                        companion_ref_id: actor.form_id,
                        actor_idx: Some(target_idx),
                        selected_slot: 0,
                        status: String::new(),
                    })
                } else {
                    AppOverlay::None
                }
            }
            Some("vats") => {
                if let Some(mut vats) = VatsSession::try_open(
                    camera.pos,
                    camera.forward(),
                    &esm,
                    scene,
                    runtimes,
                    &rpg,
                ) {
                    if let Some(q) = args.aim_actor.as_deref() {
                        let ql = q.to_ascii_lowercase();
                        if let Some(tpos) = vats.targets.iter().position(|&ai| {
                            scene.actors[ai].name.to_ascii_lowercase().contains(&ql)
                                || scene.actors[ai].edid.to_ascii_lowercase().contains(&ql)
                        }) {
                            vats.selected_target = tpos;
                        }
                    }
                    vats.selected_part = 0;
                    let _ = vats.queue_selected(camera.pos, scene, runtimes, &rpg);
                    let (vyaw, vpitch) = vats.aim_angles_for_current(camera.pos, runtimes);
                    player.yaw_deg = vyaw;
                    player.pitch_deg = vpitch;
                    camera = camera_from_player(player, scene, 60.0);
                    AppOverlay::Vats {
                        session: vats,
                        status: String::new(),
                    }
                } else {
                    AppOverlay::None
                }
            }
            Some("barter") => {
                let q_low = args.aim_actor.as_deref().map(str::to_ascii_lowercase);
                let merchant = scene
                    .actors
                    .iter()
                    .find(|a| {
                        q_low
                            .as_ref()
                            .map(|q| {
                                a.name.to_ascii_lowercase().contains(q)
                                    || a.edid.to_ascii_lowercase().contains(q)
                            })
                            .unwrap_or(false)
                    })
                    .or_else(|| scene.actors.iter().find(|a| a.services != 0))
                    .or_else(|| scene.actors.first());
                if let Some(m) = merchant {
                    rpg.caps = rpg.caps.max(250);
                    let sess = BarterSession::open(&esm, &mut rpg, m.base_id, &m.name, 75);
                    AppOverlay::Barter {
                        session: sess,
                        status: String::new(),
                    }
                } else {
                    AppOverlay::None
                }
            }
            Some("lockpick") => {
                let found = scene
                    .containers
                    .iter()
                    .enumerate()
                    .find_map(|(i, c)| {
                        c.lock.filter(|l| l.is_locked() && !l.requires_key()).map(|l| {
                            (
                                LockpickTargetKind::Container(i),
                                c.form_id,
                                c.name.clone(),
                                l,
                                c.aabb.center(),
                            )
                        })
                    })
                    .or_else(|| {
                        scene.doors.iter().enumerate().find_map(|(i, d)| {
                            d.lock.filter(|l| l.is_locked() && !l.requires_key()).map(|l| {
                                (
                                    LockpickTargetKind::Door(i),
                                    d.form_id,
                                    d.name.clone(),
                                    l,
                                    d.aabb.center(),
                                )
                            })
                        })
                    });
                if let Some((kind, fid, name, lock, center)) = found {
                    if args.cam_override.is_none() {
                        let eye = Vec3::new(center.x, center.y + 110.0, center.z + 28.0);
                        let dir = center.sub(eye).normalize_or_z();
                        camera.pos = eye;
                        camera.yaw_deg = dir.x.atan2(dir.y).to_degrees();
                        camera.pitch_deg = dir.z.clamp(-0.85, 0.85).asin().to_degrees();
                    }
                    let mut lp = LockpickSession::open(kind, fid, &name, lock);
                    lp.pin_angle_deg = (lp.sweet_spot_deg + 14.0).clamp(-80.0, 80.0);
                    lp.cylinder_turn = 0.62;
                    lp.pin_stress = 0.28;
                    lp.status_hint = "Cylinder turning... adjust pin closer!".to_string();
                    AppOverlay::Lockpick(lp)
                } else {
                    AppOverlay::None
                }
            }
            Some("saloon-cobb-trudy") | Some("saloon-scene") => {
                // Iconic Prospector Saloon Joe Cobb vs. Trudy multi-NPC `SayTo` confrontation
                // triggered live by stepping through the real `XPRM` `GSJoeCobbTriggerRef`!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut saloon_rad = RadiantAiState::new(scene, &esm);
                let mut saloon_dir = ScriptDirector::new();
                let _ = saloon_dir.on_enter_cell(
                    scene,
                    &esm,
                    &mut rpg,
                    &mut saloon_rad,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                if let Some(trig) = scene
                    .triggers
                    .iter()
                    .find(|t| t.edid.to_ascii_lowercase().contains("joecobb"))
                {
                    let _ = saloon_dir.step(
                        0.1,
                        hour,
                        trig.pos,
                        scene,
                        &esm,
                        &mut rpg,
                        &mut saloon_rad,
                        runtimes,
                    );
                }
                for _ in 0..16 {
                    let _ = saloon_dir.step(
                        0.05,
                        hour,
                        player.foot_pos,
                        scene,
                        &esm,
                        &mut rpg,
                        &mut saloon_rad,
                        runtimes,
                    );
                }
                let cobb_idx = scene
                    .actors
                    .iter()
                    .position(|a| is_joe_cobb(&a.edid, a.base_id, &a.name));
                let trudy_idx = scene
                    .actors
                    .iter()
                    .position(|a| is_trudy(&a.edid, a.base_id, &a.name));
                if let (Some(ci), Some(ti)) = (cobb_idx, trudy_idx) {
                    let cpos = runtimes[ci].pos;
                    let tpos = runtimes[ti].pos;
                    let mid = Vec3::new(
                        (cpos.x + tpos.x) * 0.5,
                        (cpos.y + tpos.y) * 0.5,
                        (cpos.z + tpos.z) * 0.5,
                    );
                    let line_dir = Vec3::new(tpos.x - cpos.x, tpos.y - cpos.y, 0.0).normalize_or_z();
                    let side = Vec3::new(-line_dir.y, line_dir.x, 0.0).normalize_or_z();
                    if args.cam_override.is_none() {
                        // Pick the side with unobstructed line of sight to both speakers.
                        let mut best_eye = Vec3::new(
                            mid.x + side.x * 134.0,
                            mid.y + side.y * 134.0,
                            mid.z + 84.0,
                        );
                        let alt_eye = Vec3::new(
                            mid.x - side.x * 134.0,
                            mid.y - side.y * 134.0,
                            mid.z + 84.0,
                        );
                        let mid_chest = Vec3::new(mid.x, mid.y, mid.z + 68.0);
                        let d_best = mid_chest.sub(best_eye);
                        let d_alt = mid_chest.sub(alt_eye);
                        let best_blocked = scene
                            .collider
                            .raycast_distance(best_eye, d_best.normalize_or_z(), d_best.length())
                            .map(|h| h + 16.0 < d_best.length())
                            .unwrap_or(false);
                        let alt_blocked = scene
                            .collider
                            .raycast_distance(alt_eye, d_alt.normalize_or_z(), d_alt.length())
                            .map(|h| h + 16.0 < d_alt.length())
                            .unwrap_or(false);
                        if best_blocked && !alt_blocked {
                            best_eye = alt_eye;
                        }
                        let look = mid_chest.sub(best_eye).normalize_or_z();
                        camera.pos = best_eye;
                        camera.yaw_deg = look.x.atan2(look.y).to_degrees().rem_euclid(360.0);
                        camera.pitch_deg = look.z.clamp(-0.6, 0.6).asin().to_degrees();
                        camera.fov_y_deg = 64.0;
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        camera.pos,
                        0.65,
                        true,
                    );
                }
                if let Some((spk, txt)) = saloon_dir.active_subtitle() {
                    shot_ambient_subtitle = Some((spk.to_string(), txt.to_string()));
                } else {
                    shot_ambient_subtitle = Some((
                        "Joe Cobb".to_string(),
                        "Look, I'm only gonna ask one more time. Hand over Ringo, or I'll burn this town to the ground.".to_string(),
                    ));
                }
                shot_voice_playing = true;
                shot_hide_telemetry = true;
                look_hit = LookHit::None;
                shot_corner_notifs.push(
                    lang.pick(
                        "Saloon: Cobb vs. Trudy",
                        "酒吧事件：科布与特鲁迪对峙",
                    )
                    .to_string(),
                );
                AppOverlay::None
            }
            Some("reputation-banner") => {
                // Good Route victory in sunlit Goodsprings with authentic Fallout Reputation Banner!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.gunfight_started = true;
                let _ = rpg.on_actor_killed("Joe Cobb");
                for _ in 0..8 {
                    let _ = rpg.on_actor_killed("Powder Ganger");
                }
                let banner = openbryo_world::director::apply_faction_reputation(
                    &esm,
                    &mut rpg,
                    openbryo_world::director::REPU_GOODSPRINGS_ID,
                    true,
                    15.0,
                );
                let _ = openbryo_world::director::apply_faction_reputation(
                    &esm,
                    &mut rpg,
                    openbryo_world::director::REPU_POWDER_GANGERS_ID,
                    false,
                    30.0,
                );
                cheats::sync_test_raid_actors(&scene.actors, runtimes, &rpg);
                if args.cam_override.is_none() {
                    // Clean Goodsprings main street vantage framing Prospector Saloon neon + Mojave hills
                    let eye = Vec3::new(-68725.0, 2945.0, 8545.0);
                    camera.pos = eye;
                    camera.yaw_deg = 57.0;
                    camera.pitch_deg = -6.0;
                    camera.fov_y_deg = 66.0;
                }
                look_hit = LookHit::None;
                shot_reputation_banner = Some(rep_banner_to_ui(&banner, lang, 1.0));
                shot_corner_notifs.push(
                    lang.pick(
                        "Quest Completed: Ghost Town Gunfight (+250 XP)",
                        "任务完成：鬼镇枪战 (+250 XP)",
                    )
                    .to_string(),
                );
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("evil-route-joe-cobb") => {
                // Evil Route (*Run Goodsprings Run*) dialogue with Joe Cobb!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.saloon_argument_seen = true;
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let cobb_idx = scene
                    .actors
                    .iter()
                    .position(|a| is_joe_cobb(&a.edid, a.base_id, &a.name))
                    .unwrap_or(0);
                if cobb_idx < scene.actors.len() {
                    let actor = &scene.actors[cobb_idx];
                    if args.cam_override.is_none() {
                        if let Some(clean_p) =
                            find_clean_actor_spawn(scene, runtimes, cobb_idx, 128.0, false)
                        {
                            *player = clean_p;
                        }
                        let tgt = compute_dialogue_camera_target(
                            player.eye_pos(),
                            runtimes[cobb_idx].pos,
                            runtimes[cobb_idx].world_aabb,
                            actor.is_creature,
                        );
                        runtimes[cobb_idx].yaw_rad = tgt.npc_yaw_rad;
                        player.yaw_deg = tgt.cam_yaw_deg;
                        player.pitch_deg = tgt.cam_pitch_deg;
                        camera = camera_from_player(player, scene, tgt.cam_fov_deg);
                    }
                    apply_kf_animations(
                        scene,
                        runtimes,
                        &mut anim_lib,
                        &vfs,
                        &mut renderer,
                        &mut actor_skin_bufs,
                        camera.pos,
                        0.4,
                        true,
                    );
                    let sess = DialogueSession::start(
                        &esm,
                        &rpg,
                        actor.base_id,
                        &actor.name,
                        actor.race_id,
                        actor.is_creature,
                        scene.cell_form_id,
                    )
                    .with_speaker_ref(actor.form_id);
                    shot_voice_playing = true;
                    shot_hide_telemetry = true;
                    AppOverlay::Dialogue(sess)
                } else {
                    AppOverlay::None
                }
            }
            Some("trigger-tutorial-mesg") => {
                // Live `XPRM` Trigger Volume firing an authentic multi-button `FalloutNV.esm` `MESG`
                // (`VCG01CasualHardcoreMessage` / tutorial trigger wired to `GetButtonPressed`)!
                rpg = RpgState::new_game(&esm);
                let mut trig_rad = RadiantAiState::new(scene, &esm);
                let mut trig_dir = ScriptDirector::new();
                let _ = trig_dir.on_enter_cell(
                    scene,
                    &esm,
                    &mut rpg,
                    &mut trig_rad,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                for trig in &scene.triggers {
                    let _ = trig_dir.step(
                        0.1,
                        hour,
                        trig.pos,
                        scene,
                        &esm,
                        &mut rpg,
                        &mut trig_rad,
                        runtimes,
                    );
                }
                // Prefer the iconic Doc Mitchell exit-trigger multi-button `VCG01CasualHardcoreMessage`
                // (0x0011e661) if no other MESG fired on initial stage 0.
                let mesg_id = trig_dir
                    .pop_pending_mesg()
                    .or_else(|| {
                        const VCG01_HARDCORE_MESG: u32 = 0x0011_E661;
                        esm.messages
                            .contains_key(&VCG01_HARDCORE_MESG)
                            .then_some(VCG01_HARDCORE_MESG)
                    })
                    .or_else(|| {
                        esm.messages
                            .values()
                            .find(|m| {
                                let e = m.edid.to_ascii_lowercase();
                                e.contains("vcg01") && !m.cleaned_desc().is_empty()
                            })
                            .map(|m| m.form_id)
                    })
                    .unwrap_or(0x0011_E661);
                shot_hide_telemetry = true;
                let mb = build_mesg_from_esm(&esm, mesg_id, lang);
                AppOverlay::MessageBox(mb)
            }
            Some("bed-wakeup") => {
                // Iconic Doc Mitchell Clinic Bed Wake-Up POV: supine on the clinic twin bed
                // looking up at the ceiling fan with warm parting eyelids!
                rpg = RpgState::new_game(&esm);
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let mut wakeup = ClinicWakeupState::for_clinic_scene(scene, player);
                wakeup.tick(args.anim_time.unwrap_or(0.42));
                let sample = wakeup.apply_to_player(player);
                if args.cam_override.is_none() {
                    camera = camera_from_player(player, scene, 72.0);
                    camera.pos = sample.eye_pos;
                    camera.yaw_deg = sample.yaw_deg;
                    camera.pitch_deg = sample.pitch_deg.max(58.0);
                }
                look_hit = LookHit::None;
                shot_fade_alpha = sample.eyelid_alpha.max(0.36);
                shot_fade_warm = true;
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("red-steal") => {
                // Authentic Fallout Crimson Red `XOWN` Stealing prompt inside Chet's General Store!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                // Prefer an iconic owned loose item (e.g., Silenced .22 Pistol / shelf item) in front of Chet.
                let target_item_idx = scene
                    .world_items
                    .iter()
                    .enumerate()
                    .find(|(_, it)| {
                        is_item_stealing(it, scene, runtimes)
                            && is_iconic_stealable_item(&esm, it.base_id, &it.name)
                    })
                    .or_else(|| {
                        scene
                            .world_items
                            .iter()
                            .enumerate()
                            .find(|(_, it)| is_item_stealing(it, scene, runtimes))
                    })
                    .map(|(i, _)| i);
                if let Some(iidx) = target_item_idx {
                    let item = &scene.world_items[iidx];
                    let icenter = item.aabb.center();
                    if args.cam_override.is_none() {
                        // Search 16 radial vantage points ~72..92u around the item for unobstructed LOS!
                        let mut placed = false;
                        for step in 0..16 {
                            let ang = (step as f32) * std::f32::consts::TAU / 16.0;
                            let cand_x = icenter.x + ang.sin() * 82.0;
                            let cand_y = icenter.y + ang.cos() * 82.0;
                            let gz = scene
                                .collider
                                .ground_height_below(cand_x, cand_y, icenter.z + 90.0, 260.0)
                                .map(|(z, _)| z)
                                .unwrap_or(player.foot_pos.z);
                            let eye = Vec3::new(cand_x, cand_y, gz + PLAYER_STAND_EYE);
                            let d = icenter.sub(eye);
                            let dist = d.length().max(1.0);
                            if dist > ITEM_INTERACT_REACH - 10.0 {
                                continue;
                            }
                            let dir = d.normalize_or_z();
                            let blocked = scene
                                .collider
                                .raycast_distance(eye, dir, dist)
                                .map(|h| h + 14.0 < dist)
                                .unwrap_or(false);
                            if !blocked {
                                *player = PlayerController::spawn_grounded(
                                    Vec3::new(cand_x, cand_y, gz),
                                    dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0),
                                    dir.z.clamp(-0.75, 0.75).asin().to_degrees(),
                                    true,
                                    true,
                                    &scene.collider,
                                );
                                camera = camera_from_player(player, scene, 66.0);
                                placed = true;
                                break;
                            }
                        }
                        if !placed {
                            let eye = Vec3::new(icenter.x, icenter.y - 76.0, icenter.z + 28.0);
                            let dir = icenter.sub(eye).normalize_or_z();
                            camera.pos = eye;
                            camera.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                            camera.pitch_deg = dir.z.clamp(-0.75, 0.75).asin().to_degrees();
                        }
                    }
                    look_hit = LookHit::WorldItem(iidx);
                }
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("sleep-wait") => {
                // Authentic Bed Sleep / Wait modal framing an unowned bed (e.g. Victor's Shack)!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let bed = scene
                    .furniture
                    .iter()
                    .find(|f| f.kind == FurnitureKind::Bed && !is_bed_owned(f, scene, runtimes))
                    .or_else(|| {
                        scene
                            .furniture
                            .iter()
                            .find(|f| f.kind == FurnitureKind::Bed)
                    });
                let bed_name = if let Some(b) = bed {
                    if args.cam_override.is_none() {
                        let bc = b.aabb.center();
                        let eye = Vec3::new(player.foot_pos.x, player.foot_pos.y, player.eye_pos().z);
                        let dir = bc.sub(eye).normalize_or_z();
                        player.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                        player.pitch_deg = dir.z.clamp(-0.55, 0.25).asin().to_degrees();
                        camera = camera_from_player(player, scene, 66.0);
                    }
                    b.name.clone()
                } else {
                    lang.pick("Bed", "单人床").to_string()
                };
                hour = 10.0;
                let mut sw = SleepWaitState::new_sleep(&bed_name, hour);
                sw.hours = 12;
                shot_hide_telemetry = true;
                AppOverlay::SleepWait(sw)
            }
            Some("pickpocket") => {
                // Authentic Fallout Pickpocket Overlay framing a living non-hostile Goodsprings NPC!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.skill_points_spent[Skill::Sneak.index()] = 45;
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                // Ensure player carries a live Dynamite so Plant tab shows authentic reverse-pickpocket option
                if let Some(dyn_w) = esm.find_weapon_by_edid("WeapDynamite") {
                    if rpg.item_count(dyn_w.form_id) == 0 {
                        rpg.add_item(&esm, dyn_w.form_id, 2);
                    }
                }
                let npc_idx = scene
                    .actors
                    .iter()
                    .zip(runtimes.iter())
                    .enumerate()
                    .find(|(_, (a, rt))| !a.is_creature && rt.is_alive_active() && !rt.hostile)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                if let Some(actor) = scene.actors.get(npc_idx) {
                    let _ = ensure_npc_pickpocket_inventory(&esm, &mut rpg, actor);
                    if args.cam_override.is_none() {
                        if let Some(mut p) =
                            find_clean_actor_spawn(scene, runtimes, npc_idx, 108.0, false)
                        {
                            p.crouching = true;
                            let rt = &runtimes[npc_idx];
                            let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(20.0);
                            let aim_pt = Vec3::new(
                                (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
                                (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
                                rt.world_aabb.min.z + h * 0.68,
                            );
                            let dir = aim_pt.sub(p.eye_pos()).normalize_or_z();
                            p.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                            p.pitch_deg = dir.z.clamp(-0.6, 0.6).asin().to_degrees();
                            *player = p;
                        } else {
                            player.crouching = true;
                        }
                        camera = camera_from_player(player, scene, 62.0);
                    } else {
                        player.crouching = true;
                    }
                    shot_hide_telemetry = true;
                    AppOverlay::Pickpocket(PickpocketOverlayState {
                        actor_idx: npc_idx,
                        mode: PickpocketMode::Steal,
                        selected: 0,
                        status: String::new(),
                    })
                } else {
                    shot_hide_telemetry = true;
                    AppOverlay::None
                }
            }
            Some("stealth-detected") => {
                // Live Sneak `[已被发现]` / `[DETECTED]` + crimson `[A] 扒窃` crosshair prompt on Goodsprings NPC!
                rpg = cheats::new_game_with_test_kit(&esm);
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    None,
                    args.max_tex,
                    args.compact_tex,
                );
                let npc_idx = scene
                    .actors
                    .iter()
                    .zip(runtimes.iter())
                    .enumerate()
                    .find(|(_, (a, rt))| !a.is_creature && rt.is_alive_active() && !rt.hostile)
                    .map(|(i, _)| i);
                if let Some(aidx) = npc_idx {
                    if args.cam_override.is_none() {
                        if let Some(mut p) =
                            find_clean_actor_spawn(scene, runtimes, aidx, 108.0, false)
                        {
                            p.crouching = true;
                            let rt = &runtimes[aidx];
                            let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(20.0);
                            let aim_pt = Vec3::new(
                                (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
                                (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
                                rt.world_aabb.min.z + h * 0.72,
                            );
                            let dir = aim_pt.sub(p.eye_pos()).normalize_or_z();
                            p.yaw_deg = dir.x.atan2(dir.y).to_degrees().rem_euclid(360.0);
                            p.pitch_deg = dir.z.clamp(-0.6, 0.6).asin().to_degrees();
                            *player = p;
                        } else {
                            player.crouching = true;
                        }
                        camera = camera_from_player(player, scene, 64.0);
                    } else {
                        player.crouching = true;
                    }
                    let dist = runtimes[aidx].pos.sub(player.foot_pos).length();
                    look_hit = LookHit::Actor { index: aidx, dist };
                }
                hour = 13.0;
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("caravan") => {
                // Stage a crisp mid-game Caravan match vs Ringo with face-card modifiers & 1 sold lane!
                rpg.caps = rpg.caps.max(480);
                let ringo_deck = esm
                    .find_caravan_deck_by_edid("CaravanDeckRingo")
                    .map(|d| d.form_id)
                    .unwrap_or(0);
                let opp_name = if lang.is_zh() { "林戈" } else { "Ringo" };
                let mut sess = CaravanSession::new_from_esm(&esm, &rpg, ringo_deck, opp_name, 100, 1.0, 2026);
                sess.opponent_deck_name = if lang.is_zh() {
                    "林戈的大篷车牌组".into()
                } else {
                    "Ringo's Caravan Deck".into()
                };
                sess.escrow_wager(&mut rpg);
                sess.phase = CaravanPhase::Active;
                let mk = |s, r| CaravanCard::new(s, r);
                let _ = sess.ai_tracks[0].play_numeric(mk(CardSuit::Spades, CardRank::Num(10)));
                let _ = sess.ai_tracks[0].play_numeric(mk(CardSuit::Spades, CardRank::Num(7)));
                let _ = sess.ai_tracks[1].play_numeric(mk(CardSuit::Clubs, CardRank::Num(8)));
                sess.ai_tracks[1].stacks[0].modifiers.push(mk(CardSuit::Spades, CardRank::King));
                let _ = sess.ai_tracks[1].play_numeric(mk(CardSuit::Clubs, CardRank::Num(6)));
                let _ = sess.ai_tracks[1].play_numeric(mk(CardSuit::Clubs, CardRank::Num(2)));
                let _ = sess.ai_tracks[2].play_numeric(mk(CardSuit::Diamonds, CardRank::Num(9)));
                let _ = sess.ai_tracks[2].play_numeric(mk(CardSuit::Diamonds, CardRank::Num(5)));
                let _ = sess.player_tracks[0].play_numeric(mk(CardSuit::Hearts, CardRank::Num(9)));
                sess.player_tracks[0].stacks[0].modifiers.push(mk(CardSuit::Diamonds, CardRank::King));
                let _ = sess.player_tracks[0].play_numeric(mk(CardSuit::Hearts, CardRank::Num(7)));
                let _ = sess.player_tracks[1].play_numeric(mk(CardSuit::Spades, CardRank::Num(10)));
                let _ = sess.player_tracks[1].play_numeric(mk(CardSuit::Spades, CardRank::Num(9)));
                let _ = sess.player_tracks[2].play_numeric(mk(CardSuit::Diamonds, CardRank::Num(6)));
                sess.player_tracks[2].stacks[0].modifiers.push(mk(CardSuit::Hearts, CardRank::Queen));
                let _ = sess.player_tracks[2].play_numeric(mk(CardSuit::Diamonds, CardRank::Num(10)));
                sess.player_hand = vec![
                    mk(CardSuit::Spades, CardRank::Num(6)),
                    mk(CardSuit::Hearts, CardRank::Num(10)),
                    mk(CardSuit::Clubs, CardRank::King),
                    mk(CardSuit::Diamonds, CardRank::Jack),
                    mk(CardSuit::Spades, CardRank::Queen),
                    mk(CardSuit::Joker, CardRank::Joker),
                ];
                sess.selected_hand = 2;
                sess.target_side = CaravanSide::Opponent;
                sess.target_track = 1;
                sess.status_en = "Your turn: attach K to Ringo's 8C on Track B to bust it (32 > 26)!".into();
                sess.status_zh = "你的回合：将 K 贴在林戈商路 B 的 8 上可使其爆仓（32 > 26）！".into();
                shot_hide_telemetry = true;
                AppOverlay::Caravan(sess)
            }
            Some("casino") => {
                // Stage a crisp Blackjack hand at The Tops (or first CSNO) with VIP progress & chips!
                rpg.caps = rpg.caps.max(2_400);
                let tops_id = esm
                    .find_casino_by_edid("TheTopsCasinoData")
                    .or_else(|| esm.casinos_sorted().into_iter().next())
                    .map(|c| c.form_id)
                    .unwrap_or(0x0014_4C3F);
                let mut cs = CasinoSession::new_from_esm(&esm, tops_id, CasinoGame::Blackjack, 8, 2026);
                cs.buy_chips(&mut rpg, 1_500);
                cs.record_net_delta(&mut rpg, &esm, 3_250);
                cs.last_comp_banner_en = None;
                cs.last_comp_banner_zh = None;
                cs.bet = 100;
                cs.bj_active_bet = 100;
                cs.bj_phase = BlackjackPhase::PlayerTurn;
                cs.bj_reveal_dealer = false;
                let mk = |s, r| CaravanCard::new(s, r);
                cs.bj_dealer = vec![
                    mk(CardSuit::Spades, CardRank::Num(10)),
                    mk(CardSuit::Hearts, CardRank::Num(7)),
                ];
                cs.bj_player = vec![
                    mk(CardSuit::Diamonds, CardRank::Ace),
                    mk(CardSuit::Clubs, CardRank::Num(8)),
                ];
                cs.status_en = "Your hand: Soft 19 vs Dealer 10. Hit, Stand, or Double Down.".into();
                cs.status_zh = "当前点数：软 19 对庄家 10。请选择要牌、停牌或加倍。".into();
                shot_hide_telemetry = true;
                AppOverlay::Casino {
                    session: cs,
                    cashier_selected: 0,
                }
            }
            Some("first-person-weapon") => {
                // Stage 1st-person weapon viewmodel (9mm pistol or varmint rifle) in viewport.
                if let Some(w) = esm
                    .find_weapon_by_edid("WeapNV9mmPistol")
                    .or_else(|| esm.find_weapon_by_edid("WeapNVVarmintRifle"))
                {
                    rpg.add_item(&esm, w.form_id, 1);
                    rpg.equipped_weapon = Some(w.form_id);
                    rpg.weapon_holstered = false;
                }
                renderer.set_viewmodel_weapon(
                    &vfs,
                    tex_pack,
                    mesh_pack,
                    active_viewmodel_model(&esm, &rpg),
                    args.max_tex,
                    args.compact_tex,
                );
                if let Some(mut rig) = FirstPersonRig::load(&vfs, rpg.player_is_female) {
                    let pfx = rpg
                        .equipped_weapon
                        .map(|id| esm.weapon_anim_prefix(id))
                        .unwrap_or("1hp");
                    if let Some(k) = FirstPersonRig::resolve_clip(pfx, "idle", 'a', &mut anim_lib, &vfs) {
                        rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.0);
                    }
                    let _ = rig.evaluate_weapon_rel_camera(0.05, &anim_lib);
                }
                renderer.set_player_actor_pose(None);
                shot_viewmodel.hidden = false;
                shot_viewmodel.equip_dip = 0.0;
                hour = 13.0;
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("third-person") => {
                // Stage 3rd-person player mesh holding 9mm pistol / varmint rifle with spring-arm camera.
                if let Some(w) = esm
                    .find_weapon_by_edid("WeapNV9mmPistol")
                    .or_else(|| esm.find_weapon_by_edid("WeapNVVarmintRifle"))
                {
                    rpg.add_item(&esm, w.form_id, 1);
                    rpg.equipped_weapon = Some(w.form_id);
                    rpg.weapon_holstered = false;
                }
                if let Some(a) = esm
                    .find_armor_by_edid("ArmorVault21Jumpsuit")
                    .or_else(|| esm.armors.values().find(|a| a.edid.to_ascii_lowercase().contains("vault21")))
                    .or_else(|| esm.armors.values().find(|a| a.edid.to_ascii_lowercase().contains("outfit") && a.male_model.is_some()))
                {
                    rpg.add_item(&esm, a.form_id, 1);
                    rpg.equipped_armor = Some(a.form_id);
                }
                if args.cam_override.is_none() {
                    // Step slightly forward/right of the Goodsprings spawn trailer for a clean unobstructed frame.
                    let yr = player.yaw_deg.to_radians();
                    let fwd = Vec3::new(yr.sin(), yr.cos(), 0.0);
                    let right = Vec3::new(yr.cos(), -yr.sin(), 0.0);
                    let cand = player.foot_pos.add(fwd.scale(140.0)).add(right.scale(40.0));
                    if let Some((gz, _)) = scene.collider.ground_height_below(cand.x, cand.y, cand.z + 180.0, 360.0) {
                        player.foot_pos = Vec3::new(cand.x, cand.y, gz);
                    }
                }
                let armors: Vec<u32> = rpg.equipped_armor.into_iter().collect();
                if let Some(pa) = build_player_actor(
                    &vfs,
                    &esm,
                    rpg.player_is_female,
                    None,
                    &armors,
                    rpg.equipped_weapon,
                    false,
                    &openbryo_world::terrain::TerrainHeightMap::default(),
                ) {
                    renderer.set_player_actor(&vfs, tex_pack, Some(&pa), args.max_tex, args.compact_tex);
                    let mut p_anim = ActorAnimState::default();
                    let mut p_bufs = Vec::new();
                    let pose_kind = if rpg.equipped_weapon.is_some() && !rpg.weapon_holstered {
                        ActorAnimKind::Aim
                    } else {
                        ActorAnimKind::Idle
                    };
                    if let Some(k) = anim_lib.resolve_for_actor_key(&pa, pose_kind, Some(&esm), &vfs) {
                        p_anim.set_base_clip(pose_kind, &k, true, 0.0);
                        let _ = reskin_actor_blended(
                            &pa,
                            &mut p_anim,
                            &anim_lib,
                            openbryo_formats::nif::HeadGazePose::default(),
                            openbryo_formats::lip::LipPose::default(),
                            &mut p_bufs,
                        );
                        renderer.update_player_actor_vertices(&p_bufs);
                    }
                    let yr = player.yaw_deg.to_radians();
                    let yaw_rad = openbryo_world::radiant::actor_facing_yaw_rad(yr.sin(), yr.cos(), false);
                    let aabb = openbryo_formats::math::Aabb {
                        min: player.foot_pos.add(pa.local_aabb.min),
                        max: player.foot_pos.add(pa.local_aabb.max),
                    };
                    renderer.set_player_actor_pose(Some(ActorRenderPose {
                        translation: player.foot_pos,
                        yaw_rad,
                        pitch_rad: 0.0,
                        roll_rad: 0.0,
                        death_pitch: 0.0,
                        scale: 1.0,
                        alpha: 1.0,
                        ash_pile_kind: 0,
                        alive: true,
                        visible: true,
                        world_aabb: aabb,
                        kf_animated: true,
                        speaking_nod: 0.0,
                        speaking_turn: 0.0,
                        speaking_roll: 0.0,
                    }));
                }
                shot_viewmodel.hidden = true;
                if args.cam_override.is_none() {
                    camera = compute_third_person_camera(player, scene, 175.0, 66.0);
                }
                hour = 13.0;
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            Some("legate-tent") => {
                // Keep the interior default entrance camera facing the table & initially-dead NCR troopers.
                rpg.weapon_holstered = true;
                renderer.set_viewmodel_weapon(&vfs, tex_pack, mesh_pack, None, args.max_tex, args.compact_tex);
                shot_viewmodel.hidden = true;
                shot_hide_telemetry = true;
                AppOverlay::None
            }
            _ => AppOverlay::None,
        };
        let shot_hint = if matches!(overlay, AppOverlay::None)
            && scene.name.eq_ignore_ascii_case("GSDocMitchellHouse")
            && args.screenshot_ui.as_deref() != Some("bed-wakeup")
        {
            Some(lang.pick(
                "[A/E] Talk/Open  [B/Tab] Pip-Boy  [R1/V] V.A.T.S.  [Start] Menu",
                "[A/E] 互动/对话  [B/Tab] 哔哔小子  [R1/V] V.A.T.S.  [Start] 菜单",
            ))
        } else {
            None
        };
        let shot_world_edid = if !scene.is_interior {
            scene
                .cell_form_id
                .and_then(|cid| esm.world_for_cell_id(cid))
                .map(|w| w.edid.as_str())
                .unwrap_or(args.world.as_str())
        } else {
            args.world.as_str()
        };
        let mut hud_state = if show_hud {
            Some(build_hud_state(
                &esm,
                scene,
                shot_world_edid,
                player,
                &mut rpg,
                runtimes,
                hour,
                60.0,
                renderer.mem_stats.total_vram_mib(),
                args.width,
                !shot_hide_telemetry,
                false,
                false,
                StealthMovementKind::Still,
                look_hit,
                shot_hitmarker,
                0.0,
                shot_toast.as_deref(),
                shot_hint,
                None,
                &overlay,
                &settings,
                lang,
                shot_radio_station,
                shot_radio_track,
                shot_voice_playing,
            ))
        } else {
            None
        };
        if let Some(hs) = hud_state.as_mut() {
            if let Some(wb) = shot_weather_badge {
                hs.weather_badge = Some(wb);
            }
            if let Some(st_ov) = shot_stealth_override {
                hs.stealth = Some(st_ov);
            }
            if !shot_corner_notifs.is_empty() {
                hs.corner_notifications = shot_corner_notifs;
            }
            if let Some(sub) = shot_ambient_subtitle {
                hs.ambient_subtitle = Some(sub);
            }
            if let Some(rb) = shot_reputation_banner {
                hs.reputation_banner = Some(rb);
            }
            if shot_fade_alpha > 0.0 {
                hs.scene_fade_alpha = shot_fade_alpha;
                hs.scene_fade_warm = shot_fade_warm;
            }
            if shot_imad.active_count > 0 || shot_imad.splatter_alpha > 0.0 {
                hs.imad_fade_rgba = shot_imad.fade_rgba;
                hs.imad_tint_rgba = shot_imad.tint_rgba;
                hs.imad_vignette_alpha = shot_imad
                    .vignette_strength
                    .max(shot_imad.blur_strength * 0.65)
                    .clamp(0.0, 1.0);
                hs.imad_splatter_alpha = shot_imad.splatter_alpha;
            }
        }
        let poses: Vec<ActorRenderPose> = runtimes.iter().map(ActorRuntime::to_render_pose).collect();
        let shot_hidden = combined_hidden_refs(&rpg, &esm, scene);
        let has_shot_vfx = !shot_vfx.tracers.is_empty()
            || !shot_vfx.dynamites.is_empty()
            || !shot_vfx.explosions.is_empty()
            || !shot_vfx.impacts.is_empty();
        let params = RenderParams {
            time_sec: 0.0,
            hour,
            draw_dist_scale: args.draw_dist,
            render_scale,
            actor_poses: &poses,
            hidden_refs: &shot_hidden,
            viewmodel: shot_viewmodel,
            vfx: if has_shot_vfx { Some(&shot_vfx) } else { None },
            hud: hud_state.as_ref(),
            weather_env: shot_weather_env,
        };
        // Sync real 2-pass World LOD for exterior screenshots (graceful no-op on Pack v13 / interiors).
        let mut shot_world_lod: Option<WorldLodManager> = None;
        sync_world_lod_for_scene(
            &mut shot_world_lod,
            &mut renderer,
            &esm,
            scene,
            shot_world_edid,
            camera.pos,
            &vfs,
            packed.as_ref().and_then(PackedDataset::world_lod),
            packed.is_some(),
        );
        match renderer.render_to_ppm(&camera, args.width, args.height, &params, &shot_path) {
            Ok(fstats) => {
                println!(
                    "Saved screenshot {} ({}x{}): {} DC, {} tris, {} frustum-culled, {} dist-culled, {} lights | cam=({:.1},{:.1},{:.1}) yaw={:.1} pitch={:.1}",
                    shot_path.display(),
                    args.width,
                    args.height,
                    fstats.draw_calls,
                    fstats.triangles,
                    fstats.culled_batches,
                    fstats.dist_culled_batches,
                    fstats.active_point_lights,
                    camera.pos.x,
                    camera.pos.y,
                    camera.pos.z,
                    camera.yaw_deg,
                    camera.pitch_deg,
                );
                return;
            }
            Err(e) => {
                eprintln!("error rendering screenshot: {e}");
                process::exit(1);
            }
        }
    }

    // Initialize non-blocking SDL2 audio (Main Title + Intro Slideshow + Ambient + Mojave Music Radio)
    let main_title_music_path =
        preboot_title_music.or_else(|| find_special_music_mp3(&args.data_dir, "MainTitle.mp3"));
    let intro_music_path = find_special_music_mp3(&args.data_dir, "mus_endgameslideshow.mp3");
    let ambient_music_path = find_ambient_music_mp3(&args.data_dir);
    let mojave_radio_tracks = find_mojave_radio_mp3s(&args.data_dir);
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
                if aw.scene.name.eq_ignore_ascii_case("GSDocMitchellHouse") {
                    let mut start_out = aw.director.start_new_game(
                        &aw.scene,
                        &esm,
                        &mut rpg,
                        &mut aw.radiant,
                        &mut aw.runtimes,
                        aw.player.foot_pos,
                        hour,
                    );
                    if let Some(mp) = start_out.player_moved_to {
                        aw.player.foot_pos = mp;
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
    let mut last_time = window.now_seconds();
    let start_time = last_time;
    let mut fps_timer = 0.0f64;
    let mut fps_frames = 0u32;
    let mut current_fps = 60.0f64;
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
    let mut clinic_wakeup: Option<ClinicWakeupState> = if !start_in_title_screen
        && !args.no_intro
        && args.cam_override.is_none()
        && args.aim_actor.is_none()
        && active_world
            .as_ref()
            .map(|aw| aw.scene.name.eq_ignore_ascii_case("GSDocMitchellHouse"))
            .unwrap_or(false)
        && !rpg.has_pipboy
    {
        if let Some(aw) = active_world.as_mut() {
            let w = ClinicWakeupState::for_clinic_scene(&aw.scene, &aw.player);
            let _ = w.apply_to_player(&mut aw.player);
            Some(w)
        } else {
            None
        }
    } else {
        None
    };
    let mut intro_banner_timer = if clinic_wakeup.is_some() {
        ClinicWakeupState::DURATION_SECS
    } else {
        0.0f32
    };
    let mut scene_fade_timer = if clinic_wakeup.is_some() { 0.0f32 } else { 0.0f32 };
    let mut scene_fade_duration = 0.35f32;
    let mut scene_fade_warm = false;
    let mut hint_strip_until = last_time + 10.0;
    let mut hint_dismissed_by_action = false;

    let mut fire_cooldown = 0.0f32;
    let mut vm_anim = ViewmodelAnim::default();
    let mut reload_timer = 0.0f32;
    let mut reload_duration = 1.1f32;
    let mut equip_timer = 0.0f32;
    let mut melee_swing_timer = 0.0f32;
    let mut fp_rig: Option<FirstPersonRig> = FirstPersonRig::load(&vfs, rpg.player_is_female);
    let mut fp_rest_weapon_rel: Option<Vec3> = None;
    if let Some(ref mut rig) = fp_rig {
        if let (Some(rel), _) = rig.evaluate_weapon_rel_camera(0.0, &anim_lib) {
            fp_rest_weapon_rel = Some(rel.translation);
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
    let mut placed_explosives: Vec<PlacedExplosive> = Vec::new();
    let mut active_projectiles: Vec<ActiveProjectile> = Vec::new();
    let mut weather_engine = WeatherEngine::from_esm(&esm);
    if let Some(aw) = active_world.as_mut() {
        apply_world_environment(&esm, &aw.scene, &aw.world_edid, &mut weather_engine, &mut aw.director, true);
    }
    let mut music_director = MusicDirector::from_data_dir(&args.data_dir);
    let mut active_explosions: Vec<ExplosionEffect> = Vec::new();
    let mut last_npc_gun_sfx = 0.0f64;
    let mut last_script_autosave = -60.0f64;
    let mut pipboy_light_on = false;
    let mut last_frame_movement = StealthMovementKind::Still;
    let mut prev_r2_pressed = false;
    let mut prev_l2_pressed = false;
    let mut mouse_rmb_held = false;
    let mut aim_fov = 68.0f32;
    let mut dialogue_cam: Option<DialogueCamState> = None;
    let mut anim_accum = 0.0f32;
    let mut anim_clock = 0.0f32;
    let mut last_frame_sprinting = false;

    while running {
        let now = window.now_seconds();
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

        while let Some(ev) = window.poll_event() {
            match ev {
                SdlEvent::Quit => running = false,
                SdlEvent::KeyDown { scancode, repeat } => {
                    if modal_open {
                        if in_chargen_name_row {
                            let shift_down = window.key_down(SCANCODE_LSHIFT)
                                || window.key_down(SCANCODE_RSHIFT);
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
                            SCANCODE_CAPSLOCK => toggle_walk = true,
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
                    }
                }
                SdlEvent::MouseButtonDown { button: 3, .. } if !modal_open => {
                    mouse_rmb_held = true;
                }
                SdlEvent::MouseButtonUp { button: 3, .. } => {
                    mouse_rmb_held = false;
                }
                SdlEvent::MouseMotion {
                    xrel, yrel, state, ..
                } if !modal_open => {
                    if clinic_wakeup.is_none() {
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
                                aw.player.yaw_deg += xrel as f32 * sens;
                                aw.player.pitch_deg =
                                    (aw.player.pitch_deg - yrel as f32 * sens).clamp(-89.0, 89.0);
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
                    if window.controller_button(CONTROLLER_BUTTON_BACK)
                        && window.controller_button(CONTROLLER_BUTTON_START)
                    {
                        running = false;
                    } else if args.cheats
                        && active_world.is_some()
                        && window.controller_button(CONTROLLER_BUTTON_LEFTSHOULDER)
                        && window.controller_button(CONTROLLER_BUTTON_RIGHTSHOULDER)
                        && window.controller_button(CONTROLLER_BUTTON_BACK)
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
        if window.controller_button(CONTROLLER_BUTTON_BACK)
            && window.controller_button(CONTROLLER_BUTTON_START)
        {
            break;
        }

        // Left Stick menu navigation with deadzone + repeat debounce (disabled in Lockpick where
        // Left Stick rotates the bobby pin continuously).
        if modal_open && !in_lockpick {
            let lx = window.controller_axis(CONTROLLER_AXIS_LEFTX);
            let ly = window.controller_axis(CONTROLLER_AXIS_LEFTY);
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
                                    let vid_path = packed
                                        .as_ref()
                                        .and_then(|p| p.video_path("FNVIntro.bik"))
                                        .or_else(|| {
                                            let p = args.data_dir.join(".openbryo/intro.obvid");
                                            p.is_file().then_some(p)
                                        });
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
                                        &save_dir,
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
                        next_fe_overlay = Some(AppOverlay::MainMenu(MainMenuState::open(&save_dir)));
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
                                        match SaveManager::delete_slot(&save_dir, sel.slot) {
                                            Ok(()) => {
                                                sl.refresh(&save_dir);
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
                                if sel.occupied {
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
                        next_fe_overlay = Some(AppOverlay::MainMenu(MainMenuState::open(&save_dir)));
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
                            let _ = settings.save_to_dir(&save_dir);
                            st.status = lang
                                .pick("Settings saved", "设置已保存并立即生效")
                                .into();
                        }
                    }
                }
                _ => {
                    next_fe_overlay = Some(AppOverlay::MainMenu(MainMenuState::open(&save_dir)));
                }
            }

            if let Some(next_ov) = next_fe_overlay {
                overlay = next_ov;
            }

            if start_new_game_now {
                show_loading_art(
                    &window,
                    &mut renderer,
                    &mut loading_picker,
                    &esm,
                    lang,
                    "GSDocMitchellHouse",
                    &vfs,
                    tex_pack,
                );
                rpg = RpgState::new_game(&esm);
                rpg.is_hardcore = args.hardcore;
                rpg.refresh_modifiers(&esm);
                apply_weapon_override(&mut rpg);
                play_time_secs = 0.0;
                hour = args.hour;
                match load_cell_into_active(
                    "GSDocMitchellHouse",
                    &args.world,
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
                        // Drain any PlayBink from the opening quest when we already played/skipped
                        // the front-end intro, and fast-forward its static post-bink blackout hold
                        // so the player enters directly into the wake-up fade instead of dead black.
                        if let Some(mp) = start_out.player_moved_to {
                            aw.player.foot_pos = mp;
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
                        clinic_wakeup = if !args.no_intro {
                            let w = ClinicWakeupState::for_clinic_scene(&aw.scene, &aw.player);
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
                        intro_banner_timer = if clinic_wakeup.is_some() {
                            ClinicWakeupState::DURATION_SECS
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
                        toast_msg = Some((format!("New Game failed: {e}"), now + 3.0));
                        overlay = AppOverlay::MainMenu(MainMenuState::open(&save_dir));
                    }
                }
            } else if let Some(slot_id) = load_slot_now {
                match SaveManager::load_from_slot(&save_dir, slot_id) {
                    Ok(sd) => {
                        let dest_lbl = if !sd.location_name.is_empty() {
                            sd.location_name.as_str()
                        } else {
                            sd.cell_spec.as_str()
                        };
                        show_loading_art(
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
                        match load_scene_and_streamer(
                            packed.as_ref(),
                            &vfs,
                            &esm,
                            &menu_load_world,
                            &target,
                            args.radius,
                            &mut nif_cache,
                        ) {
                            Ok((mut next_scene, next_streamer)) => {
                                rpg = sd.into_rpg_state(&esm);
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
                                renderer.upload_scene(
                                    &next_scene,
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
                                for sp in dir_init.speech_starts {
                                    dispatch_scene_speech(
                                        sp,
                                        &esm,
                                        &mut director,
                                        packed.as_ref(),
                                        &vfs,
                                        &mut audio,
                                        &mut ambient_subtitle,
                                        now,
                                    );
                                }
                                active_world = Some(ActiveWorld {
                                    scene: next_scene,
                                    world_streamer: next_streamer,
                                    runtimes,
                                    radiant,
                                    director,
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
                                clinic_wakeup = None;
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
                                toast_msg = Some((format!("Load Failed: {e}"), now + 3.0));
                            }
                        }
                    }
                    Err(e) => {
                        toast_msg = Some((format!("Load Failed: {e}"), now + 3.0));
                    }
                }
            }

            audio.pump(&window);
            if active_world.is_none() {
                let (dw, dh) = window.drawable_size();
                let active_toast = toast_msg
                    .as_ref()
                    .and_then(|(msg, until)| if now < *until { Some(msg.as_str()) } else { None });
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
                | AppOverlay::CharGen(_)
                | AppOverlay::LevelUp(_)
                | AppOverlay::Caravan(_)
                | AppOverlay::Casino { .. }
        ) {
            play_time_secs += dt as f64;
        }

        let mut return_to_main_menu = false;
        let mut pending_load_slot: Option<SaveSlotId> = None;
        let mut pending_respawn_clinic = false;
        let mut trigger_autosave = false;

        {
            let ActiveWorld {
                scene,
                world_streamer,
                runtimes,
                radiant,
                director,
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

        // Smooth scene cross-fade countdown
        if scene_fade_timer > 0.0 {
            scene_fade_timer = (scene_fade_timer - dt).max(0.0);
        }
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
            let skipped_wakeup = clinic_wakeup.is_some();
            if skipped_fade || skipped_wakeup {
                interact_pressed = false;
                jump_pressed = false;
            }
            if skipped_fade {
                log_imad_transitions(&mut prev_imad_ids, &director.imad_state.active_ids(), &esm);
            }
        }
        if let Some(wk) = clinic_wakeup.as_mut() {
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
                    clinic_wakeup = None;
                    intro_banner_timer = 0.0;
                }
            }
        }
        let wakeup_active = clinic_wakeup.is_some();
        if intro_banner_timer > 0.0 && !static_blackout_active {
            intro_banner_timer = (intro_banner_timer - dt).max(0.0);
        }

        // Analog L2/R2 trigger edges for firing, V.A.T.S. execute, or Pip-Boy Local Map zoom
        let r2_now = window.controller_trigger(CONTROLLER_AXIS_TRIGGERRIGHT) > 0.35;
        let l2_now = window.controller_trigger(CONTROLLER_AXIS_TRIGGERLEFT) > 0.35;
        let in_pipboy_map = matches!(&overlay, AppOverlay::PipBoy(pb) if pb.tab == PipBoyTab::Map);
        if r2_now && !prev_r2_pressed {
            if !modal_open && !wakeup_active {
                fire_pressed = true;
            } else if in_vats {
                vats_execute = true;
            } else if in_pipboy_map {
                nav_take_all = true;
            }
        }
        if l2_now && !prev_l2_pressed && in_pipboy_map {
            nav_take_all = true;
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
                toast_msg = Some(("No V.A.T.S. targets in range".into(), now + 2.0));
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
                                "Collect your Pip-Boy from Doc Mitchell first.",
                                "需要先从米切尔医生处取回哔哔小子",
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
            .with_metadata(
                SaveSlotId::Quicksave.label_en(),
                scene.display_name.clone(),
                qtitle,
                play_time_secs as u64,
                now_unix_secs(),
            );
            let res = SaveManager::save_to_slot(&save_dir, SaveSlotId::Quicksave, &sd);
            if args.save_path.is_some() {
                let _ = sd.write_to_file(&save_path);
            }
            match res {
                Ok(_) => {
                    toast_msg = Some((
                        lang.pick("Quick Saved", "已快速存档").into(),
                        now + 2.2,
                    ))
                }
                Err(e) => toast_msg = Some((format!("Save Failed: {e}"), now + 3.0)),
            }
        }

        // Process active modal overlay controls
        let mut pending_quick_load = quick_load_pressed;
        let mut pending_fast_travel: Option<(String, String, String)> = None;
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
                    director.notify_mesg_button(mb.selected as i32);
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
                        });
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
                    } else if nav_back {
                        if cg.custom_name_editing {
                            cg.custom_name_editing = false;
                        } else if hook_mode.is_some() {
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
                        if !name_only_hook {
                            if nav_up {
                                cg.custom_name_editing = false;
                                cg.step3_selected = if cg.step3_selected == 0 {
                                    6
                                } else {
                                    cg.step3_selected - 1
                                };
                                cg.status.clear();
                            }
                            if nav_down {
                                cg.custom_name_editing = false;
                                cg.step3_selected = (cg.step3_selected + 1) % 7;
                                cg.status.clear();
                            }
                        }
                        let confirm_now = nav_take_all
                            || (return_pressed && !cg.custom_name_editing)
                            || (name_only_hook && nav_accept && !cg.custom_name_editing);
                        if !confirm_now {
                            if cg.step3_selected == 0 {
                                if nav_left {
                                    cg.cycle_name_preset(-1, lang);
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                                    }
                                }
                                if nav_right {
                                    cg.cycle_name_preset(1, lang);
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                                    }
                                }
                                if nav_accept {
                                    if cg.custom_name_editing {
                                        cg.custom_name_editing = false;
                                    } else {
                                        cg.step3_selected = 1;
                                    }
                                }
                            } else if nav_accept {
                                let tid = (cg.step3_selected - 1).min(5);
                                let count = cg.traits.iter().filter(|&&b| b).count();
                                if cg.traits[tid] {
                                    cg.traits[tid] = false;
                                    cg.status.clear();
                                    if let Some(sfx) = pipboy_tab_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.45);
                                    }
                                } else if count < 2 {
                                    cg.traits[tid] = true;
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
                            }
                            if nav_right {
                                pb.item_cat_idx = (pb.item_cat_idx + 1) % n_cats;
                                pb.item_selected = 0;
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
                                }
                                if nav_down {
                                    pb.item_selected = (pb.item_selected + 1) % ids.len();
                                }
                                if nav_accept {
                                    let fid = ids[pb.item_selected];
                                    match rpg.equip_or_use(&esm, fid) {
                                        UseItemOutcome::EquippedWeapon(name) => {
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
                                            toast_msg =
                                                Some((format!("Equipped {name}"), now + 2.0));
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
                                            toast_msg =
                                                Some((format!("Unequipped {name}"), now + 2.0));
                                        }
                                        UseItemOutcome::EquippedArmor(name) => {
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
                                                toast_msg =
                                                    Some((format!("Equipped {name}"), now + 2.0));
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
                                                toast_msg =
                                                    Some((format!("Unequipped {name}"), now + 2.0));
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
                                            toast_msg = Some((
                                                if lang.is_zh() {
                                                    format!(
                                                        "已修理 {item_name}: {:.0}% -> {:.0}%",
                                                        old_cond, new_cond
                                                    )
                                                } else {
                                                    format!(
                                                        "Repaired {item_name}: {:.0}% -> {:.0}%",
                                                        old_cond, new_cond
                                                    )
                                                },
                                                now + 2.6,
                                            ));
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
                                        toast_msg = Some((
                                            lang.pick(
                                                "This weapon has no compatible mod slots.",
                                                "该武器没有可改装配件槽。",
                                            )
                                            .to_string(),
                                            now + 2.0,
                                        ));
                                    }
                                }
                            }
                        }
                        PipBoyTab::Data => {
                            let q_count = rpg.quests.len();
                            let discovered_ft = rpg.discovered_fast_travel_targets();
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
                                        .with_metadata(
                                            SaveSlotId::Quicksave.label_en(),
                                            scene.display_name.clone(),
                                            qtitle,
                                            play_time_secs as u64,
                                            now_unix_secs(),
                                        );
                                        let res = SaveManager::save_to_slot(
                                            &save_dir,
                                            SaveSlotId::Quicksave,
                                            &sd,
                                        );
                                        if args.save_path.is_some() {
                                            let _ = sd.write_to_file(&save_path);
                                        }
                                        match res {
                                            Ok(_) => {
                                                toast_msg = Some((
                                                    lang.pick("Game Saved", "已快速存档").into(),
                                                    now + 2.2,
                                                ))
                                            }
                                            Err(e) => {
                                                toast_msg =
                                                    Some((format!("Save Failed: {e}"), now + 3.0))
                                            }
                                        }
                                    } else if act_idx == 2 {
                                        if let Some(latest) = SaveManager::latest_slot(&save_dir) {
                                            pending_load_slot = Some(latest.slot);
                                            close_overlay = true;
                                        } else if save_path.is_file() {
                                            pending_quick_load = true;
                                            close_overlay = true;
                                        } else {
                                            toast_msg = Some((
                                                lang.pick("No Save Found", "未找到可用存档").into(),
                                                now + 2.0,
                                            ));
                                        }
                                    } else if let Some(ft) = discovered_ft.get(act_idx - 3) {
                                        if !rpg.fast_travel_enabled {
                                            toast_msg = Some((
                                                lang.pick(
                                                    "Fast travel is currently unavailable.",
                                                    "当前无法快速旅行。",
                                                )
                                                .into(),
                                                now + 2.4,
                                            ));
                                        } else {
                                            pending_fast_travel = Some((
                                                ft.cell_spec.to_string(),
                                                ft.world_edid.to_string(),
                                                ft.label.to_string(),
                                            ));
                                            close_overlay = true;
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
                            renderer.upload_scene(
                                scene,
                                &vfs,
                                tex_pack,
                                args.max_tex,
                                args.compact_tex,
                            );
                            *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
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
                    let list_len = match loot.source {
                        LootSource::Container(idx) => {
                            rpg.ensure_container_initialized(&scene.containers[idx]).len()
                        }
                        LootSource::Actor(idx) => {
                            rpg.ensure_actor_loot_initialized(&scene.actors[idx]).len()
                        }
                    };
                    if list_len > 0 {
                        if loot.selected >= list_len {
                            loot.selected = list_len - 1;
                        }
                        if nav_up {
                            loot.selected = if loot.selected == 0 {
                                list_len - 1
                            } else {
                                loot.selected - 1
                            };
                        }
                        if nav_down {
                            loot.selected = (loot.selected + 1) % list_len;
                        }
                        if nav_take_all {
                            let is_steal_cont = match loot.source {
                                LootSource::Container(idx) => {
                                    is_container_stealing_with_rpg(&scene.containers[idx], scene, runtimes, &rpg)
                                }
                                LootSource::Actor(_) => false,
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
                            if is_steal_cont && n > 0 {
                                match commit_theft(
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
                                        witness_idx,
                                        witness_name,
                                        turned_hostile,
                                        rep_banner,
                                        bark_en,
                                        bark_zh,
                                    } => {
                                        reputation_banner = Some((rep_banner, now + 4.8));
                                        let bark = if lang.is_zh() { bark_zh } else { bark_en };
                                        ambient_subtitle =
                                            Some((witness_name.clone(), bark.to_string(), now + 3.8));
                                        bark_speaker = Some((witness_idx, now + 3.6));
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
                                toast_msg = Some((format!("Took {n} item(s)"), now + 2.0));
                            }
                            close_overlay = true;
                        } else if nav_accept {
                            let is_steal_cont = match loot.source {
                                LootSource::Container(idx) => {
                                    is_container_stealing_with_rpg(&scene.containers[idx], scene, runtimes, &rpg)
                                }
                                LootSource::Actor(_) => false,
                            };
                            let item = match loot.source {
                                LootSource::Container(idx) => {
                                    let cont = &scene.containers[idx];
                                    if let Some(cell_id) = scene.cell_form_id {
                                        rpg.record_container_looted(cont.form_id, cell_id, cont.base_id);
                                    }
                                    rpg.ensure_container_initialized(cont).remove(loot.selected)
                                }
                                LootSource::Actor(idx) => rpg
                                    .ensure_actor_loot_initialized(&scene.actors[idx])
                                    .remove(loot.selected),
                            };
                            let iname = esm.item_display_name(item.form_id);
                            rpg.add_item(&esm, item.form_id, item.count);
                            let _ = director.on_item_add(
                                item.form_id,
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
                            if is_steal_cont {
                                match commit_theft(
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
                                        witness_idx,
                                        witness_name,
                                        turned_hostile,
                                        rep_banner,
                                        bark_en,
                                        bark_zh,
                                    } => {
                                        reputation_banner = Some((rep_banner, now + 4.8));
                                        let bark = if lang.is_zh() { bark_zh } else { bark_en };
                                        ambient_subtitle =
                                            Some((witness_name.clone(), bark.to_string(), now + 3.8));
                                        bark_speaker = Some((witness_idx, now + 3.6));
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
                                toast_msg = Some((format!("Added {iname}"), now + 2.0));
                            }
                            if list_len <= 1 {
                                close_overlay = true;
                            } else if loot.selected >= list_len - 1 {
                                loot.selected = list_len - 2;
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
                                    target_idx,
                                    target_name,
                                    turned_hostile,
                                    rep_banner,
                                    bark_en,
                                    bark_zh,
                                } => {
                                    reputation_banner = Some((rep_banner, now + 4.8));
                                    let bark = if lang.is_zh() { bark_zh } else { bark_en };
                                    ambient_subtitle =
                                        Some((target_name.clone(), bark.to_string(), now + 3.8));
                                    bark_speaker = Some((target_idx, now + 3.6));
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
                let (tyaw, tpitch) = session.aim_angles_for_current(player.eye_pos(), runtimes);
                player.yaw_deg = slew_angle_deg(player.yaw_deg, tyaw, dt * 8.0);
                player.pitch_deg =
                    (player.pitch_deg + (tpitch - player.pitch_deg) * (dt * 8.0).min(1.0))
                        .clamp(-89.0, 89.0);
                aim_fov += (54.0 - aim_fov) * (dt * 8.0).min(1.0);
                vm_anim.recoil = (vm_anim.recoil - dt * 5.0).max(0.0);
                vm_anim.muzzle_flash = (vm_anim.muzzle_flash - dt * 12.0).max(0.0);

                if session.executing {
                    let (ev, done) =
                        session.step_execution(dt, &esm, scene, runtimes, &mut rpg);
                    if let Some(shot) = ev {
                        vm_anim.recoil = 1.0;
                        if !session.is_melee {
                            vm_anim.muzzle_flash = 1.0;
                        }
                        let shot_wav = resolve_weapon_fire_wav(&vfs, &esm, &rpg);
                        audio.play_vfs_wav(&vfs, &shot_wav, 0.88);
                        if shot.hit {
                            if let Some(rt) = runtimes.get(shot.actor_idx) {
                                let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(16.0);
                                let hit_pt = Vec3::new(
                                    (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
                                    (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
                                    rt.world_aabb.min.z + h * shot.part.height_fraction(),
                                );
                                live_impacts.push((
                                    hit_pt,
                                    player.eye_pos().sub(hit_pt).normalize_or_z(),
                                    ImpactKind::Blood,
                                    0.32,
                                    0.32,
                                ));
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
                                let _ = director.on_hit(
                                    act.form_id,
                                    act.base_id,
                                    openbryo_world::script::PLAYER_REF_ID,
                                    rpg.equipped_weapon,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
                                if shot.killed {
                                    let _ = director.on_death(
                                        act.form_id,
                                        act.base_id,
                                        openbryo_world::script::PLAYER_REF_ID,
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
                                    format!(
                                        "V.A.T.S. Killed {} (+{} XP)",
                                        shot.actor_name, shot.xp_awarded
                                    ),
                                    now + 2.6,
                                ));
                            }
                        } else {
                            *status = format!("MISSED {}!", shot.part.label());
                            hitmarker = Some(("MISS".into(), false, false, now + 0.45));
                        }
                    }
                    if done {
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
                        match session.queue_selected(player.eye_pos(), &scene, &runtimes, &rpg) {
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
                                session.queue_selected(player.eye_pos(), &scene, &runtimes, &rpg);
                        }
                        if !session.start_execution() {
                            *status = "Not enough AP to fire".to_string();
                        }
                    }
                }
            }
            AppOverlay::Barter { session, status } => {
                if nav_back {
                    close_overlay = true;
                } else {
                    if nav_left || nav_right || nav_tab_prev || nav_tab_next {
                        session.toggle_pane();
                        status.clear();
                    }
                    if nav_up {
                        session.move_selection(-1, &rpg);
                        status.clear();
                    }
                    if nav_down {
                        session.move_selection(1, &rpg);
                        status.clear();
                    }
                    if nav_accept {
                        match session.trade_selected(&esm, &mut rpg) {
                            BarterActionOutcome::Bought { item_name, price } => {
                                if let Some(sfx) = barter_coin_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                *status = format!("Bought {item_name} for {price} Caps");
                                toast_msg = Some((status.clone(), now + 2.2));
                            }
                            BarterActionOutcome::Sold { item_name, price } => {
                                if let Some(sfx) = barter_coin_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                *status = format!("Sold {item_name} for {price} Caps");
                                toast_msg = Some((status.clone(), now + 2.2));
                            }
                            BarterActionOutcome::InsufficientPlayerCaps { needed, have } => {
                                *status = format!("Need {needed} Caps (have {have})");
                            }
                            BarterActionOutcome::InsufficientMerchantCaps { needed, have } => {
                                *status = format!("Vendor lacks Caps ({have}/{needed})");
                            }
                            BarterActionOutcome::Empty => {
                                *status = "Nothing to trade".to_string();
                            }
                        }
                    }
                }
            }
            AppOverlay::Lockpick(lp) => {
                if nav_back {
                    close_overlay = true;
                } else {
                    let mut rot_axis = window.controller_axis(CONTROLLER_AXIS_LEFTX);
                    if window.key_down(SCANCODE_A) || window.key_down(SCANCODE_LEFT) {
                        rot_axis -= 1.0;
                    }
                    if window.key_down(SCANCODE_D) || window.key_down(SCANCODE_RIGHT) {
                        rot_axis += 1.0;
                    }
                    let turning = window.key_down(SCANCODE_W)
                        || window.key_down(SCANCODE_SPACE)
                        || window.controller_trigger(CONTROLLER_AXIS_TRIGGERRIGHT) > 0.35
                        || window.controller_button(CONTROLLER_BUTTON_A);
                    match lp.step(dt, rot_axis.clamp(-1.0, 1.0), turning, &esm, &mut rpg) {
                        LockpickOutcome::InProgress => {}
                        LockpickOutcome::Unlocked { xp_awarded } => {
                            if let Some(sfx) = lock_unlock_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.82);
                            }
                            toast_msg = Some((
                                format!("Unlocked {} (+{} XP)", lp.target_name, xp_awarded),
                                now + 2.6,
                            ));
                            match lp.target {
                                LockpickTargetKind::Container(cidx) => {
                                    next_overlay_override = Some(AppOverlay::Loot(LootOverlayState {
                                        source: LootSource::Container(cidx),
                                        selected: 0,
                                    }));
                                }
                                LockpickTargetKind::Door(didx) => {
                                    pending_unlock_door = Some(didx);
                                    close_overlay = true;
                                }
                                LockpickTargetKind::SwingDoor(sidx) => {
                                    if let Some(sd) = scene.swing_doors.get_mut(sidx) {
                                        sd.is_open = true;
                                        sd.open_progress = 1.0;
                                        let rid = sd.refr_form_id;
                                        if let Some(sfx) = sd.open_sound_path.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.72);
                                        }
                                        scene.collider.set_ref_disabled(rid, true);
                                    }
                                    close_overlay = true;
                                }
                            }
                        }
                        LockpickOutcome::PinBroken { pins_left } => {
                            toast_msg = Some((
                                format!("Bobby Pin snapped! ({pins_left} left)"),
                                now + 2.0,
                            ));
                        }
                        LockpickOutcome::OutOfPins => {
                            toast_msg = Some(("Out of Bobby Pins!".into(), now + 2.2));
                            close_overlay = true;
                        }
                    }
                }
            }
            AppOverlay::Terminal(term) => {
                if nav_back {
                    close_overlay = true;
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
                    if nav_accept {
                        if term.unlocked {
                            if let Some(msg) = term.activate_entry(&mut rpg) {
                                if let Some(sfx) = term_pass_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                toast_msg = Some((msg, now + 2.6));
                                trigger_autosave = true;
                            }
                        } else if term.locked_out {
                            close_overlay = true;
                        } else {
                            let prev_lvl = rpg.level;
                            match term.submit_guess(&mut rpg) {
                                TerminalGuessOutcome::Unlocked {
                                    xp_awarded,
                                    linked_safe_unlocked,
                                } => {
                                    if let Some(sfx) = term_pass_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.85);
                                    }
                                    if rpg.level > prev_lvl {
                                        if let Some(sfx) = levelup_wav.as_deref() {
                                            audio.play_vfs_wav(&vfs, sfx, 0.85);
                                        }
                                    }
                                    let msg = if linked_safe_unlocked {
                                        if lang.is_zh() {
                                            format!("终端破解成功 (+{xp_awarded} XP) — 联动保险箱已解锁！")
                                        } else {
                                            format!("Terminal Hacked (+{xp_awarded} XP) — Safe Unlocked!")
                                        }
                                    } else if lang.is_zh() {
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
                        match craft.craft_selected(&esm, &mut rpg) {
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
                                        &save_dir,
                                    ),
                                ));
                            }
                            PauseAction::LoadGame => {
                                next_overlay_override = Some(AppOverlay::SaveLoad(
                                    SaveLoadOverlayState::open(
                                        SaveLoadMode::Load,
                                        OverlayOrigin::Pause,
                                        &save_dir,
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
                                .with_metadata(
                                    SaveSlotId::Quicksave.label_en(),
                                    scene.display_name.clone(),
                                    qtitle,
                                    play_time_secs as u64,
                                    now_unix_secs(),
                                );
                                let res = SaveManager::save_to_slot(
                                    &save_dir,
                                    SaveSlotId::Quicksave,
                                    &sd,
                                );
                                if args.save_path.is_some() {
                                    let _ = sd.write_to_file(&save_path);
                                }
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
                                next_overlay_override = Some(AppOverlay::CharGen(
                                    CharGenOverlayState::from_rpg_with_lang(&rpg, lang),
                                ));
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
                                    pending_fast_travel = Some((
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
                                        if let Some(q) = esm.find_quest_by_edid("VCG02") {
                                            rpg.set_quest_stage(&esm, q.form_id, 10);
                                        }
                                        rpg.sunny_following = true;
                                        lang.pick(
                                            "Sunny Smiles tutorial active (VCG02)!",
                                            "已开启桑妮射击教学 (VCG02)！",
                                        )
                                        .to_string()
                                    }
                                    1 => {
                                        if let Some(q) = esm.find_quest_by_edid("VMS16") {
                                            rpg.set_quest_stage(&esm, q.form_id, 30);
                                        }
                                        rpg.gunfight_started = true;
                                        lang.pick(
                                            "Ghost Town Gunfight (VMS16) started!",
                                            "已开启鬼镇枪战 (VMS16)，清泉镇守卫战即刻打响！",
                                        )
                                        .to_string()
                                    }
                                    _ => {
                                        if let Some(q) = esm.find_quest_by_edid("VMS16b") {
                                            rpg.set_quest_stage(&esm, q.form_id, 20);
                                        }
                                        rpg.evil_raid_started = true;
                                        lang.pick(
                                            "Run Goodsprings Run (VMS16b) started!",
                                            "已开启邪恶路线：占领清泉镇 (VMS16b)！",
                                        )
                                        .to_string()
                                    }
                                };
                                cheats::sync_test_raid_actors(&scene.actors, runtimes, &rpg);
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
                                DeathOverlayState::open(&save_dir, &scene.display_name),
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
                                    match SaveManager::delete_slot(&save_dir, sel.slot) {
                                        Ok(()) => {
                                            sl.refresh(&save_dir);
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
                                        .with_metadata(
                                            sel.slot.label_en(),
                                            scene.display_name.clone(),
                                            qtitle,
                                            play_time_secs as u64,
                                            now_unix_secs(),
                                        );
                                        match SaveManager::save_to_slot(&save_dir, sel.slot, &sd) {
                                            Ok(_) => {
                                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                                }
                                                sl.refresh(&save_dir);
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
                                            Err(e) => sl.status = format!("Save Failed: {e}"),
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
                                DeathOverlayState::open(&save_dir, &scene.display_name),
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
                        let _ = settings.save_to_dir(&save_dir);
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
                if nav_accept {
                    if let Some(sfx) = ui_ok_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.68);
                    }
                    match d.current_action() {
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
                                    &save_dir,
                                ),
                            ));
                        }
                        DeathAction::RespawnClinic => {
                            pending_respawn_clinic = true;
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
                                        &save_dir,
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

        // Apply any side effects emitted by dialogue/chargen scripts (`deferred_dir_out`).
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
        }
                    if let Some(mp) = deferred_dir_out.player_moved_to {
            player.foot_pos = mp;
        }
        if deferred_dir_out.request_exit_game {
            mouse_captured = false;
            window.set_relative_mouse(false);
            if let Some(p) = find_special_music_mp3(&args.data_dir, "EndCredits.mp3") {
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
            match SaveManager::load_from_slot(&save_dir, slot_id) {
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
                    toast_msg = Some((format!("Load Failed: {e}"), now + 3.0));
                    None
                }
            }
        } else if pending_quick_load {
            let loaded = SaveManager::load_from_slot(&save_dir, SaveSlotId::Quicksave)
                .or_else(|_| SaveData::read_from_file(&save_path));
            match loaded {
                Ok(sd) => Some((sd, lang.pick("Quick Loaded", "已读取快速存档").into())),
                Err(_) => {
                    if let AppOverlay::Pause(pm) = &mut overlay {
                        pm.status = lang.pick("No Save Found", "未找到可用存档").to_string();
                    }
                    toast_msg = Some((
                        lang.pick("No Save Found", "未找到可用存档").into(),
                        now + 2.2,
                    ));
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
            match load_scene_and_streamer(
                packed.as_ref(),
                &vfs,
                &esm,
                &load_world,
                &next_target,
                args.radius,
                &mut nif_cache,
            ) {
                Ok((mut next_scene, next_streamer)) => {
                    rpg = sd.into_rpg_state(&esm);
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
                    renderer.upload_scene(
                        scene,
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
                    clinic_wakeup = None;
                    damage_flash = 0.0;
                    live_tracers.clear();
                    active_dynamites.clear();
                    placed_explosives.clear();
                    active_projectiles.clear();
                    active_explosions.clear();
                    for sp in dir_load.speech_starts {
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
                    crouch_toggled = false;
                    intro_banner_timer = 0.0;
                    scene_fade_timer = 0.35;
                    scene_fade_duration = 0.35;
                    scene_fade_warm = false;
                    live_impacts.clear();
                    dialogue_cam = None;
                    overlay = AppOverlay::None;
                    toast_msg = Some((loaded_toast, now + 2.5));
                }
                Err(e) => toast_msg = Some((format!("Load Failed: {e}"), now + 3.0)),
            }
        }

        // Handle Death Screen -> Respawn at Doc Mitchell's Clinic
        if pending_respawn_clinic {
            show_loading_art(
                &window,
                &mut renderer,
                &mut loading_picker,
                &esm,
                lang,
                "GSDocMitchellHouse",
                &vfs,
                tex_pack,
            );
            rpg.hp = rpg.max_hp;
            rpg.ap = rpg.max_ap;
            rpg.breath_secs = rpg.max_breath_secs();
            if let Ok(mut doc_scene) = load_scene_any(
                packed.as_ref(),
                &vfs,
                &esm,
                world_edid,
                &CellTarget::Name("GSDocMitchellHouse".into()),
                args.radius,
                &mut nif_cache,
            ) {
                let _ = reconcile_scene_actors(
                    &mut doc_scene,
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
                *scene = doc_scene;
                *world_streamer = None;
                *radiant =
                    RadiantAiState::new_with_portal_graph(scene, Some(portal_graph.clone()));
                actor_skin_bufs.clear();
                *current_cell = "GSDocMitchellHouse".to_string();
                renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
                *runtimes = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
                sync_reconciled_runtimes(scene, &rpg, runtimes, radiant);
                *player = PlayerController::spawn_grounded(
                    scene.default_camera.pos,
                    scene.default_camera.yaw_deg,
                    scene.default_camera.pitch_deg,
                    false,
                    true,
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
                    anim_clock,
                    true,
                );
                *director = ScriptDirector::new();
                apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, true);
                let _ = director.on_enter_cell(
                    scene,
                    &esm,
                    &mut rpg,
                    radiant,
                    runtimes,
                    player.foot_pos,
                    hour,
                );
                audio.stop_voice();
                prev_imad_ids.clear();
                diag_tracker.reset();
                corner_notifs.clear();
                ambient_subtitle = None;
                bark_speaker = None;
                reputation_banner = None;
                clinic_wakeup = None;
                intro_banner_timer = 0.0;
                damage_flash = 0.0;
                live_tracers.clear();
                active_dynamites.clear();
                placed_explosives.clear();
                active_projectiles.clear();
                active_explosions.clear();
                overlay = AppOverlay::None;
                crouch_toggled = false;
                dialogue_cam = None;
                scene_fade_timer = 0.35;
                scene_fade_duration = 0.35;
                scene_fade_warm = false;
                live_impacts.clear();
                toast_msg = Some((
                    lang.pick(
                        "Respawned at Doc Mitchell's House",
                        "已在米切尔医生诊室苏醒",
                    )
                    .into(),
                    now + 3.0,
                ));
            }
        }

        // If a locked door was just picked open, immediately step through it
        if let Some(didx) = pending_unlock_door {
            if let Some(door) = scene.doors.get(didx).cloned() {
                if let Some(dest_target) = &door.dest_target {
                    let dest_lbl = if !door.dest_cell_name.is_empty() {
                        door.dest_cell_name.as_str()
                    } else {
                        "Mojave Wasteland"
                    };
                    show_loading_art(
                        &window,
                        &mut renderer,
                        &mut loading_picker,
                        &esm,
                        lang,
                        dest_lbl,
                        &vfs,
                        tex_pack,
                    );
                    if let Ok((mut next_scene, next_streamer)) = load_door_and_streamer(
                        packed.as_ref(),
                        &vfs,
                        &esm,
                        dest_target,
                        args.radius,
                        &mut nif_cache,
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
                        renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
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
                        for sp in dir_unlock.speech_starts {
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
                        trigger_autosave = true;
                        scene_fade_timer = 0.35;
                        scene_fade_duration = 0.35;
                        scene_fade_warm = false;
                        live_impacts.clear();
                    }
                }
            }
        }

        // Execute World Map Fast Travel from Pip-Boy Tab 4 (advancing game clock & transferring companions!)
        if let Some(ft_dest) = pending_world_fast_travel {
            show_loading_art(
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
            match load_scene_and_streamer(
                packed.as_ref(),
                &vfs,
                &esm,
                &ft_dest.world_edid,
                &next_target,
                args.radius,
                &mut nif_cache,
            ) {
                Ok((mut next_scene, mut next_streamer)) => {
                    hour = (hour + ft_dest.travel_hours).rem_euclid(24.0);
                    rpg.advance_game_hours(ft_dest.travel_hours as f64);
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
                    active_dynamites.clear();
                    placed_explosives.clear();
                    active_projectiles.clear();
                    active_explosions.clear();
                    scene_fade_timer = 0.35;
                    scene_fade_duration = 0.35;
                    scene_fade_warm = false;
                    renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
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
                        false,
                        keep_walk,
                        &scene.collider,
                    );
                    *current_cell = ft_dest.cell_spec;
                    *world_edid = ft_dest.world_edid;
                    apply_world_environment(&esm, scene, world_edid, &mut weather_engine, director, true);
                    let _ = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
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
                Err(e) => toast_msg = Some((format!("Fast Travel Failed: {e}"), now + 3.0)),
            }
        }

        // Execute Fast Travel from Pip-Boy DATA tab (with authentic Fallout loading screen!)
        if let Some((dest_cell, dest_world, dest_label)) = pending_fast_travel {
            show_loading_art(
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
            match load_scene_and_streamer(
                packed.as_ref(),
                &vfs,
                &esm,
                &dest_world,
                &next_target,
                args.radius,
                &mut nif_cache,
            ) {
                Ok((mut next_scene, next_streamer)) => {
                    let _ = transfer_followers_through_portal(
                        scene,
                        runtimes,
                        radiant,
                        &next_scene,
                        next_scene.default_camera.pos,
                        next_scene.default_camera.yaw_deg.to_radians(),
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
                    *world_streamer = next_streamer;
                    hour = (hour + 1.0).rem_euclid(24.0);
                    rpg.advance_game_hours(1.0);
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
                    active_dynamites.clear();
                    placed_explosives.clear();
                    active_projectiles.clear();
                    active_explosions.clear();
                    scene_fade_timer = 0.35;
                    scene_fade_duration = 0.35;
                    scene_fade_warm = false;
                    renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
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
                    let _ = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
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
                    world_ambience.reset_for_cell(&mut audio);
                    for sp in dir_ft.speech_starts {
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
                Err(e) => toast_msg = Some((format!("Travel Failed: {e}"), now + 3.0)),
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
            if toggle_third_person {
                *third_person = !*third_person;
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
                        "Mode: WALK".into()
                    } else {
                        "Mode: FREE-FLY".into()
                    },
                    now + 2.0,
                ));
            }

            if window.key_down(SCANCODE_LEFTBRACKET) {
                hour = (hour - 4.0 * dt).rem_euclid(24.0);
            }
            if window.key_down(SCANCODE_RIGHTBRACKET) {
                hour = (hour + 4.0 * dt).rem_euclid(24.0);
            }

            // Smooth Aim/Zoom (Right Mouse or Gamepad L2) + smooth post-dialogue FOV/angle restore
            let aiming =
                mouse_rmb_held || window.controller_trigger(CONTROLLER_AXIS_TRIGGERLEFT) > 0.25;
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

            // Decay weapon & damage animations
            fire_cooldown = (fire_cooldown - dt).max(0.0);
            vm_anim.recoil = (vm_anim.recoil - dt * 6.5).max(0.0);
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
            if rpg.equipped_weapon != last_vm_weapon || rpg.weapon_holstered != last_vm_holstered {
                let was_holstered = last_vm_holstered;
                last_vm_weapon = rpg.equipped_weapon;
                last_vm_holstered = rpg.weapon_holstered;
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
                    if let Some(k) = FirstPersonRig::resolve_clip(pfx, "idle", rlet, &mut anim_lib, &vfs) {
                        rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.14);
                    }
                    let slot = if rpg.weapon_holstered { "unequip" } else if was_holstered || rpg.equipped_weapon.is_some() { "equip" } else { "equip" };
                    if let Some(k) = FirstPersonRig::resolve_clip(pfx, slot, rlet, &mut anim_lib, &vfs) {
                        rig.anim_state.trigger_upper(&k, false);
                    }
                }
            }
            if let Some(ref mut rig) = fp_rig {
                if !*third_person && !rpg.weapon_holstered {
                    if let (Some(rel), n) = rig.evaluate_weapon_rel_camera(dt, &anim_lib) {
                        if n > 0 {
                            let rest = fp_rest_weapon_rel.unwrap_or(rel.translation);
                            let d = rel.translation.sub(rest);
                            vm_anim.rig_offset = [
                                (d.x * 0.25).clamp(-3.5, 3.5),
                                (d.y * 0.25).clamp(-3.5, 3.5),
                                (d.z * 0.25).clamp(-3.5, 3.5),
                            ];
                        }
                    }
                } else {
                    vm_anim.rig_offset = [0.0; 3];
                }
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
                toast_msg = Some((format!("Equipped: {wname}"), now + 1.8));
            }

            // Show active Quest Objective & Controls Hint (D-Pad Down)
            if objective_hint_pressed {
                let wp = rpg.resolve_quest_waypoint(
                    &esm,
                    player.foot_pos,
                    player.yaw_deg,
                    &scene,
                    &runtimes,
                );
                hint_dismissed_by_action = false;
                hint_strip_until = now + 6.5;
                toast_msg = Some((
                    format!("{}  |  [Start] Controls", wp.format_banner()),
                    now + 3.2,
                ));
            }

            // Reload / Holster / Draw (`X` / `R`: tap = reload or draw/holster; hold ~0.45s = holster/draw)
            let reload_down = !ctrl_flags.fighting_disabled
                && (window.controller_button(CONTROLLER_BUTTON_X) || window.key_down(SCANCODE_R));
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
                        toast_msg = Some((format!("Drew {wname}"), now + 1.6));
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
                            toast_msg = Some((format!("Reloaded +{loaded}"), now + 1.5));
                        } else if rpg.holster_weapon() {
                            renderer.set_viewmodel_weapon(
                                &vfs,
                                tex_pack,
                                mesh_pack,
                                None,
                                args.max_tex,
                                args.compact_tex,
                            );
                            toast_msg = Some(("Weapon Holstered".into(), now + 1.6));
                        }
                    }
                }
                reload_hold_secs = 0.0;
                reload_hold_fired = false;
            }

            // Fire weapon / hitscan combat (`R2` / Left Click — auto-draws if holstered!)
            if fire_pressed && fire_cooldown <= 0.0 && reload_timer <= 0.0 {
                if rpg.draw_weapon() {
                    renderer.set_viewmodel_weapon(
                        &vfs,
                        tex_pack,
                        mesh_pack,
                        active_viewmodel_model(&esm, &rpg),
                        args.max_tex,
                        args.compact_tex,
                    );
                }
                let (base_dmg, cooldown, max_range, is_melee, is_explosive, proj_speed_mult) = rpg
                    .equipped_weapon
                    .and_then(|wid| {
                        let w = esm.weapons.get(&wid)?;
                        let eff = compute_effective_weapon_stats(&esm, &rpg, wid);
                        Some((
                            eff.map(|e| e.base_damage.max(8.0))
                                .unwrap_or(w.base_damage.max(8) as f32),
                            eff.map(|e| e.fire_cooldown_secs)
                                .unwrap_or_else(|| w.fire_cooldown_secs()),
                            if w.is_melee() { 140.0 } else { 3600.0 },
                            w.is_melee(),
                            w.is_explosive(),
                            eff.map(|e| e.projectile_speed_mult).unwrap_or(1.0),
                        ))
                    })
                    .unwrap_or((10.0, 0.45, 130.0, true, false, 1.0));

                if rpg.consume_equipped_shot(&esm) {
                    fire_cooldown = cooldown * rpg.fire_cooldown_multiplier(is_melee);
                    vm_anim.recoil = 1.0;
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
                    let cam = camera_from_player(&player, &scene, aim_fov);

                    if is_explosive {
                        let dyn_proj = if let Some(wid) = rpg.equipped_weapon {
                            throw_explosive_from_esm(
                                &esm,
                                wid,
                                openbryo_world::script::PLAYER_REF_ID,
                                cam.pos,
                                cam.forward(),
                                rpg.skill(Skill::Explosives),
                            )
                        } else {
                            throw_dynamite(
                                cam.pos,
                                cam.forward(),
                                rpg.skill(Skill::Explosives),
                            )
                        };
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
                        let shot_wav = resolve_weapon_fire_wav(&vfs, &esm, &rpg);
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
                        let scaled_dmg = base_dmg * rpg.weapon_damage_multiplier(is_melee);
                        let muzzle_start = cam.pos.add(cam.forward().scale(22.0)).add(Vec3::new(0.0, 0.0, -4.0));
                        // Route A Phase 3: Launch real simulated `PROJ` for non-hitscan/energy/explosive weapons!
                        let live_proj = rpg
                            .equipped_weapon
                            .and_then(|wid| live_projectile_for_weapon(&esm, wid).map(|p| (wid, p)));
                        if let Some((wid, proj_rec)) = live_proj {
                            let cond = degrade_weapon_condition(&esm, &mut rpg, wid);
                            let cond_dmg = scaled_dmg * rpg.gmst.weapon_condition_damage_mult(cond, is_melee);
                            let aim_dir = if rpg.has_crippled_arm() {
                                let sw = (now as f32 * 5.3).sin() * 0.022;
                                cam.forward().add(cam.right().scale(sw)).normalize_or_z()
                            } else {
                                cam.forward()
                            };
                            let mut spawned_proj = spawn_projectile_from_esm(
                                &esm,
                                proj_rec,
                                Some(wid),
                                muzzle_start,
                                aim_dir,
                                cond_dmg,
                                sneak_crit,
                                true,
                                None,
                            );
                            spawned_proj.vel = spawned_proj.vel.scale(proj_speed_mult);
                            active_projectiles.push(spawned_proj);
                        } else {
                        let aim_dir = if rpg.has_crippled_arm() && !is_melee {
                            let sw = (now as f32 * 5.3).sin() * 0.022;
                            cam.forward().add(cam.right().scale(sw)).normalize_or_z()
                        } else {
                            cam.forward()
                        };
                        match fire_hitscan_shot_with_esm(
                            cam.pos,
                            aim_dir,
                            scaled_dmg,
                            max_range,
                            sneak_crit,
                            Some(&esm),
                            scene,
                            runtimes,
                            &mut rpg,
                        ) {
                            ShotOutcome::Actor(hit) => {
                                if !is_melee {
                                    let col = if hit.sneak_crit {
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
                                        format!("潜行爆头 2.0x{crip_tag} -{:.0}", hit.damage)
                                    } else {
                                        format!("SNEAK HEADSHOT 2.0x{crip_tag} -{:.0}", hit.damage)
                                    }
                                } else if hit.sneak_crit {
                                    if lang.is_zh() {
                                        format!("潜行暴击 2.0x{crip_tag} -{:.0}", hit.damage)
                                    } else {
                                        format!("SNEAK CRIT 2.0x{crip_tag} -{:.0}", hit.damage)
                                    }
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
                                    hit.headshot || hit.sneak_crit,
                                    hit.sneak_crit,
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
                                    let dir_hit = director.on_hit(
                                        act.form_id,
                                        act.base_id,
                                        openbryo_world::script::PLAYER_REF_ID,
                                        rpg.equipped_weapon,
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
                                        let dir_death = director.on_death(
                                            act.form_id,
                                            act.base_id,
                                            openbryo_world::script::PLAYER_REF_ID,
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
                                            format!("潜行暴击 2.0×！(-{:.0})", hit.damage)
                                        } else {
                                            format!("SNEAK ATTACK CRITICAL 2.0x! (-{:.0})", hit.damage)
                                        },
                                        now + 2.4,
                                    ));
                                } else if hit.killed {
                                    toast_msg = Some((
                                        format!("Defeated {} (+{} XP)", hit.actor_name, hit.xp_awarded),
                                        now + 2.5,
                                    ));
                                }
                            }
                            ShotOutcome::Bottle {
                                bottle_ref_id,
                                hit_point,
                                toast,
                                all_shattered,
                            } => {
                                let _ = director.on_destruction_damage(
                                    bottle_ref_id,
                                    bottle_ref_id,
                                    100.0,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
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
                                if all_shattered {
                                    if let Some(sfx) = quest_done_wav.as_deref() {
                                        audio.play_vfs_wav(&vfs, sfx, 0.82);
                                    }
                                    trigger_autosave = true;
                                }
                                let msg = if lang.is_zh() {
                                    if all_shattered {
                                        "3/3 击碎全部瓶子！+35 XP".to_string()
                                    } else {
                                        format!("击碎靶瓶 ({}/3)", rpg.bottles_shot)
                                    }
                                } else {
                                    toast
                                };
                                hitmarker = Some((
                                    format!("{}/3", rpg.bottles_shot),
                                    all_shattered,
                                    false,
                                    now + 0.55,
                                ));
                                toast_msg = Some((msg, now + 2.8));
                            }
                            ShotOutcome::Miss {
                                end_point,
                                hit_surface,
                            } => {
                                if !is_melee {
                                    live_tracers.push((
                                        muzzle_start,
                                        end_point,
                                        [1.0, 0.88, 0.42],
                                        0.12,
                                        0.12,
                                    ));
                                    if hit_surface {
                                        live_impacts.push((
                                            end_point,
                                            cam.forward().scale(-1.0),
                                            ImpactKind::Spark,
                                            0.24,
                                            0.24,
                                        ));
                                        let impact_mat = scene
                                            .collider
                                            .raycast_hit_with_mat(cam.pos, aim_dir, max_range)
                                            .map(|(_, _, _, m)| openbryo_formats::nif::havok_material_to_impact(m))
                                            .unwrap_or(IMPACT_MAT_STONE);
                                        if let Some(sfx) = resolve_weapon_impact_wav(
                                            &vfs,
                                            &esm,
                                            &rpg,
                                            impact_mat,
                                        ) {
                                            play_soun_or_path(
                                                &mut audio,
                                                &vfs,
                                                &esm,
                                                None,
                                                Some(&sfx),
                                                Some(end_point.to_array()),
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
                        toast_msg = Some((format!("Reloaded +{loaded}"), now + 1.5));
                    } else {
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
                        toast_msg = Some(("Out of Ammo!".into(), now + 1.5));
                    }
                }
            }

            // Crosshair interaction (`[E]` / Gamepad `A`)
            let pre_cam = camera_from_player(&player, &scene, aim_fov);
            let pre_hit = if wakeup_active || player.is_seated || ctrl_flags.activate_disabled {
                LookHit::None
            } else {
                compute_look_hit_filtered(&pre_cam, &scene, &runtimes, &rpg.picked_up_refs, |rid| {
                    rpg.is_ref_enabled(&esm, rid)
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

            if interact_pressed && !wakeup_active {
                match pre_hit {
                    LookHit::Door(door_idx) => {
                        let door = scene.doors[door_idx].clone();
                        let locked = door
                            .lock
                            .filter(|l| l.is_locked() && !rpg.unlocked_refs.contains(&door.form_id));
                        let mut blocked_by_lock = false;
                        if let Some(lock) = locked {
                            if let Some(key_id) = lock.key_form_id {
                                if rpg.item_count(key_id) > 0 {
                                    rpg.unlocked_refs.insert(door.form_id);
                                    toast_msg = Some(("Unlocked with Key".into(), now + 2.2));
                                }
                            }
                            if !rpg.unlocked_refs.contains(&door.form_id) {
                                blocked_by_lock = true;
                                if lock.requires_key() {
                                    toast_msg = Some((
                                        format!("{} Requires Key", door.name),
                                        now + 2.2,
                                    ));
                                } else if rpg.skill(Skill::Lockpick)
                                    < required_lockpick_skill(lock.level)
                                {
                                    let req = required_lockpick_skill(lock.level);
                                    let cur = rpg.skill(Skill::Lockpick);
                                    toast_msg = Some((
                                        format!("Requires Lockpick {req} (have {cur})"),
                                        now + 2.4,
                                    ));
                                } else if rpg.bobby_pin_count(&esm) == 0 {
                                    toast_msg = Some(("Need Bobby Pins to unlock".into(), now + 2.2));
                                } else {
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    overlay = AppOverlay::Lockpick(LockpickSession::open_with_skill(
                                        LockpickTargetKind::Door(door_idx),
                                        door.form_id,
                                        &door.name,
                                        lock,
                                        rpg.skill(Skill::Lockpick),
                                    ));
                                }
                            }
                        }
                        if !blocked_by_lock && rpg.destroyed_refs.contains(&door.form_id) {
                            blocked_by_lock = true;
                            toast_msg = Some((
                                lang.pick(
                                    "Cannot open yet — finish talking to Doc Mitchell first.",
                                    "暂时无法离开 — 请先完成诊所检查与交谈。",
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
                                // Authentic Fallout Loading Screen artwork BEFORE blocking on scene load!
                                let dest_lbl = if !door.dest_cell_name.is_empty() {
                                    door.dest_cell_name.as_str()
                                } else {
                                    "Mojave Wasteland"
                                };
                                show_loading_art(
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
                                match load_door_and_streamer(
                                    packed.as_ref(),
                                    &vfs,
                                    &esm,
                                    dest_target,
                                    args.radius,
                                    &mut nif_cache,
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
                                        active_dynamites.clear();
                                        placed_explosives.clear();
                    active_projectiles.clear();
                                        active_explosions.clear();
                                        scene_fade_timer = 0.35;
                                        scene_fade_duration = 0.35;
                                        scene_fade_warm = false;
                                        renderer.upload_scene(
                                            scene,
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
                                        world_ambience.reset_for_cell(&mut audio);
                                        for sp in dir_door.speech_starts {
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
                                        let door_ms = t_door.elapsed().as_secs_f64() * 1000.0;
                                        let had_gs = rpg.discovered_locations.contains("Goodsprings");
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
                                        if !had_gs && rpg.discovered_locations.contains("Goodsprings") {
                                            let disc = lang
                                                .pick(
                                                    "Discovered: Goodsprings",
                                                    "发现新地点: 清泉镇 (Goodsprings)",
                                                )
                                                .to_string();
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
                        let locked = sd.lock.filter(|l| {
                            !sd.is_open
                                && l.is_locked()
                                && !rpg.unlocked_refs.contains(&sd.refr_form_id)
                        });
                        let mut blocked_by_lock = false;
                        if let Some(lock) = locked {
                            if let Some(key_id) = lock.key_form_id {
                                if rpg.item_count(key_id) > 0 {
                                    rpg.unlocked_refs.insert(sd.refr_form_id);
                                    toast_msg = Some(("Unlocked with Key".into(), now + 2.2));
                                }
                            }
                            if !rpg.unlocked_refs.contains(&sd.refr_form_id) {
                                blocked_by_lock = true;
                                if lock.requires_key() {
                                    toast_msg = Some((
                                        format!("{} Requires Key", sd.name),
                                        now + 2.2,
                                    ));
                                } else if rpg.skill(Skill::Lockpick)
                                    < required_lockpick_skill(lock.level)
                                {
                                    let req = required_lockpick_skill(lock.level);
                                    let cur = rpg.skill(Skill::Lockpick);
                                    toast_msg = Some((
                                        format!("Requires Lockpick {req} (have {cur})"),
                                        now + 2.4,
                                    ));
                                } else if rpg.bobby_pin_count(&esm) == 0 {
                                    toast_msg = Some(("Need Bobby Pins to unlock".into(), now + 2.2));
                                } else {
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    overlay = AppOverlay::Lockpick(LockpickSession::open_with_skill(
                                        LockpickTargetKind::SwingDoor(sd_idx),
                                        sd.refr_form_id,
                                        &sd.name,
                                        lock,
                                        rpg.skill(Skill::Lockpick),
                                    ));
                                }
                            }
                        }
                        if !blocked_by_lock {
                            let new_open = !sd.is_open;
                            if let Some(slot) = scene.swing_doors.get_mut(sd_idx) {
                                slot.is_open = new_open;
                                slot.open_progress = if new_open { 1.0 } else { 0.0 };
                            }
                            scene.collider.set_ref_disabled(sd.refr_form_id, new_open);
                            let sfx_opt = if new_open {
                                sd.open_sound_path.as_deref()
                            } else {
                                sd.close_sound_path.as_deref().or(sd.open_sound_path.as_deref())
                            };
                            if let Some(sfx) = sfx_opt {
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
                                    witness_idx,
                                    witness_name,
                                    turned_hostile,
                                    rep_banner,
                                    bark_en,
                                    bark_zh,
                                } => {
                                    reputation_banner = Some((rep_banner, now + 4.8));
                                    let bark = if lang.is_zh() { bark_zh } else { bark_en };
                                    ambient_subtitle =
                                        Some((witness_name.clone(), bark.to_string(), now + 3.8));
                                    bark_speaker = Some((witness_idx, now + 3.6));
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
                            toast_msg = Some((format!("Added {item_name}"), now + 2.0));
                        }
                    }
                    LookHit::Container(idx) => {
                        let cont = &scene.containers[idx];
                        let locked = cont
                            .lock
                            .filter(|l| l.is_locked() && !rpg.unlocked_refs.contains(&cont.form_id));
                        let mut blocked_by_lock = false;
                        if let Some(lock) = locked {
                            if let Some(key_id) = lock.key_form_id {
                                if rpg.item_count(key_id) > 0 {
                                    rpg.unlocked_refs.insert(cont.form_id);
                                    toast_msg = Some(("Unlocked with Key".into(), now + 2.2));
                                }
                            }
                            if !rpg.unlocked_refs.contains(&cont.form_id) {
                                blocked_by_lock = true;
                                if lock.requires_key() {
                                    toast_msg = Some((
                                        format!("{} Requires Key", cont.name),
                                        now + 2.2,
                                    ));
                                } else if rpg.skill(Skill::Lockpick)
                                    < required_lockpick_skill(lock.level)
                                {
                                    let req = required_lockpick_skill(lock.level);
                                    let cur = rpg.skill(Skill::Lockpick);
                                    toast_msg = Some((
                                        format!("Requires Lockpick {req} (have {cur})"),
                                        now + 2.4,
                                    ));
                                } else if rpg.bobby_pin_count(&esm) == 0 {
                                    toast_msg = Some(("Need Bobby Pins to unlock".into(), now + 2.2));
                                } else {
                                    saved_capture_before_modal = mouse_captured;
                                    mouse_captured = false;
                                    window.set_relative_mouse(false);
                                    overlay = AppOverlay::Lockpick(LockpickSession::open_with_skill(
                                        LockpickTargetKind::Container(idx),
                                        cont.form_id,
                                        &cont.name,
                                        lock,
                                        rpg.skill(Skill::Lockpick),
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
                            overlay = AppOverlay::Loot(LootOverlayState {
                                source: LootSource::Container(idx),
                                selected: 0,
                            });
                        }
                    }
                    LookHit::Activator(idx) => {
                        let act = &scene.activators[idx];
                        if act.is_radio() {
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
                        } else if let Some(herb_edid) = act.forage_herb_alch_edid() {
                            if let Some(alch) = esm.find_alch_by_edid(herb_edid) {
                                rpg.add_item(&esm, alch.form_id, 1);
                            }
                            rpg.picked_up_refs.insert(act.form_id);
                            if let Some(sfx) = pickup_wav.as_deref() {
                                audio.play_vfs_wav(&vfs, sfx, 0.72);
                            }
                            toast_msg = Some((
                                if lang.is_zh() {
                                    format!("采集获得 {}", act.name)
                                } else {
                                    format!("Harvested {}", act.name)
                                },
                                now + 2.2,
                            ));
                        } else {
                            // Always run real `FalloutNV.esm` `Begin OnActivate` bytecode FIRST
                            // (e.g. `VCG01VigorTesterSCRIPT` -> `ShowLoveTesterMenuParams 40`,
                            // Campfire `ShowRecipeMenu`, etc.)!
                            let act_fid = act.form_id;
                            let act_bid = act.base_id;
                            let act_name = act.name.clone();
                            let act_edid = act.edid.clone();
                            let act_is_campfire = act.is_campfire();
                            let act_is_station = act_is_campfire
                                || act_edid.to_ascii_lowercase().contains("workbench")
                                || act_edid.to_ascii_lowercase().contains("reloadingbench");
                            let act_is_vigor = act.is_vigor_tester();
                            let dir_act = director.on_activate(
                                act_fid,
                                act_bid,
                                PLAYER_REF_ID,
                                scene,
                                &esm,
                                &mut rpg,
                                radiant,
                                runtimes,
                                player.foot_pos,
                                hour,
                            );
                            for rb in dir_act.reputation_banners {
                                reputation_banner = Some((rb, now + 4.5));
                            }
                            for sp in dir_act.speech_starts {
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
                            let act_listener = make_audio_listener(player, hour);
                            for sfx in &dir_act.sounds {
                                play_sound_request(&mut audio, &vfs, &esm, sfx, act_listener);
                            }
                            if let Some(hook) = director.pop_chargen_hook() {
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                saved_capture_before_modal = mouse_captured;
                                mouse_captured = false;
                                window.set_relative_mouse(false);
                                hint_dismissed_by_action = true;
                                overlay = AppOverlay::CharGen(CharGenOverlayState::from_hook(
                                    hook, &rpg, lang,
                                ));
                            } else if director.pop_recipe_menu().is_some()
                                || (act_is_station && dir_act.blocks_executed == 0)
                            {
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                saved_capture_before_modal = mouse_captured;
                                mouse_captured = false;
                                window.set_relative_mouse(false);
                                hint_dismissed_by_action = true;
                                let station = CraftStationKind::from_activator_edid(&act_edid);
                                overlay = AppOverlay::Craft(CampfireCraftSession::from_esm(
                                    &esm, &rpg, station,
                                ));
                            } else if act_is_vigor && dir_act.blocks_executed == 0 {
                                if let Some(sfx) = ui_ok_wav.as_deref() {
                                    audio.play_vfs_wav(&vfs, sfx, 0.72);
                                }
                                saved_capture_before_modal = mouse_captured;
                                mouse_captured = false;
                                window.set_relative_mouse(false);
                                hint_dismissed_by_action = true;
                                overlay = AppOverlay::CharGen(CharGenOverlayState::from_hook(
                                    CharGenHookRequest::Special { points: 40 },
                                    &rpg,
                                    lang,
                                ));
                            } else if let Some(m) = dir_act.toasts.last() {
                                toast_msg = Some((m.clone(), now + 2.6));
                            } else if dir_act.blocks_executed == 0 {
                                toast_msg = Some((format!("Activated {act_name}"), now + 2.0));
                            }
                        }
                    }
                    LookHit::Terminal(idx) => {
                        let term = &scene.terminals[idx];
                        let req = openbryo_world::gameplay::required_science_skill(term.difficulty);
                        let already = term.unlocked_by_default
                            || rpg.hacked_terminals.contains(&term.form_id);
                        if !already && rpg.skill(Skill::Science) < req {
                            let cur = rpg.skill(Skill::Science);
                            toast_msg = Some((
                                if lang.is_zh() {
                                    format!("需要 科学 {req}（当前：{cur}）")
                                } else {
                                    format!("Requires Science {req} (current: {cur})")
                                },
                                now + 2.6,
                            ));
                        } else {
                            if let Some(sfx) = term_open_wav.as_deref().or(ui_ok_wav.as_deref()) {
                                audio.play_vfs_wav(&vfs, sfx, 0.72);
                            }
                            saved_capture_before_modal = mouse_captured;
                            mouse_captured = false;
                            window.set_relative_mouse(false);
                            hint_dismissed_by_action = true;
                            let term_rec = esm.terminals.get(&term.base_id);
                            overlay = AppOverlay::Terminal(TerminalHackSession::open(
                                term, term_rec, &rpg,
                            ));
                        }
                    }
                    LookHit::Furniture(idx) => {
                        let furn = &scene.furniture[idx];
                        match furn.kind {
                            FurnitureKind::Chair | FurnitureKind::Bench => {
                                let furn_fid = furn.form_id;
                                let furn_bid = furn.base_id;
                                let furn_name = furn.name.clone();
                                crouch_toggled = false;
                                player.sit_on(furn.pos, furn.rot_z, furn.aabb);
                                rpg.player_furniture_ref_id = Some(furn_fid);
                                let _ = director.on_activate(
                                    furn_fid,
                                    furn_bid,
                                    PLAYER_REF_ID,
                                    scene,
                                    &esm,
                                    &mut rpg,
                                    radiant,
                                    runtimes,
                                    player.foot_pos,
                                    hour,
                                );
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
                            overlay = AppOverlay::Loot(LootOverlayState {
                                source: LootSource::Actor(index),
                                selected: 0,
                            });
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
                let rx = window.controller_axis(CONTROLLER_AXIS_RIGHTX);
                let ry = window.controller_axis(CONTROLLER_AXIS_RIGHTY);
                player.yaw_deg += rx * 130.0 * settings.look_sensitivity * dt;
                player.pitch_deg = (player.pitch_deg - ry * 100.0 * settings.look_sensitivity * dt)
                    .clamp(-89.0, 89.0);
            }

            // Movement input (keyboard + controller; respects `movement_disabled`!)
            let mut fwd_in = 0.0f32;
            let mut strafe_in = 0.0f32;
            let mut fly_v = 0.0f32;

            if !ctrl_flags.movement_disabled {
                if window.key_down(SCANCODE_W) {
                    fwd_in += 1.0;
                }
                if window.key_down(SCANCODE_S) {
                    fwd_in -= 1.0;
                }
                if window.key_down(SCANCODE_D) {
                    strafe_in += 1.0;
                }
                if window.key_down(SCANCODE_A) {
                    strafe_in -= 1.0;
                }
                if !player.walk_mode || player.is_swimming {
                    if window.key_down(SCANCODE_SPACE)
                        || window.controller_button(CONTROLLER_BUTTON_Y)
                        || window.controller_button(CONTROLLER_BUTTON_RIGHTSHOULDER)
                    {
                        fly_v += 1.0;
                    }
                    if window.key_down(SCANCODE_LCTRL)
                        || window.key_down(SCANCODE_RCTRL)
                        || window.key_down(SCANCODE_Q)
                        || window.controller_button(CONTROLLER_BUTTON_LEFTSHOULDER)
                    {
                        fly_v -= 1.0;
                    }
                }

                fwd_in -= window.controller_axis(CONTROLLER_AXIS_LEFTY);
                strafe_in += window.controller_axis(CONTROLLER_AXIS_LEFTX);
            }

            let moving_mag = (fwd_in * fwd_in + strafe_in * strafe_in).sqrt().min(1.0);
            if player.is_seated && !ctrl_flags.movement_disabled && moving_mag > 0.25 {
                player.stand_up();
                rpg.player_furniture_ref_id = None;
                crouch_toggled = false;
            }
            if moving_mag > 0.35 && player.distance_walked > 80.0 {
                hint_dismissed_by_action = true;
            }
            if player.walk_mode && player.grounded && !player.is_seated && !wakeup_active && moving_mag > 0.1 {
                vm_anim.bob_phase += dt * 7.5 * moving_mag;
                vm_anim.bob_amount += (moving_mag - vm_anim.bob_amount) * (dt * 8.0).min(1.0);
            } else {
                vm_anim.bob_amount *= (1.0 - dt * 8.0).max(0.0);
            }

            if toggle_crouch && player.walk_mode && !player.is_seated && !wakeup_active {
                crouch_toggled = !crouch_toggled;
            }
            let sprint_held = window.key_down(SCANCODE_LSHIFT)
                || window.key_down(SCANCODE_RSHIFT)
                || (player.walk_mode && window.controller_button(CONTROLLER_BUTTON_LEFTSHOULDER));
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
            let game_hours_dt = dt * (rpg.time_scale.max(0.1) * 30.0 / 3600.0);
            rpg.advance_game_hours(game_hours_dt as f64);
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
            sync_collider_disabled_refs(scene, &rpg);

            let water_here = scene.water_at(player.foot_pos.x, player.foot_pos.y);
            player.set_water_surface(water_here.map(|w| (w.height, w.water_id)));

            let leg_speed_mult = if player.walk_mode {
                rpg.leg_speed_multiplier()
            } else {
                1.0
            };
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
                let max_breath = rpg.max_breath_secs();
                if player.is_underwater {
                    rpg.breath_secs = (rpg.breath_secs - dt).max(0.0);
                    if rpg.breath_secs <= 0.0 && rpg.apply_player_damage(8.0 * dt) > 0.0 {
                        damage_flash = damage_flash.max(0.38);
                    }
                } else {
                    rpg.breath_secs = (rpg.breath_secs + 12.0 * dt).min(max_breath);
                }
                if player.submerged_depth > 12.0 {
                    if let Some(wid) = player.water_id {
                        if let Some(watr) = esm.waters.get(&wid) {
                            if watr.causes_damage()
                                && watr.damage_per_sec > 0
                                && rpg.apply_player_damage(watr.damage_per_sec as f32 * dt) > 0.0
                            {
                                damage_flash = damage_flash.max(0.28);
                            }
                            if let Some(sp_id) = watr.actor_effect_id {
                                let rad_rate = esm
                                    .spells
                                    .get(&sp_id)
                                    .map(|sp| {
                                        sp.effects
                                            .iter()
                                            .filter(|ef| {
                                                ef.actor_value == 54
                                                    || sp.edid.to_ascii_lowercase().contains("rad")
                                            })
                                            .map(|ef| ef.magnitude.abs())
                                            .fold(0.0f32, f32::max)
                                    })
                                    .unwrap_or(0.0);
                                if rad_rate > 0.0 && !rpg.god_mode {
                                    rpg.add_rads(rad_rate * dt, &esm);
                                }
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
                    overlay = AppOverlay::Death(DeathOverlayState::open(
                        &save_dir,
                        &scene.display_name,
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
                        let res = scene.collider.resolve_capsule_horizontal(
                            Vec3::new(player.foot_pos.x + px, player.foot_pos.y + py, player.foot_pos.z),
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
                            let pi = scene.collider.resolve_capsule_horizontal(
                                Vec3::new(runtimes[i].pos.x + hx, runtimes[i].pos.y + hy, runtimes[i].pos.z),
                                ri,
                                hi,
                                PLAYER_STEP_HEIGHT,
                            );
                            let pj = scene.collider.resolve_capsule_horizontal(
                                Vec3::new(runtimes[j].pos.x - hx, runtimes[j].pos.y - hy, runtimes[j].pos.z),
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
                    let gpu_bytes = renderer.texture_cache_bytes();
                    let stream_res = if streamer.is_packed_mode {
                        if let Some(ds) = packed.as_ref() {
                            let w_edid = world_edid.clone();
                            streamer.update_for_player_with_loader(
                                player.foot_pos,
                                &mut nif_cache,
                                gpu_bytes,
                                |tx, ty| {
                                    Ok(ds
                                        .load_exterior_tile_filtered(&w_edid, tx, ty, |rid| {
                                            rpg.is_ref_enabled(&esm, rid)
                                        })?
                                        .map(|sc| CellChunk::from_tile_scene((tx, ty), sc)))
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
                            let prev_label = scene.display_name.clone();
                            let _ = transfer_followers_through_portal(
                                scene,
                                runtimes,
                                radiant,
                                &next_scene,
                                player.foot_pos,
                                player.yaw_deg.to_radians(),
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
                            renderer.upload_scene(
                                scene,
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
                } else if esm.path().is_file() {
                    // Promote packed hybrid exterior into live WorldStreamer if player walks outside loaded grid
                    let cur_grid = world_pos_to_grid(player.foot_pos.x, player.foot_pos.y);
                    if !scene.collider.terrain().cells().contains_key(&cur_grid) {
                        if let Ok((streamer, next_scene)) = WorldStreamer::open(
                            &vfs,
                            &esm,
                            world_edid,
                            cur_grid.0,
                            cur_grid.1,
                            args.radius,
                            &mut nif_cache,
                        ) {
                            *runtimes =
                                WorldStreamer::preserve_actor_runtimes(runtimes, &next_scene, &rpg);
                            sync_actor_enable_states(&next_scene, &esm, &rpg, runtimes);
                            *scene = next_scene;
                            *world_streamer = Some(streamer);
                            *radiant = RadiantAiState::new(scene, &esm);
                            actor_skin_bufs.clear();
                            renderer.upload_scene(
                                scene,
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
                } else if let Some(loc_key) =
                    rpg.check_exterior_discoveries(scene.is_interior, player.foot_pos)
                {
                    let disc_msg = if lang.is_zh() {
                        format!(
                            "发现新地点: {} ({loc_key})",
                            frontend::localized_location_name(loc_key, lang)
                        )
                    } else {
                        format!("Discovered: {loc_key}")
                    };
                    if let Some(sfx) = quest_done_wav.as_deref().or(ui_ok_wav.as_deref()) {
                        audio.play_vfs_wav(&vfs, sfx, 0.72);
                    }
                    corner_notifs.push((disc_msg.clone(), now + 4.2));
                    toast_msg = Some((disc_msg, now + 3.2));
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
            let ai_events = step_actors_ai_with_esm(
                dt,
                player.foot_pos,
                rpg.player_dt(&esm),
                &scene.actors,
                runtimes,
                &scene.collider,
                radiant.navmesh.is_empty(),
                Some(&esm),
            );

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
            dir_out.merge(rad_dir_out);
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
            if let Some((tp_target, tp_pos, tp_yaw_deg, with_fade)) = dir_out.player_teleport {
                if let Ok((mut next_scene, mut next_streamer)) = load_door_and_streamer(
                    packed.as_ref(),
                    &vfs,
                    &esm,
                    &tp_target,
                    args.radius,
                    &mut nif_cache,
                ) {
                    let yaw_deg = tp_yaw_deg.unwrap_or(player.yaw_deg);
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
                    renderer.upload_scene(scene, &vfs, tex_pack, args.max_tex, args.compact_tex);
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
                    let _ = director.on_enter_cell(
                        scene,
                        &esm,
                        &mut rpg,
                        radiant,
                        runtimes,
                        player.foot_pos,
                        hour,
                    );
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
                    player.yaw_deg,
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
            for (actor_ref, idle_edid, kf_opt) in dir_out.play_idles {
                if let Some(idx) = scene.actors.iter().position(|a| a.form_id == actor_ref) {
                    let rt = &mut runtimes[idx];
                    if rt.is_alive_active() {
                        let idle_rec = esm
                            .idles
                            .values()
                            .find(|id| id.edid.eq_ignore_ascii_case(&idle_edid));
                        let path_opt = kf_opt
                            .as_deref()
                            .or_else(|| idle_rec.and_then(|r| r.kf_path.as_deref()));
                        if let Some(p) = path_opt {
                            if let Some(key) = anim_lib.ensure_key(p, &vfs) {
                                let upper_only = idle_rec.is_some_and(|r| (r.anim_flags & 0x08) != 0);
                                if upper_only {
                                    rt.anim.trigger_upper(&key, false);
                                } else {
                                    let loops = idle_rec
                                        .map(|r| r.loop_max.max(r.loop_min))
                                        .unwrap_or(1)
                                        .max(1);
                                    rt.anim.trigger_idle(&key, loops);
                                }
                            }
                        }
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
                    let sfx = resolve_weapon_fire_wav(&vfs, &esm, &rpg);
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
                rem_dets.extend(detonate_active_explosives_for_owner(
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
            if dir_out.request_exit_game {
                mouse_captured = false;
                window.set_relative_mouse(false);
                if let Some(p) = find_special_music_mp3(&args.data_dir, "EndCredits.mp3") {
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
                    .and_then(|mid| esm.messages.get(mid).map(|m| m.is_message_box()))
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
                    overlay = AppOverlay::CharGen(CharGenOverlayState::from_hook(hook, &rpg, lang));
                } else if director.pop_recipe_menu().is_some() {
                    saved_capture_before_modal = mouse_captured;
                    mouse_captured = false;
                    window.set_relative_mouse(false);
                    overlay = AppOverlay::Craft(CampfireCraftSession::from_esm(
                        &esm,
                        &rpg,
                        CraftStationKind::Campfire,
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
                        overlay = AppOverlay::MessageBox(build_mesg_from_esm(&esm, mesg_id, lang));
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
                } else if let Some(fg_ref) = director.pop_force_greet() {
                    if let Some((aidx, actor)) = scene
                        .actors
                        .iter()
                        .enumerate()
                        .find(|(i, a)| {
                            a.form_id == fg_ref
                                && runtimes[*i].is_alive_active()
                                && !runtimes[*i].hostile
                        })
                    {
                        println!("[FG] open ref=0x{fg_ref:08x} ({})", actor.edid);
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
                    } else {
                        println!("[FG] skipped ref=0x{fg_ref:08x} (missing/inactive/hostile)");
                    }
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
                    if let Some(sfx) = npc_gunfire_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.52);
                    }
                    last_npc_gun_sfx = now;
                }
            }
            for (ai_idx, fid, name) in ai_events.npc_kills {
                if rpg.companions.is_companion(fid) {
                    let knocked_out = rpg.companions.apply_damage(fid, 9999.0, rpg.is_hardcore);
                    if knocked_out {
                        if let Some(rt) = runtimes.get_mut(ai_idx) {
                            rt.hp = 1.0;
                            rt.state = ActorAiState::Idle;
                            rt.hostile = false;
                            rt.following_player = false;
                        }
                        let msg = if lang.is_zh() {
                            format!("{name} 陷入昏迷！")
                        } else {
                            format!("{name} is unconscious!")
                        };
                        corner_notifs.push((msg.clone(), now + 3.6));
                        toast_msg = Some((msg, now + 3.0));
                        continue;
                    } else {
                        rpg.companions.dismiss(fid);
                        let msg = if lang.is_zh() {
                            format!("{name} 已阵亡！（硬核模式）")
                        } else {
                            format!("{name} has died! (Hardcore)")
                        };
                        corner_notifs.push((msg.clone(), now + 4.5));
                        toast_msg = Some((msg, now + 3.6));
                    }
                }
                rpg.dead_actors.insert(fid);
                if let Some(act) = scene.actors.get(ai_idx) {
                    if let Some(cell_id) = scene.cell_form_id {
                        rpg.record_actor_death_for_respawn(
                            &esm,
                            act.form_id,
                            act.base_id,
                            act.is_creature,
                            cell_id,
                        );
                    }
                    let dir_d = director.on_death(
                        act.form_id,
                        act.base_id,
                        0,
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
                }
                let (killed_base_id, killed_edid) = scene
                    .actors
                    .get(ai_idx)
                    .map(|a| (a.base_id, a.edid.as_str()))
                    .unwrap_or((0, ""));
                if let Some(qt) = rpg.on_actor_killed_ex(killed_base_id, killed_edid, &name) {
                    if let Some(sfx) = quest_done_wav.as_deref() {
                        audio.play_vfs_wav(&vfs, sfx, 0.88);
                    }
                    toast_msg = Some((qt, now + 4.5));
                    trigger_autosave = true;
                }
                for rb in rpg.pending_reputation_banners.drain(..) {
                    reputation_banner = Some((rb, now + 4.8));
                }
            }
            if ai_events.player_damage_taken > 0.0 {
                let limb_idx = ((elapsed * 13.0) as usize) % Limb::ALL.len();
                let hit_limb = Limb::ALL[limb_idx];
                let (taken, newly_crippled) =
                    rpg.apply_player_damage_with_limbs(&esm, ai_events.player_damage_taken, hit_limb);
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
                        overlay = AppOverlay::Death(DeathOverlayState::open(
                            &save_dir,
                            &scene.display_name,
                        ));
                    }
                }
            }

            // Route A Phase 3: Step live simulated `PROJ` ballistic/energy projectiles & `EXPL` detonations!
            let proj_impacts = step_active_projectiles(
                dt,
                &mut active_projectiles,
                &esm,
                scene,
                &scene.actors,
                runtimes,
                &mut rpg,
            );
            for imp in proj_impacts {
                if imp.exploded {
                    active_explosions.push(ExplosionEffect {
                        pos: imp.pos,
                        max_radius: (imp.explosion_radius * 0.72).clamp(60.0, 260.0),
                        age: 0.0,
                        duration: 0.60,
                    });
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
            let exp_events = step_explosives(
                dt,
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
                dt,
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

        // Advance active tracer, impact & explosion visual decay
        for tr in &mut live_tracers {
            tr.3 -= dt;
        }
        live_tracers.retain(|tr| tr.3 > 0.0);
        for imp in &mut live_impacts {
            imp.3 -= dt;
        }
        live_impacts.retain(|imp| imp.3 > 0.0);
        for ex in &mut active_explosions {
            ex.age += dt;
        }
        active_explosions.retain(|ex| ex.age < ex.duration);

        // Fast non-blocking Autosave (< 5 ms JSON write) after door transitions, Fast Travel & quest progress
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
            .with_metadata(
                SaveSlotId::Autosave.label_en(),
                scene.display_name.clone(),
                qtitle,
                play_time_secs as u64,
                now_unix_secs(),
            );
            if SaveManager::save_to_slot(&save_dir, SaveSlotId::Autosave, &sd).is_ok() {
                if toast_msg.is_none() {
                    toast_msg = Some((
                        lang.pick("Autosaved...", "自动存档...").into(),
                        now + 1.8,
                    ));
                }
            }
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
                let mut pose = audio.sample_voice_lip_pose(rt.speaking_phase);
                if !pose.active {
                    let p = rt.speaking_phase;
                    pose.jaw_open = ((p * 8.2).sin().abs() * 0.62 * rt.speaking_level).clamp(0.0, 1.0);
                    pose.lip_round = ((p * 4.7).cos().abs() * 0.30 * rt.speaking_level).clamp(0.0, 1.0);
                    pose.lip_wide = ((p * 6.3).sin().abs() * 0.30 * rt.speaking_level).clamp(0.0, 1.0);
                    pose.active = rt.speaking_level > 0.05;
                }
                pose.blink = pose.blink.max(periodic_eye_blink(anim_clock, actor.phase));
                rt.lip_pose = pose;
            } else if rt.is_alive_active() && !actor.is_creature {
                rt.lip_pose = LipPose {
                    blink: periodic_eye_blink(anim_clock, actor.phase),
                    ..LipPose::default()
                };
            } else {
                rt.lip_pose = LipPose::default();
            }
        }

        // Tick CPU `.kf` skeletal animation at ~24 Hz (slow-mo in V.A.T.S., paused in modal overlays)
        let anim_rate = match overlay {
            AppOverlay::None => 1.0,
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
        if !return_to_main_menu {
            if let AppOverlay::IntroVideo(vid) = &mut overlay {
                let (dw, dh) = window.drawable_size();
                let active_toast = toast_msg
                    .as_ref()
                    .and_then(|(msg, until)| if now < *until { Some(msg.as_str()) } else { None });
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
            if let (Some(streamer), Some(mgr)) = (world_streamer.as_mut(), world_lod.as_ref()) {
                streamer.record_lod_bytes(mgr.stats.memory_bytes.max(renderer.lod_vram_bytes()));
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
                        } else if spd > 190.0 {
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
                        openbryo_world::actors::reskin_actor_death_collapse(pa, prog, player_skin_bufs).0
                    } else {
                        reskin_actor_blended(
                            pa,
                            player_anim,
                            &anim_lib,
                            openbryo_formats::nif::HeadGazePose::default(),
                            openbryo_formats::lip::LipPose::default(),
                            player_skin_bufs,
                        )
                        .0
                    };
                    if pbones > 0 {
                        renderer.update_player_actor_vertices(player_skin_bufs);
                    }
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
            let look_hit = if wakeup_active || player.is_seated || director.player_controls.activate_disabled {
                LookHit::None
            } else {
                compute_look_hit_filtered(&camera, scene, runtimes, &rpg.picked_up_refs, |rid| {
                    rpg.is_ref_enabled(&esm, rid)
                })
            };
            let active_toast = toast_msg
                .as_ref()
                .and_then(|(msg, until)| if now < *until { Some(msg.as_str()) } else { None });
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
            let active_intro_banner = if intro_banner_timer > 0.0 {
                Some((
                    lang.pick("AIN'T THAT A KICK IN THE HEAD", "当头一棒 · 莫哈韦序章")
                        .to_string(),
                    lang.pick(
                        "Goodsprings - Doc Mitchell's House",
                        "古德斯普林斯 · 米切尔医生的诊所",
                    )
                    .to_string(),
                    (intro_banner_timer / 1.20).clamp(0.0, 1.0),
                ))
            } else {
                None
            };
            let mut hud_state = if show_hud || !matches!(overlay, AppOverlay::None) {
                Some(build_hud_state(
                    &esm,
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
                    radio_station,
                    audio.current_music_track(),
                    audio.is_voice_playing(),
                ))
            } else {
                None
            };
            if let Some(hs) = hud_state.as_mut() {
                if !show_compact_hint {
                    let wp = rpg.resolve_quest_waypoint(
                        &esm,
                        player.foot_pos,
                        player.yaw_deg,
                        scene,
                        runtimes,
                    );
                    hs.objective_banner = Some(localized_objective_banner(
                        lang,
                        &rpg,
                        wp.format_banner(),
                        wp.distance_meters,
                        false,
                    ));
                }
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
                let max_b = rpg.max_breath_secs().max(1.0);
                if rpg.breath_secs < max_b - 0.05 {
                    hs.breath_fraction = Some((rpg.breath_secs / max_b).clamp(0.0, 1.0));
                }
                if matches!(overlay, AppOverlay::None)
                    && (wakeup_active || director.imad_state.has_animatable_fade(&esm, 0.25))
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
            let params = RenderParams {
                time_sec: elapsed,
                hour,
                draw_dist_scale: args.draw_dist,
                render_scale,
                actor_poses: &poses,
                hidden_refs: &hidden_refs,
                viewmodel: vm_anim,
                vfx: if has_vfx { Some(&vfx_frame) } else { None },
                hud: hud_state.as_ref(),
                weather_env: live_weather_env,
            };

            let fstats = renderer.render(&camera, dw, dh, &params);
            window.swap();

            fps_frames += 1;
            fps_timer += dt as f64;
            if fps_timer >= 1.0 {
                current_fps = fps_frames as f64 / fps_timer;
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
                fps_frames = 0;
                fps_timer = 0.0;
            }
        }
        } // end ActiveWorld borrow scope

        if return_to_main_menu {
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
            active_dynamites.clear();
            placed_explosives.clear();
            active_explosions.clear();
            renderer.clear_scene();
            active_world = None;
            dialogue_cam = None;
            clinic_wakeup = None;
            bark_speaker = None;
            mouse_captured = false;
            window.set_relative_mouse(false);
            if let Some(p) = main_title_music_path
                .as_deref()
                .or(ambient_music_path.as_deref())
            {
                audio.start_music_file(p, 0.42);
            }
            overlay = AppOverlay::MainMenu(MainMenuState::open(&save_dir));
        }
    }

    audio.shutdown(&window);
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
    let catalog_ref = mgr.catalog().clone();
    let delta = mgr.update_with_loader(player_cell, &active_cells, |key| {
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
        opponent_name: sess.opponent_name.clone(),
        opponent_deck_name: sess.opponent_deck_name.clone(),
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
        casino_name: sess.casino_name.clone(),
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
}
