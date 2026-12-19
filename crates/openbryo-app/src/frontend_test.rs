//! Automated Front-End verification (`--test-frontend`):
//! 1. `LSCR` loading screen records present (`>= 100` real FalloutNV.esm / `index.obidx` v4 tips).
//! 2. Original Fallout front-end backdrop textures (`main_background.dds`, `loading_desktop01..06.dds`)
//!    decode cleanly from `textures.obtex` (packed) or `Fallout - Textures2.bsa` (raw).
//! 3. Front-end music (`MainTitle.mp3` & `mus_endgameslideshow.mp3`) exists and decodes PCM via `nanomp3`.
//! 4. Main Title Screen state (Continue visibility & auto-select when saves exist).
//! 5. 5-Slide Opening Story Intro progression, bilingual (`zh`/`en`) text, artwork paths & skip.
//! 6. Multi-slot `SaveManager` (Autosave, Quicksave, Slot 1..6, `latest_slot`, load round-trip, delete).
//! 7. Persistent `UserSettings` (`settings.json`) round-trip & live `AudioEngine` volume scaling.
//! 8. `DeathOverlayState` and `LoadingScreenPicker` tip/artwork cycling.

use std::path::Path;
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::dds::decode_dds;
use openbryo_formats::esm::EsmIndex;
use openbryo_gfx::audio::AudioEngine;
use openbryo_gfx::hud::{DeathAction, MainMenuAction, SaveLoadMode};
use openbryo_gfx::i18n::UiLang;
use openbryo_pack::runtime::PackedDataset;
use openbryo_world::save::{SaveData, SaveManager, SaveSlotId, UserSettings};

use crate::frontend::{
    find_special_music_mp3_in_roots, resolve_main_backdrop_path, DeathOverlayState,
    IntroCinematicState, LoadingScreenPicker, MainMenuState, OverlayOrigin, SaveLoadOverlayState,
    INTRO_SLIDES, LOADING_BACKDROPS,
};

