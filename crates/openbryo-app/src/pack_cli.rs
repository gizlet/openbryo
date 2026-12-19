//! `openbryo pack` CLI subcommand argument parsing and formatted summary reporting.

use std::path::PathBuf;
use std::process;

use openbryo_pack::packer::{
    run_pack, LodPackMode, MusicPackMode, PackConfig, PackMode, PackPreset, PbrMapsMode,
    RadioPackMode, VideoPackMode, DEFAULT_PACK_CELLS,
};

pub fn run_pack_subcommand(args: &[String]) {
    let cfg = match parse_pack_args(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\nRun `openbryo pack --help` for usage.");
            process::exit(2);
        }
    };

    if let Some(esm_ov) = &cfg.esm_override {
        println!(
            "Packing {} (ESM override: {}) -> {} (preset={}, mode={}, max_tex={}, lod_ratio={:.2}, radius={}{})...",
            cfg.input.display(),
            esm_ov.display(),
            cfg.output.display(),
            cfg.preset.as_str(),
            cfg.mode.as_str(),
            cfg.max_tex,
            cfg.lod_ratio,
            cfg.radius,
            if cfg.dry_run { ", dry-run" } else { "" },
        );
    } else {
        println!(
            "Packing {} -> {} (preset={}, mode={}, max_tex={}, lod_ratio={:.2}, radius={}{})...",
            cfg.input.display(),
            cfg.output.display(),
            cfg.preset.as_str(),
            cfg.mode.as_str(),
            cfg.max_tex,
            cfg.lod_ratio,
            cfg.radius,
            if cfg.dry_run { ", dry-run" } else { "" },
        );
    }

    let report = match run_pack(&cfg) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error packing dataset: {e}");
            process::exit(1);
        }
    };
    if cfg.dry_run {
        return;
    }

    let m = &report.manifest;
    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    let raw_mib = mib(m.raw_input_bytes);
    let packed_mib = mib(m.packed_output_bytes);
    let size_saved_pct = if m.raw_input_bytes > 0 {
        (1.0 - (m.packed_output_bytes as f64 / m.raw_input_bytes as f64)) * 100.0
    } else {
        0.0
    };

    let mut total_dc_before = 0usize;
    let mut total_dc_after = 0usize;
    let mut total_tris_before = 0usize;
    let mut total_tris_after = 0usize;
    let mut total_cells_bytes = 0u64;

    println!();
    println!("=== openbryo pack summary ===");
    println!(
        "Mode / Config:      {} | max_tex={} | format={} | lod_ratio={:.2} | radius={}",
        m.mode, m.max_tex, m.tex_format, m.lod_ratio, m.radius
    );
    if !m.worlds.is_empty() {
        println!(
            "Worldspaces ({}):   {}",
            m.worlds.len(),
            m.worlds.join(", ")
        );
    }
    println!(
        "Storage footprint:  {:.2} MiB raw -> {:.2} MiB packed ({:.1}% reduction)",
        raw_mib, packed_mib, size_saved_pct
    );
    println!(
        "Pack artifacts:     index.obidx={:.2} MiB | textures.obtex={:.2} MiB | statics.obstm={:.2} MiB ({} meshes, {} instances) | meshes.obmsh={:.2} MiB | anims.obanim={:.2} MiB | voices.obvox={:.2} MiB | voices.oblip={:.2} MiB | world_lod.oblod={:.2} MiB ({} tiles)",
        mib(m.index_bytes),
        mib(m.textures_bytes),
        mib(m.statics_bytes),
        m.static_mesh_count,
        m.static_instance_count,
        mib(m.meshes_bytes),
        mib(m.anims_bytes),
        mib(m.voices_bytes),
        mib(m.lips_bytes),
        mib(m.lod_bytes),
        m.lod_tile_count,
    );
    println!();
    println!(
        "{:<28} {:>9} {:>17} {:>25} {:>9}",
        "Cell", "Kind", "Draw Calls", "Triangles", "Size"
    );
    println!("{}", "-".repeat(94));
    let show_all_cells = m.cells.len() <= 80;
    for (idx, c) in m.cells.iter().enumerate() {
        total_dc_before += c.draw_calls_before;
        total_dc_after += c.draw_calls_after;
        total_tris_before += c.triangles_before;
        total_tris_after += c.triangles_after;
        total_cells_bytes += c.byte_len;

        if !show_all_cells && idx >= 15 {
            continue;
        }
        let dc_pct = pct_change(c.draw_calls_before, c.draw_calls_after);
        let tri_pct = pct_change(c.triangles_before, c.triangles_after);
        let kind = if c.is_interior { "interior" } else { "exterior" };
        println!(
            "{:<28} {:>9} {:>5} -> {:<5} ({:+5.1}%) {:>8} -> {:<8} ({:+5.1}%) {:>6.2} MiB",
            truncate_str(&c.edid, 28),
            kind,
            c.draw_calls_before,
            c.draw_calls_after,
            dc_pct,
            c.triangles_before,
            c.triangles_after,
            tri_pct,
            mib(c.byte_len),
        );
    }
    if !show_all_cells {
        println!("... ({} additional cells omitted) ...", m.cells.len() - 15);
    }
    println!("{}", "-".repeat(94));
    println!(
        "{:<28} {:>9} {:>5} -> {:<5} ({:+5.1}%) {:>8} -> {:<8} ({:+5.1}%) {:>6.2} MiB",
        format!("TOTAL ({} cells)", m.cells.len()),
        "",
        total_dc_before,
        total_dc_after,
        pct_change(total_dc_before, total_dc_after),
        total_tris_before,
        total_tris_after,
        pct_change(total_tris_before, total_tris_after),
        mib(total_cells_bytes),
    );
    println!();
    println!(
        "Textures (ETC2):    {} packed ({} RGB8_ETC2, {} RGBA8_ETC2_EAC, {} missing)",
        m.texture_count, report.etc2_rgb8_count, report.etc2_rgba8_count, report.textures_missing
    );
    println!(
        "Texture bytes:      {:.2} MiB raw DDS / {:.2} MiB decoded RGBA -> {:.2} MiB ETC2+mips ({:.1}% vs RGBA)",
        mib(report.raw_dds_bytes),
        mib(report.decoded_rgba_bytes),
        mib(m.textures_bytes),
        if report.decoded_rgba_bytes > 0 {
            (1.0 - (m.textures_bytes as f64 / report.decoded_rgba_bytes as f64)) * 100.0
        } else {
            0.0
        }
    );
    println!(
        "Viewmodel meshes:   {} packed ({:.2} MiB) | KF anims: {} packed ({:.2} MiB) | Voices: {} clips ({:.2} MiB)",
        m.mesh_count,
        mib(m.meshes_bytes),
        m.anim_count,
        mib(m.anims_bytes),
        m.voice_count,
        mib(m.voices_bytes),
    );
    let sfx_desc = if report.sfx_packed {
        format!("{} SFX (sfx.obvox={:.2} MiB)", report.sfx_extracted, mib(report.sfx_bytes))
    } else {
        format!("{} SFX (loose)", report.sfx_extracted)
    };
    println!(
        "Front-End & Audio:  {} LSCR tips | {} title/intro music | {} Mojave Radio tracks | {}",
        m.loading_screen_count,
        m.frontend_music_count,
        m.radio_count,
        sfx_desc
    );
    if !report.failed_cells.is_empty() {
        println!("Failed cells ({}):", report.failed_cells.len());
        for f in &report.failed_cells {
            println!("  - {f}");
        }
    }
    println!(
        "Elapsed time:       {:.2}s (index={:.2}s, cells+LOD={:.2}s, ETC2 textures={:.2}s)",
        report.elapsed_secs, report.esm_index_secs, report.cells_secs, report.textures_secs
    );
}

