//! End-to-end offline handheld asset baking pipeline (`openbryo pack`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::{discover_plugins_txt, EsmIndex};
use openbryo_formats::kf::{parse_kf, KfClip};
use openbryo_formats::math::Aabb;
use openbryo_formats::nif::{parse_nif_with_skeleton, NifAlphaMode, NifLoadOptions};
use openbryo_formats::{normalize_vfs_path, FormatError, Result};
use openbryo_world::actors::{resolve_actor_kf_candidates, ActorAnimKind};
use openbryo_world::scene::{load_scene_cached, CellTarget, NifCache, Scene};
use openbryo_world::{AlphaMode, MeshBatch, Vertex};

use crate::etc2::{encode_etc2_mipchain, EncodedEtc2Texture, Etc2Format};
use crate::manifest::{PackManifest, PackedCellEntry};
use crate::obanim::write_anim_pack;
use crate::obcell::write_scene_file;
use crate::obidx::write_esm_index_file;
use crate::obmsh::{write_mesh_pack, PackedMesh};
use crate::obtex::write_texture_pack;
use crate::obvid::try_transcode_intro_video;
use crate::obvox::{make_voice_pack_key, write_voice_pack, VoiceFormat};
use crate::optimize::{optimize_scene, OptimizeConfig};
use crate::{PACK_DIR_NAME, PACK_SCHEMA_VERSION};

pub const DEFAULT_PACK_CELLS: &[&str] = &[
    "GSDocMitchellHouse",
    "GSProspectorSaloonInterior",
    "GSGeneralStore",
    "GSGasStation",
    "GSSchoolHouse",
    "GSShackVictorInt",
    "Goodsprings",
    "GoodspringsSource",
];

/// Original Fallout: New Vegas front-end, Main Title, Intro Slide, and Loading Screen textures
/// packed into `textures.obtex` so standalone handheld builds display authentic FNV artwork.
pub const FRONTEND_BACKDROP_TEXTURES: &[&str] = &[
    "textures\\interface\\main\\main_background.dds",
    "textures\\interface\\loading\\loading_desktop01.dds",
    "textures\\interface\\loading\\loading_desktop02.dds",
    "textures\\interface\\loading\\loading_desktop03.dds",
    "textures\\interface\\loading\\loading_desktop04.dds",
    "textures\\interface\\loading\\loading_desktop05.dds",
    "textures\\interface\\loading\\loading_desktop06.dds",
    "textures\\clutter\\endslidestart\\endscrn_gs01.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_goodsprings.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_strip.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_ncr.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_legion.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_wasteland.dds",
    "textures\\interface\\icons\\message icons\\glow_message_vaultboy_powder_gang.dds",
];

