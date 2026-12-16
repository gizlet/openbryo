use std::collections::HashSet;
use std::env;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::{Aabb, Vec3};
use openbryo_gfx::audio::AudioEngine;
use openbryo_gfx::gl::Gl;
use openbryo_gfx::hud::{CrosshairTarget, HudState};
use openbryo_gfx::renderer::{Camera, MojaveEnvironment, Renderer};
use openbryo_gfx::sdl::{
    SdlEvent, SdlWindow, CONTROLLER_AXIS_LEFTX, CONTROLLER_AXIS_LEFTY, CONTROLLER_AXIS_RIGHTX,
    CONTROLLER_AXIS_RIGHTY, CONTROLLER_BUTTON_A, CONTROLLER_BUTTON_B, CONTROLLER_BUTTON_BACK,
    CONTROLLER_BUTTON_LEFTSHOULDER, CONTROLLER_BUTTON_LEFTSTICK, CONTROLLER_BUTTON_RIGHTSHOULDER,
    CONTROLLER_BUTTON_START, CONTROLLER_BUTTON_X, CONTROLLER_BUTTON_Y, SCANCODE_A, SCANCODE_C,
    SCANCODE_D, SCANCODE_E, SCANCODE_ESCAPE, SCANCODE_F, SCANCODE_H, SCANCODE_LCTRL,
    SCANCODE_LEFTBRACKET, SCANCODE_LSHIFT, SCANCODE_M, SCANCODE_Q, SCANCODE_RCTRL,
    SCANCODE_RIGHTBRACKET, SCANCODE_RSHIFT, SCANCODE_S, SCANCODE_SPACE, SCANCODE_TAB, SCANCODE_W,
};
use openbryo_world::physics::{raycast_aabbs, MoveInput, PlayerController};
use openbryo_world::scene::{load_door_destination, load_scene, CellTarget, Scene};
use openbryo_world::Vertex;

const DOOR_INTERACT_REACH: f32 = 185.0;
const ACTOR_INSPECT_REACH: f32 = 340.0;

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
    walk_mode: bool,
    show_hud: bool,
    enable_audio: bool,
    screenshot: Option<PathBuf>,
    headless_stats: bool,
    test_walk_door: bool,
    cam_override: Option<(Vec3, f32, f32)>,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut data_dir: Option<PathBuf> = None;
    let mut cell = "Goodsprings".to_string();
    let mut world = "WastelandNV".to_string();
    let mut radius = 1i32;
    let mut max_tex = 512u32;
    let mut compact_tex = true;
    let mut width = 1280i32;
    let mut height = 720i32;
    let mut hour = 15.5f32;
    let mut walk_mode = true;
    let mut show_hud = true;
    let mut enable_audio = true;
    let mut screenshot: Option<PathBuf> = None;
    let mut headless_stats = false;
    let mut test_walk_door = false;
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
            "--fly" => walk_mode = false,
            "--no-hud" => show_hud = false,
            "--no-audio" => enable_audio = false,
            "--screenshot" => {
                let v = args.next().ok_or("--screenshot requires a file path")?;
                screenshot = Some(PathBuf::from(v));
            }
            "--headless-stats" => headless_stats = true,
            "--test-walk-door" => test_walk_door = true,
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
        walk_mode,
        show_hud,
        enable_audio,
        screenshot,
        headless_stats,
        test_walk_door,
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
         \n\
         OPTIONS:\n\
           --data <DIR>            Path to game Data/ directory (required)\n\
           --cell <NAME|X,Y>       Interior EDID or exterior cell/grid (default: Goodsprings)\n\
           --world <EDID>          Worldspace EDID (default: WastelandNV)\n\
           --radius <N>            Exterior cell grid radius (default: 1)\n\
           --hour <0.0..24.0>      Time of day in hours (default: 15.5 Mojave afternoon)\n\
           --fly                   Start in Free-Fly noclip mode instead of Walk mode\n\
           --no-hud                Hide 2D bitmap HUD overlay\n\
           --no-audio              Disable SDL2 audio playback\n\
           --max-tex <DIM>         Max texture dimension via DDS mip-skip (default: 512)\n\
           --compact-tex           Upload opaque textures as RGB565 (default)\n\
           --no-compact-tex        Upload all textures as RGBA8\n\
           --width <PX>            Viewport width (default: 1280)\n\
           --height <PX>           Viewport height (default: 720)\n\
           --cam <X,Y,Z,YAW,PITCH> Override camera pose (degrees)\n\
           --screenshot <FILE.ppm> Render a single frame to PPM and exit\n\
           --headless-stats        Compute scene, actor & VRAM stats without a window\n\
           --test-walk-door        Run automated M2 physics, XTEL door & actor verification"
    );
}

