use std::collections::HashSet;
use std::env;
use std::mem::size_of;
use std::path::PathBuf;
use std::process;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::EsmIndex;
use openbryo_formats::math::Vec3;
use openbryo_gfx::gl::Gl;
use openbryo_gfx::renderer::{Camera, Renderer};
use openbryo_gfx::sdl::{
    SdlEvent, SdlWindow, CONTROLLER_AXIS_LEFTX, CONTROLLER_AXIS_LEFTY, CONTROLLER_AXIS_RIGHTX,
    CONTROLLER_AXIS_RIGHTY, CONTROLLER_BUTTON_BACK, CONTROLLER_BUTTON_LEFTSHOULDER,
    CONTROLLER_BUTTON_RIGHTSHOULDER, CONTROLLER_BUTTON_START, CONTROLLER_BUTTON_Y, SCANCODE_A,
    SCANCODE_D, SCANCODE_E, SCANCODE_ESCAPE, SCANCODE_LCTRL, SCANCODE_LSHIFT, SCANCODE_Q,
    SCANCODE_RCTRL, SCANCODE_RSHIFT, SCANCODE_S, SCANCODE_SPACE, SCANCODE_TAB, SCANCODE_W,
};
use openbryo_world::scene::{load_scene, CellTarget, Scene};
use openbryo_world::Vertex;

struct CliArgs {
    data_dir: PathBuf,
    cell: String,
    world: String,
    radius: i32,
    max_tex: u32,
    compact_tex: bool,
    width: i32,
    height: i32,
    screenshot: Option<PathBuf>,
    headless_stats: bool,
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
    let mut screenshot: Option<PathBuf> = None;
    let mut headless_stats = false;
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
            "--screenshot" => {
                let v = args.next().ok_or("--screenshot requires a file path")?;
                screenshot = Some(PathBuf::from(v));
            }
            "--headless-stats" => headless_stats = true,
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
        screenshot,
        headless_stats,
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
        "openbryo - Clean-room Gamebryo (2006-2010) RPG Engine Viewer\n\
         \n\
         USAGE:\n\
           openbryo --data <DIR> [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --data <DIR>            Path to game Data/ directory (required)\n\
           --cell <NAME|X,Y>       Interior EDID or exterior cell/grid (default: Goodsprings)\n\
           --world <EDID>          Worldspace EDID (default: WastelandNV)\n\
           --radius <N>            Exterior cell grid radius (default: 1)\n\
           --max-tex <DIM>         Max texture dimension via DDS mip-skip (default: 512)\n\
           --compact-tex           Upload opaque textures as RGB565 (default)\n\
           --no-compact-tex        Upload all textures as RGBA8\n\
           --width <PX>            Viewport width (default: 1280)\n\
           --height <PX>           Viewport height (default: 720)\n\
           --cam <X,Y,Z,YAW,PITCH> Override camera pose (degrees)\n\
           --screenshot <FILE.ppm> Render a single frame to PPM and exit\n\
           --headless-stats        Compute scene & texture VRAM stats without a window"
    );
}