fn is_fullscreen_backdrop_tex(norm_path: &str) -> bool {
    norm_path.starts_with("textures\\interface\\main\\main_background")
        || norm_path.starts_with("textures\\interface\\loading\\loading_")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackMode {
    /// Writes `.openbryo/` + hardlinks/copies minimal fallback runtime files (`FalloutNV.esm`,
    /// `Fallout - Sound.bsa`, ambient music, plus optional other BSAs if `include_bsa`).
    Hybrid,
    /// Writes ONLY `.openbryo/` + extracted referenced `.wav` SFX + ambient `.mp3` music (zero
    /// `.bsa` and zero `.esm` files!) for minimum handheld storage footprint.
    Standalone,
}

impl PackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Standalone => "standalone",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackConfig {
    pub input: PathBuf,
    pub output: PathBuf,
    pub world: String,
    pub cells: Vec<String>,
    pub radius: i32,
    pub max_tex: u32,
    pub lod_ratio: f32,
    pub mode: PackMode,
    pub include_bsa: bool,
    /// Optional explicit intro video path (defaults to `<input>/Video/FNVIntro.bik` when present).
    pub intro_video: Option<PathBuf>,
    /// Optional master `.esm` path overriding `<input>/FalloutNV.esm` while still loading all BSAs,
    /// Music, Sound, and Textures from `<input>` (e.g. a localized UTF-8 Simplified Chinese ESM).
    pub esm_override: Option<PathBuf>,
    /// Optional ordered `.esp` plugin overlay files applied on top of `FalloutNV.esm` before baking.
    pub plugins: Vec<PathBuf>,
}

impl PackConfig {
    pub fn with_defaults(input: PathBuf, output: PathBuf) -> Self {
        Self {
            input,
            output,
            world: "WastelandNV".to_string(),
            cells: DEFAULT_PACK_CELLS.iter().map(|s| s.to_string()).collect(),
            radius: 1,
            max_tex: 512,
            lod_ratio: 0.65,
            mode: PackMode::Hybrid,
            include_bsa: false,
            intro_video: None,
            esm_override: None,
            plugins: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PackReport {
    pub manifest: PackManifest,
    pub raw_dds_bytes: u64,
    pub decoded_rgba_bytes: u64,
    pub etc2_rgb8_count: usize,
    pub etc2_rgba8_count: usize,
    pub textures_missing: usize,
    pub sfx_extracted: usize,
    pub elapsed_secs: f64,
    pub esm_index_secs: f64,
    pub cells_secs: f64,
    pub textures_secs: f64,
}

/// Run the full `openbryo pack` offline optimization pipeline.
pub fn run_pack(cfg: &PackConfig) -> Result<PackReport> {
    let t_total = Instant::now();

    let vfs = Vfs::open(&cfg.input)?;
    let esm_path = if let Some(ov) = cfg.esm_override.as_ref() {
        let resolved = if ov.is_file() {
            ov.clone()
        } else {
            let rel = cfg.input.join(ov);
            if rel.is_file() {
                rel
            } else {
                ov.clone()
            }
        };
        if !resolved.is_file() {
            return Err(FormatError::NotFound(format!(
                "--esm override file not found: {}",
                resolved.display()
            )));
        }
        resolved
    } else {
        vfs.find_plugin("FalloutNV.esm")
            .or_else(|| {
                fs::read_dir(&cfg.input)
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
                FormatError::NotFound(format!(
                    "no .esm master file found in {}",
                    cfg.input.display()
                ))
            })?
    };
    let plugin_name = esm_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("FalloutNV.esm")
        .to_string();

    let raw_input_bytes = dir_size_bytes(&cfg.input);

    let pack_dir = cfg.output.join(PACK_DIR_NAME);
    let cells_dir = pack_dir.join("cells");
    fs::create_dir_all(&cells_dir)?;

    // 1. Index ESM + apply auto-discovered `plugins.txt` and explicit `--plugin` `.esp` overlays
    //    BEFORE serializing `index.obidx` and baking `.obcell` scenes so standalone handheld builds
    //    bake translations/mods with ZERO runtime `.esp` files needed!
    let t_idx = Instant::now();
    let mut esm = EsmIndex::open_at_path(&esm_path)?;
    let mut ordered_plugins = discover_plugins_txt(&cfg.input);
    let mut seen_plugins: HashSet<String> = ordered_plugins
        .iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(|s| s.to_ascii_lowercase()))
        .collect();
    for p in &cfg.plugins {
        let resolved = if p.is_file() {
            p.clone()
        } else {
            let rel = cfg.input.join(p);
            if rel.is_file() { rel } else { p.clone() }
        };
        let key = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if key.is_empty() || seen_plugins.insert(key) {
            ordered_plugins.push(resolved);
        }
    }
    for plugin_path in &ordered_plugins {
        let rep = esm.apply_plugin(plugin_path)?;
        println!(
            "Applied plugin [0x{:02X}]: {} ({} records, {} DIAL, {} INFO, {} cells, {} deleted)",
            rep.plugin_slot,
            rep.plugin_name,
            rep.records_applied,
            rep.dialogue_topics_applied,
            rep.dialogue_infos_applied,
            rep.cells_updated,
            rep.records_deleted
        );
    }
    let _ = esm.dialogue(); // populate full DIAL/INFO database before writing
    let index_bytes = write_esm_index_file(&esm, pack_dir.join("index.obidx"))? as u64;
    let esm_index_secs = t_idx.elapsed().as_secs_f64();

    // 2. Build, aggressively re-batch, QEM-LOD simplify, and write every requested cell `.obcell`.
    let t_cells = Instant::now();
    let mut packed_cells = Vec::with_capacity(cfg.cells.len());
    let mut needed_textures: HashSet<String> = HashSet::new();
    let mut needed_sfx: HashSet<String> = HashSet::new();
    let mut needed_weapon_ids: HashSet<u32> = HashSet::new();
    let mut needed_kf_paths: HashSet<String> = HashSet::new();
    let mut packed_speakers: HashSet<(u32, bool)> = HashSet::new();
    let mut seen_cell_keys: HashSet<String> = HashSet::new();

    for spec in &cfg.cells {
        let target = CellTarget::parse(spec);
        let (cell_key, edid, is_interior, grid) = resolve_cell_identity(&esm, &cfg.world, &target)?;
        if !seen_cell_keys.insert(cell_key.clone()) {
            continue;
        }

        // Fresh NifCache per cell guarantees order-independent packing with zero mid-cell LRU eviction.
        let mut nif_cache = NifCache::new();
        let mut scene = load_scene_cached(&vfs, &esm, &cfg.world, &target, cfg.radius, &mut nif_cache)?;
        let opt = optimize_scene(
            &mut scene,
            OptimizeConfig {
                lod_ratio: cfg.lod_ratio,
            },
        );

        collect_scene_assets(
            &scene,
            &esm,
            &vfs,
            &mut needed_textures,
            &mut needed_sfx,
            &mut needed_weapon_ids,
            &mut needed_kf_paths,
            &mut packed_speakers,
        );

        let cell_file = cells_dir.join(format!("{cell_key}.obcell"));
        let byte_len = write_scene_file(&scene, &cell_file)? as u64;

        packed_cells.push(PackedCellEntry {
            key: cell_key,
            edid,
            display_name: scene.display_name,
            is_interior,
            world_edid: if is_interior {
                String::new()
            } else {
                cfg.world.clone()
            },
            grid,
            radius: if is_interior { 0 } else { cfg.radius },
            draw_calls_before: opt.draw_calls_before,
            draw_calls_after: opt.draw_calls_after,
            triangles_before: opt.triangles_before,
            triangles_after: opt.triangles_after,
            byte_len,
        });
    }
    let cells_secs = t_cells.elapsed().as_secs_f64();

    // 3. Collect and bake starter + scene weapon viewmodel meshes into `meshes.obmsh`.
    for starter_edid in [
        "WeapNV9mmPistol",
        "Weap10mmPistol",
        "WeapNVVarmintRifle",
        "WeapNVDynamite",
        "WeapNVCowboyRepeater",
        "WeapNVSingleShotgun",
    ] {
        if let Some(w) = esm.find_weapon_by_edid(starter_edid) {
            needed_weapon_ids.insert(w.form_id);
        }
    }
    // Ensure key Chapter 1 speakers (including Ringo, Joe Cobb, Trudy, Sunny, Easy Pete, Chet, Doc Mitchell)
    // are always included in `voices.obvox`.
    for npc_edid in [
        "DocMitchell",
        "GSSunnySmiles",
        "GSTrudy",
        "GSEasyPete",
        "GSChet",
        "GSRingo",
        "GSJoeCobb",
    ] {
        if let Some(npc) = esm.find_npc_by_edid(npc_edid) {
            packed_speakers.insert((npc.form_id, false));
        }
    }
    let mut packed_meshes: Vec<PackedMesh> = Vec::new();
    let mut seen_mesh_paths: HashSet<String> = HashSet::new();
    for wid in &needed_weapon_ids {
        let Some(weap) = esm.weapons.get(wid) else {
            continue;
        };
        if let Some(sid) = weap.fire_sound_id {
            if let Some(soun) = esm.sounds.get(&sid) {
                add_sound_path(&vfs, &soun.filename, &mut needed_sfx);
            }
        }
        if let Some(sid) = weap.dry_fire_sound_id {
            if let Some(soun) = esm.sounds.get(&sid) {
                add_sound_path(&vfs, &soun.filename, &mut needed_sfx);
            }
        }
        if let Some(sid) = weap.equip_sound_id {
            if let Some(soun) = esm.sounds.get(&sid) {
                add_sound_path(&vfs, &soun.filename, &mut needed_sfx);
            }
        }
        let Some(model_path) = weap.model.as_deref() else {
            continue;
        };
        let norm = normalize_vfs_path(model_path);
        if !seen_mesh_paths.insert(norm.clone()) {
            continue;
        }
        if let Some(pm) = bake_viewmodel_mesh(&vfs, &norm, &mut needed_textures) {
            packed_meshes.push(pm);
        }
    }
    let mesh_count = packed_meshes.len();
    let meshes_bytes = write_mesh_pack(pack_dir.join("meshes.obmsh"), packed_meshes)? as u64;

    // 3b. Bake referenced `.kf` skeletal animation clips into `anims.obanim`.
    for baseline in [
        "meshes\\characters\\_male\\locomotion\\mtidle.kf",
        "meshes\\characters\\_male\\locomotion\\male\\mtforward.kf",
        "meshes\\characters\\_male\\locomotion\\female\\mtforward.kf",
        "meshes\\characters\\_male\\h2hattackleft_a.kf",
        "meshes\\characters\\_male\\1hpattackright.kf",
        "meshes\\characters\\_male\\2haattackright.kf",
        "meshes\\characters\\_male\\2hrattackright.kf",
        "meshes\\characters\\_male\\1hpaim.kf",
        "meshes\\characters\\_male\\idleanims\\mt_hittorso.kf",
        "meshes\\characters\\_male\\idleanims\\mt_hithead.kf",
        "meshes\\characters\\_male\\idleanims\\mt_knockdownfaceup.kf",
        "meshes\\characters\\_male\\idleanims\\mt_knockdownfacedown.kf",
        "meshes\\characters\\_male\\2hadeath.kf",
        "meshes\\characters\\_male\\idleanims\\deathpose1.kf",
        "meshes\\creatures\\nvgecko\\mtidle.kf",
        "meshes\\creatures\\nvgecko\\locomotion\\mtforward.kf",
        "meshes\\creatures\\nvgecko\\h2hattackleft.kf",
        "meshes\\creatures\\nvgecko\\h2hattackright.kf",
        "meshes\\creatures\\nvgecko\\idleanims\\hitreaction_torso.kf",
        "meshes\\creatures\\nvsecuritron\\mtidle.kf",
        "meshes\\creatures\\nvsecuritron\\locomotion\\mtforward.kf",
        "meshes\\creatures\\nvsecuritron\\mtforward.kf",
        "meshes\\creatures\\dog\\mtidle.kf",
        "meshes\\creatures\\dog\\locomotion\\mtforward.kf",
        "meshes\\characters\\_male\\idleanims\\chair_idle.kf",
        "meshes\\characters\\_male\\idleanims\\1stp_chairdynamicidle.kf",
    ] {
        let norm = normalize_vfs_path(baseline);
        if vfs.exists(&norm) {
            needed_kf_paths.insert(norm);
        }
    }
    let mut kf_sorted: Vec<String> = needed_kf_paths.into_iter().collect();
    kf_sorted.sort_unstable();
    let mut packed_anims: Vec<(String, KfClip)> = Vec::new();
    for kf_path in kf_sorted {
        if let Ok(raw) = vfs.read(&kf_path) {
            if let Ok(clip) = parse_kf(&raw) {
                if !clip.tracks.is_empty() {
                    packed_anims.push((kf_path, clip));
                }
            }
        }
    }
    let anim_count = packed_anims.len();
    let anims_bytes = write_anim_pack(pack_dir.join("anims.obanim"), &packed_anims)? as u64;

    // 3c. Selectively pack matched Chapter 1 NPC voice-acting clips into `voices.obvox`.
    let (voice_count, voices_bytes) =
        pack_scene_voices(&vfs, &esm, &packed_speakers, &pack_dir.join("voices.obvox"))?;

    // 3d. Add front-end Main Title, Intro Cinematic, and Loading Screen artwork textures.
    for &ui_tex in FRONTEND_BACKDROP_TEXTURES {
        let norm = normalize_vfs_path(ui_tex);
        if vfs.exists(&norm) {
            needed_textures.insert(norm);
        }
    }

    // 4. Parallel-decode DDS & encode full mip-chained ETC2 RGB8 / RGBA8 EAC textures.
    let t_tex = Instant::now();
    let mut tex_paths: Vec<String> = needed_textures.into_iter().collect();
    tex_paths.sort_unstable();

    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 12))
        .unwrap_or(4)
        .min(tex_paths.len().max(1));

    struct TexJobOut {
        path: String,
        raw_dds_len: u64,
        decoded_rgba_len: u64,
        encoded: Option<EncodedEtc2Texture>,
    }

    let process_one = |p: &str| -> TexJobOut {
        let Ok(raw) = vfs.read(p) else {
            return TexJobOut {
                path: p.to_string(),
                raw_dds_len: 0,
                decoded_rgba_len: 0,
                encoded: None,
            };
        };
        let raw_len = raw.len() as u64;
        let is_backdrop = is_fullscreen_backdrop_tex(p);
        let eff_max_tex = if is_backdrop {
            cfg.max_tex.max(1024)
        } else {
            cfg.max_tex
        };
        let Ok(img) = decode_dds(&raw, eff_max_tex) else {
            return TexJobOut {
                path: p.to_string(),
                raw_dds_len: raw_len,
                decoded_rgba_len: 0,
                encoded: None,
            };
        };
        let rgba_len = (img.width as u64) * (img.height as u64) * 4;
        // Fullscreen UI backdrops are composited opaque with our own vignette scrim, so RGB8_ETC2
        // keeps them razor-sharp at 1024x512 for half the size (~349 KiB each).
        let encode_alpha = if is_backdrop { false } else { img.has_alpha };
        let enc = encode_etc2_mipchain(&img.rgba, img.width, img.height, encode_alpha);
        TexJobOut {
            path: p.to_string(),
            raw_dds_len: raw_len,
            decoded_rgba_len: rgba_len,
            encoded: Some(enc),
        }
    };

    let tex_results: Vec<TexJobOut> = if workers <= 1 || tex_paths.len() < 4 {
        tex_paths.iter().map(|p| process_one(p)).collect()
    } else {
        let chunk_size = tex_paths.len().div_ceil(workers);
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for chunk in tex_paths.chunks(chunk_size) {
                handles.push(s.spawn(move || {
                    chunk.iter().map(|p| process_one(p)).collect::<Vec<_>>()
                }));
            }
            let mut merged = Vec::with_capacity(tex_paths.len());
            for h in handles {
                if let Ok(part) = h.join() {
                    merged.extend(part);
                }
            }
            merged
        })
    };

    let mut raw_dds_bytes = 0u64;
    let mut decoded_rgba_bytes = 0u64;
    let mut etc2_rgb8_count = 0usize;
    let mut etc2_rgba8_count = 0usize;
    let mut textures_missing = 0usize;
    let mut encoded_entries: Vec<(String, EncodedEtc2Texture)> =
        Vec::with_capacity(tex_results.len());

    for r in tex_results {
        raw_dds_bytes += r.raw_dds_len;
        decoded_rgba_bytes += r.decoded_rgba_len;
        match r.encoded {
            Some(enc) => {
                match enc.format {
                    Etc2Format::Rgb8 => etc2_rgb8_count += 1,
                    Etc2Format::Rgba8Eac => etc2_rgba8_count += 1,
                }
                encoded_entries.push((r.path, enc));
            }
            None => textures_missing += 1,
        }
    }

    let texture_count = encoded_entries.len();
    let textures_bytes =
        write_texture_pack(pack_dir.join("textures.obtex"), encoded_entries)? as u64;
    let textures_secs = t_tex.elapsed().as_secs_f64();

    // 5. Copy/hardlink runtime audio (ambient + front-end themes + Mojave Music Radio) and optional hybrid fallback files.
    copy_ambient_music(&cfg.input, &cfg.output)?;
    let frontend_music_count = copy_frontend_music(&cfg.input, &cfg.output)?;
    let radio_count = copy_mojave_radio_tracks(&cfg.input, &cfg.output)?;

    let mut sfx_extracted = 0usize;
    match cfg.mode {
        PackMode::Standalone => {
            // Add standard UI/Pip-Boy/V.A.T.S./Level-Up/footstep/combat/weapon SFX used by openbryo-app.
            for sfx_spec in [
                "sound\\fx\\drs\\drs_woodlight_01_open.wav",
                "sound\\fx\\fst\\wood\\run\\left\\fst_wood_run_01.wav",
                "sound\\fx\\fst\\dirt\\walk\\left\\fst_dirt_walk_01.wav",
                "sound\\fx\\ui\\items\\generic\\ui_items_generic_up_01.wav",
                "sound\\fx\\wpn\\pistol_9mm\\fire_2d\\",
                "sound\\fx\\wpn\\pistol_9mm\\reload\\",
                "sound\\fx\\wpn\\pistol_10mm\\wpn_pistol10mm_firedry.wav",
                "sound\\fx\\ui\\health\\ui_health_chems_wearoff.wav",
                "sound\\fx\\ui\\lockpicking\\",
                "sound\\fx\\ui\\items\\bottlecaps\\",
                "sound\\fx\\phy\\impact\\flesh\\",
                // Iconic Pip-Boy, UI, V.A.T.S., Level-Up, Quest, Stimpak, Radio SFX:
                "sound\\fx\\ui\\pipboy\\ui_pipboy_access_up.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_access_down.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_tab.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_select.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_highlight.wav",
                "sound\\fx\\ui\\pipboy\\ui_pipboy_tuner.wav",
                "sound\\fx\\ui\\pipboy\\static\\ui_static_c_01.wav",
                "sound\\fx\\ui\\menu\\ui_menu_ok.wav",
                "sound\\fx\\ui\\menu\\ui_menu_cancel.wav",
                "sound\\fx\\ui\\menu\\ui_menu_prevnext.wav",
                "sound\\fx\\ui\\vats\\ui_vats_enter.wav",
                "sound\\fx\\ui\\vats\\ui_vats_exit.wav",
                "sound\\fx\\ui\\vats\\ui_vats_move.wav",
                "sound\\fx\\ui\\vats\\ui_vats_selecttarget.wav",
                "sound\\fx\\ui\\vats\\ui_vats_selecttargetpart.wav",
                "sound\\fx\\ui\\vats\\ui_vats_cancel.wav",
                "sound\\fx\\ui\\ui_levelup.wav",
                "sound\\fx\\ui\\popup\\ui_popup_experienceup.wav",
                "sound\\fx\\ui\\popup\\ui_popup_questcomplete.wav",
                "sound\\fx\\ui\\popup\\ui_popup_questupdate.wav",
                "sound\\fx\\npc\\human\\using\\stimpak\\npc_human_using_stimpak.wav",
                "sound\\fx\\obj\\obj_radioknobturn_on.wav",
                "sound\\fx\\obj\\obj_radioknobturn_off.wav",
                // Phase B SFX: Dynamite explosion & throw, bottle glass shatter, ROBCO terminal hacking, rifle fire:
                "sound\\fx\\fx\\explosion\\grenade\\frag\\high\\fx_explosion_grenade_frag_high_01.wav",
                "sound\\fx\\wpn\\dynamite\\wpn_dynamite_throw.wav",
                "sound\\fx\\wpn\\dynamite\\wpn_dynam_fuse.wav",
                "sound\\fx\\fx\\bullet\\impact\\glass\\fx_bullet_impact_glass_01.wav",
                "sound\\fx\\ui\\hacking\\ui_hacking_passgood.wav",
                "sound\\fx\\ui\\hacking\\ui_hacking_passbad.wav",
                "sound\\fx\\ui\\hacking\\char\\enter\\ui_hacking_charenter_01.wav",
                "sound\\fx\\ui\\hacking\\char\\single\\ui_hacking_charsingle_01.wav",
                "sound\\fx\\obj\\obj_computerterminal_forward.wav",
                "sound\\fx\\wpn\\riflevarmint\\fire_2d\\wpn_varmintriflefire2d_01.wav",
            ] {
                add_sound_path(&vfs, sfx_spec, &mut needed_sfx);
            }
            let mut sfx_list: Vec<String> = needed_sfx.into_iter().collect();
            sfx_list.sort_unstable();
            for rel in sfx_list {
                if let Ok(bytes) = vfs.read(&rel) {
                    let fs_rel = rel.replace('\\', "/");
                    let dest = cfg.output.join(fs_rel);
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&dest, bytes)?;
                    sfx_extracted += 1;
                }
            }
        }
        PackMode::Hybrid => {
            // Hardlink (with copy fallback) FalloutNV.esm & Sound.bsa (plus optional BSAs).
            hardlink_or_copy(&esm_path, &cfg.output.join(&plugin_name))?;
            if let Some(sound_bsa) = vfs.find_plugin("Fallout - Sound.bsa") {
                hardlink_or_copy(&sound_bsa, &cfg.output.join("Fallout - Sound.bsa"))?;
            }
            if cfg.include_bsa {
                for entry in fs::read_dir(&cfg.input)? {
                    let entry = entry?;
                    let p = entry.path();
                    if !p.is_file() {
                        continue;
                    }
                    let is_bsa = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("bsa"))
                        .unwrap_or(false);
                    if is_bsa {
                        if let Some(fname) = p.file_name() {
                            let dest = cfg.output.join(fname);
                            if !dest.exists() {
                                hardlink_or_copy(&p, &dest)?;
                            }
                        }
                    }
                }
            }
        }
    }

    // 5b. Optional intro video transcode (`Data/Video/FNVIntro.bik` or `--intro-video`) -> `.openbryo/intro.obvid`.
    let intro_src = cfg
        .intro_video
        .clone()
        .filter(|p| p.is_file())
        .or_else(|| find_case_insensitive_file(&cfg.input, "Video/FNVIntro.bik"));
    let intro_video_bytes = if let Some(src) = intro_src {
        let out_obvid = pack_dir.join("intro.obvid");
        match try_transcode_intro_video(
            &src,
            &out_obvid,
            Some("Music/Special/mus_endgameslideshow.mp3"),
        ) {
            Ok(Some(bytes)) => {
                println!(
                    "Intro video:        transcoded {} -> intro.obvid ({:.2} MiB)",
                    src.display(),
                    bytes as f64 / (1024.0 * 1024.0)
                );
                bytes
            }
            Ok(None) => {
                println!(
                    "Intro video:        skipped {} (host ffmpeg unavailable; using animated 5-slide prologue)",
                    src.display()
                );
                0
            }
            Err(e) => {
                eprintln!("warning: intro video transcode failed ({e}); falling back to 5-slide prologue");
                0
            }
        }
    } else {
        println!("Intro video:        none found in Data/Video/ (using animated 5-slide prologue)");
        0
    };

    // 6. Write final `pack.json` manifest (including accurate packed output size).
    let mut manifest = PackManifest {
        version: PACK_SCHEMA_VERSION,
        source_plugin: plugin_name,
        mode: cfg.mode.as_str().to_string(),
        max_tex: cfg.max_tex,
        tex_format: "etc2".to_string(),
        lod_ratio: cfg.lod_ratio,
        radius: cfg.radius,
        index_bytes,
        textures_bytes,
        meshes_bytes,
        anims_bytes,
        voices_bytes,
        intro_video_bytes,
        texture_count,
        mesh_count,
        anim_count,
        voice_count,
        radio_count,
        loading_screen_count: esm.loading_screens.len(),
        frontend_music_count,
        raw_input_bytes,
        packed_output_bytes: 0,
        cells: packed_cells,
    };
    let manifest_path = pack_dir.join("pack.json");
    manifest.write_to_file(&manifest_path)?;
    manifest.packed_output_bytes = dir_size_bytes(&cfg.output);
    manifest.write_to_file(&manifest_path)?;

    Ok(PackReport {
        manifest,
        raw_dds_bytes,
        decoded_rgba_bytes,
        etc2_rgb8_count,
        etc2_rgba8_count,
        textures_missing,
        sfx_extracted,
        elapsed_secs: t_total.elapsed().as_secs_f64(),
        esm_index_secs,
        cells_secs,
        textures_secs,
    })
}