fn parse_pack_args(args: &[String]) -> Result<PackConfig, String> {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut world = String::new();
    let mut worlds: Vec<String> = Vec::new();
    let mut all_worlds = false;
    let mut cells: Vec<String> = DEFAULT_PACK_CELLS.iter().map(|s| s.to_string()).collect();
    let mut extra_cells: Vec<String> = Vec::new();
    let mut radius = 1i32;
    let mut max_tex = 512u32;
    let mut max_pbr_tex: Option<u32> = None;
    let mut lod_ratio = 0.65f32;
    let mut mode = PackMode::Hybrid;
    let mut include_bsa = false;
    let mut include_music = MusicPackMode::None;
    let mut include_lod = LodPackMode::Standard;
    let mut intro_video: Option<PathBuf> = None;
    let mut include_videos: Option<VideoPackMode> = None;
    let mut voice_budget_mb: Option<u32> = None;
    let mut radio_mode = RadioPackMode::Compact;
    let mut pbr_maps = PbrMapsMode::Glow;
    let mut esm_override: Option<PathBuf> = None;
    let mut plugins: Vec<PathBuf> = Vec::new();
    let mut preset = PackPreset::Goodsprings;
    let mut custom_cells = false;
    let mut per_tile = false;
    let mut populated_only: Option<bool> = None;
    let mut bounds: Option<(i32, i32, i32, i32)> = None;
    let mut dry_run = false;
    let mut max_lod_blocks: Option<usize> = None;
    let mut continue_on_cell_error = false;
    let mut pack_sfx: Option<bool> = None;
    let mut max_archive_mb: Option<u32> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_pack_usage();
                process::exit(0);
            }
            "--input" => {
                i += 1;
                let v = args.get(i).ok_or("--input requires a raw Data/ directory")?;
                input = Some(PathBuf::from(v));
            }
            "--output" => {
                i += 1;
                let v = args.get(i).ok_or("--output requires an output directory")?;
                output = Some(PathBuf::from(v));
            }
            "--world" => {
                i += 1;
                world = args.get(i).ok_or("--world requires a worldspace EDID")?.clone();
            }
            "--worlds" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--worlds requires a comma-separated list of worldspace EDIDs")?;
                let parsed: Vec<String> = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
                if parsed.is_empty() {
                    return Err("--worlds list cannot be empty".into());
                }
                worlds = parsed;
            }
            "--all-worlds" => all_worlds = true,
            "--cells" => {
                i += 1;
                let v = args.get(i).ok_or("--cells requires a comma-separated cell list")?;
                cells = split_cell_specs(v);
                if cells.is_empty() {
                    return Err("--cells list cannot be empty".into());
                }
                custom_cells = true;
            }
            "--extra-cells" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--extra-cells requires a comma-separated cell list")?;
                extra_cells.extend(split_cell_specs(v));
            }
            "--preset" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--preset requires goodsprings|mojave-route|mojave-all|all-worlds")?;
                preset = PackPreset::parse(v).ok_or_else(|| {
                    format!(
                        "invalid --preset '{v}' (expected goodsprings, mojave-route, mojave-all, or all-worlds)"
                    )
                })?;
            }
            "--per-tile" => per_tile = true,
            "--populated-only" => populated_only = Some(true),
            "--include-empty" => populated_only = Some(false),
            "--bounds" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--bounds requires min_x,max_x,min_y,max_y")?;
                let parts: Vec<&str> = v.split(',').map(str::trim).collect();
                if parts.len() != 4 {
                    return Err(format!(
                        "invalid --bounds '{v}' (expected min_x,max_x,min_y,max_y)"
                    ));
                }
                let x0: i32 = parts[0].parse().map_err(|_| format!("invalid --bounds min_x: {}", parts[0]))?;
                let x1: i32 = parts[1].parse().map_err(|_| format!("invalid --bounds max_x: {}", parts[1]))?;
                let y0: i32 = parts[2].parse().map_err(|_| format!("invalid --bounds min_y: {}", parts[2]))?;
                let y1: i32 = parts[3].parse().map_err(|_| format!("invalid --bounds max_y: {}", parts[3]))?;
                if x0 > x1 || y0 > y1 {
                    return Err(format!(
                        "invalid --bounds '{v}' (expected min_x <= max_x and min_y <= max_y)"
                    ));
                }
                bounds = Some((x0, x1, y0, y1));
            }
            "--dry-run" => dry_run = true,
            "--radius" => {
                i += 1;
                let v = args.get(i).ok_or("--radius requires an integer")?;
                radius = v.parse().map_err(|_| format!("invalid --radius: {v}"))?;
            }
            "--max-tex" => {
                i += 1;
                let v = args.get(i).ok_or("--max-tex requires an integer")?;
                max_tex = v.parse().map_err(|_| format!("invalid --max-tex: {v}"))?;
            }
            "--max-pbr-tex" => {
                i += 1;
                let v = args.get(i).ok_or("--max-pbr-tex requires an integer")?;
                let dim: u32 = v
                    .parse()
                    .map_err(|_| format!("invalid --max-pbr-tex: {v}"))?;
                if dim == 0 {
                    return Err("--max-pbr-tex must be > 0".into());
                }
                max_pbr_tex = Some(dim);
            }
            "--lod-ratio" => {
                i += 1;
                let v = args.get(i).ok_or("--lod-ratio requires a float in 0.15..1.0")?;
                lod_ratio = v
                    .parse::<f32>()
                    .map_err(|_| format!("invalid --lod-ratio: {v}"))?
                    .clamp(0.15, 1.0);
            }
            "--mode" => {
                i += 1;
                let v = args.get(i).ok_or("--mode requires hybrid|standalone")?;
                mode = match v.to_ascii_lowercase().as_str() {
                    "hybrid" => PackMode::Hybrid,
                    "standalone" => PackMode::Standalone,
                    _ => return Err(format!("invalid --mode '{v}' (expected hybrid or standalone)")),
                };
            }
            "--include-bsa" => include_bsa = true,
            "--include-music" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--include-music requires none|compact|curated|all")?;
                include_music = MusicPackMode::parse(v).ok_or_else(|| {
                    format!(
                        "invalid --include-music '{v}' (expected none, compact/curated, or all)"
                    )
                })?;
            }
            "--include-lod" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--include-lod requires none|standard|high")?;
                include_lod = LodPackMode::parse(v).ok_or_else(|| {
                    format!("invalid --include-lod '{v}' (expected none, standard/compact, or high)")
                })?;
            }
            "--max-lod-blocks" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--max-lod-blocks requires a non-negative integer")?;
                max_lod_blocks = Some(
                    v.parse::<usize>()
                        .map_err(|_| format!("invalid --max-lod-blocks: {v}"))?,
                );
            }
            "--continue-on-cell-error" => continue_on_cell_error = true,
            "--pack-sfx" => pack_sfx = Some(true),
            "--loose-sfx" => pack_sfx = Some(false),
            "--max-archive-mb" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--max-archive-mb requires an integer MiB")?;
                max_archive_mb = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("invalid --max-archive-mb: {v}"))?,
                );
            }
            "--intro-video" => {
                i += 1;
                let v = args.get(i).ok_or("--intro-video requires a video file path")?;
                intro_video = Some(PathBuf::from(v));
            }
            "--include-videos" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--include-videos requires none|intro|all")?;
                include_videos = Some(VideoPackMode::parse(v).ok_or_else(|| {
                    format!("invalid --include-videos '{v}' (expected none, intro, or all)")
                })?);
            }
            "--voice-budget-mb" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--voice-budget-mb requires an integer MiB (0 = unlimited up to 1.5 GiB)")?;
                voice_budget_mb = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("invalid --voice-budget-mb: {v}"))?,
                );
            }
            "--radio-mode" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--radio-mode requires compact|all")?;
                radio_mode = RadioPackMode::parse(v).ok_or_else(|| {
                    format!("invalid --radio-mode '{v}' (expected compact or all)")
                })?;
            }
            "--pbr-maps" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--pbr-maps requires none|glow|all")?;
                pbr_maps = PbrMapsMode::parse(v).ok_or_else(|| {
                    format!("invalid --pbr-maps '{v}' (expected none, glow, or all)")
                })?;
            }
            "--esm" => {
                i += 1;
                let v = args.get(i).ok_or("--esm requires a master .esm file path")?;
                esm_override = Some(PathBuf::from(v));
            }
            "--plugin" => {
                i += 1;
                let v = args.get(i).ok_or("--plugin requires a .esp/.esm plugin path")?;
                plugins.push(PathBuf::from(v));
            }
            other => return Err(format!("unknown pack argument: {other}")),
        }
        i += 1;
    }

    let input = input.ok_or("missing required --input <RAW_DATA_DIR>")?;
    let output = if dry_run {
        output.unwrap_or_else(|| PathBuf::from("."))
    } else {
        output.ok_or("missing required --output <PACKED_DATA_DIR>")?
    };
    Ok(PackConfig {
        input,
        output,
        world,
        worlds,
        all_worlds,
        cells,
        extra_cells,
        radius,
        max_tex,
        lod_ratio,
        mode,
        include_bsa,
        include_music,
        include_lod,
        intro_video,
        include_videos,
        voice_budget_mb,
        radio_mode,
        esm_override,
        plugins,
        preset,
        custom_cells,
        per_tile,
        populated_only,
        bounds,
        dry_run,
        max_lod_blocks,
        continue_on_cell_error,
        pack_sfx,
        max_archive_mb,
        pbr_maps,
        max_pbr_tex,
    })
}

