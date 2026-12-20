//! `--screenshot` / `--screenshot-ui` staging for the shipping binary's debug capture mode.
//!
//! Everything here is debug scene dressing for documentation screenshots: it may frame the
//! camera on specific NPCs and force quest/HUD state. It is never reached from normal
//! gameplay (`main.rs` only calls in when `--screenshot` is given), which is why this module
//! is on the identity-matcher allowlist of `tests/zero_glue_architecture_audit.rs`.

#![allow(clippy::too_many_lines)]

use super::*;
use openbryo_world::identity::{
    door_targets_saloon, is_doc_mitchell, is_iconic_stealable_item, is_joe_cobb, is_trudy, is_victor,
};

pub(crate) fn build_demo_save_summaries() -> Vec<openbryo_world::save::SaveSlotSummary> {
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

/// `--screenshot` with a front-end `--screenshot-ui` mode (main menu, intro, loading, save/load,
/// settings, ending): renders the 2D backdrop + HUD and returns `true` once the shot is written.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_frontend_screenshot(
    shot_path: &Path,
    args: &CliArgs,
    esm: &EsmIndex,
    vfs: &Vfs,
    packed: &Option<PackedDataset>,
    tex_pack: Option<&openbryo_pack::obtex::TexturePack>,
    renderer: &mut Renderer,
    settings: &UserSettings,
    lang: UiLang,
    save_dir: &Path,
    loading_picker: &mut LoadingScreenPicker,
) -> bool {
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
                return true;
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
                return true;
            }
            Err(e) => {
                eprintln!("error rendering front-end screenshot: {e}");
                process::exit(1);
            }
        }
    }
    false
}