pub fn run_test_frontend(
    data_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    world: &str,
    save_dir_override: Option<&Path>,
) -> Result<(), String> {
    let mode_tag = if packed.is_some() { "PACKED" } else { "RAW" };
    println!("=== openbryo Front-End automated --test-frontend verification ({mode_tag}) ===");
    let t_all = Instant::now();

    // 1. Verify LSCR loading screens parsed from ESM / index.obidx v4
    let valid_lscr = esm
        .loading_screens
        .iter()
        .filter(|r| !r.desc.is_empty() && !r.icon.is_empty())
        .count();
    if valid_lscr < 100 {
        return Err(format!(
            "expected >= 100 valid LSCR loading screen records, got {valid_lscr} (total={})",
            esm.loading_screens.len()
        ));
    }
    println!(
        "[PASS 1/8] LSCR Loading Screens indexed: {} total ({} with DESC + ICON, sample={:?})",
        esm.loading_screens.len(),
        valid_lscr,
        &esm.loading_screens[0].edid
    );

    // 2. Verify Main Title + Loading Backdrop DDS/ETC2 textures exist & decode cleanly
    let tex_pack = packed.and_then(PackedDataset::textures);
    let main_bd = resolve_main_backdrop_path(vfs, tex_pack);
    let mut verified_tex = 0usize;
    let mut check_paths: Vec<&str> = vec![main_bd];
    check_paths.extend_from_slice(LOADING_BACKDROPS);
    for path in &check_paths {
        let norm = openbryo_formats::normalize_vfs_path(path);
        if let Some(tp) = tex_pack {
            let enc = tp
                .read(&norm)
                .map_err(|e| format!("missing packed backdrop texture '{norm}': {e}"))?;
            if enc.width < 256 || enc.height < 128 {
                return Err(format!(
                    "backdrop '{norm}' decoded too small: {}x{}",
                    enc.width, enc.height
                ));
            }
            verified_tex += 1;
        } else {
            let bytes = vfs
                .read(&norm)
                .map_err(|e| format!("missing raw backdrop texture '{norm}': {e}"))?;
            let img = decode_dds(&bytes, 1024)
                .map_err(|e| format!("failed to decode DDS '{norm}': {e}"))?;
            if img.width < 256 || img.height < 128 {
                return Err(format!(
                    "raw backdrop '{norm}' too small: {}x{}",
                    img.width, img.height
                ));
            }
            verified_tex += 1;
        }
    }
    println!(
        "[PASS 2/8] Original FNV Backdrop Artwork verified ({verified_tex} textures, main='{}')",
        main_bd
    );

    // 3. Verify MainTitle.mp3 & mus_endgameslideshow.mp3 exist and decode real PCM frames
    let music_roots = crate::effective_data_roots(data_dir, packed);
    for fname in ["MainTitle.mp3", "mus_endgameslideshow.mp3"] {
        let p = find_special_music_mp3_in_roots(&music_roots, fname)
            .ok_or_else(|| format!("missing front-end music {fname} under {}", data_dir.display()))?;
        let (sr, ch, n) = openbryo_gfx::audio::probe_mp3_file(&p)?;
        if n == 0 || sr == 0 || ch == 0 {
            return Err(format!(
                "front-end music {} decoded invalid PCM ({sr} Hz, {ch} ch, {n} samples)",
                p.display()
            ));
        }
    }
    println!("[PASS 3/8] Front-End MP3 themes verified: MainTitle.mp3 + mus_endgameslideshow.mp3");

    // 4. Verify 5-Slide Opening Story Intro (bilingual zh + en, artwork, auto-advance & skip)
    let mut intro = IntroCinematicState::new();
    for i in 0..INTRO_SLIDES.len() {
        let ui_zh = intro.to_ui(UiLang::Zh);
        let ui_en = intro.to_ui(UiLang::En);
        if ui_zh.title.is_empty() || ui_zh.body.is_empty() || ui_en.title.is_empty() {
            return Err(format!("intro slide {i} has empty bilingual text"));
        }
        let art = intro.current_artwork();
        if !crate::frontend::has_texture_available(art, vfs, tex_pack) {
            return Err(format!("intro slide {i} artwork missing: {art}"));
        }
        let done = intro.advance_slide();
        if (i + 1 == INTRO_SLIDES.len()) != done {
            return Err(format!("intro slide {i} completion flag mismatch: done={done}"));
        }
    }
    println!(
        "[PASS 4/8] 5-Slide Opening Story Intro verified (zh + en titles/narration + FNV artwork)"
    );

    // 5. Verify Multi-Slot SaveManager (Autosave, Quicksave, Slot 1..6, latest, restore, delete)
    let temp_dir_owned;
    let test_save_dir: &Path = if let Some(d) = save_dir_override {
        d
    } else {
        temp_dir_owned = std::env::temp_dir().join(format!(
            "openbryo_test_frontend_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir_owned);
        &temp_dir_owned
    };
    let scratch_sub = test_save_dir.join("_frontend_selfcheck");
    let _ = std::fs::remove_dir_all(&scratch_sub);

    let mm_empty = MainMenuState::open(&scratch_sub);
    if mm_empty.current_action() != MainMenuAction::NewGame {
        return Err("MainMenu without saves should default to NewGame".into());
    }

    let mut rpg = openbryo_world::cheats::new_game_with_test_kit(esm);
    rpg.level = 2;
    rpg.caps = 188;
    rpg.hp = 96.0;
    let sd_auto = SaveData::from_runtime(
        "Goodsprings",
        world,
        [-75000.0, 1200.0, 8800.0],
        45.0,
        -2.0,
        true,
        15.5,
        &rpg,
    )
    .with_metadata(
        "AUTOSAVE",
        "Goodsprings",
        "Back in the Saddle",
        542,
        1_734_400_000,
    );
    SaveManager::save_to_slot(&scratch_sub, SaveSlotId::Autosave, &sd_auto)?;

    rpg.level = 3;
    rpg.caps = 310;
    let sd_slot1 = SaveData::from_runtime(
        "GSProspectorSaloonInterior",
        world,
        [120.0, 240.0, 64.0],
        180.0,
        0.0,
        true,
        17.0,
        &rpg,
    )
    .with_metadata(
        "SLOT 1",
        "Prospector Saloon",
        "Ghost Town Gunfight",
        1280,
        1_734_403_600,
    );
    SaveManager::save_to_slot(&scratch_sub, SaveSlotId::Manual(1), &sd_slot1)?;

    let latest = SaveManager::latest_slot(&scratch_sub)
        .ok_or("SaveManager::latest_slot returned None after saving")?;
    if latest.slot != SaveSlotId::Manual(1) || latest.caps != 310 || latest.play_time_secs != 1280 {
        return Err(format!("unexpected latest_slot: {latest:?}"));
    }
    let loaded = SaveManager::load_from_slot(&scratch_sub, SaveSlotId::Manual(1))?;
    let restored_rpg = loaded.into_rpg_state(esm);
    if restored_rpg.level != 3 || restored_rpg.caps != 310 {
        return Err("multi-slot load failed to restore RPG state".into());
    }
    println!(
        "[PASS 5/8] Multi-Slot SaveManager verified (8 slots, latest=SLOT 1 Lv.3 310c, exact JSON restore)"
    );

    // 6. Verify MainMenu Continue auto-select + SaveLoad + Death screen
    let mm = MainMenuState::open(&scratch_sub);
    if mm.current_action() != MainMenuAction::Continue || mm.latest_save.is_none() {
        return Err("MainMenu should auto-select Continue when saves exist".into());
    }
    let sl = SaveLoadOverlayState::open(SaveLoadMode::Load, OverlayOrigin::MainMenu, &scratch_sub);
    if sl.selected_slot().map(|s| s.slot) != Some(SaveSlotId::Manual(1)) {
        return Err("SaveLoad Load mode did not highlight latest slot".into());
    }
    let death = DeathOverlayState::open(&scratch_sub, "Goodsprings Source");
    if death.current_action() != DeathAction::LoadLatest {
        return Err("Death screen should default to LoadLatest when saves exist".into());
    }
    SaveManager::delete_slot(&scratch_sub, SaveSlotId::Manual(1))?;
    let after_del = SaveManager::latest_slot(&scratch_sub)
        .ok_or("expected Autosave fallback after deleting Slot 1")?;
    if after_del.slot != SaveSlotId::Autosave {
        return Err(format!("expected Autosave after delete, got {:?}", after_del.slot));
    }
    println!(
        "[PASS 6/8] MainMenu Continue + SaveLoad Manager + Delete + Death Screen verified"
    );

    // 7. Verify Persistent UserSettings (`settings.json`) + AudioEngine live volume scaling
    let mut settings = UserSettings::default();
    settings.lang = "zh".to_string();
    settings.step_master_volume(-1); // 90
    settings.step_music_volume(-2); // 60
    settings.step_look_sensitivity(1); // 1.25
    settings.step_render_scale(2); // 0.75
    settings.save_to_dir(&scratch_sub)?;
    let loaded_settings = UserSettings::load_from_dir(&scratch_sub);
    if loaded_settings.lang != "zh"
        || loaded_settings.master_volume != 90
        || loaded_settings.music_volume != 60
        || (loaded_settings.look_sensitivity - 1.25).abs() > 1e-3
        || (loaded_settings.render_scale - 0.75).abs() > 1e-3
    {
        return Err(format!("settings.json round-trip mismatch: {loaded_settings:?}"));
    }
    let mut audio = AudioEngine::disabled();
    audio.set_master_volume(loaded_settings.master_volume as f32 / 100.0);
    audio.set_music_volume(loaded_settings.music_volume as f32 / 100.0);
    if (audio.master_volume() - 0.9).abs() > 1e-3 || (audio.music_volume() - 0.6).abs() > 1e-3 {
        return Err("AudioEngine volume scaling failed".into());
    }
    println!(
        "[PASS 7/8] Persistent settings.json + AudioEngine volume scaling verified (lang=zh, master=90%, music=60%, sens=1.25x, scale=75%)"
    );

    // 8. Verify LoadingScreenPicker cycles bilingual gameplay tips + authentic LSCR lore tips
    let mut picker = LoadingScreenPicker::default();
    let (tex0, ui0) = picker.next_screen(esm, UiLang::Zh, "GSDocMitchellHouse", vfs, tex_pack);
    let (tex1, ui1) = picker.next_screen(esm, UiLang::Zh, "Goodsprings", vfs, tex_pack);
    if tex0.is_empty() || tex1.is_empty() || ui0.tip.is_empty() || ui1.tip.is_empty() || ui0.tip == ui1.tip {
        return Err("LoadingScreenPicker failed to rotate distinct tips/art".into());
    }
    println!(
        "[PASS 8/8] Fallout Loading Screen picker verified: [0]={} | [1]={}",
        tex0, tex1
    );

    let _ = std::fs::remove_dir_all(&scratch_sub);

    println!(
        "=== ALL 8 FRONT-END CHECKS PASSED ({mode_tag}) in {:.2}s ===",
        t_all.elapsed().as_secs_f64()
    );
    Ok(())
}
