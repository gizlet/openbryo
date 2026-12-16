//! Character (`ACHR`/`NPC_`) and Creature (`ACRE`/`CREA`) assembly with CPU skeleton skinning.

use std::collections::HashMap;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    ensure_meshes_prefix, AltTexture, ArmorRecord, CreaRecord, EsmIndex, NpcRecord, PlacedActor,
    RaceGenderParts,
};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{
    parse_nif_skeleton, parse_nif_with_skeleton, NifAlphaMode, NifLoadOptions, NifMesh,
    NifSkeleton,
};
use openbryo_formats::normalize_vfs_path;

use crate::terrain::TerrainHeightMap;
use crate::{AlphaMode, MeshBatch, Vertex};

/// Biped slot bits from `ARMO`/`ARMA` `BMDT` subrecord.
const BMDT_HEAD: u32 = 1 << 0;
const BMDT_HAIR: u32 = 1 << 1;
const BMDT_UPPER_BODY: u32 = 1 << 2;
const BMDT_LEFT_HAND: u32 = 1 << 3;
const BMDT_RIGHT_HAND: u32 = 1 << 4;
const BMDT_HAT: u32 = 1 << 10;
const BMDT_HEADBAND_MASK: u32 = BMDT_HEAD | BMDT_HAIR | BMDT_HAT | (1 << 9) | (1 << 11) | (1 << 12);

/// Renderable actor instance placed in the scene, with geometry in actor-local space (feet at Z=0)
/// so the renderer can apply subtle idle breathing/sway with zero per-frame CPU re-skinning.
#[derive(Clone, Debug)]
pub struct ActorInstance {
    pub form_id: u32,
    pub name: String,
    pub edid: String,
    pub is_creature: bool,
    pub transform: Transform,
    pub aabb: Aabb,
    pub triangle_count: usize,
    pub phase: f32,
    pub batches: Vec<MeshBatch>,
}

struct SkeletonCache {
    raw: HashMap<String, Option<NifSkeleton>>,
    relaxed: HashMap<String, Option<NifSkeleton>>,
}

impl SkeletonCache {
    fn new() -> Self {
        Self {
            raw: HashMap::new(),
            relaxed: HashMap::new(),
        }
    }

    fn get(&mut self, vfs: &Vfs, path: &str, relax_humanoid: bool) -> Option<&NifSkeleton> {
        let key = normalize_vfs_path(path);
        if !self.raw.contains_key(&key) {
            let parsed = vfs
                .read(&key)
                .ok()
                .and_then(|bytes| parse_nif_skeleton(&bytes).ok());
            self.raw.insert(key.clone(), parsed);
        }
        if relax_humanoid {
            if !self.relaxed.contains_key(&key) {
                let rel = self
                    .raw
                    .get(&key)
                    .and_then(|opt| opt.as_ref())
                    .map(NifSkeleton::with_relaxed_humanoid_arms);
                self.relaxed.insert(key.clone(), rel);
            }
            self.relaxed.get(&key).and_then(|o| o.as_ref())
        } else {
            self.raw.get(&key).and_then(|o| o.as_ref())
        }
    }
}

pub fn build_actor_instances(
    vfs: &Vfs,
    esm: &EsmIndex,
    placed: &[PlacedActor],
    terrain: &TerrainHeightMap,
) -> Vec<ActorInstance> {
    let mut skel_cache = SkeletonCache::new();
    let mut out = Vec::new();

    for (idx, actor) in placed.iter().enumerate() {
        let built = if actor.is_creature {
            build_creature(vfs, esm, actor, terrain, idx, &mut skel_cache)
        } else {
            build_npc(vfs, esm, actor, terrain, idx, &mut skel_cache)
        };
        if let Some(inst) = built {
            if inst.triangle_count > 0 {
                out.push(inst);
            }
        }
    }

    out
}