/// Split comma-separated cell specs while preserving `x,y` grid pairs (e.g. `Goodsprings,-16,-5`
/// or `Goodsprings,-16:-5` -> `["Goodsprings", "-16,-5"]`).
fn split_cell_specs(raw: &str) -> Vec<String> {
    let tokens: Vec<&str> = raw.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        if i + 1 < tokens.len()
            && tokens[i].parse::<i32>().is_ok()
            && tokens[i + 1].parse::<i32>().is_ok()
        {
            out.push(format!("{},{}", tokens[i], tokens[i + 1]));
            i += 2;
        } else {
            out.push(tokens[i].replace(':', ","));
            i += 1;
        }
    }
    out
}

fn pct_change(before: usize, after: usize) -> f64 {
    if before == 0 {
        0.0
    } else {
        (after as f64 - before as f64) * 100.0 / before as f64
    }
}

fn truncate_str(s: &str, max_len: usize) -> String {
    if s.chars().count() <= max_len {
        s.to_string()
    } else {
        let keep = max_len.saturating_sub(3);
        let head: String = s.chars().take(keep).collect();
        format!("{head}...")
    }
}

fn print_pack_usage() {
    println!(
        "openbryo pack - Offline handheld asset optimizer & binary baking pipeline\n\
         \n\
         USAGE:\n\
           openbryo pack --input <RAW_DATA_DIR> --output <PACKED_DATA_DIR> [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --input <DIR>          Raw Bethesda game Data/ directory (required)\n\
           --output <DIR>         Target packed handheld Data/ directory (required)\n\
           --world <EDID>         Worldspace EDID for exterior cells (default: primary ESM worldspace)\n\
           --worlds <LIST>        Comma-separated worldspace EDIDs to bake with shared statics/textures/LOD\n\
           --all-worlds           Auto-discover and bake all playable non-test worldspaces\n\
           --preset <PRESET>      Pack preset: goodsprings (default), mojave-route, mojave-all, all-worlds\n\
           --per-tile             Bake exterior cells as individual 1x1 streaming tiles\n\
           --populated-only       Skip exterior tiles with zero REFR/ACHR/ACRE (default for mojave-all/all-worlds)\n\
           --include-empty        Include empty exterior border tiles (default for goodsprings/mojave-route)\n\
           --bounds <x0,x1,y0,y1> Clip primary-world exterior 1x1 tiles to inclusive grid bounds\n\
           --dry-run              Print resolved preset plan (interiors, worlds, tiles, hubs) without writing\n\
           --cells <LIST>         Comma-separated cell list (overrides preset)\n\
           --extra-cells <LIST>   Comma-separated extra cells/interiors appended to the preset plan\n\
           --radius <N>           Exterior cell grid radius (default: 1)\n\
           --max-tex <DIM>        Max texture dimension before ETC2 encode (default: 512)\n\
           --max-pbr-tex <DIM>    Max dimension for world aux PBR maps (_n/_g/_m, default: 512; hero assets use --max-tex)\n\
           --lod-ratio <0.15..1>  Exterior static LOD triangle target ratio (default: 0.65)\n\
           --mode <MODE>          hybrid (default, links ESM+Sound.bsa) or standalone (no BSAs/ESM)\n\
           --include-bsa          In hybrid mode, also link remaining .bsa files for full fallback\n\
           --include-music <MODE> Bundle Data/Music/: none (default), compact/curated (~5 MiB), or all\n\
           --include-lod <MODE>   Bake exterior world LOD into world_lod.oblod: none, standard (default, ~4-10 MiB), or high\n\
           --max-lod-blocks <N>   Override per-world level4 LOD block tile cap\n\
           --pack-sfx             Pack standalone SFX into .openbryo/sfx.obvox (default for mojave-all/all-worlds)\n\
           --loose-sfx            Extract standalone SFX as loose WAV files (default for goodsprings/mojave-route)\n\
           --max-archive-mb <N>   Optional max MiB per voices*.obvox/.oblip shard before rotating\n\
           --continue-on-cell-error  Log & skip failing cells instead of aborting\n\
           --intro-video <FILE>   Optional intro video (e.g. FNVIntro.bik) to transcode into intro.obvid\n\
           --include-videos <M>   Transcode Data/Video/: none, intro (default if present), or all\n\
           --voice-budget-mb <N>  Voice pack budget in MiB (0 = unlimited up to 1.5 GiB guard)\n\
           --radio-mode <MODE>    Radio tracks: compact (default, 3 tracks) or all (_mono.mp3)\n\
           --pbr-maps <MODE>      Auxiliary PBR maps: none, glow (default), or all (+ normal/env masks)\n\
           --esm <FILE.esm>       Override master ESM path while reading BSAs/Sound/Music from --input\n\
           --plugin <FILE.esp>    Apply a Bethesda .esp/.esm plugin override in load order (repeatable)"
    );
}