/// `--screenshot` of a 3D cell with an optional `--screenshot-ui` staging overlay. Every staging
/// branch below is debug-only scene dressing (camera framing, forced quest/HUD state); none of it
/// runs in normal gameplay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_scene_screenshot<F>(
    shot_path: PathBuf,
    args: &CliArgs,
    esm: &EsmIndex,
    vfs: &Vfs,
    packed: &Option<PackedDataset>,
    tex_pack: Option<&openbryo_pack::obtex::TexturePack>,
    mesh_pack: Option<&openbryo_pack::obmsh::MeshPack>,
    portal_graph: &Arc<CellPortalGraph>,
    settings: &UserSettings,
    save_dir: &Path,
    lang: UiLang,
    mut hour: f32,
    show_hud: bool,
    render_scale: f32,
    mut rpg: RpgState,
    mut renderer: Renderer,
    mut nif_cache: NifCache,
    mut anim_lib: AnimLibrary,
    mut actor_skin_bufs: Vec<Vec<Vec<Vertex>>>,
    mut actor_templates: ActorTemplateCache,
    load_cell_into_active: &F,
) where
    F: Fn(
        &str,
        &str,
        &mut RpgState,
        &mut Renderer,
        &mut NifCache,
        &mut AnimLibrary,
        &mut Vec<Vec<Vec<Vertex>>>,
        &mut ActorTemplateCache,
        bool,
    ) -> Result<ActiveWorld, String>,
{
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
    // Debug framing (screenshots only): with no `--cam`/`--aim-actor`, documentation shots of the
    // clinic stand 138u from Doc Mitchell so he is in frame. Gameplay never does this.
    if args.cam_override.is_none()
        && args.aim_actor.is_none()
        && args.walk_mode
        && aw.scene.name.eq_ignore_ascii_case("GSDocMitchellHouse")
    {
        if let Some(p) = aw
            .scene
            .actors
            .iter()
            .position(|a| is_doc_mitchell(&a.edid, a.base_id, &a.name))
            .and_then(|idx| find_clean_actor_spawn(&aw.scene, &aw.runtimes, idx, 138.0, false))
        {
            aw.player = p;
        }
    }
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
        None,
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
    let mut shot_pipboy_light = false;
    let mut shot_particles = ParticlePool::new();
    let mut shot_decals = DecalRingBuffer::new();
    let mut shot_dynamic_props: Vec<DynamicPropDraw> = Vec::new();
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
            rpg.rads = 245.0;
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
                if let Some(cf) = scene.activators.iter().find(|a| a.is_campfire(&esm)) {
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
            cg.populate_traits(&esm, &rpg, lang);
            // Show Tag Skills or Traits cleanly with `VCG01TestSCRIPT` computed tag skills
            if matches!(cg.hook_mode, Some(CharGenHookRequest::Traits)) {
                cg.set_trait_picked(Trait::GoodNatured, true);
                cg.set_trait_picked(Trait::WildWasteland, true);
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
                    upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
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
                    upload_scene_and_water(&mut renderer, scene, &esm, &vfs, tex_pack, args.max_tex, args.compact_tex);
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
                data_sub: 2,
                radio_selected: 2,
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
                let mut sess = TerminalHackSession::open(term, &esm, &rpg, scene.cell_form_id);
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
                if let Some(cf) = scene.activators.iter().find(|a| a.is_campfire(&esm)) {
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
            let _ = cheats::debug_run_quest_stage(&esm, &mut rpg, "VMS16", 70);
            sync_actor_enable_states(scene, &esm, &rpg, runtimes);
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
                    cheats::debug_combat_sides(&esm, &rpg, &scene.actors, runtimes).0.first().copied()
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
            let (hostile_idx, ally_idx) = cheats::debug_combat_sides(&esm, &rpg, &scene.actors, runtimes);
            let muzzle_of = |i: usize| {
                Vec3::new(
                    runtimes[i].pos.x,
                    runtimes[i].pos.y,
                    runtimes[i].pos.z + (scene.actors[i].local_height * 0.72).max(76.0),
                )
            };
            let defenders: Vec<(usize, Vec3)> = ally_idx.iter().map(|&i| (i, muzzle_of(i))).collect();
            let attackers: Vec<(usize, Vec3)> = hostile_idx.iter().map(|&i| (i, muzzle_of(i))).collect();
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
            let _ = cheats::debug_run_quest_stage(&esm, &mut rpg, "VMS16", 70);
            sync_actor_enable_states(scene, &esm, &rpg, runtimes);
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
            let boom_hostile = cheats::debug_combat_sides(&esm, &rpg, &scene.actors, runtimes).0;
            // Apply real directional knockback/tumble to nearby hostile actors for physics framing.
            for (ai, (actor, rt)) in scene.actors.iter().zip(runtimes.iter_mut()).enumerate() {
                if rt.is_alive_active() && (rt.hostile || boom_hostile.contains(&ai)) {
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
            cg.populate_traits(&esm, &rpg, lang);
            cg.special = [6, 7, 6, 5, 7, 6, 3];
            cg.special_selected = 4;
            AppOverlay::CharGen(cg)
        }
        Some("chargen-traits") => {
            let mut cg = CharGenOverlayState::from_rpg_with_lang(&rpg, lang);
            cg.populate_traits(&esm, &rpg, lang);
            cg.step = 2;
            cg.special = [6, 7, 6, 5, 7, 6, 3];
            cg.tag_skills[Skill::Guns.index()] = true;
            cg.tag_skills[Skill::Medicine.index()] = true;
            cg.tag_skills[Skill::Speech.index()] = true;
            cg.set_trait_picked(Trait::WildWasteland, true);
            cg.set_trait_picked(Trait::TriggerDiscipline, true);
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
            let _ = cheats::debug_run_quest_stage(&esm, &mut rpg, "VMS16", 70);
            sync_actor_enable_states(scene, &esm, &rpg, runtimes);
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
            let (attackers_idx, defenders_idx) =
                cheats::debug_combat_sides(&esm, &rpg, &scene.actors, runtimes);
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
            let roots = effective_data_roots(&args.data_dir, packed.as_ref());
            let tracks = find_mojave_radio_mp3s_in_roots(&roots);
            shot_radio_track = tracks
                .first()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .map(openbryo_gfx::audio::pretty_track_name)
                .or_else(|| Some("Big Iron".to_string()));
            AppOverlay::PipBoy(PipBoyState {
                tab: PipBoyTab::Data,
                data_sub: 2,
                radio_selected: 2,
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
                    qty: 1,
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
                let mut lp = LockpickSession::open_with_skill_localized(
                    kind,
                    fid,
                    &name,
                    lock,
                    rpg.skill(Skill::Lockpick),
                    lang.is_zh(),
                );
                lp.pin_angle_deg = (lp.sweet_spot_deg + 14.0).clamp(-80.0, 80.0);
                lp.cylinder_turn = 0.62;
                lp.pin_stress = 0.28;
                lp.status_hint = lang
                    .pick(
                        "Cylinder turning... adjust pin closer!",
                        "锁芯正在转动... 请微调发卡靠近甜点！",
                    )
                    .to_string();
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
            let mb = build_mesg_from_esm(&esm, mesg_id, lang, &rpg, scene.cell_form_id);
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
            let mut wakeup = WakeupPovState::from_stand_pose(scene, player);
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
        Some(
            mode @ ("first-person-weapon"
            | "first-person-ads"
            | "first-person-rifle-leather"
            | "first-person-unarmed-bare"),
        ) => {
            // Stage 1st-person skinned arms + armor sleeves + Pip-Boy 3000 + bone-aligned weapon!
            let is_ads = mode == "first-person-ads";
            let is_rifle_leather = mode == "first-person-rifle-leather";
            let is_unarmed_bare = mode == "first-person-unarmed-bare";

            if is_unarmed_bare {
                rpg.equipped_weapon = None;
                rpg.equipped_armor = None;
                rpg.has_pipboy = false;
                rpg.weapon_holstered = false;
            } else if is_rifle_leather {
                rpg.has_pipboy = true;
                if let Some(w) = esm
                    .find_weapon_by_edid("WeapNVVarmintRifle")
                    .or_else(|| esm.find_weapon_by_edid("WeapNV9mmPistol"))
                {
                    rpg.add_item(&esm, w.form_id, 1);
                    rpg.equipped_weapon = Some(w.form_id);
                    rpg.weapon_holstered = false;
                }
                if let Some(a) = esm
                    .find_armor_by_edid("ArmorLeather")
                    .or_else(|| {
                        esm.armors
                            .values()
                            .find(|a| a.edid.to_ascii_lowercase().contains("leather"))
                    })
                {
                    rpg.add_item(&esm, a.form_id, 1);
                    rpg.equipped_armor = Some(a.form_id);
                }
            } else {
                rpg.has_pipboy = true;
                if let Some(w) = esm
                    .find_weapon_by_edid("WeapNV9mmPistol")
                    .or_else(|| esm.find_weapon_by_edid("WeapNVVarmintRifle"))
                {
                    rpg.add_item(&esm, w.form_id, 1);
                    rpg.equipped_weapon = Some(w.form_id);
                    rpg.weapon_holstered = false;
                }
                if let Some(a) = esm
                    .find_armor_by_edid("VaultSuit21")
                    .or_else(|| esm.find_armor_by_edid("MS03VaultSuit21Armored"))
                    .or_else(|| {
                        esm.armors
                            .values()
                            .find(|a| a.edid.to_ascii_lowercase().contains("vaultsuit21"))
                    })
                {
                    rpg.add_item(&esm, a.form_id, 1);
                    rpg.equipped_armor = Some(a.form_id);
                }
            }

            renderer.set_viewmodel_weapon(
                &vfs,
                tex_pack,
                mesh_pack,
                active_viewmodel_model(&esm, &rpg),
                args.max_tex,
                args.compact_tex,
            );
            if let Some(mut rig) = build_fp_rig_for_player(
                packed.as_ref(),
                &vfs,
                &esm,
                rpg.player_is_female,
                rpg.equipped_armor,
                rpg.has_pipboy,
            ) {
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
                let clip_slot = if is_ads { "aim" } else { "idle" };
                if let Some(k) =
                    FirstPersonRig::resolve_clip(pfx, clip_slot, 'a', &mut anim_lib, &vfs)
                {
                    rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.0);
                }
                let mut fp_bufs = Vec::new();
                let pose = rig.step_and_skin(0.05, &anim_lib, &mut fp_bufs);
                renderer.update_viewmodel_hands_vertices(&fp_bufs);
                if pose.valid {
                    shot_viewmodel.rig_cam_inv = Some(pose.cam_skel.inverse());
                    shot_viewmodel.rig_weapon_world = Some(pose.weapon_skel);
                    shot_viewmodel.draw_hands = true;
                }
            }
            renderer.set_player_actor_pose(None);
            if args.cam_override.is_none() && !scene.is_interior {
                // Step slightly forward/right of the Goodsprings spawn trailer planter for a clean sunlit background.
                let yr = player.yaw_deg.to_radians();
                let fwd = Vec3::new(yr.sin(), yr.cos(), 0.0);
                let right = Vec3::new(yr.cos(), -yr.sin(), 0.0);
                let cand = player.foot_pos.add(fwd.scale(140.0)).add(right.scale(40.0));
                if let Some((gz, _)) =
                    scene.collider.ground_height_below(cand.x, cand.y, cand.z + 180.0, 360.0)
                {
                    player.foot_pos = Vec3::new(cand.x, cand.y, gz);
                    camera = camera_from_player(player, scene, if is_ads { 52.0 } else { 68.0 });
                }
            } else if is_ads {
                camera.fov_y_deg = 52.0;
            }
            shot_viewmodel.hidden = false;
            shot_viewmodel.equip_dip = 0.0;
            shot_viewmodel.aim_blend = if is_ads { 1.0 } else { 0.0 };
            hour = 13.0;
            shot_hide_telemetry = true;
            AppOverlay::None
        }
        Some("pipboy-light") => {
            // Stage interior scene with the Pip-Boy 3000 wrist light toggled ON.
            rpg.has_pipboy = true;
            rpg.weapon_holstered = true;
            renderer.set_viewmodel_weapon(
                &vfs,
                tex_pack,
                mesh_pack,
                None,
                args.max_tex,
                args.compact_tex,
            );
            shot_viewmodel.hidden = true;
            shot_pipboy_light = true;
            shot_hide_telemetry = true;
            AppOverlay::None
        }
        Some("muzzle-casings") => {
            // Stage 1st-person 9mm pistol right after firing in Goodsprings with muzzle flash,
            // gunsmoke wisps, spring recoil kick, and gleaming flying/bouncing brass shell casings!
            rpg.has_pipboy = true;
            if let Some(w) = esm
                .find_weapon_by_edid("WeapNV9mmPistol")
                .or_else(|| esm.find_weapon_by_edid("Weap10mmPistol"))
            {
                rpg.add_item(&esm, w.form_id, 1);
                rpg.equipped_weapon = Some(w.form_id);
                rpg.weapon_holstered = false;
            }
            if let Some(a) = esm
                .find_armor_by_edid("VaultSuit21")
                .or_else(|| esm.find_armor_by_edid("MS03VaultSuit21Armored"))
                .or_else(|| {
                    esm.armors
                        .values()
                        .find(|a| a.edid.to_ascii_lowercase().contains("vaultsuit21"))
                })
            {
                rpg.add_item(&esm, a.form_id, 1);
                rpg.equipped_armor = Some(a.form_id);
            }
            renderer.set_viewmodel_weapon(
                &vfs,
                tex_pack,
                mesh_pack,
                active_viewmodel_model(&esm, &rpg),
                args.max_tex,
                args.compact_tex,
            );
            if let Some(mut rig) = build_fp_rig_for_player(
                packed.as_ref(),
                &vfs,
                &esm,
                rpg.player_is_female,
                rpg.equipped_armor,
                rpg.has_pipboy,
            ) {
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
                    .unwrap_or("1hp");
                if let Some(k) =
                    FirstPersonRig::resolve_clip(pfx, "idle", 'a', &mut anim_lib, &vfs)
                {
                    rig.anim_state.set_base_clip(ActorAnimKind::Idle, &k, true, 0.0);
                }
                if let Some(k) =
                    FirstPersonRig::resolve_clip(pfx, "attack", 'a', &mut anim_lib, &vfs)
                {
                    rig.anim_state.trigger_upper(&k, false);
                }
                let mut fp_bufs = Vec::new();
                let pose = rig.step_and_skin(0.05, &anim_lib, &mut fp_bufs);
                renderer.update_viewmodel_hands_vertices(&fp_bufs);
                if pose.valid {
                    shot_viewmodel.rig_cam_inv = Some(pose.cam_skel.inverse());
                    shot_viewmodel.rig_weapon_world = Some(pose.weapon_skel);
                    shot_viewmodel.draw_hands = true;
                }
            }
            if args.cam_override.is_none() && !scene.is_interior {
                let yr = player.yaw_deg.to_radians();
                let fwd = Vec3::new(yr.sin(), yr.cos(), 0.0);
                let right = Vec3::new(yr.cos(), -yr.sin(), 0.0);
                let cand = player.foot_pos.add(fwd.scale(205.0)).add(right.scale(48.0));
                if let Some((gz, _)) =
                    scene.collider.ground_height_below(cand.x, cand.y, cand.z + 180.0, 360.0)
                {
                    player.foot_pos = Vec3::new(cand.x, cand.y, gz);
                    camera = camera_from_player(player, scene, 68.0);
                }
            }
            let mut sp = ViewmodelFeelSpring::default();
            let _ = sp.trigger_shot(0.65, false);
            let _ = sp.step(0.032, 0.0, false, &mut shot_viewmodel);
            shot_viewmodel.muzzle_flash = 0.88;
            shot_viewmodel.hidden = false;
            let (muzzle_pos, eject_pos) =
                renderer.viewmodel_muzzle_and_eject_world(&camera, shot_viewmodel);
            let fwd = camera.forward();
            let right = camera.right();
            let up = camera.up();
            // Spawn warm gunsmoke wisps + fresh muzzle flash particles right in front of barrel
            shot_particles.spawn_muzzle_flash(muzzle_pos, fwd, DESKTOP_MAX_PARTICLES);
            for _ in 0..4 {
                shot_particles.step(0.035, &[], camera.pos, DESKTOP_MAX_PARTICLES, 2000.0);
            }
            shot_particles.spawn_muzzle_flash(muzzle_pos, fwd, DESKTOP_MAX_PARTICLES);
            shot_vfx.tracers.push(TracerVfx {
                start: muzzle_pos,
                end: muzzle_pos.add(fwd.scale(420.0)),
                color: [1.0, 0.90, 0.48],
                alpha: 0.90,
            });
            // Spawn 4 brass shell casings along a lively mid-air forward-right ejection arc
            let mut cas_pool = PhysicsPropPool::new();
            let mut tmp_seed = 0x51A7u32;
            for _ in 0..4 {
                cas_pool.spawn_shell_casing(
                    eject_pos.add(fwd.scale(10.0)).add(right.scale(2.0)),
                    right,
                    up,
                    fwd,
                    DESKTOP_MAX_CASINGS,
                );
                for _ in 0..4 {
                    cas_pool.step(
                        0.025,
                        &scene.collider,
                        &mut shot_particles,
                        &mut shot_decals,
                        &esm,
                        &mut tmp_seed,
                        DESKTOP_MAX_PARTICLES,
                        DESKTOP_MAX_DECALS,
                    );
                }
            }
            for p in cas_pool.props() {
                shot_dynamic_props.push(DynamicPropDraw {
                    model_path: p.model_path.clone(),
                    is_casing: p.kind == PhysicsPropKind::ShellCasing,
                    pos: p.pos,
                    rot_euler: p.rot_euler,
                    scale: p.effective_scale(),
                });
            }
            hour = 13.5;
            shot_hide_telemetry = true;
            AppOverlay::None
        }
        Some("gore-gibs") => {
            // Stage physical 3D bouncing gore gibs + crimson blood trails & floor decals in Goodsprings.
            rpg.weapon_holstered = true;
            renderer.set_viewmodel_weapon(
                &vfs,
                tex_pack,
                mesh_pack,
                None,
                args.max_tex,
                args.compact_tex,
            );
            shot_viewmodel.hidden = true;
            if args.cam_override.is_none() && !scene.is_interior {
                let yr = player.yaw_deg.to_radians();
                let fwd = Vec3::new(yr.sin(), yr.cos(), 0.0);
                let cand = player.foot_pos.add(fwd.scale(210.0));
                if let Some((gz, _)) =
                    scene.collider.ground_height_below(cand.x, cand.y, cand.z + 180.0, 360.0)
                {
                    player.foot_pos = Vec3::new(cand.x, cand.y, gz);
                    player.pitch_deg = -15.0;
                    camera = camera_from_player(player, scene, 68.0);
                }
            }
            let fwd = camera.forward();
            let burst_xy = camera.pos.add(Vec3::new(fwd.x * 135.0, fwd.y * 135.0, 0.0));
            let ground_z = scene
                .collider
                .ground_height_below(burst_xy.x, burst_xy.y, camera.pos.z + 120.0, 420.0)
                .map(|(gz, _)| gz)
                .unwrap_or(player.foot_pos.z);
            let burst_origin = Vec3::new(burst_xy.x, burst_xy.y, ground_z + 52.0);
            // Resolve authentic Bethesda `DEBR` gore models (plus procedural fallback if absent)
            let debr_id = esm
                .body_part_datas
                .values()
                .flat_map(|b| b.parts.iter())
                .find_map(|p| p.explodable_debris_id.or(p.severable_debris_id));
            let rep_model = esm
                .body_part_datas
                .values()
                .flat_map(|b| b.parts.iter())
                .find_map(|p| p.replacement_model.clone());
            let outcome = openbryo_world::layer3::DismemberOutcome::Exploded {
                limb: Limb::Head,
                decal_count: 4,
                debris_id: debr_id,
                debris_count: 7,
                debris_scale: 1.35,
                impact_dataset_id: None,
                explosion_id: None,
                replacement_model: rep_model,
                replacement_scale: 1.2,
            };
            let mut gib_pool = PhysicsPropPool::new();
            let mut gib_seed = 0x60A3_BEEFu32;
            let mut dec_seed = 0xB100_D001u32;
            emit_dismemberment_vfx(
                &esm,
                scene,
                burst_origin,
                Vec3::new(0.0, 0.0, 1.0),
                &outcome,
                &mut shot_particles,
                &mut shot_decals,
                &mut gib_pool,
                &mut dec_seed,
                &mut gib_seed,
                DESKTOP_MAX_PARTICLES,
                DESKTOP_MAX_DECALS,
                DESKTOP_MAX_GIBS,
            );
            // Step ~0.48s so gibs arc, bounce on the Mojave dirt, leave blood droplets & stamp decals!
            for _ in 0..16 {
                gib_pool.step(
                    0.03,
                    &scene.collider,
                    &mut shot_particles,
                    &mut shot_decals,
                    &esm,
                    &mut dec_seed,
                    DESKTOP_MAX_PARTICLES,
                    DESKTOP_MAX_DECALS,
                );
                shot_particles.step(0.03, &[], camera.pos, DESKTOP_MAX_PARTICLES, 2000.0);
            }
            // Spawn a fresh second burst slightly mid-air so both airborne trails and bounced ground gibs show!
            let models = resolve_gib_models(&esm, &outcome, &mut gib_seed);
            gib_pool.spawn_gore_gibs(
                burst_origin.add(Vec3::new(12.0, -8.0, 14.0)),
                Vec3::new(0.0, 0.0, 1.0),
                &models[..models.len().min(4)],
                true,
                DESKTOP_MAX_GIBS,
            );
            for _ in 0..4 {
                gib_pool.step(
                    0.03,
                    &scene.collider,
                    &mut shot_particles,
                    &mut shot_decals,
                    &esm,
                    &mut dec_seed,
                    DESKTOP_MAX_PARTICLES,
                    DESKTOP_MAX_DECALS,
                );
                shot_particles.step(0.03, &[], camera.pos, DESKTOP_MAX_PARTICLES, 2000.0);
            }
            for p in gib_pool.props() {
                shot_dynamic_props.push(DynamicPropDraw {
                    model_path: p.model_path.clone(),
                    is_casing: false,
                    pos: p.pos,
                    rot_euler: p.rot_euler,
                    scale: p.effective_scale(),
                });
            }
            hour = 14.0;
            shot_hide_telemetry = true;
            AppOverlay::None
        }
        Some("dust-motes") => {
            // Stage Doc Mitchell's house interior with warm floating indoor dust motes + NPC presence.
            rpg.weapon_holstered = true;
            renderer.set_viewmodel_weapon(
                &vfs,
                tex_pack,
                mesh_pack,
                None,
                args.max_tex,
                args.compact_tex,
            );
            shot_viewmodel.hidden = true;
            // Simulate 8 seconds of gentle interior ambient dust mote spawning & drift
            for _ in 0..160 {
                shot_particles.step_ambient_atmosphere(
                    0.05,
                    camera.pos,
                    true,
                    false,
                    hour,
                    DESKTOP_MAX_PARTICLES,
                );
                shot_particles.step(0.05, &scene.particle_emitters, camera.pos, DESKTOP_MAX_PARTICLES, 2000.0);
            }
            shot_hide_telemetry = true;
            AppOverlay::None
        }
        Some(mode @ ("swing-door-closed" | "swing-door-open")) => {
            // Stage an in-cell non-XTEL swinging door closed vs swung open, facing its center cleanly.
            let want_open = mode == "swing-door-open";
            if let Some(sd) = scene.swing_doors.first_mut() {
                sd.is_open = want_open;
                sd.open_progress = if want_open { 1.0 } else { 0.0 };
                let target = sd.aabb.center();
                if args.cam_override.is_none() {
                    // Stand ~130 units along the door's normal facing its front panel at eye height.
                    let ext = sd.aabb.max.sub(sd.aabb.min);
                    let (nx, ny) = if ext.x >= ext.y {
                        (0.0f32, -1.0f32)
                    } else {
                        (-1.0f32, 0.0f32)
                    };
                    let eye = Vec3::new(target.x + nx * 135.0, target.y + ny * 135.0, target.z + 8.0);
                    let to_door = target.sub(eye);
                    let yaw_deg = to_door.x.atan2(to_door.y).to_degrees();
                    let horiz = (to_door.x * to_door.x + to_door.y * to_door.y).sqrt().max(1.0);
                    let pitch_deg = to_door.z.atan2(horiz).to_degrees().clamp(-30.0, 20.0);
                    camera.pos = eye;
                    camera.yaw_deg = yaw_deg;
                    camera.pitch_deg = pitch_deg;
                }
            }
            rpg.weapon_holstered = true;
            renderer.set_viewmodel_weapon(&vfs, tex_pack, mesh_pack, None, args.max_tex, args.compact_tex);
            shot_viewmodel.hidden = true;
            shot_hide_telemetry = true;
            look_hit = LookHit::None;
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
                .find_armor_by_edid("VaultSuit21")
                .or_else(|| esm.find_armor_by_edid("ArmorVault21Jumpsuit"))
                .or_else(|| esm.armors.values().find(|a| a.edid.to_ascii_lowercase().contains("vaultsuit21")))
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
                    if actor_supports_gpu_skinning(&pa) {
                        let bones = evaluate_actor_pose_blended(
                            &pa,
                            &mut p_anim,
                            &anim_lib,
                            openbryo_formats::nif::HeadGazePose::default(),
                        );
                        if bones > 0 {
                            if let Some(rig) = pa.skin_rig.as_ref() {
                                let palettes = compute_actor_bone_palettes(&pa, rig, &p_anim.pose_buf);
                                renderer.update_player_actor_bone_palettes(&palettes);
                            }
                        }
                    } else {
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
        Some("loot") => {
            rpg = cheats::new_game_with_test_kit(&esm);
            shot_hide_telemetry = true;
            if let Some(cont) = scene.containers.first() {
                let _ = rpg.ensure_container_initialized(cont);
                AppOverlay::Loot(LootOverlayState::new(LootSource::Container(0)))
            } else {
                AppOverlay::None
            }
        }
        Some("companion-transfer") => {
            rpg = cheats::new_game_with_test_kit(&esm);
            shot_hide_telemetry = true;
            let (cref, aidx) = scene
                .actors
                .iter()
                .enumerate()
                .find(|(_, a)| !a.is_creature)
                .map(|(i, a)| (a.form_id, Some(i)))
                .unwrap_or((0, None));
            AppOverlay::CompanionTransfer(CompanionTransferOverlayState {
                companion_ref_id: cref,
                actor_idx: aidx,
                active_pane: 0,
                player_selected: 0,
                companion_selected: 0,
                status: String::new(),
            })
        }
        Some("npc-repair") => {
            rpg = cheats::new_game_with_test_kit(&esm);
            rpg.caps = 650;
            for it in &mut rpg.inventory {
                if esm.weapons.contains_key(&it.form_id) {
                    it.condition = 42.0;
                    rpg.item_conditions.insert(it.form_id, 42.0);
                } else if esm.armors.contains_key(&it.form_id) {
                    it.condition = 58.0;
                    rpg.item_conditions.insert(it.form_id, 58.0);
                }
            }
            shot_hide_telemetry = true;
            let mname = lang.pick("Major Knight (Repair)", "奈特少校 · 修理技师");
            AppOverlay::NpcRepair(NpcRepairSession::open_with_cap(0, mname, 100))
        }
        Some("chargen-skills") => {
            let mut cg = CharGenOverlayState::from_rpg_with_lang(&rpg, lang);
            cg.populate_traits(&esm, &rpg, lang);
            cg.step = 1;
            cg.tag_skills[Skill::Guns.index()] = true;
            cg.tag_skills[Skill::Speech.index()] = true;
            cg.tag_skills[Skill::Repair.index()] = true;
            shot_hide_telemetry = true;
            AppOverlay::CharGen(cg)
        }
        Some("chargen-vkbd") => {
            let mut cg = CharGenOverlayState::from_rpg_with_lang(&rpg, lang);
            cg.populate_traits(&esm, &rpg, lang);
            cg.step = 2;
            cg.name_preset_idx = 3;
            cg.courier_name = "Courier".to_string();
            cg.custom_name_editing = true;
            cg.vkbd_cursor = 14;
            shot_hide_telemetry = true;
            AppOverlay::CharGen(cg)
        }
        Some("pipboy-notes") => {
            rpg = cheats::new_game_with_test_kit(&esm);
            let mut note_ids: Vec<u32> = esm
                .notes
                .values()
                .filter(|n| !n.text.trim().is_empty())
                .map(|n| n.form_id)
                .collect();
            note_ids.sort_unstable();
            for fid in note_ids.into_iter().take(6) {
                rpg.notes.insert(fid);
            }
            shot_hide_telemetry = true;
            AppOverlay::PipBoy(PipBoyState {
                tab: PipBoyTab::Data,
                data_sub: 1,
                note_selected: 0,
                note_scroll: 0,
                ..Default::default()
            })
        }
        Some("terminal-unlocked") => {
            shot_hide_telemetry = true;
            let mut sess = if let Some(term) = scene.terminals.first() {
                TerminalHackSession::open(term, &esm, &rpg, scene.cell_form_id)
            } else {
                TerminalHackSession {
                    terminal_ref_id: 0x1,
                    terminal_base_id: 0x1,
                    terminal_name: lang.pick("RobCo Terminal", "罗科终端").into(),
                    difficulty: 1,
                    required_science: 25,
                    unlock_xp: 0,
                    player_science: 50,
                    linked_ref_id: Some(0x2),
                    attempts_left: 4,
                    max_attempts: 4,
                    words: Vec::new(),
                    password_idx: 0,
                    tried: Vec::new(),
                    selected: 0,
                    history: Vec::new(),
                    unlocked: true,
                    locked_out: false,
                    header_desc: lang.pick("ROBCO SECURITY & LOG SYSTEM", "罗科安全与日志管理系统").into(),
                    entries: vec![
                        (lang.pick("Security Log 01", "安全日志 01").into(), lang.pick("Line 1: Vault perimeter nominal.\nLine 2: Power relay calibrated.\nLine 3: Supply crate sealed in sector B.\nLine 4: Authorized technicians only.\nLine 5: Shift report filed at 22:00.\nLine 6: Backup battery at 94%.", "第1行：外围巡检正常，无异常信号。\n第2行：主电源继电器已完成校准。\n第3行：补给箱已封存于 B 区储藏室。\n第4行：仅限授权维修技师访问。\n第5行：夜班值守报告已于 22:00 归档。\n第6行：备用电池电量剩余 94%，可随时启用。\n第7行：请定期检查通风滤网与保险丝。\n第8行：记录完毕。").into()),
                        (lang.pick("Unlock Safe", "解锁保险箱").into(), lang.pick("Remote bolt disengaged.", "远程锁栓已解除。").into()),
                    ],
                    menu_id: 0x1,
                    menu_stack: Vec::new(),
                    entry_indices: Vec::new(),
                    selected_entry: 0,
                    active_entry_body: None,
                    body_scroll: 0,
                    safe_unlocked: false,
                    status_line: lang.pick("Access granted.", "权限已验证 — 请选择终端指令。").into(),
                }
            };
            sess.unlocked = true;
            if sess.entries.is_empty() {
                sess.entries.push((
                    lang.pick("Unlock Safe", "解锁保险箱").into(),
                    lang.pick("Safe latch disengaged.", "远程锁栓已解除。").into(),
                ));
            }
            sess.active_entry_body = Some(sess.entries[0].1.clone());
            sess.body_scroll = 0;
            AppOverlay::Terminal(sess)
        }
        Some("pickpocket-plant") => {
            rpg = cheats::new_game_with_test_kit(&esm);
            rpg.skill_points_spent[Skill::Sneak.index()] = 60;
            let npc_idx = scene
                .actors
                .iter()
                .enumerate()
                .find(|(_, a)| !a.is_creature)
                .map(|(i, _)| i)
                .unwrap_or(0);
            shot_hide_telemetry = true;
            AppOverlay::Pickpocket(PickpocketOverlayState {
                actor_idx: npc_idx,
                mode: PickpocketMode::Plant,
                selected: 0,
                status: String::new(),
            })
        }
        Some("mesg-multi") => {
            shot_hide_telemetry = true;
            AppOverlay::MessageBox(MessageBoxState {
                record_id: None,
                button_indices: Vec::new(),
                title: lang.pick("Lucky 38 Elevator", "幸运 38 号电梯").into(),
                body: lang.pick("Select your destination floor.", "请选择要前往的楼层。").into(),
                buttons: if lang.is_zh() {
                    vec![
                        "大堂 (Lobby)".into(),
                        "赌场楼层 (Casino Floor)".into(),
                        "鸡尾酒廊 (Cocktail Lounge)".into(),
                        "总统套房 (Presidential Suite)".into(),
                        "顶层公寓 (Penthouse)".into(),
                    ]
                } else {
                    vec![
                        "Lobby".into(),
                        "Casino Floor".into(),
                        "Cocktail Lounge".into(),
                        "Presidential Suite".into(),
                        "Penthouse".into(),
                    ]
                },
                selected: 2,
                icon_path: None,
            })
        }
        Some(mode @ ("casino-slots" | "casino-roulette" | "casino-cashier")) => {
            rpg.caps = rpg.caps.max(2_400);
            let tops_id = esm
                .find_casino_by_edid("TheTopsCasinoData")
                .or_else(|| esm.casinos_sorted().into_iter().next())
                .map(|c| c.form_id)
                .unwrap_or(0x0014_4C3F);
            let game = match mode {
                "casino-slots" => CasinoGame::Slots,
                "casino-roulette" => CasinoGame::Roulette,
                _ => CasinoGame::Cashier,
            };
            let mut cs = CasinoSession::new_from_esm(&esm, tops_id, game, 8, 2026);
            cs.buy_chips(&mut rpg, 1_000);
            cs.bet = 50;
            cs.last_comp_banner_en = Some("VIP COMP: Free Suite Key Granted!".into());
            cs.last_comp_banner_zh = Some("贵宾礼遇：已获赠免费套房钥匙！".into());
            shot_hide_telemetry = true;
            AppOverlay::Casino {
                session: cs,
                cashier_selected: 1,
            }
        }
        Some("hud") | Some("kf-pose") | None => AppOverlay::None,
        Some(other) => {
            eprintln!("unknown --screenshot-ui mode: {other}");
            process::exit(2);
        }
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
    let shot_radio_tracks = if matches!(args.screenshot_ui.as_deref(), Some("pipboy-radio")) {
        let roots = effective_data_roots(&args.data_dir, packed.as_ref());
        find_mojave_radio_mp3s_in_roots(&roots)
    } else {
        Vec::new()
    };
    let shot_radio_mgr = RadioManager::from_esm(&esm, &shot_radio_tracks);
    let shot_active_radio_id = shot_radio_mgr.all_stations().first().map(|s| s.base_id);
    let mut hud_state = if show_hud {
        Some(build_hud_state(
            &esm,
            portal_graph,
            true,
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
            shot_pipboy_light,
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
            &shot_radio_mgr,
            shot_radio_station,
            shot_active_radio_id,
            shot_radio_track,
            0,
            shot_voice_playing,
        ))
    } else {
        None
    };
    if let Some(hs) = hud_state.as_mut() {
        if matches!(args.screenshot_ui.as_deref(), Some("hardcore-ammo-hud")) {
            hs.weather_badge = Some(lang.pick("DUST STORM", "沙尘暴").to_string());
            hs.prompt = Some(
                lang.pick("[A/E] Open Goodsprings General Store", "[A/E] 打开 清泉镇杂货店大门 [中等]")
                    .to_string(),
            );
        }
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
    let shot_swing_doors: Vec<f32> = scene.swing_doors.iter().map(|sd| sd.open_progress).collect();
    let has_shot_vfx = !shot_vfx.tracers.is_empty()
        || !shot_vfx.dynamites.is_empty()
        || !shot_vfx.explosions.is_empty()
        || !shot_vfx.impacts.is_empty();
    let shot_post_fx = PostFxParams::from_imad_composite(&shot_imad, 0.45);
    if !shot_decals.is_empty() {
        renderer.prepare_decals(
            shot_decals.decals(),
            &vfs,
            tex_pack,
            args.max_tex,
            args.compact_tex,
        );
    }
    if !shot_particles.is_empty() {
        renderer.prepare_particles(
            &shot_particles,
            camera.pos,
            &vfs,
            tex_pack,
            args.max_tex,
            args.compact_tex,
        );
    }
    if !shot_dynamic_props.is_empty() {
        renderer.prepare_dynamic_props(
            &shot_dynamic_props,
            &vfs,
            tex_pack,
            mesh_pack,
            args.max_tex,
            args.compact_tex,
        );
    }
    let params = RenderParams {
        time_sec: args.anim_time.unwrap_or(0.0),
        hour,
        draw_dist_scale: args.draw_dist,
        render_scale,
        actor_poses: &poses,
        actor_efsh: &[],
        player_efsh: None,
        hidden_refs: &shot_hidden,
        swing_door_progress: &shot_swing_doors,
        viewmodel: shot_viewmodel,
        vfx: if has_shot_vfx { Some(&shot_vfx) } else { None },
        hud: hud_state.as_ref(),
        weather_env: shot_weather_env,
        post_fx: Some(shot_post_fx),
        pipboy_light_on: shot_pipboy_light,
        dynamic_props: &shot_dynamic_props,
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

/// `--screenshot-ui pipboy-grant` staging: the `MESG` modal shown when the Pip-Boy is handed over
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
                record_id: None,
                button_indices: Vec::new(),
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
                record_id: None,
                button_indices: Vec::new(),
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