fn build_creature(
    vfs: &Vfs,
    esm: &EsmIndex,
    placed: &PlacedActor,
    terrain: &TerrainHeightMap,
    idx: usize,
    skel_cache: &mut SkeletonCache,
) -> Option<ActorInstance> {
    let crea = resolve_creature(esm, placed.base_id)?;
    let skel_path = crea.skeleton_model.as_deref()?;
    let skeleton = skel_cache.get(vfs, skel_path, false)?.clone();

    // NIFZ parts live relative to the directory containing the skeleton MODL.
    let base_dir = parent_vfs_dir(skel_path);
    let has_custom_screen = crea.model_parts.iter().any(|p| {
        let l = p.to_ascii_lowercase();
        l.contains("screen") && !l.contains("screenstatic")
    });

    let mut local_batches: Vec<MeshBatch> = Vec::new();
    let mut local_aabb = Aabb::EMPTY;

    for part in &crea.model_parts {
        let lower = part.to_ascii_lowercase();
        if !lower.ends_with(".nif") {
            continue;
        }
        // Skip particle smoke trails, hidden talking voicebox helpers, and static screen when custom face screen is present.
        if lower.contains("smoketrail") || lower.contains("voicebox") {
            continue;
        }
        if has_custom_screen && lower.contains("screenstatic") {
            continue;
        }

        let part_path = if base_dir.is_empty() {
            ensure_meshes_prefix(part)
        } else {
            ensure_meshes_prefix(&format!("{base_dir}\\{part}"))
        };
        let Ok(bytes) = vfs.read(&part_path) else {
            continue;
        };
        let opts = NifLoadOptions {
            attach_to_prn: true,
            fallback_bone: None,
            upright_head_frame: false,
            skip_gore_caps: true,
            prefer_hat_hair: false,
        };
        let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), opts) else {
            continue;
        };
        append_nif_meshes(
            &nif.meshes,
            None,
            None,
            None,
            &mut local_batches,
            &mut local_aabb,
        );
    }

    if local_batches.is_empty() || !local_aabb.is_valid() {
        return None;
    }

    let mut pos = Vec3::new(placed.pos[0], placed.pos[1], placed.pos[2]);
    if let Some(tz) = terrain.sample(pos.x, pos.y) {
        if pos.z < tz - 8.0 && (tz - pos.z) < 400.0 {
            pos.z = tz;
        }
    }
    let scale = (placed.scale * crea.base_scale).clamp(0.2, 6.0);
    let transform = Transform {
        translation: pos,
        rotation: Mat3::from_refr_euler(placed.rot[0], placed.rot[1], placed.rot[2]),
        scale,
    };

    let world_aabb = transform_aabb(&local_aabb, &transform);
    let triangle_count: usize = local_batches.iter().map(|b| b.indices.len() / 3).sum();
    let name = if !crea.full_name.is_empty() {
        crea.full_name.clone()
    } else if !crea.edid.is_empty() {
        crea.edid.clone()
    } else {
        "Creature".to_string()
    };

    Some(ActorInstance {
        form_id: placed.form_id,
        name,
        edid: crea.edid.clone(),
        is_creature: true,
        transform,
        aabb: world_aabb,
        triangle_count,
        phase: (idx as f32) * 1.37,
        batches: merge_actor_batches(local_batches),
    })
}