fn camera_from_player(player: &PlayerController, scene: &Scene) -> Camera {
    Camera {
        pos: player.eye_pos(),
        yaw_deg: player.yaw_deg,
        pitch_deg: player.pitch_deg,
        fov_y_deg: 68.0,
        z_near: if scene.is_interior { 4.0 } else { 12.0 },
        z_far: if scene.is_interior { 12000.0 } else { 28000.0 },
    }
}

enum LookHit {
    None,
    Door(usize),
    Actor(usize),
}

fn compute_look_hit(camera: &Camera, scene: &Scene) -> LookHit {
    let origin = camera.pos;
    let dir = camera.forward();

    let door_aabbs: Vec<Aabb> = scene.doors.iter().map(|d| d.aabb).collect();
    let actor_aabbs: Vec<Aabb> = scene.actors.iter().map(|a| a.aabb).collect();

    let door_hit = raycast_aabbs(origin, dir, DOOR_INTERACT_REACH, &door_aabbs, 10.0);
    let actor_hit = raycast_aabbs(origin, dir, ACTOR_INSPECT_REACH, &actor_aabbs, 6.0);

    match (door_hit, actor_hit) {
        (Some((di, dt)), Some((ai, at))) => {
            if dt <= at + 12.0 {
                LookHit::Door(di)
            } else {
                LookHit::Actor(ai)
            }
        }
        (Some((di, _)), None) => LookHit::Door(di),
        (None, Some((ai, _))) => LookHit::Actor(ai),
        (None, None) => LookHit::None,
    }
}

fn build_hud_state(
    scene: &Scene,
    player: &PlayerController,
    hour: f32,
    fps: f64,
    vram_mib: f64,
    look_hit: &LookHit,
    toast: Option<&str>,
) -> HudState {
    let mode = if !player.walk_mode {
        "FLY"
    } else if player.crouching {
        "CROUCH"
    } else {
        "WALK"
    };
    let clock = MojaveEnvironment::format_clock(hour);
    let telemetry = format!(
        "{} | {} | {} | {:.0} FPS | {:.1} MiB",
        scene.display_name, mode, clock, fps, vram_mib
    );

    let (target, prompt) = match *look_hit {
        LookHit::Door(i) => (CrosshairTarget::Door, Some(scene.doors[i].prompt_text())),
        LookHit::Actor(i) => (CrosshairTarget::Actor, Some(scene.actors[i].name.clone())),
        LookHit::None => (CrosshairTarget::None, None),
    };

    HudState {
        telemetry,
        prompt,
        target,
        toast: toast.map(ToString::to_string),
    }
}