fn resolve_cell_identity(
    esm: &EsmIndex,
    world_edid: &str,
    target: &CellTarget,
) -> Result<(String, String, bool, Option<(i32, i32)>)> {
    match target {
        CellTarget::Name(name) => {
            if let Some(cell) = esm.find_interior_cell(name) {
                let key = sanitize_key(&cell.edid);
                return Ok((key, cell.edid.clone(), true, None));
            }
            if let Some((world, cell)) = esm.find_exterior_cell_by_edid(world_edid, name) {
                let (gx, gy) = cell.grid.ok_or_else(|| {
                    FormatError::InvalidData(format!("exterior cell '{name}' has no grid"))
                })?;
                let key = format!("ext_{}_{}_{}", sanitize_key(&world.edid), gx, gy);
                let edid = if !cell.edid.is_empty() {
                    cell.edid.clone()
                } else {
                    name.clone()
                };
                return Ok((key, edid, false, Some((gx, gy))));
            }
            Err(FormatError::NotFound(format!(
                "cell '{name}' not found in ESM"
            )))
        }
        CellTarget::Grid(gx, gy) => {
            let (world, cell) = esm
                .find_exterior_cell_by_grid(world_edid, *gx, *gy)
                .ok_or_else(|| {
                    FormatError::NotFound(format!(
                        "exterior cell ({gx},{gy}) not found in '{world_edid}'"
                    ))
                })?;
            let key = format!("ext_{}_{}_{}", sanitize_key(&world.edid), gx, gy);
            let edid = if !cell.edid.is_empty() {
                cell.edid.clone()
            } else {
                format!("{gx},{gy}")
            };
            Ok((key, edid, false, Some((*gx, *gy))))
        }
    }
}