fn build_npc(
    vfs: &Vfs,
    esm: &EsmIndex,
    placed: &PlacedActor,
    terrain: &TerrainHeightMap,
    idx: usize,
    skel_cache: &mut SkeletonCache,
) -> Option<ActorInstance> {
    let npc = resolve_npc(esm, placed.base_id)?;
    let skel_path = npc
        .skeleton_model
        .as_deref()
        .unwrap_or("meshes\\characters\\_male\\skeleton.nif");
    let skeleton = skel_cache.get(vfs, skel_path, true)?.clone();

    let race = npc.race_id.and_then(|id| esm.races.get(&id));
    let race_parts: Option<&RaceGenderParts> = race.map(|r| {
        if npc.is_female {
            &r.female
        } else {
            &r.male
        }
    });

    // Collect equipped ARMO records from CNTO (resolving LVLI leveled lists up to 3 levels deep).
    let mut worn_armors: Vec<&ArmorRecord> = Vec::new();
    let mut occupied_slots = 0u32;
    for &item_id in &npc.inventory {
        if let Some(armor) = resolve_armor_item(esm, item_id, 3) {
            // Avoid stacking two outfits occupying the exact same upper-body or hat slot.
            let major_slots = armor.biped_flags & (BMDT_UPPER_BODY | BMDT_HAT | BMDT_HEAD);
            if major_slots != 0 && (occupied_slots & major_slots) == major_slots {
                continue;
            }
            occupied_slots |= armor.biped_flags;
            worn_armors.push(armor);
        }
    }

    let has_upper_body_armor = (occupied_slots & BMDT_UPPER_BODY) != 0;
    let has_hands_armor = (occupied_slots & (BMDT_LEFT_HAND | BMDT_RIGHT_HAND)) != 0;
    let wears_hat = (occupied_slots & BMDT_HEADBAND_MASK) != 0;

    let mut local_batches: Vec<MeshBatch> = Vec::new();
    let mut local_aabb = Aabb::EMPTY;

    // 1. Worn armor / clothing meshes
    for armor in &worn_armors {
        let (model_opt, alt_tex) = if npc.is_female {
            (
                armor.female_model.as_deref().or(armor.male_model.as_deref()),
                if !armor.female_alt_textures.is_empty() {
                    &armor.female_alt_textures
                } else {
                    &armor.male_alt_textures
                },
            )
        } else {
            (
                armor.male_model.as_deref().or(armor.female_model.as_deref()),
                &armor.male_alt_textures,
            )
        };
        let Some(model_path) = model_opt else {
            continue;
        };
        let Ok(bytes) = vfs.read(model_path) else {
            continue;
        };
        let is_headgear = (armor.biped_flags & BMDT_HEADBAND_MASK) != 0
            && (armor.biped_flags & BMDT_UPPER_BODY) == 0;
        let opts = NifLoadOptions {
            attach_to_prn: is_headgear,
            fallback_bone: if is_headgear { Some("Bip01 Head") } else { None },
            upright_head_frame: is_headgear,
            skip_gore_caps: true,
            prefer_hat_hair: false,
        };
        if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), opts) {
            append_nif_meshes(
                &nif.meshes,
                Some((esm, alt_tex)),
                race_parts,
                None,
                &mut local_batches,
                &mut local_aabb,
            );
        }
    }

    // 2. Fallback race upper body if NPC wears no upper-body clothing
    if !has_upper_body_armor {
        let fallback_body = race_parts
            .and_then(|p| p.upper_body_model.as_deref())
            .unwrap_or(if npc.is_female {
                "meshes\\characters\\_male\\femaleupperbody.nif"
            } else {
                "meshes\\characters\\_male\\upperbody.nif"
            });
        if let Ok(bytes) = vfs.read(fallback_body) {
            if let Ok(nif) =
                parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
            {
                append_nif_meshes(
                    &nif.meshes,
                    None,
                    race_parts,
                    None,
                    &mut local_batches,
                    &mut local_aabb,
                );
            }
        }
    }

    // 3. Hands (from RACE) unless covered by gloves/armor
    if !has_hands_armor {
        let lh = race_parts
            .and_then(|p| p.left_hand_model.as_deref())
            .unwrap_or(if npc.is_female {
                "meshes\\characters\\_male\\femalelefthand.nif"
            } else {
                "meshes\\characters\\_male\\lefthand.nif"
            });
        let rh = race_parts
            .and_then(|p| p.right_hand_model.as_deref())
            .unwrap_or(if npc.is_female {
                "meshes\\characters\\_male\\femalerighthand.nif"
            } else {
                "meshes\\characters\\_male\\righthand.nif"
            });
        for hand_path in [lh, rh] {
            if let Ok(bytes) = vfs.read(hand_path) {
                if let Ok(nif) =
                    parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
                {
                    append_nif_meshes(
                        &nif.meshes,
                        None,
                        race_parts,
                        None,
                        &mut local_batches,
                        &mut local_aabb,
                    );
                }
            }
        }
    }

    // 4. Head (from RACE)
    let head_path = race_parts
        .and_then(|p| p.head_model.as_deref())
        .unwrap_or(if npc.is_female {
            "meshes\\characters\\head\\headfemale.nif"
        } else {
            "meshes\\characters\\head\\headhuman.nif"
        });
    if let Ok(bytes) = vfs.read(head_path) {
        if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
        {
            append_nif_meshes(
                &nif.meshes,
                None,
                race_parts,
                None,
                &mut local_batches,
                &mut local_aabb,
            );
        }
    }

    // 5. Eyes (from RACE + EYES texture)
    let eye_tex = npc
        .eyes_id
        .and_then(|id| esm.eyes.get(&id))
        .and_then(|e| e.texture.as_deref());
    let eye_l = race_parts
        .and_then(|p| p.eye_left_model.as_deref())
        .unwrap_or("meshes\\characters\\head\\eyelefthuman.nif");
    let eye_r = race_parts
        .and_then(|p| p.eye_right_model.as_deref())
        .unwrap_or("meshes\\characters\\head\\eyerighthuman.nif");
    let eye_opts = NifLoadOptions {
        attach_to_prn: true,
        fallback_bone: Some("Bip01 Head"),
        upright_head_frame: false, // Eye NIF root carries R_head^-1 inverse rotation!
        skip_gore_caps: true,
        prefer_hat_hair: false,
    };
    for eye_path in [eye_l, eye_r] {
        if let Ok(bytes) = vfs.read(eye_path) {
            if let Ok(mut nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), eye_opts) {
                if let Some(et) = eye_tex {
                    for m in &mut nif.meshes {
                        m.diffuse_texture = Some(et.to_string());
                    }
                }
                append_nif_meshes(
                    &nif.meshes,
                    None,
                    None,
                    None,
                    &mut local_batches,
                    &mut local_aabb,
                );
            }
        }
    }

    // Hair/beard tint color from NPC HCLR (replaces Gamebryo cyan hair-anisotropy vertex colors)
    let hair_tint = Some(npc.hair_color.map_or([120, 100, 82], |c| {
        [
            ((c[0] as f32 * 1.25) + 28.0).min(255.0) as u8,
            ((c[1] as f32 * 1.25) + 28.0).min(255.0) as u8,
            ((c[2] as f32 * 1.25) + 28.0).min(255.0) as u8,
        ]
    }));

    // 6. Hair (from HNAM)
    if let Some(hair) = npc.hair_id.and_then(|id| esm.hairs.get(&id)) {
        if let Some(model_path) = hair.model.as_deref() {
            if let Ok(bytes) = vfs.read(model_path) {
                let opts = NifLoadOptions {
                    attach_to_prn: true,
                    fallback_bone: Some("Bip01 Head"),
                    upright_head_frame: true,
                    skip_gore_caps: true,
                    prefer_hat_hair: wears_hat,
                };
                if let Ok(mut nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), opts) {
                    if let Some(htex) = hair.texture.as_deref() {
                        for m in &mut nif.meshes {
                            m.diffuse_texture = Some(htex.to_string());
                        }
                    }
                    append_nif_meshes(
                        &nif.meshes,
                        None,
                        None,
                        hair_tint,
                        &mut local_batches,
                        &mut local_aabb,
                    );
                }
            }
        }
    }

    // 7. Facial hair / eyebrows (HDPT from PNAM)
    for &hdpt_id in &npc.head_parts {
        let Some(hdpt) = esm.head_parts.get(&hdpt_id) else {
            continue;
        };
        let Some(model_path) = hdpt.model.as_deref() else {
            continue;
        };
        if let Ok(bytes) = vfs.read(model_path) {
            let opts = NifLoadOptions {
                attach_to_prn: true,
                fallback_bone: Some("Bip01 Head"),
                upright_head_frame: true,
                skip_gore_caps: true,
                prefer_hat_hair: false,
            };
            if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), opts) {
                append_nif_meshes(
                    &nif.meshes,
                    None,
                    None,
                    hair_tint,
                    &mut local_batches,
                    &mut local_aabb,
                );
            }
        }
    }

    if local_batches.is_empty() || !local_aabb.is_valid() {
        return None;
    }

    let mut pos = Vec3::new(placed.pos[0], placed.pos[1], placed.pos[2]);
    if let Some(tz) = terrain.sample(pos.x, pos.y) {
        if pos.z < tz - 8.0 && (tz - pos.z) < 400.0 {
            pos.z = tz;
        }
    }
    let scale = placed.scale.clamp(0.5, 2.5);
    let transform = Transform {
        translation: pos,
        rotation: Mat3::from_refr_euler(placed.rot[0], placed.rot[1], placed.rot[2]),
        scale,
    };

    let world_aabb = transform_aabb(&local_aabb, &transform);
    let triangle_count: usize = local_batches.iter().map(|b| b.indices.len() / 3).sum();
    let name = if !npc.full_name.is_empty() {
        npc.full_name.clone()
    } else if !npc.edid.is_empty() {
        npc.edid.clone()
    } else {
        "NPC".to_string()
    };

    Some(ActorInstance {
        form_id: placed.form_id,
        name,
        edid: npc.edid.clone(),
        is_creature: false,
        transform,
        aabb: world_aabb,
        triangle_count,
        phase: (idx as f32) * 1.618,
        batches: merge_actor_batches(local_batches),
    })
}