fn camera_from_scene(scene: &Scene, override_pose: Option<(Vec3, f32, f32)>) -> Camera {
    let (pos, yaw_deg, pitch_deg) = override_pose.unwrap_or((
        scene.default_camera.pos,
        scene.default_camera.yaw_deg,
        scene.default_camera.pitch_deg,
    ));
    Camera {
        pos,
        yaw_deg,
        pitch_deg,
        fov_y_deg: 68.0,
        z_near: if scene.is_interior { 4.0 } else { 12.0 },
        z_far: if scene.is_interior { 12000.0 } else { 28000.0 },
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
    println!("=== openbryo headless stats ===");
    println!("Scene:              {} ({})", scene.name, if scene.is_interior { "interior" } else { "exterior" });
    println!("Cells loaded:       {} (terrain cells: {})", scene.stats.cells_loaded, scene.stats.terrain_cells);
    println!("REFRs:              {} total / {} rendered ({} persistent)", scene.stats.refrs_total, scene.stats.refrs_rendered, scene.stats.persistent_refrs);
    println!("NIFs cached:        {} ok / {} missing-or-failed", scene.stats.nifs_cached, scene.stats.nifs_missing_or_failed);
    println!("Draw calls:         {} ({} untextured batches)", scene.stats.draw_calls, scene.stats.untextured_batches);
    println!("Geometry:           {} vertices, {} triangles ({:.2} MiB)", scene.stats.total_vertices, scene.stats.total_triangles, geom_bytes as f64 / (1024.0 * 1024.0));
    println!(
        "Textures (max {}):  {} unique / {} decoded ({} RGB565, {} RGBA8) / {} missing",
        max_tex, unique_paths.len(), decoded_ok, decoded_rgb565, decoded_rgba8, missing
    );
    println!(
        "VRAM estimate:      {:.2} MiB total ({:.2} MiB textures + {:.2} MiB geometry, compact={})",
        total_vram_bytes as f64 / (1024.0 * 1024.0),
        tex_vram_bytes as f64 / (1024.0 * 1024.0),
        geom_bytes as f64 / (1024.0 * 1024.0),
        compact_tex
    );
    println!(
        "Default camera:     pos=({:.1}, {:.1}, {:.1}) yaw={:.1} pitch={:.1}",
        scene.default_camera.pos.x,
        scene.default_camera.pos.y,
        scene.default_camera.pos.z,
        scene.default_camera.yaw_deg,
        scene.default_camera.pitch_deg
    );
    println!("Texture decode ms:  {:.1}", t0.elapsed().as_secs_f64() * 1000.0);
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
            eprintln!("error: no .esm master file found in {}", args.data_dir.display());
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
        "Loaded VFS ({} BSAs, {} archived files) & ESM {} ({} base objs, {} interiors, {} worlds) in {:.1} ms",
        vfs.archive_count(),
        vfs.total_archived_files(),
        esm_path.file_name().and_then(|s| s.to_str()).unwrap_or("esm"),
        esm.base_objects.len(),
        esm.interior_cells.len(),
        esm.worlds.len(),
        t_start.elapsed().as_secs_f64() * 1000.0
    );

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
        "Built scene '{}' ({} draw calls, {} tris, {} textures) in {:.1} ms",
        scene.name,
        scene.stats.draw_calls,
        scene.stats.total_triangles,
        scene.stats.unique_textures,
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

    let mut camera = camera_from_scene(&scene, args.cam_override);

    if let Some(shot_path) = args.screenshot {
        match renderer.render_to_ppm(&camera, args.width, args.height, &shot_path) {
            Ok(fstats) => {
                println!(
                    "Saved screenshot {} ({}x{}): {} draw calls, {} tris, {} culled | cam=({:.1},{:.1},{:.1}) yaw={:.1} pitch={:.1}",
                    shot_path.display(),
                    args.width,
                    args.height,
                    fstats.draw_calls,
                    fstats.triangles,
                    fstats.culled_batches,
                    camera.pos.x,
                    camera.pos.y,
                    camera.pos.z,
                    camera.yaw_deg,
                    camera.pitch_deg
                );
                return;
            }
            Err(e) => {
                eprintln!("error rendering screenshot: {e}");
                process::exit(1);
            }
        }
    }

    // Interactive viewer loop
    let mut running = true;
    let mut mouse_captured = false;
    let mut last_time = window.now_seconds();
    let mut fps_timer = 0.0f64;
    let mut fps_frames = 0u32;

    while running {
        let now = window.now_seconds();
        let dt = ((now - last_time) as f32).clamp(0.0001, 0.1);
        last_time = now;

        let mut toggle_scene = false;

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
                    }
                }
                SdlEvent::MouseButtonDown { button: 1 } => {
                    mouse_captured = !mouse_captured;
                    window.set_relative_mouse(mouse_captured);
                }
                SdlEvent::MouseMotion { xrel, yrel, state } => {
                    if mouse_captured || (state & 1) != 0 {
                        camera.yaw_deg += xrel as f32 * 0.18;
                        camera.pitch_deg = (camera.pitch_deg - yrel as f32 * 0.18).clamp(-89.0, 89.0);
                    }
                }
                SdlEvent::ControllerAdded { index } => {
                    window.open_controller(index);
                }
                SdlEvent::ControllerButtonDown { button } => {
                    if button as i32 == CONTROLLER_BUTTON_Y {
                        toggle_scene = true;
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

        if toggle_scene {
            current_cell = if current_cell.eq_ignore_ascii_case("GSDocMitchellHouse") {
                "Goodsprings".to_string()
            } else {
                "GSDocMitchellHouse".to_string()
            };
            let next_target = CellTarget::parse(&current_cell);
            match load_scene(&vfs, &esm, &args.world, &next_target, args.radius) {
                Ok(next_scene) => {
                    scene = next_scene;
                    renderer.upload_scene(&scene, &vfs, args.max_tex, args.compact_tex);
                    camera = camera_from_scene(&scene, None);
                    println!(
                        "Switched to '{}' ({} draw calls, {} tris, {:.2} MiB VRAM)",
                        scene.name,
                        scene.stats.draw_calls,
                        scene.stats.total_triangles,
                        renderer.mem_stats.total_vram_mib()
                    );
                }
                Err(e) => eprintln!("warning: failed to switch to '{current_cell}': {e}"),
            }
        }

        // Controller look
        let rx = window.controller_axis(CONTROLLER_AXIS_RIGHTX);
        let ry = window.controller_axis(CONTROLLER_AXIS_RIGHTY);
        camera.yaw_deg += rx * 130.0 * dt;
        camera.pitch_deg = (camera.pitch_deg - ry * 100.0 * dt).clamp(-89.0, 89.0);

        // Movement (keyboard + controller)
        let mut fwd_in = 0.0f32;
        let mut strafe_in = 0.0f32;
        let mut up_in = 0.0f32;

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
        if window.key_down(SCANCODE_SPACE) || window.key_down(SCANCODE_E) {
            up_in += 1.0;
        }
        if window.key_down(SCANCODE_LCTRL)
            || window.key_down(SCANCODE_RCTRL)
            || window.key_down(SCANCODE_Q)
        {
            up_in -= 1.0;
        }

        fwd_in -= window.controller_axis(CONTROLLER_AXIS_LEFTY);
        strafe_in += window.controller_axis(CONTROLLER_AXIS_LEFTX);
        if window.controller_button(CONTROLLER_BUTTON_RIGHTSHOULDER) {
            up_in += 1.0;
        }
        if window.controller_button(CONTROLLER_BUTTON_LEFTSHOULDER) {
            up_in -= 1.0;
        }

        let base_speed = if scene.is_interior { 240.0 } else { 650.0 };
        let sprint = if window.key_down(SCANCODE_LSHIFT) || window.key_down(SCANCODE_RSHIFT) {
            3.5
        } else {
            1.0
        };
        let speed = base_speed * sprint * dt;
        let move_vec = camera
            .forward()
            .scale(fwd_in)
            .add(camera.right().scale(strafe_in))
            .add(Vec3::Z.scale(up_in));
        camera.pos = camera.pos.add(move_vec.scale(speed));

        let (dw, dh) = window.drawable_size();
        let fstats = renderer.render(&camera, dw, dh);
        window.swap();

        fps_frames += 1;
        fps_timer += dt as f64;
        if fps_timer >= 1.0 {
            let fps = fps_frames as f64 / fps_timer;
            let title = format!(
                "openbryo | {} | {:.1} FPS | {} DC | {} tris | {} tex | {:.1} MiB VRAM",
                scene.name,
                fps,
                fstats.draw_calls,
                fstats.triangles,
                renderer.mem_stats.texture_count,
                renderer.mem_stats.total_vram_mib()
            );
            window.set_title(&title);
            println!("{title}");
            fps_frames = 0;
            fps_timer = 0.0;
        }
    }
}