fn sanitize_key(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn collect_scene_assets(
    scene: &Scene,
    esm: &EsmIndex,
    vfs: &Vfs,
    textures: &mut HashSet<String>,
    sfx: &mut HashSet<String>,
    weapon_ids: &mut HashSet<u32>,
    kf_paths: &mut HashSet<String>,
    speakers: &mut HashSet<(u32, bool)>,
) {
    for b in &scene.batches {
        if let Some(p) = &b.texture_path {
            textures.insert(normalize_vfs_path(p));
        }
    }
    for a in &scene.actors {
        speakers.insert((a.base_id, a.is_creature));
        if let Some(rig) = &a.skin_rig {
            for kind in [
                ActorAnimKind::Idle,
                ActorAnimKind::Walk,
                ActorAnimKind::Sit,
                ActorAnimKind::Attack,
                ActorAnimKind::RangedAttack,
                ActorAnimKind::HitFlinch,
                ActorAnimKind::Death,
            ] {
                for cand in
                    resolve_actor_kf_candidates(&rig.skeleton_path, a.is_creature, a.is_female, kind)
                {
                    let norm = normalize_vfs_path(&cand);
                    if vfs.exists(&norm) {
                        kf_paths.insert(norm);
                        break;
                    }
                }
            }
        }
        for b in &a.batches {
            if let Some(p) = &b.texture_path {
                textures.insert(normalize_vfs_path(p));
            }
        }
        for &(fid, _) in &a.loot_items {
            if esm.weapons.contains_key(&fid) {
                weapon_ids.insert(fid);
            }
        }
    }
    for it in &scene.world_items {
        if esm.weapons.contains_key(&it.base_id) {
            weapon_ids.insert(it.base_id);
        }
        for b in &it.batches {
            if let Some(p) = &b.texture_path {
                textures.insert(normalize_vfs_path(p));
            }
        }
    }
    for tb in &scene.target_bottles {
        for b in &tb.batches {
            if let Some(p) = &b.texture_path {
                textures.insert(normalize_vfs_path(p));
            }
        }
    }
    for d in &scene.doors {
        if let Some(p) = &d.open_sound_path {
            sfx.insert(normalize_vfs_path(p));
        }
    }
    for c in &scene.containers {
        if let Some(p) = &c.open_sound_path {
            sfx.insert(normalize_vfs_path(p));
        }
        for &(fid, _) in &c.initial_items {
            if esm.weapons.contains_key(&fid) {
                weapon_ids.insert(fid);
            }
        }
    }
}

fn bake_viewmodel_mesh(
    vfs: &Vfs,
    norm_path: &str,
    needed_textures: &mut HashSet<String>,
) -> Option<PackedMesh> {
    let bytes = vfs.read(norm_path).ok()?;
    let nif = parse_nif_with_skeleton(
        &bytes,
        None,
        NifLoadOptions {
            skip_gore_caps: false,
            ..Default::default()
        },
    )
    .ok()?;

    let mut batches = Vec::new();
    let mut aabb = Aabb::EMPTY;
    for mesh in &nif.meshes {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        let nlow = mesh.node_name.to_ascii_lowercase();
        if nlow.contains("projectile") || nlow.contains("muzzle") || nlow.contains("shell") {
            continue;
        }
        let tex_path = mesh.diffuse_texture.as_deref().map(normalize_vfs_path);
        if let Some(tp) = &tex_path {
            needed_textures.insert(tp.clone());
        }
        let alpha_mode = match mesh.alpha_mode {
            NifAlphaMode::Opaque => AlphaMode::Opaque,
            NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
            NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
            NifAlphaMode::Additive => AlphaMode::Additive,
        };
        let mut verts = Vec::with_capacity(mesh.positions.len());
        let mut sub_aabb = Aabb::EMPTY;
        for i in 0..mesh.positions.len() {
            let p = mesh.positions[i];
            aabb.expand(p);
            sub_aabb.expand(p);
            verts.push(Vertex {
                pos: p.to_array(),
                normal: mesh.normals[i].to_array(),
                uv: mesh.uvs[i].to_array(),
                color: mesh.colors[i],
            });
        }
        batches.push(MeshBatch {
            vertices: verts,
            indices: mesh.indices.clone(),
            texture_path: tex_path,
            alpha_mode,
            double_sided: mesh.double_sided,
            unlit: mesh.unlit,
            layer: 0,
            aabb: sub_aabb,
            max_draw_dist: 0.0,
        });
    }

    if batches.is_empty() || !aabb.is_valid() {
        return None;
    }
    Some(PackedMesh {
        path: norm_path.to_string(),
        aabb,
        batches,
    })
}

fn add_sound_path(vfs: &Vfs, spec: &str, out: &mut HashSet<String>) {
    let norm = normalize_vfs_path(spec);
    if norm.ends_with(".wav") && vfs.exists(&norm) {
        out.insert(norm);
        return;
    }
    if let Some(found) = vfs.find_first_with_prefix(&norm, ".wav") {
        out.insert(found);
    }
}

fn copy_ambient_music(input_dir: &Path, output_dir: &Path) -> Result<()> {
    let rel = "Music/LOC/DesertExploration/mus_LOC_DesExpl_Day_1Low.mp3";
    if let Some(src) = find_case_insensitive_file(input_dir, rel) {
        let dest = output_dir.join(rel);
        hardlink_or_copy(&src, &dest)?;
    }
    Ok(())
}

/// Copy front-end special music tracks (`MainTitle.mp3` and `mus_endgameslideshow.mp3`)
/// into `<output>/Music/Special/`.
fn copy_frontend_music(input_dir: &Path, output_dir: &Path) -> Result<usize> {
    let mut copied = 0usize;
    for rel in [
        "Music/Special/MainTitle.mp3",
        "Music/Special/mus_endgameslideshow.mp3",
    ] {
        if let Some(src) = find_case_insensitive_file(input_dir, rel) {
            let dest = output_dir.join(rel);
            hardlink_or_copy(&src, &dest)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// Copy 3 iconic Mojave Music Radio `_mono.mp3` tracks (~6.8 MiB total) for Pip-Boy Radio playback.
fn copy_mojave_radio_tracks(input_dir: &Path, output_dir: &Path) -> Result<usize> {
    let preferred = [
        "Sound/songs/radionv/MUS_Big_Iron_mono.mp3",
        "Sound/songs/radionv/MUS_Jingle_Jangle_Jingle_mono.mp3",
        "Sound/songs/radionv/MUS_Heartaches_by_the_Number_mono.mp3",
        "Sound/songs/radionv/MUS_Lone_Star_mono.mp3",
        "Sound/songs/radionv/MUS_Aint_That_A_Kick_In_the_Head_mono.mp3",
    ];
    let mut copied = 0usize;
    for rel in preferred {
        if copied >= 3 {
            break;
        }
        if let Some(src) = find_case_insensitive_file(input_dir, rel) {
            let dest = output_dir.join(rel);
            hardlink_or_copy(&src, &dest)?;
            copied += 1;
        }
    }
    if copied == 0 {
        // Fallback: first 3 mono/any mp3 files in Sound/songs/radionv/
        if let Some(dir) = find_case_insensitive_dir(input_dir, "Sound/songs/radionv") {
            let mut candidates: Vec<PathBuf> = fs::read_dir(&dir)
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
            candidates.sort();
            for src in candidates.into_iter().take(3) {
                if let Some(fname) = src.file_name() {
                    let dest = output_dir.join("Sound/songs/radionv").join(fname);
                    hardlink_or_copy(&src, &dest)?;
                    copied += 1;
                }
            }
        }
    }
    Ok(copied)
}

fn find_case_insensitive_dir(root: &Path, rel: &str) -> Option<PathBuf> {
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
        let found = fs::read_dir(&cur)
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
        cur = found;
    }
    Some(cur)
}

fn find_case_insensitive_file(root: &Path, rel: &str) -> Option<PathBuf> {
    let direct = root.join(rel);
    if direct.is_file() {
        return Some(direct);
    }
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let (fname, dirs) = parts.split_last()?;
    let dir = if dirs.is_empty() {
        root.to_path_buf()
    } else {
        find_case_insensitive_dir(root, &dirs.join("/"))?
    };
    fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(fname))
                    .unwrap_or(false)
        })
}