fn resolve_npc(esm: &EsmIndex, id: u32) -> Option<NpcRecord> {
    let base = esm.npcs.get(&id)?.clone();
    if base.race_id.is_some() && !base.inventory.is_empty() {
        return Some(base);
    }
    // Fill missing appearance/inventory fields from TPLT template chain.
    let mut merged = base;
    let mut cur_tplt = merged.template_id;
    for _ in 0..4 {
        let Some(tid) = cur_tplt else {
            break;
        };
        let Some(tpl) = esm.npcs.get(&tid) else {
            break;
        };
        if merged.full_name.is_empty() {
            merged.full_name = tpl.full_name.clone();
        }
        if merged.race_id.is_none() {
            merged.race_id = tpl.race_id;
        }
        if merged.skeleton_model.is_none() {
            merged.skeleton_model = tpl.skeleton_model.clone();
        }
        if merged.hair_id.is_none() {
            merged.hair_id = tpl.hair_id;
        }
        if merged.hair_color.is_none() {
            merged.hair_color = tpl.hair_color;
        }
        if merged.eyes_id.is_none() {
            merged.eyes_id = tpl.eyes_id;
        }
        if merged.inventory.is_empty() {
            merged.inventory = tpl.inventory.clone();
        }
        cur_tplt = tpl.template_id;
    }
    Some(merged)
}

