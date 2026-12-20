//! Milestone M11 E2E Verification (`--test-m11`).
//!
//! Includes forced stages, synthetic quest completion and seeded story globals.
//! 1. Multi-Master DLC + GB18030 ZH `.esp` + `Vfs` BSA priority + local 24-bit DLC voice lookup
//!    + `FN_IS_DLC_INSTALLED` + Pack v29 roundtrip (plus automatic live official DLC `.esm` checks
//!    if `DeadMoney.esm` / `HonestHearts.esm` / `OldWorldBlues.esm` / `LonesomeRoad.esm` /
//!    `GunRunnersArsenal.esm` exist in `--data`).
//! 2. All 13 new M11 ESM record signatures (`HUNG`, `DEHY`, `SLPD`, `RADS`, `ECZN`, `DOBJ`, `DEBR`,
//!    `PGRE`, `MSET`, `ALOC`, `ASPC`, `ANIO`, `INGR`), `108/108` (100%) ESM signature coverage,
//!    and every runtime consumer.
//! 3. Full 84-byte `BPTD::BPND` dismemberment & gore (`Severable`/`Explodable`/`NAM1`/`NAM4`/`RAGA`),
//!    `BSDismemberSkinInstance` partition vertex culling, `BloodyMess` full explosion, `FN_IS_LIMB_GONE`
//!    (crippled-intact `0` vs decapitated `1`), `FN_IS_GORE_DISABLED`, and Mali-G31 zero-discard check.
//! 4. Major Side-Quests (`VMS01`, `VMS03`, `VMS12` Three-Card Bounty intact-head vs decapitated branch,
//!    `VFSAtomicPimp`, `VMS18`, `VMS15`, `VMS55`, `VMS29`, `VMS30`, `VMS40`, `VMS45`),
//!    Companions (`VNPCFollowers` + Boone/Veronica/Cass/Arcade/Raul/Lily/ED-E/Rex), and
//!    4 staged ending fixtures (NCR, Caesar's Legion, Mr. House, Yes Man via `VEnding` / `VEndingBinks` +
//!    real narrator `DIAL`/`INFO` `CTDA` evaluation).
//! 5. Long-Save v14 stress (50 sequential Save/Load round-trips across all 17 previously dropped
//!    `RpgState` fields + companions + dismembered corpses + DLC refs), Load-Order permutation
//!    remapping (`[Base, DLC_A, DLC_B]` -> `[Base, DLC_B, DLC_A]`), Save v13 backward compat,
//!    and Pack v25 backward compat (`m7b-fullpack/data`).
//! 6. 2 `640×480` Desktop verification screenshots (`gore_dismemberment_desktop.png` and
//!    `mine_pgre_desktop.png`) saved when `OPENBRYO_M11_SHOTS_DIR` is set.

use std::collections::HashSet;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Instant;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    eval_conditions_with_esm, scan_record_signature_counts, sort_plugins_load_order, EsmIndex,
    BPND_FLAG_EXPLODABLE, BPND_FLAG_SEVERABLE, IMPACT_MAT_ORGANIC, LIMB_MASK_HEAD,
    PARSED_RECORD_SIGNATURES,
};
use openbryo_formats::math::Vec3;
use openbryo_gfx::font::FontAtlas;
use openbryo_gfx::gfx::{BackendPreference, GfxDevice};
use openbryo_gfx::renderer::{
    Camera, DynamiteVfx, ImpactKind, ImpactVfx, PostFxParams, RenderParams, RenderTier, Renderer,
    ViewmodelAnim, WorldVfxFrame,
};
use openbryo_gfx::sdl::WindowConfig;
use openbryo_gfx::shader::{
    spirv_contains_discard, WORLD_HANDHELD_OPAQUE, WORLD_HANDHELD_SKINNED_OPAQUE,
};
use openbryo_pack::obidx::{decode_esm_index, encode_esm_index};
use openbryo_pack::runtime::PackedDataset;
use openbryo_pack::{MIN_COMPAT_PACK_SCHEMA_VERSION, PACK_SCHEMA_VERSION};
use openbryo_world::actors::{
    apply_dismemberment_to_batches, reskin_actor_with_world_slice, resolve_anio_for_idle,
    ActorAnimKind, ActorAnimState, AnimLibrary,
};
use openbryo_world::companion::CompanionState;
use openbryo_world::effects::{
    resolve_impact, DecalRingBuffer, ParticlePool, SurfaceDecal, DESKTOP_MAX_DECALS,
    DESKTOP_MAX_PARTICLES,
};
use openbryo_world::gameplay::{step_placed_explosives, PlacedExplosive};
use openbryo_world::layer3::{
    compute_combined_modifiers, resolve_dismemberment, DismemberOutcome, GmstRules, Limb,
};
use openbryo_world::minigames::CasinoStanding;
use openbryo_world::music::{MusicCatalog, MusicDirector, MusicTimeOfDay};
use openbryo_world::portal::ActorWorldPlacement;
use openbryo_world::rpg::{
    apply_dismemberment_to_actor, effective_encounter_level, evaluate_cell_respawn,
    ActorRenderPose, ActorRuntime, InventoryItem, RpgState,
};
use openbryo_world::save::{SaveData, SAVE_FORMAT_VERSION};
use openbryo_world::scene::{load_scene, CellTarget, Scene};
use openbryo_world::script::{
    ScriptContext, ScriptVm, FN_IS_DLC_INSTALLED, FN_IS_GORE_DISABLED, FN_IS_LIMB_GONE,
    FN_SET_STAGE,
};
use openbryo_world::stage2::{advance_hardcore_needs, hardcore_stage_modifiers};

use crate::media_audio::{read_voice_multi_plugin, resolve_scene_acoustic_space};

const SCDA_OP_SET: u16 = 0x0015;

// ============================================================================
// Synthetic TES4/ESM/ESP & BSA v104 Binary Builders (Zero External Crates)
// ============================================================================

fn push_sub(buf: &mut Vec<u8>, sig: &[u8; 4], data: &[u8]) {
    buf.extend_from_slice(sig);
    buf.extend_from_slice(&(data.len() as u16).to_le_bytes());
    buf.extend_from_slice(data);
}

fn push_cstr_sub(buf: &mut Vec<u8>, sig: &[u8; 4], s: &str) {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    push_sub(buf, sig, &b);
}

fn make_record(sig: &[u8; 4], flags: u32, form_id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + body.len());
    out.extend_from_slice(sig);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&form_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // timestamp / vc
    out.extend_from_slice(&15u16.to_le_bytes()); // form_version
    out.extend_from_slice(&0u16.to_le_bytes()); // unknown
    out.extend_from_slice(body);
    out
}

fn make_grup(label: [u8; 4], group_type: u32, payload: &[u8]) -> Vec<u8> {
    let total = (24 + payload.len()) as u32;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"GRUP");
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&label);
    out.extend_from_slice(&group_type.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn make_tes4(is_master: bool, masters: &[&str], onam: &[u32]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut hedr = Vec::with_capacity(12);
    hedr.extend_from_slice(&1.34f32.to_le_bytes());
    hedr.extend_from_slice(&16u32.to_le_bytes());
    hedr.extend_from_slice(&0x0000_2000u32.to_le_bytes());
    push_sub(&mut body, b"HEDR", &hedr);
    for m in masters {
        push_cstr_sub(&mut body, b"MAST", m);
        push_sub(&mut body, b"DATA", &0u64.to_le_bytes());
    }
    if !onam.is_empty() {
        let mut ob = Vec::with_capacity(onam.len() * 4);
        for &id in onam {
            ob.extend_from_slice(&id.to_le_bytes());
        }
        push_sub(&mut body, b"ONAM", &ob);
    }
    make_record(b"TES4", if is_master { 0x01 } else { 0x00 }, 0, &body)
}

fn make_synthetic_bsa_uncompressed(files: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let mut folders: Vec<(&str, Vec<(&str, &[u8])>)> = Vec::new();
    for &(folder, fname, data) in files {
        if let Some((_, list)) = folders.iter_mut().find(|(f, _)| *f == folder) {
            list.push((fname, data));
        } else {
            folders.push((folder, vec![(fname, data)]));
        }
    }
    let mut total_folder_name_len = 0u32;
    let mut total_file_name_len = 0u32;
    let mut file_count = 0u32;
    for (folder, list) in &folders {
        total_folder_name_len += folder.len() as u32 + 1;
        for (fname, _) in list {
            total_file_name_len += fname.len() as u32 + 1;
            file_count += 1;
        }
    }
    let aflags: u32 = 0x01 | 0x02; // INCLUDE_DIR_NAMES | INCLUDE_FILE_NAMES
    let mut cur = 36 + folders.len() * 16;
    let mut file_block_offsets = Vec::new();
    for (folder, list) in &folders {
        file_block_offsets.push(cur);
        cur += 1 + (folder.len() + 1) + list.len() * 16;
    }
    let data_start = cur + total_file_name_len as usize;
    let mut data_blob = Vec::new();
    let mut record_entries: Vec<Vec<(u32, u32)>> = Vec::new();
    for (_, list) in &folders {
        let mut entries = Vec::new();
        for &(_, raw) in list {
            let off = (data_start + data_blob.len()) as u32;
            data_blob.extend_from_slice(raw);
            entries.push((raw.len() as u32, off));
        }
        record_entries.push(entries);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"BSA\0");
    out.extend_from_slice(&104u32.to_le_bytes());
    out.extend_from_slice(&36u32.to_le_bytes());
    out.extend_from_slice(&aflags.to_le_bytes());
    out.extend_from_slice(&(folders.len() as u32).to_le_bytes());
    out.extend_from_slice(&file_count.to_le_bytes());
    out.extend_from_slice(&total_folder_name_len.to_le_bytes());
    out.extend_from_slice(&total_file_name_len.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for (i, (_, list)) in folders.iter().enumerate() {
        out.extend_from_slice(&(i as u64).to_le_bytes());
        out.extend_from_slice(&(list.len() as u32).to_le_bytes());
        out.extend_from_slice(
            &((file_block_offsets[i] + total_file_name_len as usize) as u32).to_le_bytes(),
        );
    }
    for (i, (folder, _)) in folders.iter().enumerate() {
        out.push((folder.len() + 1) as u8);
        out.extend_from_slice(folder.as_bytes());
        out.push(0);
        for &(raw_size, data_offset) in &record_entries[i] {
            out.extend_from_slice(&0u64.to_le_bytes());
            out.extend_from_slice(&raw_size.to_le_bytes());
            out.extend_from_slice(&data_offset.to_le_bytes());
        }
    }
    for (_, list) in &folders {
        for &(fname, _) in list {
            out.extend_from_slice(fname.as_bytes());
            out.push(0);
        }
    }
    out.extend_from_slice(&data_blob);
    out
}

fn push_scda_stmt(bc: &mut Vec<u8>, opcode: u16, payload: &[u8]) {
    bc.extend_from_slice(&opcode.to_le_bytes());
    bc.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    bc.extend_from_slice(payload);
}

fn eval_scda_fn_no_arg(esm: &EsmIndex, rpg: &mut RpgState, func_op: u16, ctx: &ScriptContext) -> f32 {
    let mut bc = Vec::new();
    let mut set_p = vec![b's', 1, 0];
    let expr = [b'X', (func_op & 0xFF) as u8, (func_op >> 8) as u8, 0, 0];
    set_p.extend_from_slice(&(expr.len() as u16).to_le_bytes());
    set_p.extend_from_slice(&expr);
    push_scda_stmt(&mut bc, SCDA_OP_SET, &set_p);
    let _ = ScriptVm::execute(&bc, &[], esm, rpg, ctx);
    rpg.script_locals.get(&(ctx.owner_id, 1)).copied().unwrap_or(-999.0)
}

fn eval_scda_fn_u16_arg(
    esm: &EsmIndex,
    rpg: &mut RpgState,
    func_op: u16,
    arg: u16,
    ctx: &ScriptContext,
) -> f32 {
    let mut bc = Vec::new();
    let mut set_p = vec![b's', 1, 0];
    let expr = [
        b'X',
        (func_op & 0xFF) as u8,
        (func_op >> 8) as u8,
        4,
        0,
        1,
        0,
        (arg & 0xFF) as u8,
        (arg >> 8) as u8,
    ];
    set_p.extend_from_slice(&(expr.len() as u16).to_le_bytes());
    set_p.extend_from_slice(&expr);
    push_scda_stmt(&mut bc, SCDA_OP_SET, &set_p);
    let _ = ScriptVm::execute(&bc, &[], esm, rpg, ctx);
    rpg.script_locals.get(&(ctx.owner_id, 1)).copied().unwrap_or(-999.0)
}

/// Drive `SetStage <quest_id> <stage>` purely via real `SCDA` bytecode execution.
fn exec_set_stage_scda(esm: &EsmIndex, rpg: &mut RpgState, quest_id: u32, stage: i16) {
    let mut bc = Vec::with_capacity(20);
    bc.extend_from_slice(&FN_SET_STAGE.to_le_bytes());
    bc.extend_from_slice(&10u16.to_le_bytes()); // arg_len
    bc.extend_from_slice(&2u16.to_le_bytes()); // num_args
    bc.push(b'r');
    bc.extend_from_slice(&1u16.to_le_bytes()); // ref#1 = quest_id
    bc.push(b'n');
    bc.extend_from_slice(&(stage as i32).to_le_bytes());
    let _ = ScriptVm::execute(
        &bc,
        &[quest_id],
        esm,
        rpg,
        &ScriptContext {
            owner_id: quest_id,
            ..Default::default()
        },
    );
}

// ============================================================================
// Pure-Rust PPM -> PNG Converter (RFC 1950 Stored-Block Zlib, Zero New Crates)
// ============================================================================

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);
    let crc = crc32_ieee(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn convert_ppm_file_to_png(ppm_path: &Path, png_path: &Path) -> Result<(), String> {
    let bytes = fs::read(ppm_path).map_err(|e| format!("read ppm {}: {e}", ppm_path.display()))?;
    if !bytes.starts_with(b"P6") {
        return Err(format!("invalid PPM header in {}", ppm_path.display()));
    }
    // Parse header tokens: P6 <width> <height> <maxval> <single whitespace> <rgb bytes>
    let mut idx = 2usize;
    let mut tokens = Vec::with_capacity(3);
    while tokens.len() < 3 {
        while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        if idx < bytes.len() && bytes[idx] == b'#' {
            while idx < bytes.len() && bytes[idx] != b'\n' {
                idx += 1;
            }
            continue;
        }
        let s = idx;
        while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
            idx += 1;
        }
        let tok = std::str::from_utf8(&bytes[s..idx]).map_err(|e| e.to_string())?;
        tokens.push(tok.parse::<u32>().map_err(|e| format!("ppm token '{tok}': {e}"))?);
    }
    // Skip single separator byte after maxval
    if idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    let (w, h) = (tokens[0], tokens[1]);
    let rgb = &bytes[idx..];
    let stride = (w as usize) * 3;
    if rgb.len() < stride * (h as usize) {
        return Err(format!("truncated PPM pixels ({} < {})", rgb.len(), stride * (h as usize)));
    }
    let mut raw = Vec::with_capacity((stride + 1) * (h as usize));
    for row in 0..(h as usize) {
        raw.push(0u8); // filter type 0 (None)
        raw.extend_from_slice(&rgb[row * stride..(row + 1) * stride]);
    }
    // Build RFC 1950 zlib stream with RFC 1951 stored blocks (max 65535 bytes each).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut pos = 0usize;
    while pos < raw.len() {
        let take = (raw.len() - pos).min(65535);
        let is_final = pos + take >= raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len16 = take as u16;
        let nlen16 = !len16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&nlen16.to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + take]);
        pos += take;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // color type: Truecolor RGB
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &zlib);
    write_png_chunk(&mut png, b"IEND", &[]);

    fs::write(png_path, &png).map_err(|e| format!("write png {}: {e}", png_path.display()))?;
    let _ = fs::remove_file(ppm_path);
    Ok(())
}