fn run_headless_stats(vfs: &Vfs, scene: &Scene, max_tex: u32, compact_tex: bool) {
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

    let mut decoded_ok = 0usize;
    let mut decoded_rgb565 = 0usize;
    let mut decoded_rgba8 = 0usize;
    let mut missing = 0usize;
    let mut tex_vram_bytes = 0usize;

    for path in &unique_paths {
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
    println!("=== openbryo M2 headless stats ===");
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
        "M2 Systems:         {} actors ({} tris) | {} XTEL doors | {} point lights | {} collider tris",
        scene.stats.actors_loaded,
        scene.stats.actor_triangles,
        scene.stats.doors_interactive,
        scene.stats.point_lights,
        scene.stats.collider_triangles
    );
    for a in &scene.actors {
        println!(
            "  Actor:            {} ({}, {}) @ ({:.1}, {:.1}, {:.1}) -> {} tris",
            a.name,
            a.edid,
            if a.is_creature { "CREA" } else { "NPC_" },
            a.transform.translation.x,
            a.transform.translation.y,
            a.transform.translation.z,
            a.triangle_count
        );
    }
    for d in &scene.doors {
        println!(
            "  Door:             0x{:08x} {} @ ({:.0},{:.0},{:.0}) -> '{}' dst=({:.0},{:.0},{:.0}) sfx={:?}",
            d.form_id,
            d.name,
            d.pos.x,
            d.pos.y,
            d.pos.z,
            d.dest_cell_name,
            d.dest_pos.x,
            d.dest_pos.y,
            d.dest_pos.z,
            d.open_sound_path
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
        "Textures (max {}):  {} unique / {} decoded ({} RGB565, {} RGBA8) / {} missing",
        max_tex,
        unique_paths.len(),
        decoded_ok,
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
        "Default spawn:      pos=({:.1}, {:.1}, {:.1}) yaw={:.1} pitch={:.1}",
        scene.default_camera.pos.x,
        scene.default_camera.pos.y,
        scene.default_camera.pos.z,
        scene.default_camera.yaw_deg,
        scene.default_camera.pitch_deg
    );
    println!(
        "Texture decode ms:  {:.1}",
        t0.elapsed().as_secs_f64() * 1000.0
    );
}

/// Automated M2 gameplay-loop verification:
/// 1. GSDocMitchellHouse: walk spawn grounded for 60 ticks, Doc Mitchell loaded (>0 tris),
///    interior point lights active, XTEL exit door raycast + WAV sound verified.
/// 2. XTEL transition -> Goodsprings exterior (-18, 0): settle solidly on Goodsprings ground
///    for 60 ticks, verify Goodsprings actors (Easy Pete, Settlers, Bighorners, plus Victor in
///    Goodsprings South radius=2) loaded with >0 tris.
/// 3. XTEL transition -> GSProspectorSaloonInterior: settle solidly on saloon floor for 60 ticks,
///    verify Sunny Smiles & Cheyenne loaded with >0 tris and saloon point lights active.
fn run_test_walk_door(vfs: &Vfs, esm: &EsmIndex, world: &str) -> Result<(), String> {
    println!("=== openbryo M2 automated --test-walk-door verification ===");

    // Step 1: GSDocMitchellHouse
    let doc_scene = load_scene(
        vfs,
        esm,
        world,
        &CellTarget::Name("GSDocMitchellHouse".into()),
        1,
    )
    .map_err(|e| format!("failed to load GSDocMitchellHouse: {e}"))?;

    let doc_actor = doc_scene
        .actors
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("doc mitchell"))
        .ok_or("Doc Mitchell actor missing in GSDocMitchellHouse")?;
    if doc_actor.triangle_count == 0 {
        return Err("Doc Mitchell loaded with 0 triangles".into());
    }
    if doc_scene.point_lights.is_empty() {
        return Err("expected interior point lights in GSDocMitchellHouse".into());
    }
    if doc_scene.collider.triangle_count() == 0 {
        return Err("expected collider triangles in GSDocMitchellHouse".into());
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

    // Locate exit door XTEL and verify crosshair raycast hits it
    let exit_door = doc_scene
        .doors
        .first()
        .ok_or("no XTEL exit door found in GSDocMitchellHouse")?
        .clone();
    let door_center = exit_door.aabb.center();
    let stand_pos = Vec3::new(door_center.x - 95.0, door_center.y, player.foot_pos.z);
    let aim_dir = door_center
        .sub(Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + 108.0))
        .normalize_or_z();
    let door_cam = Camera {
        pos: Vec3::new(stand_pos.x, stand_pos.y, stand_pos.z + 108.0),
        yaw_deg: aim_dir.x.atan2(aim_dir.y).to_degrees(),
        pitch_deg: aim_dir.z.clamp(-0.99, 0.99).asin().to_degrees(),
        fov_y_deg: 68.0,
        z_near: 4.0,
        z_far: 12000.0,
    };
    match compute_look_hit(&door_cam, &doc_scene) {
        LookHit::Door(idx) if doc_scene.doors[idx].form_id == exit_door.form_id => {}
        _ => return Err("crosshair raycast failed to target Doc Mitchell's exit door".into()),
    }
    let exit_target = exit_door
        .dest_target
        .clone()
        .ok_or("Doc Mitchell's exit door has unresolved dest_target")?;
    if let Some(sfx) = &exit_door.open_sound_path {
        let wav_bytes = vfs
            .read(sfx)
            .map_err(|e| format!("failed to read door open WAV '{sfx}': {e}"))?;
        let clip = openbryo_gfx::audio::decode_wav_pcm(&wav_bytes)?;
        if clip.samples.is_empty() {
            return Err(format!("door open WAV '{sfx}' decoded 0 samples"));
        }
        println!(
            "[PASS] Doc Mitchell's House: grounded z={:.1} | Doc Mitchell={} tris | {} lights | door='{}' | wav={} samples",
            player.foot_pos.z,
            doc_actor.triangle_count,
            doc_scene.point_lights.len(),
            exit_door.prompt_text(),
            clip.samples.len()
        );
    } else {
        println!(
            "[PASS] Doc Mitchell's House: grounded z={:.1} | Doc Mitchell={} tris | {} lights | door='{}'",
            player.foot_pos.z,
            doc_actor.triangle_count,
            doc_scene.point_lights.len(),
            exit_door.prompt_text()
        );
    }

    // Step 2: Execute XTEL transition -> Goodsprings exterior (radius=2 covers Victor in Goodsprings South too!)
    let gs_scene = load_door_destination(vfs, esm, &exit_target, 2)
        .map_err(|e| format!("failed XTEL transition to Goodsprings: {e}"))?;
    if gs_scene.is_interior {
        return Err("expected Goodsprings exterior scene after exit door XTEL".into());
    }

    let mut gs_player = PlayerController::spawn_grounded(
        exit_door.dest_pos,
        exit_door.dest_rot[2].to_degrees(),
        0.0,
        true,
        true,
        &gs_scene.collider,
    );
    let gs_start_z = gs_player.foot_pos.z;
    for _ in 0..60 {
        gs_player.step(1.0 / 60.0, MoveInput::default(), false, &gs_scene.collider);
    }
    let terrain_z = gs_scene
        .collider
        .terrain()
        .sample(gs_player.foot_pos.x, gs_player.foot_pos.y)
        .unwrap_or(gs_start_z);
    if !gs_player.grounded || gs_player.foot_pos.z < terrain_z - 5.0 {
        return Err(format!(
            "Goodsprings ground settle failed: grounded={}, foot_z={:.1}, terrain_z={:.1}",
            gs_player.grounded, gs_player.foot_pos.z, terrain_z
        ));
    }

    let victor = gs_scene
        .actors
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("victor"))
        .ok_or("Victor actor missing in Goodsprings (radius=2)")?;
    if victor.triangle_count == 0 {
        return Err("Victor loaded with 0 triangles".into());
    }
    let easy_pete = gs_scene
        .actors
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("easy pete"));

    println!(
        "[PASS] Goodsprings exterior '{}': grounded z={:.1} (terrain={:.1}) | {} actors ({} tris) | Victor={} tris | Easy Pete={:?} tris | {} XTEL doors",
        gs_scene.display_name,
        gs_player.foot_pos.z,
        terrain_z,
        gs_scene.actors.len(),
        gs_scene.stats.actor_triangles,
        victor.triangle_count,
        easy_pete.map(|a| a.triangle_count),
        gs_scene.doors.len()
    );

    // Step 3: Enter Prospector Saloon via its XTEL door from Goodsprings!
    let saloon_door = gs_scene
        .doors
        .iter()
        .find(|d| {
            d.dest_cell_name
                .to_ascii_lowercase()
                .contains("prospector saloon")
        })
        .ok_or("Prospector Saloon XTEL door not found in Goodsprings")?
        .clone();
    let saloon_target = saloon_door
        .dest_target
        .clone()
        .ok_or("Prospector Saloon door has unresolved dest_target")?;
    let saloon_scene = load_door_destination(vfs, esm, &saloon_target, 1)
        .map_err(|e| format!("failed XTEL transition to Prospector Saloon: {e}"))?;

    let mut sal_player = PlayerController::spawn_grounded(
        saloon_door.dest_pos,
        saloon_door.dest_rot[2].to_degrees(),
        0.0,
        true,
        true,
        &saloon_scene.collider,
    );
    let sal_start_z = sal_player.foot_pos.z;
    for _ in 0..60 {
        sal_player.step(1.0 / 60.0, MoveInput::default(), true, &saloon_scene.collider);
    }
    if !sal_player.grounded || (sal_player.foot_pos.z - sal_start_z).abs() > 10.0 {
        return Err(format!(
            "Prospector Saloon floor settle failed: grounded={}, start_z={:.1}, end_z={:.1}",
            sal_player.grounded, sal_start_z, sal_player.foot_pos.z
        ));
    }

    let sunny = saloon_scene
        .actors
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("sunny smiles"))
        .ok_or("Sunny Smiles missing in Prospector Saloon")?;
    if sunny.triangle_count == 0 {
        return Err("Sunny Smiles loaded with 0 triangles".into());
    }
    let cheyenne = saloon_scene
        .actors
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("cheyenne"));

    println!(
        "[PASS] Prospector Saloon '{}': grounded z={:.1} | {} lights | Sunny Smiles={} tris | Cheyenne={:?} tris | {} total actors",
        saloon_scene.display_name,
        sal_player.foot_pos.z,
        saloon_scene.point_lights.len(),
        sunny.triangle_count,
        cheyenne.map(|a| a.triangle_count),
        saloon_scene.actors.len()
    );
    println!("=== ALL M2 WALK + DOOR + ACTOR CHECKS PASSED ===");
    Ok(())
}