pub fn run_split_assets_subcommand(args: &[String]) {
    let mut cfg = openbryo_pack::gzla::SplitAssetsConfig::default();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: openbryo split-assets --input <PACKED_DATA_DIR> --output-dir <OUT_DIR> [OPTIONS]\n\
                     \n\
                     Split a packed openbryo Data/ directory into Gizlet OS Schema 4 companion .gzla archives\n\
                     plus assets-manifest.json (max {} parts, max 2 GiB each, default {} MiB).\n\
                     \n\
                     OPTIONS:\n\
                       --input <DIR>          Packed openbryo Data/ directory (required)\n\
                       --output-dir <DIR>     Output directory for .gzla parts & assets-manifest.json (required)\n\
                       --max-part-mb <N>      Maximum MiB per .gzla archive (default: {})\n\
                       --prefix <NAME>        Filename prefix (<prefix>-<part>.gzla; default: <app-id>-assets)\n\
                       --app-id <ID>          Gizlet reverse-DNS app id for asset.json (default: {})\n\
                       --mount-root <PATH>    Mount root inside app dir (default: Data)",
                    openbryo_pack::gzla::GZLA_MAX_ASSETS,
                    openbryo_pack::gzla::GZLA_DEFAULT_MAX_PART_MB,
                    openbryo_pack::gzla::GZLA_DEFAULT_MAX_PART_MB,
                    openbryo_pack::gzla::GZLA_DEFAULT_APP_ID,
                );
                return;
            }
            "--input" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("error: --input requires a directory path");
                    process::exit(2);
                };
                cfg.input_dir = PathBuf::from(v);
            }
            "--output-dir" | "--output" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("error: --output-dir requires a directory path");
                    process::exit(2);
                };
                cfg.output_dir = PathBuf::from(v);
            }
            "--max-part-mb" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("error: --max-part-mb requires an integer");
                    process::exit(2);
                };
                match v.parse::<u64>() {
                    Ok(n) if n >= 1 => cfg.max_part_mb = n,
                    _ => {
                        eprintln!("error: invalid --max-part-mb '{v}' (expected integer >= 1)");
                        process::exit(2);
                    }
                }
            }
            "--prefix" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("error: --prefix requires a name");
                    process::exit(2);
                };
                cfg.prefix = Some(v.clone());
            }
            "--app-id" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("error: --app-id requires a reverse-DNS identifier");
                    process::exit(2);
                };
                cfg.app_id = v.clone();
            }
            "--mount-root" => {
                i += 1;
                let Some(v) = args.get(i) else {
                    eprintln!("error: --mount-root requires a relative path");
                    process::exit(2);
                };
                cfg.mount_root = v.clone();
            }
            other => {
                eprintln!("error: unknown split-assets option '{other}'");
                process::exit(2);
            }
        }
        i += 1;
    }

    if cfg.input_dir.as_os_str().is_empty() || cfg.output_dir.as_os_str().is_empty() {
        eprintln!("error: --input and --output-dir are required\nRun `openbryo split-assets --help` for usage.");
        process::exit(2);
    }

    let report = match openbryo_pack::gzla::split_packed_assets(&cfg) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error splitting assets: {e}");
            process::exit(1);
        }
    };

    println!("=== openbryo split-assets summary ===");
    println!(
        "Input:  {} ({} files, {:.2} MiB)",
        cfg.input_dir.display(),
        report.total_input_files,
        report.total_input_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "Output: {} ({} .gzla parts, {:.2} MiB total, budget={} MiB/part)",
        cfg.output_dir.display(),
        report.parts.len(),
        report.total_output_bytes as f64 / (1024.0 * 1024.0),
        cfg.max_part_mb
    );
    for p in &report.parts {
        println!(
            "  {:<38} mount={:<16} files={:<5} size={:>7.2} MiB  sha256={}",
            p.file_name,
            p.mount,
            p.data_file_count,
            p.size as f64 / (1024.0 * 1024.0),
            p.sha256
        );
    }
    println!("Manifest: {}", report.manifest_path.display());
}