fn resolve_creature(esm: &EsmIndex, id: u32) -> Option<CreaRecord> {
    let base = esm.creatures.get(&id)?.clone();
    if base.skeleton_model.is_some() && !base.model_parts.is_empty() {
        return Some(base);
    }
    let mut merged = base;
    let mut cur_tplt = merged.template_id;
    for _ in 0..4 {
        let Some(tid) = cur_tplt else {
            break;
        };
        let Some(tpl) = esm.creatures.get(&tid) else {
            break;
        };
        if merged.full_name.is_empty() {
            merged.full_name = tpl.full_name.clone();
        }
        if merged.skeleton_model.is_none() {
            merged.skeleton_model = tpl.skeleton_model.clone();
        }
        if merged.model_parts.is_empty() {
            merged.model_parts = tpl.model_parts.clone();
        }
        cur_tplt = tpl.template_id;
    }
    Some(merged)
}

fn resolve_armor_item(esm: &EsmIndex, item_id: u32, depth: u8) -> Option<&ArmorRecord> {
    if let Some(a) = esm.armors.get(&item_id) {
        return Some(a);
    }
    if depth == 0 {
        return None;
    }
    let lvli = esm.leveled_items.get(&item_id)?;
    for &entry_id in &lvli.entries {
        if let Some(a) = resolve_armor_item(esm, entry_id, depth - 1) {
            return Some(a);
        }
    }
    None
}