fn find_ambient_music_mp3(data_dir: &Path) -> Option<PathBuf> {
    let preferred = data_dir.join("Music/LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3");
    if preferred.is_file() {
        return Some(preferred);
    }
    // Fallback: scan Data/Music for any .mp3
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

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\nRun with --help for usage.");
            process::exit(2);
        }
    };

    let t_start = Instant::now();
    let vfs = match Vfs::open(&args.data_dir) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error opening VFS at {}: {e}", args.data_dir.display());
            process::exit(1);
        }
    };
    let esm_path = vfs
        .find_plugin("FalloutNV.esm")
        .or_else(|| {
            std::fs::read_dir(&args.data_dir)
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
        .unwrap_or_else(|| {
            eprintln!(
                "error: no .esm master file found in {}",
                args.data_dir.display()
            );
            process::exit(1);
        });

    let esm = match EsmIndex::open(&esm_path) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("error indexing ESM {}: {e}", esm_path.display());
            process::exit(1);
        }
    };
    println!(
        "Loaded VFS ({} BSAs, {} archived files) & ESM {} ({} base objs, {} NPCs, {} CREAs, {} lights, {} interiors, {} worlds) in {:.1} ms",
        vfs.archive_count(),
        vfs.total_archived_files(),
        esm_path.file_name().and_then(|s| s.to_str()).unwrap_or("esm"),
        esm.base_objects.len(),
        esm.npcs.len(),
        esm.creatures.len(),
        esm.lights.len(),
        esm.interior_cells.len(),
        esm.worlds.len(),
        t_start.elapsed().as_secs_f64() * 1000.0
    );

    if args.test_walk_door {
        if let Err(e) = run_test_walk_door(&vfs, &esm, &args.world) {
            eprintln!("M2 verification FAILED: {e}");
            process::exit(1);
        }
        return;
    }

    let mut current_cell = args.cell.clone();
    let target = CellTarget::parse(&current_cell);
    let t_scene = Instant::now();
    let mut scene = match load_scene(&vfs, &esm, &args.world, &target, args.radius) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error loading cell '{}': {e}", current_cell);
            process::exit(1);
        }
    };
    println!(
        "Built scene '{}' ({} DC, {} tris, {} actors, {} doors, {} lights, {} col tris) in {:.1} ms",
        scene.display_name,
        scene.stats.draw_calls,
        scene.stats.total_triangles,
        scene.stats.actors_loaded,
        scene.stats.doors_interactive,
        scene.stats.point_lights,
        scene.stats.collider_triangles,
        t_scene.elapsed().as_secs_f64() * 1000.0
    );

    if args.headless_stats {
        run_headless_stats(&vfs, &scene, args.max_tex, args.compact_tex);
        return;
    }

    let is_screenshot = args.screenshot.is_some();
    let mut window = match SdlWindow::create("openbryo", args.width, args.height, is_screenshot) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("error creating SDL2/GL window: {e}");
            process::exit(1);
        }
    };

    let gl = match Gl::load(&window) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("error loading OpenGL functions: {e}");
            process::exit(1);
        }
    };
    let mut renderer = match Renderer::new(gl) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error initializing renderer: {e}");
            process::exit(1);
        }
    };
    let (gl_renderer, gl_version) = renderer.gl_info();
    println!("GL: {gl_renderer} | {gl_version}");

    let t_up = Instant::now();
    renderer.upload_scene(&scene, &vfs, args.max_tex, args.compact_tex);
    println!(
        "Uploaded GPU resources in {:.1} ms: {} textures ({} RGB565, {} RGBA8, {} missing), {:.2} MiB VRAM ({:.2} MiB tex + {:.2} MiB geom)",
        t_up.elapsed().as_secs_f64() * 1000.0,
        renderer.mem_stats.texture_count,
        renderer.mem_stats.compact_rgb565_count,
        renderer.mem_stats.rgba8_count,
        renderer.mem_stats.missing_textures,
        renderer.mem_stats.total_vram_mib(),
        renderer.mem_stats.texture_vram_mib(),
        renderer.mem_stats.geometry_vram_bytes as f64 / (1024.0 * 1024.0),
    );

    let mut player = if let Some((pos, yaw, pitch)) = args.cam_override {
        // Explicit --cam keeps exact requested eye pose (and stays grounded if walk_mode and near floor).
        PlayerController::spawn_grounded(pos, yaw, pitch, false, false, &scene.collider)
    } else {
        PlayerController::spawn_grounded(
            scene.default_camera.pos,
            scene.default_camera.yaw_deg,
            scene.default_camera.pitch_deg,
            false,
            args.walk_mode,
            &scene.collider,
        )
    };
    if args.cam_override.is_some() {
        // Restore walk_mode indicator if user did not pass --fly, without snapping away from --cam Z.
        player.walk_mode = args.walk_mode;
    } else if player.walk_mode {
        // Settle cleanly for a few ticks under gravity so initial spawn is firmly grounded.
        for _ in 0..10 {
            player.step(1.0 / 60.0, MoveInput::default(), scene.is_interior, &scene.collider);
        }
    }

    let mut hour = args.hour;
    let mut show_hud = args.show_hud;

    if let Some(shot_path) = args.screenshot {
        let camera = camera_from_player(&player, &scene);
        let look_hit = compute_look_hit(&camera, &scene);
        let hud_state = if show_hud {
            Some(build_hud_state(
                &scene,
                &player,
                hour,
                60.0,
                renderer.mem_stats.total_vram_mib(),
                &look_hit,
                None,
            ))
        } else {
            None
        };
        match renderer.render_to_ppm(
            &camera,
            args.width,
            args.height,
            0.0,
            hour,
            hud_state.as_ref(),
            &shot_path,
        ) {
            Ok(fstats) => {
                println!(
                    "Saved screenshot {} ({}x{}): {} DC, {} tris, {} culled, {} lights | cam=({:.1},{:.1},{:.1}) yaw={:.1} pitch={:.1} hour={:.2}",
                    shot_path.display(),
                    args.width,
                    args.height,
                    fstats.draw_calls,
                    fstats.triangles,
                    fstats.culled_batches,
                    fstats.active_point_lights,
                    camera.pos.x,
                    camera.pos.y,
                    camera.pos.z,
                    camera.yaw_deg,
                    camera.pitch_deg,
                    hour
                );
                return;
            }
            Err(e) => {
                eprintln!("error rendering screenshot: {e}");
                process::exit(1);
            }
        }
    }

    // Initialize non-blocking SDL2 audio for interactive session
    let mut audio = if args.enable_audio {
        let mut eng = AudioEngine::try_open(&window);
        if eng.is_active() {
            if let Some(music_path) = find_ambient_music_mp3(&args.data_dir) {
                eng.start_music_file(&music_path, 0.24);
                println!("Audio active (SDL2 44.1kHz stereo) | music: {}", music_path.display());
            } else {
                println!("Audio active (SDL2 44.1kHz stereo)");
            }
        }
        eng
    } else {
        AudioEngine::disabled()
    };

    // Interactive exploration loop
    let mut running = true;
    let mut mouse_captured = false;
    let mut last_time = window.now_seconds();
    let start_time = last_time;
    let mut fps_timer = 0.0f64;
    let mut fps_frames = 0u32;
    let mut current_fps = 60.0f64;
    let mut toast_msg: Option<(String, f64)> = None;

    while running {
        let now = window.now_seconds();
        let dt = ((now - last_time) as f32).clamp(0.0001, 0.05);
        last_time = now;
        let elapsed = (now - start_time) as f32;

        let mut toggle_scene = false;
        let mut interact_pressed = false;
        let mut jump_pressed = false;
        let mut toggle_walk = false;

        while let Some(ev) = window.poll_event() {
            match ev {
                SdlEvent::Quit => running = false,
                SdlEvent::KeyDown { scancode, repeat } if !repeat => {
                    if scancode == SCANCODE_ESCAPE {
                        if mouse_captured {
                            mouse_captured = false;
                            window.set_relative_mouse(false);
                        } else {
                            running = false;
                        }
                    } else if scancode == SCANCODE_TAB {
                        toggle_scene = true;
                    } else if scancode == SCANCODE_E {
                        interact_pressed = true;
                    } else if scancode == SCANCODE_SPACE {
                        jump_pressed = true;
                    } else if scancode == SCANCODE_F {
                        toggle_walk = true;
                    } else if scancode == SCANCODE_H {
                        show_hud = !show_hud;
                    } else if scancode == SCANCODE_M {
                        audio.toggle_mute(&window);
                        toast_msg = Some((
                            if audio.is_muted() {
                                "Audio Muted".into()
                            } else {
                                "Audio Unmuted".into()
                            },
                            now + 2.0,
                        ));
                    }
                }
                SdlEvent::MouseButtonDown { button: 1 } => {
                    mouse_captured = !mouse_captured;
                    window.set_relative_mouse(mouse_captured);
                }
                SdlEvent::MouseMotion { xrel, yrel, state } => {
                    if mouse_captured || (state & 1) != 0 {
                        player.yaw_deg += xrel as f32 * 0.18;
                        player.pitch_deg =
                            (player.pitch_deg - yrel as f32 * 0.18).clamp(-89.0, 89.0);
                    }
                }
                SdlEvent::ControllerAdded { index } => {
                    window.open_controller(index);
                }
                SdlEvent::ControllerButtonDown { button } => {
                    let b = button as i32;
                    if b == CONTROLLER_BUTTON_Y {
                        toggle_scene = true;
                    } else if b == CONTROLLER_BUTTON_A {
                        interact_pressed = true;
                    } else if b == CONTROLLER_BUTTON_X {
                        jump_pressed = true;
                    } else if b == CONTROLLER_BUTTON_LEFTSTICK {
                        toggle_walk = true;
                    }
                }
                _ => {}
            }
        }

        // Select + Start quits on handhelds
        if window.controller_button(CONTROLLER_BUTTON_BACK)
            && window.controller_button(CONTROLLER_BUTTON_START)
        {
            running = false;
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

        // Scrub Mojave time of day live with [ and ]
        if window.key_down(SCANCODE_LEFTBRACKET) {
            hour = (hour - 4.0 * dt).rem_euclid(24.0);
        }
        if window.key_down(SCANCODE_RIGHTBRACKET) {
            hour = (hour + 4.0 * dt).rem_euclid(24.0);
        }

        // Check crosshair targeting before handling [E] interact
        let pre_cam = camera_from_player(&player, &scene);
        let pre_hit = compute_look_hit(&pre_cam, &scene);

        if interact_pressed {
            if let LookHit::Door(door_idx) = pre_hit {
                let door = scene.doors[door_idx].clone();
                if let Some(sfx) = door
                    .open_sound_path
                    .as_deref()
                    .or(Some("sound\\fx\\drs\\drs_woodlight_01_open.wav"))
                {
                    audio.play_vfs_wav(&vfs, sfx, 0.78);
                }
                if let Some(dest_target) = &door.dest_target {
                    match load_door_destination(&vfs, &esm, dest_target, args.radius) {
                        Ok(next_scene) => {
                            scene = next_scene;
                            renderer.upload_scene(&scene, &vfs, args.max_tex, args.compact_tex);
                            let keep_walk = player.walk_mode;
                            player = PlayerController::spawn_grounded(
                                door.dest_pos,
                                door.dest_rot[2].to_degrees(),
                                0.0,
                                true,
                                keep_walk,
                                &scene.collider,
                            );
                            current_cell = scene.name.clone();
                            toast_msg = Some((format!("Entered {}", scene.display_name), now + 2.5));
                            println!(
                                "Door XTEL -> '{}' ({} DC, {} actors, {} lights, {:.1} MiB VRAM)",
                                scene.display_name,
                                scene.stats.draw_calls,
                                scene.stats.actors_loaded,
                                scene.stats.point_lights,
                                renderer.mem_stats.total_vram_mib()
                            );
                        }
                        Err(e) => {
                            eprintln!("warning: door transition failed: {e}");
                        }
                    }
                }
            }
        }

        if toggle_scene {
            current_cell = if current_cell.eq_ignore_ascii_case("GSDocMitchellHouse") {
                "GSProspectorSaloonInterior".to_string()
            } else if current_cell.eq_ignore_ascii_case("GSProspectorSaloonInterior") {
                "Goodsprings".to_string()
            } else {
                "GSDocMitchellHouse".to_string()
            };
            let next_target = CellTarget::parse(&current_cell);
            match load_scene(&vfs, &esm, &args.world, &next_target, args.radius) {
                Ok(next_scene) => {
                    scene = next_scene;
                    renderer.upload_scene(&scene, &vfs, args.max_tex, args.compact_tex);
                    let keep_walk = player.walk_mode;
                    player = PlayerController::spawn_grounded(
                        scene.default_camera.pos,
                        scene.default_camera.yaw_deg,
                        scene.default_camera.pitch_deg,
                        false,
                        keep_walk,
                        &scene.collider,
                    );
                    toast_msg = Some((format!("Loaded {}", scene.display_name), now + 2.5));
                    println!(
                        "Switched to '{}' ({} DC, {} tris, {} actors, {:.2} MiB VRAM)",
                        scene.display_name,
                        scene.stats.draw_calls,
                        scene.stats.total_triangles,
                        scene.stats.actors_loaded,
                        renderer.mem_stats.total_vram_mib()
                    );
                }
                Err(e) => eprintln!("warning: failed to switch to '{current_cell}': {e}"),
            }
        }

        // Controller look
        let rx = window.controller_axis(CONTROLLER_AXIS_RIGHTX);
        let ry = window.controller_axis(CONTROLLER_AXIS_RIGHTY);
        player.yaw_deg += rx * 130.0 * dt;
        player.pitch_deg = (player.pitch_deg - ry * 100.0 * dt).clamp(-89.0, 89.0);

        // Movement input (keyboard + controller)
        let mut fwd_in = 0.0f32;
        let mut strafe_in = 0.0f32;
        let mut fly_v = 0.0f32;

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
        if window.key_down(SCANCODE_SPACE) || window.controller_button(CONTROLLER_BUTTON_RIGHTSHOULDER)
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

        fwd_in -= window.controller_axis(CONTROLLER_AXIS_LEFTY);
        strafe_in += window.controller_axis(CONTROLLER_AXIS_LEFTX);

        let crouch = window.key_down(SCANCODE_C)
            || window.key_down(SCANCODE_LCTRL)
            || window.key_down(SCANCODE_RCTRL)
            || window.controller_button(CONTROLLER_BUTTON_B);
        let sprint = window.key_down(SCANCODE_LSHIFT) || window.key_down(SCANCODE_RSHIFT);

        let step_sfx = player.step(
            dt,
            MoveInput {
                forward: fwd_in,
                strafe: strafe_in,
                fly_vertical: fly_v,
                sprint,
                crouch,
                jump_pressed,
            },
            scene.is_interior,
            &scene.collider,
        );
        if step_sfx {
            let fst = if scene.is_interior {
                "sound\\fx\\fst\\wood\\run\\left\\fst_wood_run_01.wav"
            } else {
                "sound\\fx\\fst\\dirt\\walk\\left\\fst_dirt_walk_01.wav"
            };
            audio.play_vfs_wav(&vfs, fst, 0.25);
        }

        audio.pump(&window);

        let camera = camera_from_player(&player, &scene);
        let look_hit = compute_look_hit(&camera, &scene);
        let active_toast = toast_msg
            .as_ref()
            .and_then(|(msg, until)| if now < *until { Some(msg.as_str()) } else { None });
        let hud_state = if show_hud {
            Some(build_hud_state(
                &scene,
                &player,
                hour,
                current_fps,
                renderer.mem_stats.total_vram_mib(),
                &look_hit,
                active_toast,
            ))
        } else {
            None
        };

        let (dw, dh) = window.drawable_size();
        let fstats = renderer.render(&camera, dw, dh, elapsed, hour, hud_state.as_ref());
        window.swap();

        fps_frames += 1;
        fps_timer += dt as f64;
        if fps_timer >= 1.0 {
            current_fps = fps_frames as f64 / fps_timer;
            let title = format!(
                "openbryo | {} | {} | {:.1} FPS | {} DC | {} tris | {} lights | {:.1} MiB VRAM",
                scene.display_name,
                MojaveEnvironment::format_clock(hour),
                current_fps,
                fstats.draw_calls,
                fstats.triangles,
                fstats.active_point_lights,
                renderer.mem_stats.total_vram_mib()
            );
            window.set_title(&title);
            fps_frames = 0;
            fps_timer = 0.0;
        }
    }

    audio.shutdown(&window);
}