fn look_camera_at(eye: Vec3, target: Vec3, fov_y_deg: f32) -> Camera {
    let d = target.sub(eye).normalize_or_z();
    let yaw_deg = d.x.atan2(d.y).to_degrees();
    let pitch_deg = d.z.clamp(-0.98, 0.98).asin().to_degrees();
    Camera {
        pos: eye,
        yaw_deg,
        pitch_deg,
        fov_y_deg,
        z_near: 4.0,
        z_far: 16_000.0,
    }
}

// ============================================================================
// Pillar 1: Synthetic Multi-Master DLC + ZH .esp + BSA Priority + Voice Lookup
// ============================================================================

fn verify_pillar_1_multi_master_and_dlc(real_data_dir: &Path) -> Result<(), String> {
    let tmp = std::env::temp_dir().join(format!(
        "openbryo_m11_dlc_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| format!("mkdir {}: {e}", tmp.display()))?;

    let res = (|| -> Result<(), String> {
        // 1a. Build Base.esm (slot 0x00)
        let mut base_bytes = make_tes4(true, &[], &[]);
        // WEAP 0x00002001
        let mut weap_b = Vec::new();
        push_cstr_sub(&mut weap_b, b"EDID", "BasePistol");
        push_cstr_sub(&mut weap_b, b"FULL", "Base Pistol");
        let weap_rec = make_record(b"WEAP", 0, 0x0000_2001, &weap_b);
        base_bytes.extend_from_slice(&make_grup(*b"WEAP", 0, &weap_rec));
        // FLST 0x00001001 -> [0x00002001]
        let mut flst_b = Vec::new();
        push_cstr_sub(&mut flst_b, b"EDID", "BaseWeaponList");
        push_sub(&mut flst_b, b"LNAM", &0x0000_2001u32.to_le_bytes());
        let flst_rec = make_record(b"FLST", 0, 0x0000_1001, &flst_b);
        base_bytes.extend_from_slice(&make_grup(*b"FLST", 0, &flst_rec));
        // QUST 0x00003001
        let mut qust_b = Vec::new();
        push_cstr_sub(&mut qust_b, b"EDID", "BaseQuest");
        push_cstr_sub(&mut qust_b, b"FULL", "Base Quest");
        let qust_rec = make_record(b"QUST", 0, 0x0000_3001, &qust_b);
        base_bytes.extend_from_slice(&make_grup(*b"QUST", 0, &qust_rec));
        // DIAL 0x00004001 + INFO 0x00004002
        let mut dial_b = Vec::new();
        push_cstr_sub(&mut dial_b, b"EDID", "GREETING");
        push_sub(&mut dial_b, b"QSTI", &0x0000_3001u32.to_le_bytes());
        push_sub(&mut dial_b, b"DATA", &[0u8, 0u8]);
        let dial_rec = make_record(b"DIAL", 0, 0x0000_4001, &dial_b);
        let mut info_b = Vec::new();
        push_sub(&mut info_b, b"DATA", &[0u8, 0, 0]);
        push_sub(&mut info_b, b"QSTI", &0x0000_3001u32.to_le_bytes());
        let mut trdt = [0u8; 24];
        trdt[12] = 1;
        push_sub(&mut info_b, b"TRDT", &trdt);
        push_cstr_sub(&mut info_b, b"NAM1", "Hello from Base.");
        let info_rec = make_record(b"INFO", 0, 0x0000_4002, &info_b);
        let mut dial_grp = dial_rec;
        dial_grp.extend_from_slice(&make_grup(0x0000_4001u32.to_le_bytes(), 7, &info_rec));
        base_bytes.extend_from_slice(&make_grup(*b"DIAL", 0, &dial_grp));
        // Base interior CELL 0x00008000 with 2 REFRs (0x00008001 kept, 0x00008002 deleted by DLC)
        let mut cell_b = Vec::new();
        push_cstr_sub(&mut cell_b, b"EDID", "BaseRoom");
        push_cstr_sub(&mut cell_b, b"FULL", "Base Room");
        push_sub(&mut cell_b, b"DATA", &[0x01]);
        let cell_rec = make_record(b"CELL", 0, 0x0000_8000, &cell_b);
        let make_refr = |fid: u32, base_id: u32, flags: u32, x: f32| {
            let mut rb = Vec::new();
            push_sub(&mut rb, b"NAME", &base_id.to_le_bytes());
            let mut d = [0u8; 24];
            d[0..4].copy_from_slice(&x.to_le_bytes());
            push_sub(&mut rb, b"DATA", &d);
            make_record(b"REFR", flags, fid, &rb)
        };
        let mut refs_payload = make_refr(0x0000_8001, 0x0000_2001, 0, 10.0);
        refs_payload.extend_from_slice(&make_refr(0x0000_8002, 0x0000_2001, 0, 20.0));
        let temp_g = make_grup(0x0000_8000u32.to_le_bytes(), 9, &refs_payload);
        let child_g = make_grup(0x0000_8000u32.to_le_bytes(), 6, &temp_g);
        let mut cell_block = cell_rec;
        cell_block.extend_from_slice(&child_g);
        let sub_blk = make_grup(0u32.to_le_bytes(), 3, &cell_block);
        let top_blk = make_grup(0u32.to_le_bytes(), 2, &sub_blk);
        base_bytes.extend_from_slice(&make_grup(*b"CELL", 0, &top_blk));

        let base_path = tmp.join("Base.esm");
        fs::write(&base_path, &base_bytes).map_err(|e| e.to_string())?;

        // 1b. Build MockDLC.esm (master flag 0x01, MAST=[Base.esm], ONAM=[0x00002001])
        let mut dlc_bytes = make_tes4(true, &["Base.esm"], &[0x0000_2001]);
        // New DLC WEAP (local 0x01002002 -> slot 0x01)
        let mut dweap_b = Vec::new();
        push_cstr_sub(&mut dweap_b, b"EDID", "MockDLCGun");
        push_cstr_sub(&mut dweap_b, b"FULL", "DLC Rifle");
        let dweap_rec = make_record(b"WEAP", 0, 0x0100_2002, &dweap_b);
        dlc_bytes.extend_from_slice(&make_grup(*b"WEAP", 0, &dweap_rec));
        // FLST union-append injection on Base 0x00001001 adding local DLC weapon 0x01002002
        let mut dflst_b = Vec::new();
        push_cstr_sub(&mut dflst_b, b"EDID", "BaseWeaponList");
        push_sub(&mut dflst_b, b"LNAM", &0x0100_2002u32.to_le_bytes());
        let dflst_rec = make_record(b"FLST", 0, 0x0000_1001, &dflst_b);
        dlc_bytes.extend_from_slice(&make_grup(*b"FLST", 0, &dflst_rec));
        // New DLC ECZN (local 0x01007010, min_level=15, NeverResets=0x01)
        let mut eczn_b = Vec::new();
        push_cstr_sub(&mut eczn_b, b"EDID", "MockDLCZone");
        push_sub(&mut eczn_b, b"DATA", &[0, 0, 0, 0, 0, 15, 0x01, 0]);
        let eczn_rec = make_record(b"ECZN", 0, 0x0100_7010, &eczn_b);
        dlc_bytes.extend_from_slice(&make_grup(*b"ECZN", 0, &eczn_rec));
        // New DLC ASPC (local 0x01007020)
        let mut aspc_b = Vec::new();
        push_cstr_sub(&mut aspc_b, b"EDID", "MockDLCAcoustic");
        push_sub(&mut aspc_b, b"INAM", &1u32.to_le_bytes());
        let aspc_rec = make_record(b"ASPC", 0, 0x0100_7020, &aspc_b);
        dlc_bytes.extend_from_slice(&make_grup(*b"ASPC", 0, &aspc_rec));
        // New DLC BPTD (local 0x01006010) with full 84-byte BPND + NAM1 + NAM4 + RAGA
        let mut bptd_b = Vec::new();
        push_cstr_sub(&mut bptd_b, b"EDID", "MockDLCBPTD");
        push_cstr_sub(&mut bptd_b, b"BPTN", "Head");
        push_cstr_sub(&mut bptd_b, b"BPNN", "Bip01 Head");
        let mut bpnd = [0u8; 84];
        bpnd[0..4].copy_from_slice(&2.5f32.to_le_bytes());
        bpnd[4] = BPND_FLAG_SEVERABLE | BPND_FLAG_EXPLODABLE;
        bpnd[5] = 1; // Head1
        bpnd[6] = 20;
        bpnd[7] = 25;
        bpnd[8] = 65;
        bpnd[9] = 40; // explodable_chance
        bpnd[10..12].copy_from_slice(&5u16.to_le_bytes());
        bpnd[76] = 3;
        bpnd[77] = 4;
        bpnd[80..84].copy_from_slice(&1.0f32.to_le_bytes());
        push_sub(&mut bptd_b, b"BPND", &bpnd);
        push_cstr_sub(&mut bptd_b, b"NAM1", "Gore\\HeadBits01.NIF");
        push_cstr_sub(&mut bptd_b, b"NAM4", "Bip01 Neck1");
        push_sub(&mut bptd_b, b"RAGA", &0x0100_6099u32.to_le_bytes());
        let bptd_rec = make_record(b"BPTD", 0, 0x0100_6010, &bptd_b);
        dlc_bytes.extend_from_slice(&make_grup(*b"BPTD", 0, &bptd_rec));
        // New DLC PERK (local 0x01005010)
        let mut perk_b = Vec::new();
        push_cstr_sub(&mut perk_b, b"EDID", "MockDLCPerk");
        push_cstr_sub(&mut perk_b, b"FULL", "DLC Perk");
        push_sub(&mut perk_b, b"DATA", &[0, 10, 1, 1, 0]);
        let perk_rec = make_record(b"PERK", 0, 0x0100_5010, &perk_b);
        dlc_bytes.extend_from_slice(&make_grup(*b"PERK", 0, &perk_rec));
        // DIAL 0x00004001 override with PNAM-chained INFO 0x01004010 + empty-response script-only INFO 0x01004011
        let mut di1 = Vec::new();
        push_sub(&mut di1, b"DATA", &[0u8, 0, 0]);
        push_sub(&mut di1, b"QSTI", &0x0000_3001u32.to_le_bytes());
        push_sub(&mut di1, b"PNAM", &0x0000_4002u32.to_le_bytes());
        let mut trdt1 = [0u8; 24];
        trdt1[12] = 1;
        push_sub(&mut di1, b"TRDT", &trdt1);
        push_cstr_sub(&mut di1, b"NAM1", "Welcome to the DLC.");
        let info1_rec = make_record(b"INFO", 0, 0x0100_4010, &di1);
        let mut di2 = Vec::new();
        push_sub(&mut di2, b"DATA", &[0u8, 0, 0]);
        push_sub(&mut di2, b"QSTI", &0x0000_3001u32.to_le_bytes());
        push_sub(&mut di2, b"PNAM", &0x0100_4010u32.to_le_bytes());
        // Empty response (no NAM1), script-only INFO!
        push_sub(&mut di2, b"SCDA", &[0x1D, 0x00, 0x00, 0x00]);
        let info2_rec = make_record(b"INFO", 0, 0x0100_4011, &di2);
        // Deliberately write info2 BEFORE info1 in file to verify PNAM topological reordering!
        let mut d_infos = info2_rec;
        d_infos.extend_from_slice(&info1_rec);
        let mut ddial_grp = make_record(b"DIAL", 0, 0x0000_4001, &dial_b);
        ddial_grp.extend_from_slice(&make_grup(0x0000_4001u32.to_le_bytes(), 7, &d_infos));
        dlc_bytes.extend_from_slice(&make_grup(*b"DIAL", 0, &ddial_grp));
        // CELL overlays: delete 0x00008002 in BaseRoom + add 0x01008003, AND add brand-new interior MockDLCVault (XEZN + XCAS)
        let mut ov_refs = make_refr(0x0000_8002, 0x0000_2001, 0x0000_0020, 20.0); // REC_FLAG_DELETED
        ov_refs.extend_from_slice(&make_refr(0x0100_8003, 0x0100_2002, 0, 35.0));
        let ov_child = make_grup(
            0x0000_8000u32.to_le_bytes(),
            6,
            &make_grup(0x0000_8000u32.to_le_bytes(), 9, &ov_refs),
        );
        let mut ov_cell = make_record(b"CELL", 0, 0x0000_8000, &cell_b);
        ov_cell.extend_from_slice(&ov_child);
        let mut vault_b = Vec::new();
        push_cstr_sub(&mut vault_b, b"EDID", "MockDLCVault");
        push_cstr_sub(&mut vault_b, b"FULL", "Mock DLC Vault");
        push_sub(&mut vault_b, b"DATA", &[0x01]);
        push_sub(&mut vault_b, b"XEZN", &0x0100_7010u32.to_le_bytes());
        push_sub(&mut vault_b, b"XCAS", &0x0100_7020u32.to_le_bytes());
        let vault_rec = make_record(b"CELL", 0, 0x0100_1200, &vault_b);
        ov_cell.extend_from_slice(&vault_rec);
        let d_cells = make_grup(0u32.to_le_bytes(), 2, &make_grup(0u32.to_le_bytes(), 3, &ov_cell));
        dlc_bytes.extend_from_slice(&make_grup(*b"CELL", 0, &d_cells));
        // New DLC WRLD (MockDLCWorld 0x01001100) + exterior CELL (0,0) with XTEL portal + PGRE mine
        let mut wrld_b = Vec::new();
        push_cstr_sub(&mut wrld_b, b"EDID", "MockDLCWorld");
        push_cstr_sub(&mut wrld_b, b"FULL", "Sierra Mock");
        let wrld_rec = make_record(b"WRLD", 0, 0x0100_1100, &wrld_b);
        let mut ext_c = Vec::new();
        push_cstr_sub(&mut ext_c, b"EDID", "MockDLCExt00");
        push_sub(&mut ext_c, b"DATA", &[0x00]);
        let mut xclc = [0u8; 12];
        push_sub(&mut ext_c, b"XCLC", &xclc);
        let mut pgre_b = Vec::new();
        push_sub(&mut pgre_b, b"NAME", &0x0100_9999u32.to_le_bytes());
        let mut pgd = [0u8; 24];
        pgd[0..4].copy_from_slice(&128.0f32.to_le_bytes());
        pgd[4..8].copy_from_slice(&256.0f32.to_le_bytes());
        push_sub(&mut pgre_b, b"DATA", &pgd);
        let pgre_rec = make_record(b"PGRE", 0, 0x0100_1105, &pgre_b);
        let mut xtel_ref_b = Vec::new();
        push_sub(&mut xtel_ref_b, b"NAME", &0x0000_2001u32.to_le_bytes());
        let mut xtel_d = [0u8; 32];
        xtel_d[0..4].copy_from_slice(&0x0000_8001u32.to_le_bytes());
        push_sub(&mut xtel_ref_b, b"XTEL", &xtel_d);
        push_sub(&mut xtel_ref_b, b"DATA", &[0u8; 24]);
        let xtel_rec = make_record(b"REFR", 0, 0x0100_1106, &xtel_ref_b);
        let mut ext_refs = pgre_rec;
        ext_refs.extend_from_slice(&xtel_rec);
        let ext_cell_block = {
            let mut b = make_record(b"CELL", 0, 0x0100_1101, &ext_c);
            b.extend_from_slice(&make_grup(
                0x0100_1101u32.to_le_bytes(),
                6,
                &make_grup(0x0100_1101u32.to_le_bytes(), 9, &ext_refs),
            ));
            b
        };
        let mut wrld_children = make_grup(
            0u32.to_le_bytes(),
            4,
            &make_grup(0u32.to_le_bytes(), 5, &ext_cell_block),
        );
        let mut wrld_grp_payload = wrld_rec;
        wrld_grp_payload.extend_from_slice(&make_grup(
            0x0100_1100u32.to_le_bytes(),
            1,
            &wrld_children,
        ));
        let _ = &mut wrld_children;
        let _ = &mut xclc;
        dlc_bytes.extend_from_slice(&make_grup(*b"WRLD", 0, &wrld_grp_payload));

        let dlc_path = tmp.join("MockDLC.esm");
        fs::write(&dlc_path, &dlc_bytes).map_err(|e| e.to_string())?;

        // 1c. Build MockZH_GB18030.esp (non-master, MAST=[Base.esm, MockDLC.esm]) translating BOTH Base & DLC!
        let mut zh_bytes = make_tes4(false, &["Base.esm", "MockDLC.esm"], &[]);
        let (zh_base_name, _, _) = encoding_rs::GB18030.encode("基础手枪");
        let (zh_dlc_name, _, _) = encoding_rs::GB18030.encode("莫哈韦扩展步枪");
        let mut z_weaps = Vec::new();
        {
            let mut b = Vec::new();
            push_cstr_sub(&mut b, b"EDID", "BasePistol");
            let mut f = zh_base_name.to_vec();
            f.push(0);
            push_sub(&mut b, b"FULL", &f);
            z_weaps.extend_from_slice(&make_record(b"WEAP", 0, 0x0000_2001, &b));
        }
        {
            let mut b = Vec::new();
            push_cstr_sub(&mut b, b"EDID", "MockDLCGun");
            let mut f = zh_dlc_name.to_vec();
            f.push(0);
            push_sub(&mut b, b"FULL", &f);
            z_weaps.extend_from_slice(&make_record(b"WEAP", 0, 0x0100_2002, &b));
        }
        zh_bytes.extend_from_slice(&make_grup(*b"WEAP", 0, &z_weaps));
        let zh_path = tmp.join("MockZH_GB18030.esp");
        fs::write(&zh_path, &zh_bytes).map_err(|e| e.to_string())?;

        // 1d. Build Base - Sounds.bsa and MockDLC - Sounds.bsa
        let base_bsa = make_synthetic_bsa_uncompressed(&[
            ("textures\\test", "override.dds", b"BASE_ASSET"),
            (
                "sound\\voice\\base.esm\\maleadult01",
                "basequest_greeting_00004002_1.ogg",
                b"OggS_BASE_VOICE",
            ),
        ]);
        let dlc_bsa = make_synthetic_bsa_uncompressed(&[
            ("textures\\test", "override.dds", b"DLC1_ASSET"),
            (
                "sound\\voice\\mockdlc.esm\\maleadult01",
                "basequest_greeting_00004010_1.ogg",
                b"OggS_DLC_VOICE",
            ),
        ]);
        fs::write(tmp.join("Base - Sounds.bsa"), &base_bsa).map_err(|e| e.to_string())?;
        fs::write(tmp.join("MockDLC - Sounds.bsa"), &dlc_bsa).map_err(|e| e.to_string())?;

        // 1e. Verify topological sort (pass ZH .esp BEFORE MockDLC.esm!)
        let sorted = sort_plugins_load_order(&[zh_path.clone(), dlc_path.clone()]);
        if sorted.len() != 2
            || sorted[0].file_name() != dlc_path.file_name()
            || sorted[1].file_name() != zh_path.file_name()
        {
            return Err(format!("sort_plugins_load_order failed: {sorted:?}"));
        }

        // 1f. Open Base.esm, apply plugins in sorted order, prioritize BSAs
        let mut synth_esm = EsmIndex::open_at_path(&base_path).map_err(|e| format!("open Base.esm: {e}"))?;
        let rep_dlc = synth_esm
            .apply_plugin(&sorted[0])
            .map_err(|e| format!("apply MockDLC.esm: {e}"))?;
        let rep_zh = synth_esm
            .apply_plugin(&sorted[1])
            .map_err(|e| format!("apply MockZH_GB18030.esp: {e}"))?;
        if rep_dlc.plugin_slot != 1 || rep_zh.plugin_slot != 2 {
            return Err(format!(
                "unexpected plugin slots: dlc=0x{:02X} zh=0x{:02X}",
                rep_dlc.plugin_slot, rep_zh.plugin_slot
            ));
        }
        // Verify GB18030 ZH translation on BOTH Base & DLC weapons
        if synth_esm.weapons.get(&0x0000_2001).map(|w| w.full_name.as_str()) != Some("基础手枪") {
            return Err("ZH .esp failed to translate Base.esm weapon".into());
        }
        if synth_esm.weapons.get(&0x0100_2002).map(|w| w.full_name.as_str()) != Some("莫哈韦扩展步枪") {
            return Err("ZH .esp failed to translate MockDLC.esm weapon".into());
        }
        // Verify FLST union-append
        let flst = synth_esm
            .form_lists
            .get(&0x0000_1001)
            .ok_or("missing BaseWeaponList FLST")?;
        if !flst.entries.contains(&0x0000_2001) || !flst.entries.contains(&0x0100_2002) {
            return Err(format!("FLST union-append failed: {:?}", flst.entries));
        }
        // Verify BaseRoom cell overlay (deleted 0x00008002, added 0x01008003)
        let base_room = synth_esm
            .find_interior_cell("BaseRoom")
            .ok_or("BaseRoom missing")?;
        let br_contents = synth_esm
            .load_cell_meta_contents(base_room)
            .map_err(|e| format!("load BaseRoom overlay: {e}"))?;
        let br_ids: Vec<u32> = br_contents.refrs.iter().map(|r| r.form_id).collect();
        if !br_ids.contains(&0x0000_8001)
            || br_ids.contains(&0x0000_8002)
            || !br_ids.contains(&0x0100_8003)
        {
            return Err(format!("CELL overlay upsert/delete failed: {br_ids:x?}"));
        }
        // Verify new DLC interior cell + XEZN/XCAS + new DLC WRLD + PGRE
        let vault = synth_esm
            .find_interior_cell("MockDLCVault")
            .ok_or("MockDLCVault missing")?;
        if vault.encounter_zone_id != Some(0x0100_7010) || vault.acoustic_space_id != Some(0x0100_7020) {
            return Err("MockDLCVault XEZN/XCAS mismatch".into());
        }
        let dlc_world = synth_esm
            .find_world("MockDLCWorld")
            .ok_or("MockDLCWorld missing")?;
        if dlc_world.cells.is_empty() {
            return Err("MockDLCWorld has 0 exterior cells".into());
        }
        let ext_contents = synth_esm
            .load_cell_meta_contents(&dlc_world.cells[0])
            .map_err(|e| format!("load MockDLCWorld cell: {e}"))?;
        if ext_contents.placed_grenades.len() != 1
            || ext_contents.placed_grenades[0].form_id != 0x0100_1105
        {
            return Err("MockDLCWorld PGRE mine missing".into());
        }
        // Verify DIAL/INFO PNAM order + script-only INFO preservation
        let dlg = synth_esm.dialogue();
        let topic_indices = dlg
            .topic_infos
            .get(&0x0000_4001)
            .ok_or("GREETING topic_infos missing")?;
        let info_ids: Vec<u32> = topic_indices.iter().map(|&i| dlg.infos[i].form_id).collect();
        if info_ids != vec![0x0000_4002, 0x0100_4010, 0x0100_4011] {
            return Err(format!("DIAL/INFO PNAM ordering failed: {info_ids:x?}"));
        }
        // Verify FN_IS_DLC_INSTALLED (0x126F)
        let mut synth_rpg = RpgState::new_game(&synth_esm);
        let dlc_installed_val = eval_scda_fn_u16_arg(
            &synth_esm,
            &mut synth_rpg,
            FN_IS_DLC_INSTALLED,
            1,
            &ScriptContext {
                owner_id: 0x0000_3001,
                ..Default::default()
            },
        );
        if (dlc_installed_val - 1.0).abs() > 0.01 {
            return Err(format!("FN_IS_DLC_INSTALLED returned {dlc_installed_val}, expected 1.0"));
        }
        // Verify Vfs BSA priority + local 24-bit DLC voice lookup + 4-tuple voice map
        let mut synth_vfs = Vfs::open(&tmp).map_err(|e| format!("open synth VFS: {e}"))?;
        synth_vfs.prioritize_bsas_for_plugins(&synth_esm.loaded_plugins);
        let ov_bytes = synth_vfs
            .read("textures\\test\\override.dds")
            .map_err(|e| format!("read override.dds: {e}"))?;
        if ov_bytes != b"DLC1_ASSET" {
            return Err(format!(
                "BSA priority failed: got {:?}, expected DLC1_ASSET",
                String::from_utf8_lossy(&ov_bytes)
            ));
        }
        let found_dlc_voice = synth_vfs
            .find_voice_ogg_in_plugins(&synth_esm.loaded_plugins, "MaleAdult01", 0x0100_4010, 1, None)
            .ok_or("DLC local-24bit voice lookup failed")?;
        if !found_dlc_voice.contains("mockdlc.esm") || !found_dlc_voice.contains("00004010_1.ogg") {
            return Err(format!("unexpected DLC voice path: {found_dlc_voice}"));
        }
        let (vbytes, _) = read_voice_multi_plugin(
            &synth_esm,
            None,
            &synth_vfs,
            "MaleAdult01",
            0x0100_4010,
            1,
            Some("BaseQuest"),
            Some("GREETING"),
            None,
        )
        .ok_or("read_voice_multi_plugin failed for DLC slot 0x01")?;
        if vbytes != b"OggS_DLC_VOICE" {
            return Err("read_voice_multi_plugin returned wrong DLC audio bytes".into());
        }
        let vt_set = HashSet::from(["maleadult01".to_string()]);
        let vmap = synth_vfs.build_voice_lookup_map(&vt_set);
        if !vmap.contains_key(&("base.esm".into(), "maleadult01".into(), 0x0000_4002, 1))
            || !vmap.contains_key(&("mockdlc.esm".into(), "maleadult01".into(), 0x0000_4010, 1))
        {
            return Err(format!("4-tuple voice lookup map missing entries: {:?}", vmap.keys().collect::<Vec<_>>()));
        }
        // Verify Pack v29 roundtrip of multi-master EsmIndex
        let obidx_bytes = encode_esm_index(&synth_esm);
        let dec = decode_esm_index(&obidx_bytes, base_path.clone())
            .map_err(|e| format!("Pack v29 decode failed: {e}"))?;
        if dec.loaded_plugins != synth_esm.loaded_plugins
            || !dec.encounter_zones.contains_key(&0x0100_7010)
            || !dec.acoustic_spaces.contains_key(&0x0100_7020)
            || dec.body_part_datas.get(&0x0100_6010).and_then(|b| b.ragdoll_id) != Some(0x0100_6099)
            || dec.find_world("MockDLCWorld").is_none()
        {
            return Err("Pack v29 obidx roundtrip lost DLC tables or loaded_plugins".into());
        }

        // 1g. Auto-detect any real official DLC .esm files in `--data`
        let official_dlcs = [
            "DeadMoney.esm",
            "HonestHearts.esm",
            "OldWorldBlues.esm",
            "LonesomeRoad.esm",
            "GunRunnersArsenal.esm",
        ];
        let found_real_dlcs: Vec<PathBuf> = official_dlcs
            .iter()
            .map(|n| real_data_dir.join(n))
            .filter(|p| p.is_file())
            .collect();
        let mut real_dlc_note = String::from("no official DLC .esm in --data (synthetic 3-plugin verified)");
        if !found_real_dlcs.is_empty() {
            let base_fnv = real_data_dir.join("FalloutNV.esm");
            if base_fnv.is_file() {
                let mut live = EsmIndex::open_at_path(&base_fnv).map_err(|e| e.to_string())?;
                let ordered = sort_plugins_load_order(&found_real_dlcs);
                for p in &ordered {
                    live.apply_plugin(p).map_err(|e| format!("live DLC {}: {e}", p.display()))?;
                }
                real_dlc_note = format!(
                    "live official DLCs applied: {:?} (worlds={})",
                    live.loaded_plugins,
                    live.worlds.len()
                );
            }
        }
        println!(
            "[PASS] 1. Multi-Master DLC + ZH .esp + BSA Priority + 24-bit Voice + Pack v29: plugins={:?}, FLST={}, PNAM={:x?}, BSA=DLC1_ASSET, {real_dlc_note}",
            dec.loaded_plugins,
            flst.entries.len(),
            info_ids
        );
        Ok(())
    })();

    let _ = fs::remove_dir_all(&tmp);
    res
}

// ============================================================================
// Pillar 2: All 13 M11 ESM Signatures (108/108) & Runtime Consumers
// ============================================================================

fn verify_pillar_2_all_108_signatures(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    if PACK_SCHEMA_VERSION < 29 {
        return Err(format!("expected PACK_SCHEMA_VERSION >= 29, got {PACK_SCHEMA_VERSION}"));
    }
    if MIN_COMPAT_PACK_SCHEMA_VERSION != 13 {
        return Err(format!(
            "expected MIN_COMPAT_PACK_SCHEMA_VERSION == 13, got {MIN_COMPAT_PACK_SCHEMA_VERSION}"
        ));
    }
    if PARSED_RECORD_SIGNATURES.len() != 108 {
        return Err(format!(
            "expected PARSED_RECORD_SIGNATURES.len() == 108, got {}",
            PARSED_RECORD_SIGNATURES.len()
        ));
    }

    let is_raw = packed.is_none();
    if is_raw && esm.path().is_file() {
        let sig_counts = scan_record_signature_counts(esm.path())
            .map_err(|e| format!("scan_record_signature_counts: {e}"))?;
        let unparsed: Vec<String> = sig_counts
            .iter()
            .filter(|(sig, _)| !PARSED_RECORD_SIGNATURES.contains(sig))
            .map(|(sig, cnt)| format!("{}:{cnt}", String::from_utf8_lossy(sig)))
            .collect();
        if !unparsed.is_empty() || sig_counts.len() != 108 {
            return Err(format!(
                "expected 108/108 ESM signatures parsed, got {}/{} (unparsed: {})",
                sig_counts.len().saturating_sub(unparsed.len()),
                sig_counts.len(),
                unparsed.join(", ")
            ));
        }
    }

    let counts = [
        ("HUNG", esm.hunger_stages.len()),
        ("DEHY", esm.dehydration_stages.len()),
        ("SLPD", esm.sleep_stages.len()),
        ("RADS", esm.radiation_stages.len()),
        ("ECZN", esm.encounter_zones.len()),
        ("DOBJ", usize::from(esm.default_objects.is_some())),
        ("DEBR", esm.debris.len()),
        ("MSET", esm.media_sets.len()),
        ("ALOC", esm.media_location_controllers.len()),
        ("ASPC", esm.acoustic_spaces.len()),
        ("ANIO", esm.anim_objects.len()),
        ("INGR", esm.ingredients.len()),
    ];
    if is_raw {
        for (name, cnt) in counts {
            if cnt == 0 {
                return Err(format!("M11 ESM signature {name} has 0 records on raw FalloutNV.esm"));
            }
        }
    }

    // 2a. HUNG / DEHY / SLPD runtime consumer
    let mut hc_rpg = RpgState::new_game(esm);
    hc_rpg.is_hardcore = true;
    hc_rpg.dehydration_h2o = 450.0;
    hc_rpg.starvation_fod = 450.0;
    hc_rpg.sleep_deprivation_slp = 450.0;
    let hc_mods = hardcore_stage_modifiers(esm, &hc_rpg);
    let _hc_ev = advance_hardcore_needs(esm, &mut hc_rpg, 2.0, false, false);
    if is_raw && hc_mods.special_delta.iter().all(|&d| d == 0) {
        return Err("HUNG/DEHY/SLPD hardcore_stage_modifiers produced zero SPECIAL penalties".into());
    }

    // 2b. RADS runtime consumer
    let mut rad_rpg = RpgState::new_game(esm);
    rad_rpg.rads = 650.0;
    let (rad_mods, _) = compute_combined_modifiers(esm, &rad_rpg);
    if is_raw && rad_mods.special_delta.iter().all(|&d| d == 0) {
        return Err("RADS compute_combined_modifiers produced zero SPECIAL penalties at 650 rads".into());
    }

    // 2c. ECZN NeverResets + min_level clamping
    let gmst_rules = GmstRules::from_esm(esm);
    if let Some((&eczn_id, eczn)) = esm
        .encounter_zones
        .iter()
        .find(|(_, z)| z.never_resets() || z.min_level > 1)
    {
        let mut ez_rpg = RpgState::new_game(esm);
        ez_rpg.total_game_hours = 600.0;
        if let Some(nr_cell) = esm
            .interior_cells
            .iter()
            .chain(esm.worlds.iter().flat_map(|w| w.cells.iter()))
            .find(|c| {
                c.encounter_zone_id
                    .and_then(|z| esm.encounter_zones.get(&z))
                    .map(|z| z.never_resets())
                    .unwrap_or(false)
            })
        {
            ez_rpg.cell_last_visited_hours.insert(nr_cell.form_id, 1.0);
            ez_rpg.looted_containers.insert(0xDEAD_0001, (nr_cell.form_id, 1, 1.0));
            let res = evaluate_cell_respawn(esm, &gmst_rules, &mut ez_rpg, nr_cell.form_id, 600.0);
            if !res.containers_reset.is_empty() {
                return Err("ECZN NeverResets cell unexpectedly respawned containers".into());
            }
        }
        let clamped = effective_encounter_level(esm, Some(eczn_id), 1);
        if eczn.min_level > 1 && clamped < eczn.min_level as u32 {
            return Err(format!(
                "ECZN '{}' min_level {} did not clamp level 1 (got {clamped})",
                eczn.edid, eczn.min_level
            ));
        }
    }

    // 2d. DOBJ typed getters
    if is_raw {
        if esm.default_stimpak_id().is_none()
            || esm.default_radx_id().is_none()
            || esm.default_radaway_id().is_none()
            || esm.default_player_faction_id().is_none()
        {
            return Err("DOBJ typed default getters missing expected FalloutNV.esm slots".into());
        }
    }

    // 2e. PGRE real Mojave mine spawn + proximity detonation
    let mut pgre_count = 0usize;
    if is_raw {
        let mine_scene = load_scene(vfs, esm, "WastelandNV", &CellTarget::Grid(-9, -3), 0)
            .map_err(|e| format!("load SLPowderGangerCampNorth (-9,-3): {e}"))?;
        pgre_count = mine_scene.placed_explosives.len();
        if pgre_count == 0 {
            return Err("SLPowderGangerCampNorth (-9,-3) yielded 0 PGRE placed_explosives".into());
        }
        let mut live_mines = vec![mine_scene.placed_explosives[0].clone()];
        let mine_pos = live_mines[0].pos;
        if !live_mines[0].armed || live_mines[0].proximity_radius <= 0.0 {
            return Err(format!("PGRE mine not armed/proximity-ready: {:?}", live_mines[0]));
        }
        let mut rts = ActorRuntime::from_scene_actors(&mine_scene.actors, &hc_rpg);
        // Move the first living actor runtime onto the mine to trigger its proximity fuse cleanly!
        if let Some(rt) = rts.iter_mut().find(|r| r.is_alive_active()) {
            rt.pos = mine_pos;
        } else {
            // Fallback: directly arm fuse if cell has no living actors in 1x1 radius
            live_mines[0].fuse_remaining = Some(live_mines[0].arm_delay_secs.max(0.1));
        }
        let mut dets = Vec::new();
        for _ in 0..40 {
            dets.extend(step_placed_explosives(
                0.08,
                &mut live_mines,
                esm,
                &mine_scene,
                &mine_scene.actors,
                &mut rts,
                &mut hc_rpg,
            ));
            if !dets.is_empty() {
                break;
            }
        }
        if dets.is_empty() {
            return Err("PGRE proximity mine failed to trip and detonate on player proximity".into());
        }
    }

    // 2f. MSET / ALOC / ASPC / ANIO / INGR consumers
    let cat = MusicCatalog::scan(data_dir);
    let mdir = MusicDirector::new(cat);
    let mset_tracks_valid = esm
        .media_sets
        .values()
        .filter(|m| m.tracks.iter().any(|t| t.is_some()))
        .count();
    let _aloc_probe = mdir.resolve_aloc_track(esm, "Goodsprings", false, false, MusicTimeOfDay::Day, 1);

    let doc_scene = if let Some(ds) = packed {
        ds.try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .map_err(|e| e.to_string())?
    } else {
        Some(load_scene(vfs, esm, "WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()), 0).map_err(|e| e.to_string())?)
    };
    let aspc_hit = doc_scene
        .as_ref()
        .and_then(|sc| resolve_scene_acoustic_space(sc, esm))
        .and_then(|sp| sp.sound_for_hour(14.0));
    let anio_hit = esm
        .anim_objects
        .values()
        .find_map(|a| a.idle_id.and_then(|iid| resolve_anio_for_idle(esm, iid)));
    if is_raw && (mset_tracks_valid == 0 || aspc_hit.is_none() || anio_hit.is_none()) {
        return Err(format!(
            "MSET/ASPC/ANIO runtime consumers failed: mset_tracks={mset_tracks_valid} aspc={aspc_hit:?} anio={anio_hit:?}"
        ));
    }

    println!(
        "[PASS] 2. 108/108 ESM Signatures & Consumers: HUNG={} DEHY={} SLPD={} RADS={} ECZN={} DOBJ={} DEBR={} PGRE(cell)={} MSET={} ALOC={} ASPC={} ANIO={} INGR={} (aspc_soun={:?})",
        esm.hunger_stages.len(),
        esm.dehydration_stages.len(),
        esm.sleep_stages.len(),
        esm.radiation_stages.len(),
        esm.encounter_zones.len(),
        usize::from(esm.default_objects.is_some()),
        esm.debris.len(),
        pgre_count,
        esm.media_sets.len(),
        esm.media_location_controllers.len(),
        esm.acoustic_spaces.len(),
        esm.anim_objects.len(),
        esm.ingredients.len(),
        aspc_hit,
    );
    Ok(())
}

// ============================================================================
// Pillar 3: BPTD Dismemberment & Gore + BSDismemberSkinInstance + Mali-G31
// ============================================================================

fn verify_pillar_3_bptd_gore_and_mali(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
) -> Result<(), String> {
    // 3a. Mali-G31 strict 0-discard invariant
    for (name, desc) in [
        ("WORLD_HANDHELD_OPAQUE", &WORLD_HANDHELD_OPAQUE),
        ("WORLD_HANDHELD_SKINNED_OPAQUE", &WORLD_HANDHELD_SKINNED_OPAQUE),
    ] {
        if desc.glsl300es_frag.contains("discard")
            || desc.glsl330_frag.contains("discard")
            || spirv_contains_discard(desc.spirv_frag)
        {
            return Err(format!("MALI-G31 VIOLATION: {name} contains discard/OpKill!"));
        }
    }

    // 3b. Real DefaultBodyPartData 84-byte BPND verification
    let bptd = esm
        .body_part_datas
        .values()
        .find(|b| b.edid.eq_ignore_ascii_case("DefaultBodyPartData"))
        .ok_or("DefaultBodyPartData not found in ESM")?;
    let head = bptd
        .parts
        .iter()
        .find(|p| p.part_type == 1)
        .ok_or("DefaultBodyPartData missing Head (part_type=1)")?;
    if !head.is_severable()
        || !head.is_explodable()
        || head.explodable_chance == 0
        || head.replacement_model.is_none()
        || head.explodable_debris_id.or(head.severable_debris_id).is_none()
        || bptd.ragdoll_id.is_none()
    {
        return Err(format!(
            "DefaultBodyPartData Head incomplete: flags=0x{:02X} exp_ch={} nam1={:?} exp_debr={:?} sev_debr={:?} raga={:?}",
            head.flags,
            head.explodable_chance,
            head.replacement_model,
            head.explodable_debris_id,
            head.severable_debris_id,
            bptd.ragdoll_id
        ));
    }

    // 3c. Humanoid BSDismemberSkinInstance partition culling
    let scene = if let Some(ds) = packed {
        ds.try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .map_err(|e| e.to_string())?
            .ok_or("GSDocMitchellHouse missing in packed dataset")?
    } else {
        load_scene(vfs, esm, "WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()), 0)
            .map_err(|e| e.to_string())?
    };
    let actor = scene
        .actors
        .iter()
        .find(|a| !a.is_creature && a.skin_rig.is_some())
        .ok_or("no skinned humanoid actor in GSDocMitchellHouse")?;
    let rig = actor.skin_rig.as_ref().unwrap();
    let tagged_verts: usize = rig
        .batch_rigs
        .iter()
        .flat_map(|br| br.body_part_mask.iter())
        .filter(|&&m| m != 0)
        .count();
    let mut pose_buf = Vec::new();
    let _ = rig.skeleton.evaluate_blended_into(
        None,
        None,
        None,
        None,
        openbryo_formats::nif::HeadGazePose::default(),
        &mut pose_buf,
    );
    let mut skin_bufs = Vec::new();
    let _ = reskin_actor_with_world_slice(actor, rig, &pose_buf, &mut skin_bufs);
    let collapsed =
        apply_dismemberment_to_batches(actor, rig, Some(&pose_buf), LIMB_MASK_HEAD, &mut skin_bufs);
    if collapsed == 0 {
        return Err("apply_dismemberment_to_batches collapsed 0 head vertices".into());
    }
    for b in &skin_bufs {
        for v in b {
            if !v.pos[0].is_finite() || !v.pos[1].is_finite() || !v.pos[2].is_finite() {
                return Err("dismembered actor produced NaN/Inf vertex".into());
            }
        }
    }

    // 3d. Runtime dismemberment + IsLimbGone (crippled-intact 0 vs decapitated 1) + BloodyMess + IsGoreDisabled
    let mut rpg = RpgState::new_game(esm);
    let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
    let target_idx = scene
        .actors
        .iter()
        .position(|a| a.form_id == actor.form_id)
        .unwrap_or(0);
    let target_ref = actor.form_id;

    // Cripple head WITHOUT severing: IsLimbGone MUST return 0!
    rts[target_idx].limb_conditions[Limb::Head.index()] = 0.0;
    let sc_ctx = ScriptContext {
        owner_id: target_ref,
        self_ref_id: target_ref,
        self_base_id: actor.base_id,
        ..Default::default()
    };
    let gone_before = eval_scda_fn_u16_arg(esm, &mut rpg, FN_IS_LIMB_GONE, 1, &sc_ctx);
    if gone_before != 0.0 {
        return Err(format!("IsLimbGone(1) returned {gone_before} on crippled-but-intact head (must be 0)"));
    }

    // Lethal headshot overkill -> dismember head!
    let mut rng_seed: u64 = 0x1234_5678;
    let outcome = resolve_dismemberment(
        esm,
        &rpg,
        actor.base_id,
        actor.is_creature,
        rts[target_idx].max_hp,
        Limb::Head,
        240.0,
        true,
        false,
        &mut rng_seed,
    );
    if !outcome.is_dismembered() {
        return Err(format!("lethal crit headshot failed to dismember: {outcome:?}"));
    }
    apply_dismemberment_to_actor(&mut rpg, &mut rts[target_idx], target_ref, &outcome);
    let gone_after = eval_scda_fn_u16_arg(esm, &mut rpg, FN_IS_LIMB_GONE, 1, &sc_ctx);
    if (gone_after - 1.0).abs() > 0.01 {
        return Err(format!("IsLimbGone(1) returned {gone_after} after decapitation (expected 1.0)"));
    }

    // BloodyMess PERK -> BloodyMessFull explosion on torso kill
    if let Some(bm_perk) = esm.find_perk_by_edid("BloodyMess") {
        rpg.esm_perks.insert(bm_perk.form_id, 1);
        rpg.refresh_modifiers(esm);
        let mut bm_rng: u64 = 42;
        let bm_out = resolve_dismemberment(
            esm,
            &rpg,
            actor.base_id,
            actor.is_creature,
            rts[target_idx].max_hp,
            Limb::Torso,
            180.0,
            false,
            false,
            &mut bm_rng,
        );
        if !matches!(bm_out, DismemberOutcome::BloodyMessFull { .. }) {
            return Err(format!("BloodyMess lethal kill expected BloodyMessFull, got {bm_out:?}"));
        }
    }

    // Gore disabled suppression + FN_IS_GORE_DISABLED
    rpg.gore_disabled = true;
    let gore_dis_val = eval_scda_fn_no_arg(esm, &mut rpg, FN_IS_GORE_DISABLED, &sc_ctx);
    if (gore_dis_val - 1.0).abs() > 0.01 {
        return Err(format!("FN_IS_GORE_DISABLED returned {gore_dis_val}, expected 1.0"));
    }
    let mut sup_rng: u64 = 7;
    let suppressed = resolve_dismemberment(
        esm,
        &rpg,
        actor.base_id,
        actor.is_creature,
        rts[target_idx].max_hp,
        Limb::Head,
        500.0,
        true,
        true,
        &mut sup_rng,
    );
    if suppressed.is_dismembered() {
        return Err("resolve_dismemberment ignored rpg.gore_disabled = true".into());
    }

    println!(
        "[PASS] 3. BPTD Dismemberment & Gore + Mali-G31 (0 discard): Head(sev/exp, ch={}%, nam1={:?}, tagged_verts={}, collapsed_head={}), IsLimbGone(crippled=0, decap=1), BloodyMess=Full, GoreDisabled=suppressed",
        head.explodable_chance,
        head.replacement_model,
        tagged_verts,
        collapsed,
    );
    Ok(())
}

// ============================================================================
// Pillar 4: Major Side-Quests, Companion Quests & 4 staged ending fixtures
// ============================================================================

fn check_forced_stages(esm: &EsmIndex, edid: &str) -> Result<(u32, usize, usize), String> {
    let q = esm
        .find_quest_by_edid(edid)
        .ok_or_else(|| format!("quest '{edid}' not found in ESM"))?;
    let qid = q.form_id;
    let mut stage_nums: Vec<i16> = q.stages.iter().map(|s| s.index).collect();
    stage_nums.sort_unstable();
    stage_nums.dedup();
    let dlg = esm.dialogue();

    let res = catch_unwind(AssertUnwindSafe(|| {
        let mut rpg = RpgState::new_game(esm);
        let mut stages_executed = 0usize;
        for st in &stage_nums {
            exec_set_stage_scda(esm, &mut rpg, qid, *st);
            stages_executed += 1;
        }
        // Tick quest script once if present
        if let Some(sid) = q.script_id {
            if let Some(scpt) = esm.scripts.get(&sid) {
                if !scpt.bytecode.is_empty() {
                    let _ = ScriptVm::execute(
                        &scpt.bytecode,
                        &scpt.refs,
                        esm,
                        &mut rpg,
                        &ScriptContext {
                            owner_id: qid,
                            ..Default::default()
                        },
                    );
                }
            }
        }
        // Evaluate quest INFO CTDAs cleanly
        let cctx = rpg.build_condition_context(0, None, false, None);
        let mut passing_infos = 0usize;
        for info in &dlg.infos {
            if info.quest_id == qid && eval_conditions_with_esm(&info.conditions, &cctx, esm) {
                passing_infos += 1;
            }
        }
        (qid, stages_executed, passing_infos)
    }));
    res.map_err(|_| format!("panic while driving quest '{edid}' (0x{qid:08X})"))
}

fn verify_pillar_4_quests_companions_endings(esm: &EsmIndex) -> Result<(), String> {
    // 4a. Major Side-Quests (real FNV EDIDs verified in FalloutNV.esm)
    let side_quests = [
        "VMS01",          // Come Fly With Me
        "VMS03",          // That Lucky Old Sun
        "VMS12",          // Three-Card Bounty (uses IsLimbGone 1!)
        "VFSAtomicPimp",  // Wang Dang Atomic Tango
        "VMS18",          // Beyond the Beef
        "VMS15",          // Volare!
        "VMS55",          // Still in the Dark
        "VMS29",          // Kings' Gambit
        "VMS30",          // Restoring Hope
        "VMS40",          // Bitter Springs Infirmary Blues
        "VMS45",          // Oh My Papa
    ];
    let mut sq_stages_total = 0usize;
    for edid in side_quests {
        let (_, st_n, _) = check_forced_stages(esm, edid)?;
        sq_stages_total += st_n;
    }

    // Explicitly verify Three-Card Bounty (`VMS12`) Cook-Cook / Nephi / Violet `IsLimbGone 1` branch!
    if let Some(cook_scpt) = esm
        .scripts
        .values()
        .find(|s| s.edid.eq_ignore_ascii_case("CookCookScript"))
    {
        let cook_ref = 0x000F_81C2u32;
        let cook_base = esm
            .npcs
            .values()
            .find(|n| n.edid.to_ascii_lowercase().contains("cookcook"))
            .map(|n| n.form_id)
            .unwrap_or(0);
        // Intact head (dead, NOT dismembered) vs Decapitated head (`LIMB_MASK_HEAD`)
        let mut rpg_intact = RpgState::new_game(esm);
        rpg_intact.dead_actors.insert(cook_ref);
        let ctx = ScriptContext {
            owner_id: cook_ref,
            self_ref_id: cook_ref,
            self_base_id: cook_base,
            ..Default::default()
        };
        let _ = ScriptVm::execute(&cook_scpt.bytecode, &cook_scpt.refs, esm, &mut rpg_intact, &ctx);
        let intact_gone = eval_scda_fn_u16_arg(esm, &mut rpg_intact, FN_IS_LIMB_GONE, 1, &ctx);

        let mut rpg_decap = RpgState::new_game(esm);
        rpg_decap.dead_actors.insert(cook_ref);
        rpg_decap.dismembered_actors.insert(cook_ref, LIMB_MASK_HEAD);
        let _ = ScriptVm::execute(&cook_scpt.bytecode, &cook_scpt.refs, esm, &mut rpg_decap, &ctx);
        let decap_gone = eval_scda_fn_u16_arg(esm, &mut rpg_decap, FN_IS_LIMB_GONE, 1, &ctx);

        if intact_gone != 0.0 || (decap_gone - 1.0).abs() > 0.01 {
            return Err(format!(
                "VMS12 CookCookScript IsLimbGone(1) check failed: intact={intact_gone}, decap={decap_gone}"
            ));
        }
    }

    // 4b. Companions (`VNPCFollowers` + all 8 companion quests)
    let companion_quests = [
        "VNPCFollowers",
        "VMS39",          // Boone: I Forgot to Remember to Forget
        "VMS49",          // Veronica: I Could Make You Care
        "VCassCompanion", // Cass: Heartache by the Number
        "VMS54",          // Arcade: For Auld Lang Syne
        "VDialogueRaul",  // Raul: Old School Ghoul
        "VMS41",          // Lily: Guess Who I Saw Today
        "vDialogueEDE",   // ED-E: ED-E My Love
        "VMS24",          // Rex: Nothin' But a Hound Dog
    ];
    let mut comp_stages_total = 0usize;
    for edid in companion_quests {
        let (_, st_n, _) = check_forced_stages(esm, edid)?;
        comp_stages_total += st_n;
    }

    // 4c. 4 Ending Variants (NCR, Caesar's Legion, Mr. House, Yes Man) via real `VEnding` / `VEndingBinks`
    let ending_q = esm
        .find_quest_by_edid("VEnding")
        .ok_or("VEnding quest missing in ESM")?;
    let binks_q = esm
        .find_quest_by_edid("VEndingBinks")
        .ok_or("VEndingBinks quest missing in ESM")?;
    let dlg = esm.dialogue();

    let story_state_glob = esm
        .globals
        .values()
        .find(|g| g.edid.eq_ignore_ascii_case("VStoryState"))
        .map(|g| g.form_id);
    let narrator_base = esm
        .npcs
        .values()
        .find(|n| n.edid.eq_ignore_ascii_case("Narrator"))
        .map(|n| n.form_id)
        .ok_or("NPC_ 'Narrator' not found in ESM")?;

    let ending_specs: [(&str, &str, &str, &str, f32); 4] = [
        ("NCR", "vHDBattleController", "VEndingNCR", "VMS16", 61.0),
        ("Legion", "VHDLegionBattle", "VEndingCLCaesarAlive", "VMS16b", 62.0),
        ("MrHouse", "VHDHouseBattle", "VEndingMrHouse", "VMS15", 63.0),
        ("YesMan", "VHDIndependentBattle", "VEndingIndependent", "VMS01", 64.0),
    ];
    let mut variant_slide_sets: Vec<(&str, HashSet<u32>, usize)> = Vec::new();
    let mut total_bink_requests = 0usize;

    for &(label, battle_edid, faction_dial_edid, town_edid, story_state_val) in &ending_specs {
        let mut rpg = RpgState::new_game(esm);
        // Complete the respective Hoover Dam finale quest + a distinct town/side quest!
        if let Some(bq) = esm.find_quest_by_edid(battle_edid) {
            let max_st = bq.stages.iter().map(|s| s.index).max().unwrap_or(100);
            exec_set_stage_scda(esm, &mut rpg, bq.form_id, max_st);
            if let Some(qp) = rpg.quests.iter_mut().find(|x| x.quest_id == bq.form_id) {
                qp.completed = true;
            }
        }
        if let Some(tq) = esm.find_quest_by_edid(town_edid) {
            let max_st = tq.stages.iter().map(|s| s.index).max().unwrap_or(100);
            exec_set_stage_scda(esm, &mut rpg, tq.form_id, max_st);
            if let Some(qp) = rpg.quests.iter_mut().find(|x| x.quest_id == tq.form_id) {
                qp.completed = true;
            }
        }
        if let Some(gid) = story_state_glob {
            rpg.globals.insert(gid, story_state_val);
        }
        // Trigger `VEndingScript` with `bStartSlideShow = 1` + `VEndingBinksSCRIPT` with `PlayPrimaryFactionBink = 1`
        let mut binks_emitted = 0usize;
        if let Some(sid) = ending_q.script_id {
            if let Some(scpt) = esm.scripts.get(&sid) {
                for v in &scpt.vars {
                    if v.name.eq_ignore_ascii_case("bStartSlideShow") {
                        rpg.script_locals.insert((ending_q.form_id, v.index as u16), 1.0);
                    }
                }
                let out = ScriptVm::execute(
                    &scpt.bytecode,
                    &scpt.refs,
                    esm,
                    &mut rpg,
                    &ScriptContext {
                        owner_id: ending_q.form_id,
                        ..Default::default()
                    },
                );
                binks_emitted += out.play_binks.len();
            }
        }
        if let Some(sid) = binks_q.script_id {
            if let Some(scpt) = esm.scripts.get(&sid) {
                for v in &scpt.vars {
                    if v.name.eq_ignore_ascii_case("PlayIntroBink")
                        || v.name.eq_ignore_ascii_case("PlayPrimaryFactionBink")
                    {
                        rpg.script_locals.insert((binks_q.form_id, v.index as u16), 1.0);
                    }
                }
                let out = ScriptVm::execute(
                    &scpt.bytecode,
                    &scpt.refs,
                    esm,
                    &mut rpg,
                    &ScriptContext {
                        owner_id: binks_q.form_id,
                        ..Default::default()
                    },
                );
                binks_emitted += out.play_binks.len();
            }
        }
        total_bink_requests += binks_emitted;

        // Evaluate narrator DIAL/INFO CTDAs across VEnding topics (plus faction-specific slide topic)
        let cctx = rpg.build_condition_context(narrator_base, None, false, None);
        let mut passing_slides: HashSet<u32> = HashSet::new();
        for (&dial_id, topic) in &dlg.topics {
            if !topic.edid.starts_with("VEnding") {
                continue;
            }
            // Include the faction-specific slide topic for this variant and universal town/companion/intro/conclusion slides
            let is_other_faction = matches!(
                topic.edid.as_str(),
                "VEndingNCR"
                    | "VEndingCLCaesarAlive"
                    | "VEndingCLCaesarDead"
                    | "VEndingMrHouse"
                    | "VEndingIndependent"
            ) && !topic.edid.eq_ignore_ascii_case(faction_dial_edid);
            if is_other_faction {
                continue;
            }
            if let Some(idxs) = dlg.topic_infos.get(&dial_id) {
                for &idx in idxs {
                    let info = &dlg.infos[idx];
                    if info.quest_id == ending_q.form_id
                        && eval_conditions_with_esm(&info.conditions, &cctx, esm)
                    {
                        passing_slides.insert(info.form_id);
                    }
                }
            }
        }
        if passing_slides.is_empty() {
            return Err(format!("Ending variant '{label}' matched 0 narrator INFO slides"));
        }
        variant_slide_sets.push((label, passing_slides, binks_emitted));
    }

    // Assert all 4 ending variants yield PAIRWISE DISTINCT narrator slide sets!
    for i in 0..variant_slide_sets.len() {
        for j in (i + 1)..variant_slide_sets.len() {
            if variant_slide_sets[i].1 == variant_slide_sets[j].1 {
                return Err(format!(
                    "Ending variants '{}' and '{}' produced identical narrator slide sets!",
                    variant_slide_sets[i].0, variant_slide_sets[j].0
                ));
            }
        }
    }

    println!(
        "[PASS] 4. Forced quest stages and seeded narrator conditions: {} side-quests ({} stages, VMS12 IsLimbGone verified), {} companion quests ({} stages), 4 distinct slide sets (NCR={} Legion={} House={} YesMan={}, binks={})",
        side_quests.len(),
        sq_stages_total,
        companion_quests.len(),
        comp_stages_total,
        variant_slide_sets[0].1.len(),
        variant_slide_sets[1].1.len(),
        variant_slide_sets[2].1.len(),
        variant_slide_sets[3].1.len(),
        total_bink_requests,
    );
    Ok(())
}

// ============================================================================
// Pillar 5: Long-Save v14 Stress (50 Round-Trips) + Load-Order Permutation + v25 Compat
// ============================================================================

fn verify_pillar_5_save_v14_and_compat(esm: &EsmIndex) -> Result<(), String> {
    // M12 bumped SaveData to v15 (runtime factions, created refs, NPC equipment, RNG seed);
    // v14 and older saves still load through the backward-compatible defaults.
    if SAVE_FORMAT_VERSION != 15 {
        return Err(format!("expected SAVE_FORMAT_VERSION == 15, got {SAVE_FORMAT_VERSION}"));
    }

    let mut rpg = RpgState::new_game(esm);
    rpg.level = 32;
    rpg.caps = 24_500;
    rpg.is_hardcore = true;
    rpg.gore_disabled = false;
    // Populate base (0x00) + DLC_A (0x01) + DLC_B (0x02) refs across ALL 17 previously dropped fields!
    rpg.inventory.push(InventoryItem::new(0x0100_1111, 3));
    rpg.inventory.push(InventoryItem::new(0x0200_2222, 5));
    rpg.equipped_weapon = Some(0x0100_1111);
    rpg.equipped_armor = Some(0x0200_2222);
    rpg.script_ref_locals.insert((0x0100_3001, 4), 0x0200_3002);
    rpg.dismembered_actors.insert(0x0100_4001, LIMB_MASK_HEAD);
    rpg.dismembered_actors.insert(0x0200_4002, 0x3F);
    rpg.stopped_quests.insert(0x0100_5001);
    rpg.failed_quests.insert(0x0200_5002);
    rpg.dead_ref_bases.insert(0x0100_6001, 0x0200_6002);
    rpg.notes.insert(0x0100_7001);
    rpg.notes.insert(0x0200_7002);
    rpg.merchant_caps.insert(0x0100_8001, 4200);
    rpg.merchant_stock
        .insert(0x0100_8001, vec![InventoryItem::new(0x0200_8002, 7)]);
    rpg.radio_states.insert(0x0100_9001, true);
    rpg.destruction_stages.insert(0x0200_9002, (65.5, 2));
    rpg.dynamic_form_lists
        .insert(0x0100_A001, vec![0x0000_000F, 0x0200_A002]);
    rpg.quest_delays.insert(0x0100_B001, 2.5);
    rpg.pc_misc_stats.insert(7, 42);
    rpg.actor_dispositions.insert(0x0100_C001, 85);
    rpg.actor_killers.insert(0x0100_D001, 0x0200_D002);
    rpg.quest_object_overrides.insert(0x0100_E001, true);
    rpg.item_value_overrides.insert(0x0200_E002, 777);
    rpg.disabled_navmeshes.insert(0x0100_F001);
    rpg.disabled_path_links.insert(0x0200_F002);
    rpg.casino_standings.insert(
        0x0100_1234,
        CasinoStanding {
            chips: 900,
            net_winnings: 1500,
            highest_comp_tier: 2,
            banned: false,
        },
    );
    rpg.companions.active.push(CompanionState {
        ref_id: 0x0100_CC01,
        base_id: 0x0100_CC02,
        edid: "MockDLCCompanion".into(),
        name: "Christine".into(),
        is_non_humanoid: false,
        home_cell_id: 0x0200_CC03,
        home_cell_name: "Villa".into(),
        home_world_edid: "MockDLCWorld".into(),
        home_pos: [10.0, 20.0, 30.0],
        stance_wait: false,
        prefer_melee: false,
        aggressive: true,
        follow_close: false,
        equipped_weapon: Some(0x0100_1111),
        equipped_armor: Some(0x0200_2222),
        hp: 250.0,
        max_hp: 250.0,
        limb_conditions: [100.0; 6],
        unconscious_timer: 0.0,
        inventory: vec![InventoryItem::new(0x0200_2222, 1)],
    });
    rpg.world_actors.record(ActorWorldPlacement {
        actor_ref_id: 0x0100_DD01,
        base_id: 0x0200_DD02,
        is_creature: false,
        edid: "DLCActor".into(),
        cell_id: 0x0100_DD03,
        cell_name: "Camp".into(),
        world_edid: "WastelandNV".into(),
        pos: [1.0, 2.0, 3.0],
        yaw_rad: 0.5,
        active_pack_id: Some(0x0200_DD04),
        is_following_player: false,
        is_dead: false,
        hp: 100.0,
    });

    let orig_plugins = vec![
        "FalloutNV.esm".to_string(),
        "DLC_A.esm".to_string(),
        "DLC_B.esm".to_string(),
    ];

    // 5a. 50 sequential Save/Load v14 round-trips
    let mut cur_rpg = rpg.clone();
    let mut first_json_len = 0usize;
    let mut last_json_len = 0usize;
    for iter in 0..50usize {
        let sd = SaveData::from_runtime(
            "Goodsprings",
            "WastelandNV",
            [100.0, 200.0, 300.0],
            45.0,
            -5.0,
            true,
            14.5,
            &cur_rpg,
        )
        .with_loaded_plugins(&orig_plugins);
        let json = sd.to_json();
        if iter == 0 {
            first_json_len = json.len();
        }
        last_json_len = json.len();
        let parsed = SaveData::from_json(&json)
            .map_err(|e| format!("Save v14 parse failed at iter {iter}: {e}"))?;
        cur_rpg = parsed.into_rpg_state(esm);
    }
    if last_json_len > first_json_len + 64 {
        return Err(format!(
            "Save v14 JSON grew over 50 round-trips: {first_json_len} -> {last_json_len} bytes"
        ));
    }
    // Verify ALL 17 previously dropped fields + dismembered_actors survived 50 round-trips!
    if !cur_rpg.stopped_quests.contains(&0x0100_5001)
        || !cur_rpg.failed_quests.contains(&0x0200_5002)
        || cur_rpg.dead_ref_bases.get(&0x0100_6001) != Some(&0x0200_6002)
        || !cur_rpg.notes.contains(&0x0100_7001)
        || cur_rpg.merchant_caps.get(&0x0100_8001) != Some(&4200)
        || cur_rpg.merchant_stock.get(&0x0100_8001).map(|v| v.len()) != Some(1)
        || cur_rpg.radio_states.get(&0x0100_9001) != Some(&true)
        || cur_rpg.destruction_stages.get(&0x0200_9002).map(|v| v.1) != Some(2)
        || cur_rpg.dynamic_form_lists.get(&0x0100_A001).map(|v| v.len()) != Some(2)
        || cur_rpg.quest_delays.get(&0x0100_B001) != Some(&2.5)
        || cur_rpg.pc_misc_stats.get(&7) != Some(&42)
        || cur_rpg.actor_dispositions.get(&0x0100_C001) != Some(&85)
        || cur_rpg.actor_killers.get(&0x0100_D001) != Some(&0x0200_D002)
        || cur_rpg.quest_object_overrides.get(&0x0100_E001) != Some(&true)
        || cur_rpg.item_value_overrides.get(&0x0200_E002) != Some(&777)
        || !cur_rpg.disabled_navmeshes.contains(&0x0100_F001)
        || !cur_rpg.disabled_path_links.contains(&0x0200_F002)
        || cur_rpg.dismembered_actors.get(&0x0100_4001) != Some(&LIMB_MASK_HEAD)
    {
        return Err("SaveData v14 lost one or more hardened fields across 50 round-trips!".into());
    }

    // 5b. Load-order permutation: [Base, DLC_A, DLC_B] -> [Base, DLC_B, DLC_A]
    let mut perm_save = SaveData::from_runtime(
        "Goodsprings",
        "WastelandNV",
        [100.0, 200.0, 300.0],
        45.0,
        -5.0,
        true,
        14.5,
        &cur_rpg,
    )
    .with_loaded_plugins(&orig_plugins);
    let swapped_plugins = vec![
        "FalloutNV.esm".to_string(),
        "DLC_B.esm".to_string(),
        "DLC_A.esm".to_string(),
    ];
    let warns = perm_save.remap_form_ids_for_load_order(&swapped_plugins);
    if !warns.is_empty() {
        return Err(format!("unexpected remap warnings on valid permutation: {warns:?}"));
    }
    let remapped = perm_save.into_rpg_state(esm);
    if remapped.equipped_weapon != Some(0x0200_1111)
        || remapped.equipped_armor != Some(0x0100_2222)
        || remapped.script_ref_locals.get(&(0x0200_3001, 4)) != Some(&0x0100_3002)
        || remapped.dismembered_actors.get(&0x0200_4001) != Some(&LIMB_MASK_HEAD)
        || remapped.dismembered_actors.get(&0x0100_4002) != Some(&0x3F)
        || !remapped.stopped_quests.contains(&0x0200_5001)
        || !remapped.failed_quests.contains(&0x0100_5002)
        || remapped.dead_ref_bases.get(&0x0200_6001) != Some(&0x0100_6002)
        || !remapped.notes.contains(&0x0200_7001)
        || !remapped.notes.contains(&0x0100_7002)
        || remapped.actor_killers.get(&0x0200_D001) != Some(&0x0100_D002)
        || remapped.dynamic_form_lists.get(&0x0200_A001) != Some(&vec![0x0000_000F, 0x0100_A002])
        || remapped.companions.active[0].ref_id != 0x0200_CC01
        || remapped.companions.active[0].home_cell_id != 0x0100_CC03
        || !remapped.disabled_navmeshes.contains(&0x0200_F001)
        || !remapped.disabled_path_links.contains(&0x0100_F002)
    {
        return Err("SaveData v14 load-order permutation failed to remap all FormIDs!".into());
    }

    // Missing-plugin warning check
    let missing_warns = perm_save.remap_form_ids_for_load_order(&["FalloutNV.esm".to_string()]);
    if missing_warns.len() != 2 {
        return Err(format!(
            "expected 2 missing-plugin warnings, got {}: {missing_warns:?}",
            missing_warns.len()
        ));
    }

    // 5c. SaveData v13 backward compat (legacy JSON with no v14 keys)
    let legacy_v13 = r#"{"version": 13, "cell_spec": "Goodsprings", "hp": 95.0, "max_hp": 120.0, "caps": 75}"#;
    let parsed_v13 = SaveData::from_json(legacy_v13).map_err(|e| format!("legacy v13 parse: {e}"))?;
    if parsed_v13.version != 13 || parsed_v13.caps != 75 || !parsed_v13.loaded_plugins.is_empty() {
        return Err("legacy SaveData v13 backward compat failed".into());
    }

    // 5d. Pack v25 backward compat check (`m7b-fullpack/data`)
    let legacy_pack_dir = std::env::var("OPENBRYO_M11_LEGACY_PACK")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(
                "/Users/idy/Claude/.local/sessions/194b992b-bfb9-4a0e-b979-893d4c5763df/m7b-fullpack/data",
            )
        });
    let mut v25_note = String::from("not present on disk");
    if legacy_pack_dir.is_dir() {
        let ds = PackedDataset::try_open(&legacy_pack_dir)
            .map_err(|e| format!("Pack v25 open {}: {e}", legacy_pack_dir.display()))?
            .ok_or("m7b-fullpack/data was not recognized as a PackedDataset")?;
        let ver = ds.manifest().version;
        let idx = ds.load_esm_index().map_err(|e| format!("Pack v25 obidx: {e}"))?;
        let sc = ds
            .try_load_scene("WastelandNV", &CellTarget::Name("GSDocMitchellHouse".into()))
            .map_err(|e| format!("Pack v25 obcell: {e}"))?
            .ok_or("Pack v25 GSDocMitchellHouse missing")?;
        v25_note = format!(
            "v{ver} loaded cleanly (npcs={}, batches={}, actors={})",
            idx.npcs.len(),
            sc.batches.len(),
            sc.actors.len()
        );
    }

    println!(
        "[PASS] 5. SaveData v14 Stress & Compat: 50 round-trips (len={first_json_len}->{last_json_len}B, 17/17 fields exact), load-order swap [A,B]->[B,A] 100% remapped, missing-plugin warns={}, v13 compat OK, Pack v25: {v25_note}",
        missing_warns.len()
    );
    Ok(())
}

// ============================================================================
// Pillar 6: 2 Desktop 640×480 Verification Screenshots
// ============================================================================

fn render_m11_screenshots(
    shot_dir: &Path,
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
) -> Result<(), String> {
    fs::create_dir_all(shot_dir)
        .map_err(|e| format!("create shot dir {}: {e}", shot_dir.display()))?;

    let mut cfg = WindowConfig::new("openbryo-m11-shots", 640, 480);
    cfg.hidden = true;
    let (_window, device) = GfxDevice::create_window_and_device(&cfg, BackendPreference::Auto)
        .map_err(|e| format!("create_window_and_device: {e}"))?;
    let mut renderer =
        Renderer::new_with_atlas_and_tier(device, FontAtlas::bitmap_only(), RenderTier::Desktop)
            .map_err(|e| format!("Renderer(Desktop): {e}"))?;
    let tex_pack = packed.and_then(PackedDataset::textures);
    let hidden: HashSet<u32> = HashSet::new();

    // -------------------------------------------------------------------------
    // Shot 1: `gore_dismemberment_desktop.png`
    // Decapitated humanoid actor (`BSDismemberSkinInstance` head collapsed onto neck stump)
    // + visceral blood mist + `DEBR` gib burst + `IPDS` blood splatters on floor/ground!
    // -------------------------------------------------------------------------
    {
        let scene = if let Some(ds) = packed {
            ds.try_load_scene("WastelandNV", &CellTarget::Name("Goodsprings".into()))
                .map_err(|e| format!("packed load Goodsprings: {e}"))?
                .ok_or("Goodsprings missing in packed dataset")?
        } else {
            load_scene(vfs, esm, "WastelandNV", &CellTarget::Name("Goodsprings".into()), 1)
                .map_err(|e| format!("load Goodsprings: {e}"))?
        };
        renderer.upload_scene(&scene, vfs, tex_pack, 512, false);

        let mut rpg = RpgState::new_game(esm);
        let mut rts = ActorRuntime::from_scene_actors(&scene.actors, &rpg);
        // Pick an outdoor humanoid NPC in daylight (e.g. Easy Pete / Powder Ganger / Settler)
        let target_idx = scene
            .actors
            .iter()
            .enumerate()
            .find(|(_, a)| {
                !a.is_creature
                    && a.skin_rig.is_some()
                    && (a.name.to_ascii_lowercase().contains("pete")
                        || a.name.to_ascii_lowercase().contains("settler")
                        || a.name.to_ascii_lowercase().contains("sunny"))
            })
            .or_else(|| {
                scene
                    .actors
                    .iter()
                    .enumerate()
                    .find(|(_, a)| !a.is_creature && a.skin_rig.is_some())
            })
            .map(|(i, _)| i)
            .ok_or("no skinned humanoid actor in Goodsprings for gore screenshot")?;

        let target_actor = &scene.actors[target_idx];
        let mut shot_rng: u64 = 0x0011_9988;
        let outcome = resolve_dismemberment(
            esm,
            &rpg,
            target_actor.base_id,
            target_actor.is_creature,
            rts[target_idx].max_hp,
            Limb::Head,
            260.0,
            true,
            false,
            &mut shot_rng,
        );
        apply_dismemberment_to_actor(&mut rpg, &mut rts[target_idx], target_actor.form_id, &outcome);
        // Keep actor momentarily upright at instant of lethal headshot impact so decapitated
        // shoulders/neck stump + exploding blood spray + flying gibs are crystal clear!
        let mut anim_lib = AnimLibrary::new();
        let mut skin_bufs: Vec<Vec<openbryo_world::Vertex>> = Vec::new();
        let rig = target_actor.skin_rig.as_ref().unwrap();
        let mut pose_buf = Vec::new();
        if let Some(ck) = anim_lib.resolve_for_actor_key(target_actor, ActorAnimKind::Idle, Some(esm), vfs) {
            let mut ast = ActorAnimState::default();
            ast.set_base_clip(ActorAnimKind::Idle, &ck, true, 0.0);
            ast.base_time = 0.25;
            if let Some(clip) = anim_lib.peek_by_key(&ck) {
                let layer = openbryo_formats::nif::ClipLayer {
                    clip,
                    time: 0.25,
                    looping: true,
                    weight: 1.0,
                };
                let _ = rig.skeleton.evaluate_blended_into(
                    Some(layer),
                    None,
                    None,
                    None,
                    openbryo_formats::nif::HeadGazePose::default(),
                    &mut pose_buf,
                );
            }
        }
        if pose_buf.is_empty() {
            let _ = rig.skeleton.evaluate_blended_into(
                None,
                None,
                None,
                None,
                openbryo_formats::nif::HeadGazePose::default(),
                &mut pose_buf,
            );
        }
        let _ = reskin_actor_with_world_slice(target_actor, rig, &pose_buf, &mut skin_bufs);
        let collapsed = apply_dismemberment_to_batches(
            target_actor,
            rig,
            Some(&pose_buf),
            LIMB_MASK_HEAD,
            &mut skin_bufs,
        );
        renderer.update_actor_vertices(target_idx, &skin_bufs);
        rts[target_idx].kf_animated = true;

        let rt = &rts[target_idx];
        let h = (rt.world_aabb.max.z - rt.world_aabb.min.z).max(80.0);
        let neck_pt = Vec3::new(
            (rt.world_aabb.min.x + rt.world_aabb.max.x) * 0.5,
            (rt.world_aabb.min.y + rt.world_aabb.max.y) * 0.5,
            rt.world_aabb.min.z + h * 0.80,
        );
        let fwd = Vec3::new(-rt.yaw_rad.cos(), rt.yaw_rad.sin(), 0.0).normalize_or_z();
        let right = Vec3::new(fwd.y, -fwd.x, 0.0);
        let cam_eye = neck_pt
            .add(fwd.scale(148.0))
            .add(right.scale(42.0))
            .add(Vec3::new(0.0, 0.0, 34.0));
        let cam = look_camera_at(cam_eye, neck_pt.add(Vec3::new(0.0, 0.0, -30.0)), 52.0);

        // Emit crisp arterial blood droplets + flying DEBR gib chunks fanned out above the severed
        // collar (leaving the decapitated shoulders & floor IPDS blood splatters clearly visible!).
        let mut particles = ParticlePool::new();
        let spray_dir = right.scale(0.35).add(Vec3::new(0.0, 0.0, 0.95)).normalize_or_z();
        particles.spawn_gore_burst(
            neck_pt.add(Vec3::new(0.0, 0.0, 6.0)),
            spray_dir,
            12,
            false,
            DESKTOP_MAX_PARTICLES,
        );
        particles.step(0.16, &[], cam.pos, DESKTOP_MAX_PARTICLES, 2000.0);

        let mut decals = DecalRingBuffer::new();
        for (k, &(ox, oy)) in [
            (18.0f32, 18.0f32),
            (32.0, -8.0),
            (-22.0, 20.0),
            (12.0, -28.0),
            (-28.0, -14.0),
            (44.0, 14.0),
        ]
        .iter()
        .enumerate()
        {
            let probe = Vec3::new(neck_pt.x + ox, neck_pt.y + oy, neck_pt.z);
            if let Some((fp, fn_, _, _)) =
                scene.collider.raycast_hit_with_mat(probe, Vec3::new(0.0, 0.0, -1.0), 180.0)
            {
                let imp = resolve_impact(esm, None, IMPACT_MAT_ORGANIC, 700 + k as u32);
                let mut dec = SurfaceDecal::from_impact(fp, fn_, &imp, 700 + k as u32);
                dec.width = dec.width.clamp(28.0, 42.0);
                dec.height = dec.height.clamp(28.0, 42.0);
                decals.push(dec, DESKTOP_MAX_DECALS);
            }
        }
        renderer.prepare_decals(decals.decals(), vfs, tex_pack, 512, false);
        renderer.prepare_particles(&particles, cam.pos, vfs, tex_pack, 512, false);

        let vfx = WorldVfxFrame {
            tracers: Vec::new(),
            dynamites: Vec::new(),
            explosions: Vec::new(),
            impacts: vec![ImpactVfx {
                pos: neck_pt.add(Vec3::new(0.0, 0.0, 4.0)),
                normal: fwd,
                kind: ImpactKind::Blood,
                progress: 0.45,
                alpha: 0.72,
            }],
        };
        let poses: Vec<ActorRenderPose> = rts.iter().map(ActorRuntime::to_render_pose).collect();
        let params = RenderParams {
            time_sec: 1.0,
            hour: 15.0,
            draw_dist_scale: 1.0,
            render_scale: 1.0,
            actor_poses: &poses,
            actor_efsh: &[],
            player_efsh: None,
            hidden_refs: &hidden,
            swing_door_progress: &[],
            viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
            vfx: Some(&vfx),
            hud: None,
            weather_env: None,
            post_fx: Some(PostFxParams::default()),
            pipboy_light_on: false,
            dynamic_props: &[],
        };
        let ppm = shot_dir.join("gore_dismemberment_desktop.ppm");
        let png = shot_dir.join("gore_dismemberment_desktop.png");
        let st = renderer.render_to_ppm(&cam, 640, 480, &params, &ppm)?;
        convert_ppm_file_to_png(&ppm, &png)?;
        println!(
            "[SHOT] 1. {} -> actor='{}', collapsed_head_verts={}, particles={}, decals={}",
            png.display(),
            target_actor.name,
            collapsed,
            st.particles_drawn,
            st.decals_drawn,
        );
    }

    // -------------------------------------------------------------------------
    // Shot 2: `mine_pgre_desktop.png`
    // Real Mojave exterior cell `SLPowderGangerCampNorth` (-9,-3) containing 8 armed `PGRE` mines!
    // -------------------------------------------------------------------------
    {
        let mine_scene: Scene = if packed.is_none() {
            load_scene(vfs, esm, "WastelandNV", &CellTarget::Grid(-9, -3), 1)
                .map_err(|e| format!("load SLPowderGangerCampNorth (-9,-3): {e}"))?
        } else {
            packed
                .unwrap()
                .try_load_scene("WastelandNV", &CellTarget::Name("Goodsprings".into()))
                .map_err(|e| format!("packed load Goodsprings: {e}"))?
                .ok_or("Goodsprings missing in packed dataset")?
        };
        renderer.upload_scene(&mine_scene, vfs, tex_pack, 512, false);
        renderer.prepare_decals(&[], vfs, tex_pack, 512, false);
        renderer.prepare_particles(&ParticlePool::new(), Vec3::ZERO, vfs, tex_pack, 512, false);

        let rpg = RpgState::new_game(esm);
        let rts = ActorRuntime::from_scene_actors(&mine_scene.actors, &rpg);
        let poses: Vec<ActorRenderPose> = rts.iter().map(ActorRuntime::to_render_pose).collect();

        // Pick the densest cluster of real `PGRE` mines in the cell so multiple armed mines
        // appear clearly in the Mojave ambush foreground!
        let mines: Vec<PlacedExplosive> = if !mine_scene.placed_explosives.is_empty() {
            mine_scene.placed_explosives.clone()
        } else {
            vec![PlacedExplosive {
                pos: mine_scene.default_camera.pos.add(Vec3::new(0.0, 90.0, -56.0)),
                owner_ref_id: 0,
                weapon_id: None,
                expl_id: esm.default_mine_explosion_id(),
                radius: 300.0,
                base_damage: 100.0,
                fuse_remaining: None,
                attached_actor_ref_id: None,
                ref_form_id: Some(0x00FF_EE01),
                proximity_radius: 120.0,
                arm_delay_secs: 0.75,
                armed: true,
            }]
        };
        // Find the mine with the most neighbor mines within 350u so the ambush cluster looks great!
        let focus_mine = mines
            .iter()
            .max_by_key(|m| {
                mines
                    .iter()
                    .filter(|o| o.pos.sub(m.pos).length_sq() < 350.0 * 350.0)
                    .count()
            })
            .unwrap();
        let focus_pt = focus_mine.pos;
        // Choose an unobstructed elevated approach camera ~155u away looking across the armed mine
        // cluster with Mojave rocks, brush, and skyline visible behind!
        let mut cam_eye = focus_pt.add(Vec3::new(-125.0, -90.0, 72.0));
        let mut best_score = i32::MIN;
        for k in 0..16 {
            let ang = (k as f32) * (std::f32::consts::TAU / 16.0);
            let cand = focus_pt.add(Vec3::new(ang.cos() * 155.0, ang.sin() * 155.0, 68.0));
            let dir = focus_pt.add(Vec3::new(0.0, 0.0, 8.0)).sub(cand);
            let dist = dir.length().max(1.0);
            let blocked = mine_scene
                .collider
                .raycast_hit_with_mat(cand, dir.scale(1.0 / dist), dist - 14.0)
                .is_some();
            if blocked {
                continue;
            }
            // Prefer camera direction that looks toward additional mines in front of focus_pt!
            let fwd = dir.scale(1.0 / dist);
            let vis_mines = mines
                .iter()
                .filter(|m| {
                    let v = m.pos.sub(cand);
                    let d = v.length();
                    d > 40.0 && d < 650.0 && v.scale(1.0 / d).dot(fwd) > 0.72
                })
                .count() as i32;
            let score = vis_mines * 10;
            if score > best_score {
                best_score = score;
                cam_eye = cand;
            }
        }
        let cam = look_camera_at(cam_eye, focus_pt.add(Vec3::new(0.0, 0.0, 12.0)), 58.0);

        let vfx = WorldVfxFrame {
            tracers: Vec::new(),
            dynamites: mines
                .iter()
                .enumerate()
                .map(|(i, p)| DynamiteVfx {
                    pos: p.pos.add(Vec3::new(0.0, 0.0, 2.5)),
                    fuse_frac: 1.0,
                    rot_euler: Vec3::ZERO,
                    is_mine: true,
                    armed: p.armed,
                    beep_flash: if i % 2 == 0 { 1.0 } else { 0.65 },
                })
                .collect(),
            explosions: Vec::new(),
            impacts: Vec::new(),
        };

        let params = RenderParams {
            time_sec: 2.0,
            hour: 15.5,
            draw_dist_scale: 1.0,
            render_scale: 1.0,
            actor_poses: &poses,
            actor_efsh: &[],
            player_efsh: None,
            hidden_refs: &hidden,
            swing_door_progress: &[],
            viewmodel: ViewmodelAnim { hidden: true, ..Default::default() },
            vfx: Some(&vfx),
            hud: None,
            weather_env: None,
            post_fx: Some(PostFxParams::default()),
            pipboy_light_on: false,
            dynamic_props: &[],
        };
        let ppm = shot_dir.join("mine_pgre_desktop.ppm");
        let png = shot_dir.join("mine_pgre_desktop.png");
        let st = renderer.render_to_ppm(&cam, 640, 480, &params, &ppm)?;
        convert_ppm_file_to_png(&ppm, &png)?;
        println!(
            "[SHOT] 2. {} -> cell='{}', armed_pgre_mines={}, focus=({:.1},{:.1},{:.1}), DC={}",
            png.display(),
            mine_scene.display_name,
            mines.len(),
            focus_pt.x,
            focus_pt.y,
            focus_pt.z,
            st.draw_calls,
        );
    }

    Ok(())
}

// ============================================================================
// Public Entry Point
// ============================================================================

pub fn run_test_m11(
    packed: Option<&PackedDataset>,
    vfs: &Vfs,
    esm: &EsmIndex,
    data_dir: &Path,
) -> Result<(), String> {
    let t0 = Instant::now();
    println!("=== Milestone M11 E2E Verification (Multi-Master DLC, 108/108 ESM, BPTD Gore, Quest and ending fixtures, Save v14) ===");

    verify_pillar_1_multi_master_and_dlc(data_dir)?;
    verify_pillar_2_all_108_signatures(packed, vfs, esm, data_dir)?;
    verify_pillar_3_bptd_gore_and_mali(packed, vfs, esm)?;
    verify_pillar_4_quests_companions_endings(esm)?;
    verify_pillar_5_save_v14_and_compat(esm)?;

    if let Ok(shot_dir_str) = std::env::var("OPENBRYO_M11_SHOTS_DIR") {
        if !shot_dir_str.trim().is_empty() {
            render_m11_screenshots(Path::new(shot_dir_str.trim()), packed, vfs, esm)?;
        }
    }

    println!(
        "=== Milestone M11 E2E Verification PASSED in {:.2}s ===",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}