/// Selectively pack matched voice-acting clips for NPCs present in the packed cells into `voices.obvox`.
/// Prioritizes Goodsprings/Chapter 1 quests & greetings first and caps total voice payload at 26 MiB
/// so `--mode standalone` stays lean (`< 165 MiB`).
fn pack_scene_voices(
    vfs: &Vfs,
    esm: &EsmIndex,
    packed_speakers: &HashSet<(u32, bool)>,
    out_path: &Path,
) -> Result<(usize, u64)> {
    const VOICE_BUDGET_BYTES: usize = 26 * 1024 * 1024;
    let dialogue = esm.dialogue();

    // Resolve voice types for all packed speakers.
    let mut speaker_vts: Vec<(u32, String)> = Vec::new();
    let mut vt_set: HashSet<String> = HashSet::new();
    for &(base_id, is_creature) in packed_speakers {
        if let Some(vt) = esm.resolve_actor_voice_type(base_id, is_creature) {
            let vt_low = vt.to_ascii_lowercase();
            vt_set.insert(vt_low.clone());
            speaker_vts.push((base_id, vt_low));
        }
    }
    if vt_set.is_empty() {
        let bytes = write_voice_pack(out_path, Vec::new())? as u64;
        return Ok((0, bytes));
    }

    // Build single-pass O(1) voice lookup map across Fallout - Voices*.bsa for active voice types.
    let voice_map = vfs.build_voice_lookup_map(&vt_set);
    if voice_map.is_empty() {
        let bytes = write_voice_pack(out_path, Vec::new())? as u64;
        return Ok((0, bytes));
    }

    // Collect candidate `(priority, pack_key, vfs_path)` tuples.
    // Priority 0: Goodsprings quests (`VCG*`, `VFreeformG*`, `VGS*`, `GS*`) & `GREETING`
    // Priority 1: Other conversation (`dialogue_type == 0`) lines for packed speakers
    let mut candidates: Vec<(u8, String, String)> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for (base_id, vt_low) in &speaker_vts {
        let Some(info_indices) = dialogue.speaker_infos.get(base_id) else {
            continue;
        };
        for &idx in info_indices {
            let info = &dialogue.infos[idx];
            let Some(topic) = dialogue.topics.get(&info.dial_id) else {
                continue;
            };
            let topic_low = topic.edid.to_ascii_lowercase();
            let is_greeting = topic_low == "greeting" || topic_low == "hello";
            let is_gs_scene_conv = topic.dialogue_type == 1
                && (topic_low.starts_with("gs")
                    || topic_low.starts_with("vcg")
                    || topic_low.starts_with("vms16"));
            if topic.dialogue_type != 0 && !is_greeting && !is_gs_scene_conv {
                continue;
            }
            let quest_edid_low = esm
                .quests
                .get(&info.quest_id)
                .map(|q| q.edid.to_ascii_lowercase())
                .unwrap_or_default();
            let is_ch1_quest = quest_edid_low.starts_with("vcg0")
                || quest_edid_low.starts_with("vfreeformg")
                || quest_edid_low.starts_with("vgs")
                || quest_edid_low.starts_with("gs")
                || quest_edid_low.starts_with("vms16")
                || quest_edid_low.contains("goodsprings");
            let prio = if is_ch1_quest || is_greeting {
                0
            } else if vt_low == "maleuniquedocmitchell" {
                0
            } else {
                1
            };

            let resp_count = info.responses.len().max(1);
            for r_idx in 0..resp_count {
                let rnum = info
                    .response_numbers
                    .get(r_idx)
                    .copied()
                    .filter(|&n| n > 0)
                    .unwrap_or((r_idx + 1) as u8);
                if let Some(vfs_path) = voice_map.get(&(vt_low.clone(), info.form_id, rnum)) {
                    let key = make_voice_pack_key(vt_low, info.form_id, rnum);
                    if seen_keys.insert(key.clone()) {
                        candidates.push((prio, key, vfs_path.clone()));
                    }
                }
            }
        }
    }

    // Also sweep Chapter 1 quests (`VCG01`, `VCG02`, `VFreeformGoodsprings`) for shared/untagged INFOs
    // matching any packed speaker's voice type (e.g., Doc Mitchell intro lines without GetIsID CTDA).
    for info in &dialogue.infos {
        let Some(q) = esm.quests.get(&info.quest_id) else {
            continue;
        };
        let qlow = q.edid.to_ascii_lowercase();
        if !(qlow.starts_with("vcg01")
            || qlow.starts_with("vcg02")
            || qlow.starts_with("vcg03")
            || qlow.starts_with("vms16")
            || qlow.starts_with("vfreeformgoodsprings")
            || qlow.starts_with("vgs"))
        {
            continue;
        }
        let resp_count = info.responses.len().max(1);
        for vt_low in &vt_set {
            for r_idx in 0..resp_count {
                let rnum = info
                    .response_numbers
                    .get(r_idx)
                    .copied()
                    .filter(|&n| n > 0)
                    .unwrap_or((r_idx + 1) as u8);
                if let Some(vfs_path) = voice_map.get(&(vt_low.clone(), info.form_id, rnum)) {
                    let key = make_voice_pack_key(vt_low, info.form_id, rnum);
                    if seen_keys.insert(key.clone()) {
                        candidates.push((0, key, vfs_path.clone()));
                    }
                }
            }
        }
    }

    // Also include up to 6 ambient `HELLO` voice barks per packed voice type so approaching
    // Goodsprings townsfolk triggers authentic voiced `HELLO` barks in Standalone mode!
    let mut hello_per_vt: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for (&dial_id, topic) in &dialogue.topics {
        if !topic.edid.eq_ignore_ascii_case("HELLO") {
            continue;
        }
        let Some(indices) = dialogue.topic_infos.get(&dial_id) else {
            continue;
        };
        for &idx in indices {
            let info = &dialogue.infos[idx];
            let rnum = info
                .response_numbers
                .first()
                .copied()
                .filter(|&n| n > 0)
                .unwrap_or(1);
            for vt_low in &vt_set {
                if *hello_per_vt.get(vt_low).unwrap_or(&0) >= 6 {
                    continue;
                }
                if let Some(vfs_path) = voice_map.get(&(vt_low.clone(), info.form_id, rnum)) {
                    let key = make_voice_pack_key(vt_low, info.form_id, rnum);
                    if seen_keys.insert(key.clone()) {
                        candidates.push((0, key, vfs_path.clone()));
                        *hello_per_vt.entry(vt_low.clone()).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut entries: Vec<(String, VoiceFormat, Vec<u8>)> = Vec::new();
    let mut total_bytes = 0usize;
    for (_prio, key, vfs_path) in candidates {
        if let Ok(raw) = vfs.read(&vfs_path) {
            if total_bytes + raw.len() > VOICE_BUDGET_BYTES && !entries.is_empty() {
                continue;
            }
            total_bytes += raw.len();
            let fmt = VoiceFormat::from_path(&vfs_path);
            entries.push((key, fmt, raw));
        }
    }

    let count = entries.len();
    let written = write_voice_pack(out_path, entries)? as u64;
    Ok((count, written))
}

fn hardlink_or_copy(src: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    if fs::hard_link(src, dest).is_ok() {
        return Ok(());
    }
    fs::copy(src, dest)?;
    Ok(())
}

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total += dir_size_bytes(&p);
        } else if let Ok(meta) = entry.metadata() {
            total += meta.len();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::PackedDataset;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    fn rec(sig: &[u8; 4], form_id: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(sig);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&form_id.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(body);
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

    #[test]
    fn pack_standalone_v9_bakes_gb18030_chinese_esp_plugin_overrides() {
        let to_gbk = |s: &str| -> Vec<u8> {
            let mut v = encoding_rs::GB18030.encode(s).0.into_owned();
            v.push(0);
            v
        };

        let root = std::env::temp_dir().join(format!(
            "openbryo_pack_esp_zh_test_{}",
            std::process::id()
        ));
        let in_dir = root.join("raw");
        let out_dir = root.join("packed");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&in_dir).unwrap();

        // Synthetic FalloutNV.esm with 1 interior cell, Doc Mitchell, 9mm Pistol, VCG01, DIAL/INFO, MESG
        let mut esm = Vec::new();
        esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        esm.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(
                b"NPC_",
                0x0010_4C0C,
                &[sub(b"EDID", b"DocMitchell\0"), sub(b"FULL", b"Doc Mitchell\0")].concat(),
            ),
        ));
        esm.extend_from_slice(&grup(
            b"WEAP",
            0,
            &rec(
                b"WEAP",
                0x000E_3778,
                &[sub(b"EDID", b"WeapNV9mmPistol\0"), sub(b"FULL", b"9mm Pistol\0")].concat(),
            ),
        ));
        esm.extend_from_slice(&grup(
            b"QUST",
            0,
            &rec(
                b"QUST",
                0x0010_4C1C,
                &[
                    sub(b"EDID", b"VCG01\0"),
                    sub(b"FULL", b"Ain't That a Kick in the Head\0"),
                    sub(b"QOBJ", &10i32.to_le_bytes()),
                    sub(b"NNAM", b"Talk to Doc Mitchell.\0"),
                ]
                .concat(),
            ),
        ));
        let mut ctda_doc = vec![0u8; 24];
        ctda_doc[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        ctda_doc[8..10].copy_from_slice(&72u16.to_le_bytes()); // GetIsID
        ctda_doc[12..16].copy_from_slice(&0x0010_4C0Cu32.to_le_bytes());
        let dial_rec = rec(
            b"DIAL",
            0x0010_5000,
            &[sub(b"EDID", b"GREETING\0"), sub(b"FULL", b"Greeting\0"), sub(b"DATA", &[0, 2])].concat(),
        );
        let info_rec = rec(
            b"INFO",
            0x0010_5001,
            &[
                sub(b"QSTI", &0x0010_4C1Cu32.to_le_bytes()),
                sub(b"NAM1", b"Easy now, you're awake.\0"),
                sub(b"CTDA", &ctda_doc),
            ]
            .concat(),
        );
        esm.extend_from_slice(&grup(
            b"DIAL",
            0,
            &[dial_rec, grup(&0x0010_5000u32.to_le_bytes(), 7, &info_rec)].concat(),
        ));
        esm.extend_from_slice(&grup(
            b"MESG",
            0,
            &rec(
                b"MESG",
                0x0010_6000,
                &[
                    sub(b"EDID", b"VCG01PipBoyMsg\0"),
                    sub(b"FULL", b"Pip-Boy 3000\0"),
                    sub(b"DESC", b"Added Pip-Boy 3000.\0"),
                    sub(b"DNAM", &1u32.to_le_bytes()),
                ]
                .concat(),
            ),
        ));
        let cell_rec = rec(
            b"CELL",
            0x0010_4C00,
            &[
                sub(b"EDID", b"GSDocMitchellHouse\0"),
                sub(b"FULL", b"Doc Mitchell's House\0"),
                sub(b"DATA", &[0x01u8]),
            ]
            .concat(),
        );
        let cell_children = grup(&0x0010_4C00u32.to_le_bytes(), 6, &grup(&0x0010_4C00u32.to_le_bytes(), 8, &[]));
        esm.extend_from_slice(&grup(b"CELL", 0, &[cell_rec, cell_children].concat()));
        fs::write(in_dir.join("FalloutNV.esm"), &esm).unwrap();

        // Synthetic GB18030 Chinese `.esp` translation patch
        let mut esp = Vec::new();
        esp.extend_from_slice(&rec(b"TES4", 0, &sub(b"MAST", b"FalloutNV.esm\0")));
        esp.extend_from_slice(&grup(
            b"NPC_",
            0,
            &rec(b"NPC_", 0x0010_4C0C, &sub(b"FULL", &to_gbk("米切尔医生"))),
        ));
        esp.extend_from_slice(&grup(
            b"WEAP",
            0,
            &rec(b"WEAP", 0x000E_3778, &sub(b"FULL", &to_gbk("9毫米手枪"))),
        ));
        esp.extend_from_slice(&grup(
            b"QUST",
            0,
            &rec(
                b"QUST",
                0x0010_4C1C,
                &[
                    sub(b"FULL", &to_gbk("当头一棒")),
                    sub(b"QOBJ", &10i32.to_le_bytes()),
                    sub(b"NNAM", &to_gbk("与米切尔医生交谈。")),
                ]
                .concat(),
            ),
        ));
        let dial_zh = rec(b"DIAL", 0x0010_5000, &sub(b"FULL", &to_gbk("问候")));
        let info_zh = rec(b"INFO", 0x0010_5001, &sub(b"NAM1", &to_gbk("放轻松，你终于醒了。")));
        esp.extend_from_slice(&grup(
            b"DIAL",
            0,
            &[dial_zh, grup(&0x0010_5000u32.to_le_bytes(), 7, &info_zh)].concat(),
        ));
        esp.extend_from_slice(&grup(
            b"MESG",
            0,
            &rec(
                b"MESG",
                0x0010_6000,
                &[
                    sub(b"FULL", &to_gbk("哔哔小子 3000")),
                    sub(b"DESC", &to_gbk("已获得哔哔小子 3000。")),
                ]
                .concat(),
            ),
        ));
        esp.extend_from_slice(&grup(
            b"CELL",
            0,
            &rec(b"CELL", 0x0010_4C00, &sub(b"FULL", &to_gbk("米切尔医生的家"))),
        ));
        let esp_path = root.join("FNV_ZH_Synthetic.esp");
        fs::write(&esp_path, &esp).unwrap();

        let mut cfg = PackConfig::with_defaults(in_dir.clone(), out_dir.clone());
        cfg.mode = PackMode::Standalone;
        cfg.cells = vec!["GSDocMitchellHouse".to_string()];
        cfg.plugins = vec![esp_path];

        let report = run_pack(&cfg).unwrap();
        assert_eq!(report.manifest.version, crate::PACK_SCHEMA_VERSION);
        assert!(!out_dir.join("FalloutNV.esm").exists());
        assert!(!out_dir.join("FNV_ZH_Synthetic.esp").exists());

        // Verify .obcell on disk starts with OBC9 zlib header
        let cell_key = &report.manifest.cells[0].key;
        let cell_bytes = fs::read(out_dir.join(format!(".openbryo/cells/{cell_key}.obcell"))).unwrap();
        assert_eq!(&cell_bytes[0..4], b"OBC9");

        // Reopen Standalone PackedData v9 and confirm ALL Chinese .esp overrides survived!
        let ds = PackedDataset::try_open(&out_dir).unwrap().unwrap();
        let packed_esm = ds.load_esm_index().unwrap();
        assert_eq!(packed_esm.npcs[&0x0010_4C0C].full_name, "米切尔医生");
        assert_eq!(packed_esm.weapons[&0x000E_3778].full_name, "9毫米手枪");
        assert_eq!(packed_esm.quests[&0x0010_4C1C].full_name, "当头一棒");
        assert_eq!(packed_esm.dialogue().infos[0].responses[0], "放轻松，你终于醒了。");
        assert_eq!(packed_esm.messages[&0x0010_6000].title, "哔哔小子 3000");

        let packed_scene = ds
            .try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .unwrap()
            .unwrap();
        assert_eq!(packed_scene.display_name, "米切尔医生的家");

        // Also verify `--esm <OVERRIDE.esm>` replaces `<input>/FalloutNV.esm` while still using `<input>`!
        let zh_esm_path = root.join("zh_override.esm");
        let mut zh_esm = Vec::new();
        zh_esm.extend_from_slice(&rec(b"TES4", 0, &[]));
        zh_esm.extend_from_slice(&grup(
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
        zh_esm.extend_from_slice(&grup(
            b"WEAP",
            0,
            &rec(
                b"WEAP",
                0x000E_3778,
                &[
                    sub(b"EDID", b"WeapNV9mmPistol\0"),
                    sub(b"FULL", "9毫米手枪\0".as_bytes()),
                ]
                .concat(),
            ),
        ));
        zh_esm.extend_from_slice(&grup(
            b"CELL",
            0,
            &rec(
                b"CELL",
                0x0010_4C00,
                &[
                    sub(b"EDID", b"GSDocMitchellHouse\0"),
                    sub(b"FULL", "米切尔诊所\0".as_bytes()),
                    sub(b"DATA", &[1u8]),
                ]
                .concat(),
            ),
        ));
        fs::write(&zh_esm_path, &zh_esm).unwrap();

        let out_dir_ov = root.join("PackedOutOverride");
        let mut cfg_ov = PackConfig::with_defaults(in_dir.clone(), out_dir_ov.clone());
        cfg_ov.mode = PackMode::Standalone;
        cfg_ov.cells = vec!["GSDocMitchellHouse".to_string()];
        cfg_ov.esm_override = Some(zh_esm_path);
        let _rep_ov = run_pack(&cfg_ov).unwrap();
        let ds_ov = PackedDataset::try_open(&out_dir_ov).unwrap().unwrap();
        let esm_ov = ds_ov.load_esm_index().unwrap();
        assert_eq!(esm_ov.npcs[&0x0010_4C0C].full_name, "米切尔医生");
        assert_eq!(esm_ov.weapons[&0x000E_3778].full_name, "9毫米手枪");
        let scene_ov = ds_ov
            .try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .unwrap()
            .unwrap();
        assert_eq!(scene_ov.display_name, "米切尔诊所");

        let _ = fs::remove_dir_all(&root);
    }
}