fn append_nif_meshes(
    meshes: &[NifMesh],
    alt_override: Option<(&EsmIndex, &[AltTexture])>,
    race_parts: Option<&RaceGenderParts>,
    tint_rgb: Option<[u8; 3]>,
    out_batches: &mut Vec<MeshBatch>,
    out_aabb: &mut Aabb,
) {
    for (mesh_idx, mesh) in meshes.iter().enumerate() {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        let mut tex_path = mesh.diffuse_texture.clone();
        if let Some((esm, alts)) = alt_override {
            if !alts.is_empty() {
                if let Some(alt) = alts.iter().find(|a| {
                    (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                        || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
                }) {
                    if let Some(resolved) = esm.resolve_txst_diffuse(alt.txst_id) {
                        tex_path = Some(resolved);
                    }
                }
            }
        }

        // Apply RACE skin texture substitution for generic male/female skin textures.
        if let (Some(rp), Some(tp)) = (race_parts, tex_path.as_deref()) {
            let lower = tp.to_ascii_lowercase();
            if lower.ends_with("\\headhuman.dds") || lower.ends_with("\\headfemale.dds") {
                if let Some(rt) = &rp.head_tex {
                    tex_path = Some(rt.clone());
                }
            } else if lower.ends_with("\\upperbodymale.dds")
                || lower.ends_with("\\upperbodyfemale.dds")
            {
                if let Some(rt) = &rp.upper_body_tex {
                    tex_path = Some(rt.clone());
                }
            } else if lower.ends_with("\\handmale.dds") || lower.ends_with("\\handfemale.dds") {
                if let Some(rt) = &rp.hand_tex {
                    tex_path = Some(rt.clone());
                }
            }
        }

        let alpha_mode = match mesh.alpha_mode {
            NifAlphaMode::Opaque => AlphaMode::Opaque,
            NifAlphaMode::AlphaTest(t) => AlphaMode::AlphaTest(t),
            NifAlphaMode::AlphaBlend => AlphaMode::AlphaBlend,
            NifAlphaMode::Additive => AlphaMode::Additive,
        };

        let mut verts = Vec::with_capacity(mesh.positions.len());
        let mut aabb = Aabb::EMPTY;
        for i in 0..mesh.positions.len() {
            let p = mesh.positions[i];
            aabb.expand(p);
            out_aabb.expand(p);
            let mut col = mesh.colors[i];
            if let Some(tint) = tint_rgb {
                // Gamebryo hair/beard NIFs encode anisotropy parameters in vertex RGB (cyan/teal);
                // replace RGB directly with the NPC's HCLR hair color instead of multiplying.
                col[0] = tint[0];
                col[1] = tint[1];
                col[2] = tint[2];
            }
            verts.push(Vertex {
                pos: p.to_array(),
                normal: mesh.normals[i].to_array(),
                uv: mesh.uvs[i].to_array(),
                color: col,
            });
        }

        out_batches.push(MeshBatch {
            vertices: verts,
            indices: mesh.indices.clone(),
            texture_path: tex_path,
            alpha_mode,
            double_sided: mesh.double_sided,
            unlit: mesh.unlit,
            layer: 0,
            aabb,
        });
    }
}

/// Merge actor submeshes sharing identical texture + alpha mode + double_sided + unlit to minimize draw calls.
fn merge_actor_batches(batches: Vec<MeshBatch>) -> Vec<MeshBatch> {
    #[derive(Hash, PartialEq, Eq)]
    struct Key {
        tex: Option<String>,
        alpha: AlphaMode,
        ds: bool,
        unlit: bool,
    }
    let mut map: HashMap<Key, MeshBatch> = HashMap::new();
    for b in batches {
        let key = Key {
            tex: b.texture_path.clone(),
            alpha: b.alpha_mode,
            ds: b.double_sided,
            unlit: b.unlit,
        };
        if let Some(existing) = map.get_mut(&key) {
            let base = existing.vertices.len() as u32;
            existing.vertices.extend_from_slice(&b.vertices);
            existing.indices.extend(b.indices.iter().map(|&i| base + i));
            existing.aabb.merge(b.aabb);
        } else {
            map.insert(key, b);
        }
    }
    let mut out: Vec<MeshBatch> = map.into_values().collect();
    out.sort_by(|a, b| a.texture_path.cmp(&b.texture_path));
    out
}

fn parent_vfs_dir(path: &str) -> &str {
    match path.rfind('\\') {
        Some(pos) => &path[..pos],
        None => "",
    }
}

fn transform_aabb(local: &Aabb, xf: &Transform) -> Aabb {
    let corners = [
        Vec3::new(local.min.x, local.min.y, local.min.z),
        Vec3::new(local.max.x, local.min.y, local.min.z),
        Vec3::new(local.min.x, local.max.y, local.min.z),
        Vec3::new(local.max.x, local.max.y, local.min.z),
        Vec3::new(local.min.x, local.min.y, local.max.z),
        Vec3::new(local.max.x, local.min.y, local.max.z),
        Vec3::new(local.min.x, local.max.y, local.max.z),
        Vec3::new(local.max.x, local.max.y, local.max.z),
    ];
    let mut out = Aabb::EMPTY;
    for c in corners {
        out.expand(xf.transform_point(c));
    }
    out
}
