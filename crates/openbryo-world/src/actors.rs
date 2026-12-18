//! Character (`ACHR`/`NPC_`) and Creature (`ACRE`/`CREA`) assembly with CPU skeleton skinning.

use std::collections::HashMap;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    ensure_meshes_prefix, AltTexture, ArmorRecord, CreaRecord, EsmIndex, NpcRecord, PlacedActor,
    RaceGenderParts,
};
use openbryo_formats::kf::{parse_kf, KfClip};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{
    parse_nif_skeleton, parse_nif_with_skeleton, NifAlphaMode, NifLoadOptions, NifMesh,
    NifSkeleton, NifSkinBinding,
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

/// Per-batch CPU skinning data aligned 1:1 with `ActorInstance::batches`.
#[derive(Clone, Debug)]
pub struct SkinBatchRig {
    /// `(lowercase_bone_name, inv_bind)` matrix palette entries.
    pub bones: Vec<(String, Transform)>,
    pub src_positions: Vec<[f32; 3]>,
    pub src_normals: Vec<[f32; 3]>,
    pub bone_indices: Vec<[u16; 4]>,
    /// Quantized weights (`0..=255`; all zeros = unskinned static vertex).
    pub bone_weights: Vec<[u8; 4]>,
}

/// Complete CPU skeletal animation rig attached to an `ActorInstance`.
#[derive(Clone, Debug)]
pub struct ActorSkinRig {
    pub skeleton_path: String,
    pub skeleton: NifSkeleton,
    pub batch_rigs: Vec<SkinBatchRig>,
}

/// Faction combat allegiance used by allied townsfolk, Powder Gangers, and Mojave wildlife.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum FactionGroup {
    #[default]
    Neutral = 0,
    PlayerAllies = 1,
    PowderGangers = 2,
    Wildlife = 3,
}

impl FactionGroup {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::PlayerAllies,
            2 => Self::PowderGangers,
            3 => Self::Wildlife,
            _ => Self::Neutral,
        }
    }

    pub const fn is_enemy_of(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::PlayerAllies, Self::PowderGangers)
                | (Self::PowderGangers, Self::PlayerAllies)
                | (Self::PlayerAllies, Self::Wildlife)
                | (Self::Wildlife, Self::PlayerAllies)
                | (Self::PowderGangers, Self::Wildlife)
                | (Self::Wildlife, Self::PowderGangers)
        )
    }
}

/// Optional Chapter 1 scripted encounter role (allows baked standalone scenes to activate
/// Sunny Smiles as a companion or spawn the *Ghost Town Gunfight* street battle without BSAs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ActorRaidRole {
    #[default]
    Normal = 0,
    /// Inactive until *Ghost Town Gunfight* (`Stage 70`) starts (Joe Cobb & Powder Gangers).
    RaidAttacker = 1,
    /// Inactive until *Ghost Town Gunfight* (`Stage 70`) starts (Recruited Goodsprings defenders).
    RaidDefender = 2,
    /// Inactive until Sunny Smiles accompanies the player (`Back in the Saddle` / Goodsprings Source).
    CompanionFollower = 3,
}

impl ActorRaidRole {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::RaidAttacker,
            2 => Self::RaidDefender,
            3 => Self::CompanionFollower,
            _ => Self::Normal,
        }
    }
}

/// Renderable actor instance placed in the scene, with geometry in actor-local space (feet at Z=0)
/// and an optional `ActorSkinRig` for real `.kf` skeletal animation.
#[derive(Clone, Debug)]
pub struct ActorInstance {
    pub form_id: u32,
    pub base_id: u32,
    pub race_id: Option<u32>,
    pub name: String,
    pub edid: String,
    pub is_creature: bool,
    pub is_female: bool,
    pub services: u32,
    pub max_hp: f32,
    pub attack_damage: f32,
    pub dt: f32,
    pub hostile_by_default: bool,
    pub faction: FactionGroup,
    pub has_ranged_weapon: bool,
    pub raid_role: ActorRaidRole,
    pub loot_items: Vec<(u32, u32)>,
    pub transform: Transform,
    pub local_aabb: Aabb,
    pub local_height: f32,
    pub aabb: Aabb,
    pub triangle_count: usize,
    pub phase: f32,
    pub batches: Vec<MeshBatch>,
    pub skin_rig: Option<ActorSkinRig>,
}

impl ActorInstance {
    /// Returns `true` when this humanoid actor has non-empty clothing/armor torso geometry
    /// (verifying that Powder Gangers & NPCs wear actual outfits rather than bare underwear meshes).
    pub fn has_dressed_armor_mesh(&self) -> bool {
        if self.is_creature {
            return true;
        }
        let mut armor_tris = 0usize;
        for b in &self.batches {
            let tris = b.indices.len() / 3;
            if tris == 0 {
                continue;
            }
            let Some(tex) = b.texture_path.as_deref() else {
                continue;
            };
            let low = tex.to_ascii_lowercase();
            let is_bare_skin = low.contains("upperbodymale")
                || low.contains("upperbodyfemale")
                || low.contains("headhuman")
                || low.contains("headfemale")
                || low.contains("handmale")
                || low.contains("handfemale")
                || low.contains("eye")
                || low.contains("hair")
                || low.contains("powdergang04");
            let is_clothing = low.contains("armor\\")
                || low.contains("armor/")
                || low.contains("outfit")
                || low.contains("powdergang")
                || low.contains("clothes")
                || low.contains("jumpsuit")
                || low.contains("duster")
                || low.contains("ncr")
                || low.contains("vault");
            if is_clothing && !is_bare_skin {
                armor_tris += tris;
            }
        }
        armor_tris > 120
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActorAnimKind {
    Idle,
    Walk,
    Sit,
    Attack,
    RangedAttack,
    HitFlinch,
    Death,
}

/// Resolve ordered candidate `.kf` VFS paths for an actor's skeleton & motion state.
pub fn resolve_actor_kf_candidates(
    skeleton_path: &str,
    is_creature: bool,
    is_female: bool,
    kind: ActorAnimKind,
) -> Vec<String> {
    let norm = normalize_vfs_path(skeleton_path);
    let base_dir = parent_vfs_dir(&norm);
    if !is_creature {
        match kind {
            ActorAnimKind::Idle => vec![
                "meshes\\characters\\_male\\locomotion\\mtidle.kf".to_string(),
                "meshes\\characters\\_male\\mtidle.kf".to_string(),
            ],
            ActorAnimKind::Walk => {
                if is_female {
                    vec![
                        "meshes\\characters\\_male\\locomotion\\female\\mtforward.kf".to_string(),
                        "meshes\\characters\\_male\\locomotion\\male\\mtforward.kf".to_string(),
                    ]
                } else {
                    vec![
                        "meshes\\characters\\_male\\locomotion\\male\\mtforward.kf".to_string(),
                        "meshes\\characters\\_male\\locomotion\\female\\mtforward.kf".to_string(),
                    ]
                }
            }
            ActorAnimKind::Sit => vec![
                "meshes\\characters\\_male\\idleanims\\sitchairrelaxa.kf".to_string(),
                "meshes\\characters\\_male\\idleanims\\sitchairleanbacka.kf".to_string(),
                "meshes\\characters\\_male\\locomotion\\mtidle.kf".to_string(),
            ],
            ActorAnimKind::Attack => vec![
                "meshes\\characters\\_male\\h2hattackleft_a.kf".to_string(),
                "meshes\\characters\\_male\\1hpattackright.kf".to_string(),
                "meshes\\characters\\_male\\locomotion\\mtidle.kf".to_string(),
            ],
            ActorAnimKind::RangedAttack => vec![
                "meshes\\characters\\_male\\1hpattackright.kf".to_string(),
                "meshes\\characters\\_male\\2haattackright.kf".to_string(),
                "meshes\\characters\\_male\\2hrattackright.kf".to_string(),
                "meshes\\characters\\_male\\1hpaim.kf".to_string(),
                "meshes\\characters\\_male\\locomotion\\mtidle.kf".to_string(),
            ],
            ActorAnimKind::HitFlinch => vec![
                "meshes\\characters\\_male\\idleanims\\mt_hittorso.kf".to_string(),
                "meshes\\characters\\_male\\idleanims\\mt_hithead.kf".to_string(),
            ],
            ActorAnimKind::Death => vec![
                "meshes\\characters\\_male\\idleanims\\mt_knockdownfaceup.kf".to_string(),
                "meshes\\characters\\_male\\idleanims\\mt_knockdownfacedown.kf".to_string(),
                "meshes\\characters\\_male\\2hadeath.kf".to_string(),
                "meshes\\characters\\_male\\idleanims\\deathpose1.kf".to_string(),
            ],
        }
    } else if !base_dir.is_empty() {
        match kind {
            ActorAnimKind::Idle | ActorAnimKind::Sit => vec![
                format!("{base_dir}\\mtidle.kf"),
                format!("{base_dir}\\locomotion\\mtidle.kf"),
            ],
            ActorAnimKind::Walk => vec![
                format!("{base_dir}\\locomotion\\mtforward.kf"),
                format!("{base_dir}\\locomotion\\mtfastforward.kf"),
                format!("{base_dir}\\mtforward.kf"),
                format!("{base_dir}\\mtidle.kf"),
            ],
            ActorAnimKind::Attack | ActorAnimKind::RangedAttack => vec![
                format!("{base_dir}\\h2hattackleft.kf"),
                format!("{base_dir}\\h2hattackright.kf"),
                format!("{base_dir}\\h2hattackpower.kf"),
                format!("{base_dir}\\mtidle.kf"),
            ],
            ActorAnimKind::HitFlinch => vec![
                format!("{base_dir}\\idleanims\\hitreaction_torso.kf"),
                format!("{base_dir}\\idleanims\\hitreaction_head.kf"),
            ],
            ActorAnimKind::Death => vec![
                format!("{base_dir}\\idleanims\\mt_knockdownfaceup.kf"),
                format!("{base_dir}\\death.kf"),
            ],
        }
    } else {
        Vec::new()
    }
}

/// Runtime `.kf` clip cache backed by either pre-baked `.obanim` clips or raw VFS `.kf` files.
#[derive(Default)]
pub struct AnimLibrary {
    clips: HashMap<String, Option<KfClip>>,
}

impl AnimLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_prebaked(&mut self, vfs_path: String, clip: KfClip) {
        self.clips.insert(normalize_vfs_path(&vfs_path), Some(clip));
    }

    pub fn clip_count(&self) -> usize {
        self.clips.values().filter(|v| v.is_some()).count()
    }

    /// Look up or lazily load the best matching `.kf` clip for `actor` and `kind`.
    pub fn get_for_actor(
        &mut self,
        actor: &ActorInstance,
        kind: ActorAnimKind,
        vfs: &Vfs,
    ) -> Option<&KfClip> {
        let skel_path = actor.skin_rig.as_ref()?.skeleton_path.as_str();
        let candidates =
            resolve_actor_kf_candidates(skel_path, actor.is_creature, actor.is_female, kind);
        for cand in &candidates {
            let key = normalize_vfs_path(cand);
            if !self.clips.contains_key(&key) {
                let loaded = vfs.read(&key).ok().and_then(|bytes| parse_kf(&bytes).ok());
                self.clips.insert(key.clone(), loaded);
            }
            if self.clips.get(&key).and_then(|o| o.as_ref()).is_some() {
                return self.clips.get(&key).and_then(|o| o.as_ref());
            }
        }
        None
    }
}

/// Re-skin all vertex batches of `actor` on CPU using `clip` at `time` (seconds).
/// Returns `(animated_bone_count, max_vertex_displacement)` and writes updated vertices into `out_batches`.
pub fn reskin_actor_with_kf(
    actor: &ActorInstance,
    clip: &KfClip,
    time: f32,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    reskin_actor_with_kf_mode(actor, clip, time, true, out_batches)
}

/// Re-skin all vertex batches of `actor` on CPU using `clip` at `time` (seconds), optionally clamping
/// one-shot clips (`looping = false`) for combat/flinch/death animations.
pub fn reskin_actor_with_kf_mode(
    actor: &ActorInstance,
    clip: &KfClip,
    time: f32,
    looping: bool,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    reskin_actor_with_kf_speaking(actor, clip, time, looping, 0.0, 0.0, 0.0, out_batches)
}

/// Re-skin all vertex batches of `actor` on CPU with `.kf` clip + expressive speaking head-nod &
/// upper-body conversational cadence (`head_pitch_rad`, `head_yaw_rad`, `spine_pitch_rad`).
#[allow(clippy::too_many_arguments)]
pub fn reskin_actor_with_kf_speaking(
    actor: &ActorInstance,
    clip: &KfClip,
    time: f32,
    looping: bool,
    head_pitch_rad: f32,
    head_yaw_rad: f32,
    spine_pitch_rad: f32,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    reskin_actor_with_kf_lip_pose(
        actor,
        clip,
        time,
        looping,
        head_pitch_rad,
        head_yaw_rad,
        0.0,
        spine_pitch_rad,
        openbryo_formats::lip::LipPose::default(),
        out_batches,
    )
}

/// Re-skin all vertex batches of `actor` on CPU with `.kf` clip + live `.lip` facial/head pose
/// (skeletal `Bip01 Head`/`Neck`/`Spine2`/`Jaw` rotation plus subtle lower-head jaw/lip and
/// upper-eyelid vertex articulation on the head-bound submesh — zero shader changes!).
#[allow(clippy::too_many_arguments)]
pub fn reskin_actor_with_kf_lip_pose(
    actor: &ActorInstance,
    clip: &KfClip,
    time: f32,
    looping: bool,
    head_pitch_rad: f32,
    head_yaw_rad: f32,
    head_roll_rad: f32,
    spine_pitch_rad: f32,
    lip: openbryo_formats::lip::LipPose,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    let Some(rig) = actor.skin_rig.as_ref() else {
        return (0, 0.0);
    };
    let jaw_bone_rad = -lip.jaw_open.clamp(0.0, 1.0) * 18.0_f32.to_radians();
    let (posed_bones, animated_bones) = rig.skeleton.evaluate_with_kf_lip(
        clip,
        time,
        looping,
        head_pitch_rad,
        head_yaw_rad,
        head_roll_rad,
        spine_pitch_rad,
        jaw_bone_rad,
    );
    if animated_bones == 0 {
        return (0, 0.0);
    }
    let disp = reskin_actor_with_bone_map(actor, rig, &posed_bones, out_batches);
    if !actor.is_creature
        && (lip.jaw_open > 0.015
            || lip.lip_round > 0.015
            || lip.lip_wide > 0.015
            || lip.blink > 0.05)
    {
        apply_head_lip_vertex_deform(actor, rig, &posed_bones, lip, out_batches);
    }
    (animated_bones, disp)
}

/// Re-skin `actor` into an articulated skeletal death collapse (`progress` in `0.0..=1.0`).
pub fn reskin_actor_death_collapse(
    actor: &ActorInstance,
    progress: f32,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    let Some(rig) = actor.skin_rig.as_ref() else {
        return (0, 0.0);
    };
    let (posed_bones, moved) = rig
        .skeleton
        .evaluate_death_collapse(progress, actor.is_creature);
    if moved == 0 {
        return (0, 0.0);
    }
    let disp = reskin_actor_with_bone_map(actor, rig, &posed_bones, out_batches);
    (moved, disp)
}

fn reskin_actor_with_bone_map(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_bones: &HashMap<String, Transform>,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> f32 {
    if out_batches.len() != actor.batches.len() {
        out_batches.clear();
        for b in &actor.batches {
            out_batches.push(b.vertices.clone());
        }
    }

    let mut max_disp_sq = 0.0f32;
    let mut palette: Vec<Transform> = Vec::new();

    for (bi, (batch, brig)) in actor.batches.iter().zip(rig.batch_rigs.iter()).enumerate() {
        let dst = &mut out_batches[bi];
        if dst.len() != batch.vertices.len() {
            *dst = batch.vertices.clone();
        }
        if brig.bones.is_empty() || brig.src_positions.len() != dst.len() {
            continue;
        }
        palette.clear();
        palette.reserve(brig.bones.len());
        for (bname, inv_bind) in &brig.bones {
            let bw = posed_bones
                .get(bname)
                .or_else(|| rig.skeleton.bones.get(bname))
                .copied()
                .unwrap_or(Transform::IDENTITY);
            palette.push(bw.combine(inv_bind));
        }

        for i in 0..dst.len() {
            let bw = brig.bone_weights[i];
            let w_total = (bw[0] as u32) + (bw[1] as u32) + (bw[2] as u32) + (bw[3] as u32);
            if w_total == 0 {
                continue;
            }
            let bi4 = brig.bone_indices[i];
            let sp = Vec3::new(
                brig.src_positions[i][0],
                brig.src_positions[i][1],
                brig.src_positions[i][2],
            );
            let sn = Vec3::new(
                brig.src_normals[i][0],
                brig.src_normals[i][1],
                brig.src_normals[i][2],
            );

            let mut acc_p = Vec3::ZERO;
            let mut acc_n = Vec3::ZERO;
            let inv_w = 1.0 / (w_total as f32);
            for slot in 0..4 {
                let w_u8 = bw[slot];
                if w_u8 == 0 {
                    continue;
                }
                let pidx = bi4[slot] as usize;
                if pidx >= palette.len() {
                    continue;
                }
                let wf = (w_u8 as f32) * inv_w;
                let xf = &palette[pidx];
                acc_p = acc_p.add(xf.transform_point(sp).scale(wf));
                acc_n = acc_n.add(xf.transform_normal(sn).scale(wf));
            }
            let prev = batch.vertices[i].pos;
            let dx = acc_p.x - prev[0];
            let dy = acc_p.y - prev[1];
            let dz = acc_p.z - prev[2];
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 > max_disp_sq {
                max_disp_sq = d2;
            }
            dst[i].pos = acc_p.to_array();
            dst[i].normal = acc_n.normalize_or_z().to_array();
        }
    }

    max_disp_sq.sqrt()
}

/// Apply subtle, shader-free CPU vertex articulation to lower-head jaw/mouth and eye-blink bands
/// on humanoid vertices predominantly bound to `bip01 head` / `npc head` (skipped on hair/hat/body).
fn apply_head_lip_vertex_deform(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_bones: &HashMap<String, Transform>,
    lip: openbryo_formats::lip::LipPose,
    out_batches: &mut [Vec<Vertex>],
) {
    // Only apply to facial/head submeshes (skip if the skeleton already has an explicit jaw bone).
    if rig
        .skeleton
        .bones
        .keys()
        .any(|k| k == "bip01 jaw" || k == "npc jaw")
    {
        return;
    }
    let Some(head_bind) = rig
        .skeleton
        .bones
        .get("bip01 head")
        .or_else(|| rig.skeleton.bones.get("npc head"))
        .copied()
    else {
        return;
    };
    let head_posed = posed_bones
        .get("bip01 head")
        .or_else(|| posed_bones.get("npc head"))
        .copied()
        .unwrap_or(head_bind);
    let head_inv = head_posed.inverse();
    let head_rot_delta = head_posed.rotation.mul_mat3(&head_bind.rotation.transpose());
    let down_dir = head_rot_delta.mul_vec3(Vec3::new(0.0, 0.0, -1.0)).normalize_or_z();
    let fwd_dir = head_rot_delta.mul_vec3(Vec3::Y).normalize_or_z();
    let right_dir = head_rot_delta.mul_vec3(Vec3::X).normalize_or_z();

    let jaw = lip.jaw_open.clamp(0.0, 1.0);
    let round = lip.lip_round.clamp(0.0, 1.0);
    let wide = lip.lip_wide.clamp(0.0, 1.0);
    let blink = lip.blink.clamp(0.0, 1.0);
    let _ = head_inv;

    for (bi, (batch, brig)) in actor.batches.iter().zip(rig.batch_rigs.iter()).enumerate() {
        let Some(dst) = out_batches.get_mut(bi) else {
            continue;
        };
        // Identify face/headskin batches when a texture path is present; skip hair/hats/eyewear.
        if let Some(tex) = batch.texture_path.as_deref() {
            let tl = tex.to_ascii_lowercase();
            if tl.contains("hair")
                || tl.contains("hat")
                || tl.contains("helmet")
                || tl.contains("glasses")
                || tl.contains("beard")
                || tl.contains("outfit")
                || tl.contains("armor")
                || tl.contains("upperbody")
                || tl.contains("hand")
            {
                continue;
            }
            if !tl.contains("head") && !tl.contains("face") && !tl.contains("mouth") {
                continue;
            }
        }
        let head_slot = brig
            .bones
            .iter()
            .position(|(n, _)| n == "bip01 head" || n == "npc head");
        let Some(head_slot_u16) = head_slot.map(|s| s as u16) else {
            continue;
        };

        for i in 0..dst.len().min(brig.src_positions.len()) {
            let bw = brig.bone_weights[i];
            let bi4 = brig.bone_indices[i];
            let mut hw = 0u32;
            let mut tw = 0u32;
            for slot in 0..4 {
                tw += bw[slot] as u32;
                if bi4[slot] == head_slot_u16 {
                    hw += bw[slot] as u32;
                }
            }
            if tw == 0 || hw * 2 < tw {
                continue;
            }
            let sp = Vec3::new(
                brig.src_positions[i][0],
                brig.src_positions[i][1],
                brig.src_positions[i][2],
            );
            // Offset in actor-local bind space relative to `Bip01 Head` pivot (`+Y` face forward, `+Z` up).
            let rel = sp.sub(head_bind.translation);
            if rel.y < 1.8 {
                continue;
            }
            let front_w = ((rel.y - 1.8) / 4.2).clamp(0.0, 1.0);
            let center_w = (1.0 - (rel.x.abs() / 5.2)).clamp(0.0, 1.0);
            let mut delta = Vec3::ZERO;

            // Lower-face jaw / mouth articulation band (around chin/lower lip: z in [-4.5, +1.8]).
            if (jaw > 0.015 || round > 0.015 || wide > 0.015) && rel.z >= -4.8 && rel.z <= 2.2 {
                // Peak weight near the lower lip / chin (~z = -1.2), tapering cleanly to 0 at cheeks & nose.
                let z_norm = ((2.2 - rel.z) / 5.2).clamp(0.0, 1.0);
                let z_taper = if rel.z < -2.6 {
                    ((rel.z + 4.8) / 2.2).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let w = front_w * center_w * z_norm * z_taper;
                if w > 0.01 {
                    let drop = jaw * 1.45 * w;
                    let pucker = round * 0.50 * w;
                    let side = (wide - round * 0.45) * 0.35 * w * (rel.x / 3.5).clamp(-1.0, 1.0);
                    delta = delta
                        .add(down_dir.scale(drop))
                        .add(fwd_dir.scale(pucker))
                        .add(right_dir.scale(side));
                }
            }

            // Subtle upper-eyelid blink drop (around eye sockets: z in [3.8, 6.2], |x| in [1.0, 3.8]).
            if blink > 0.05 && rel.z >= 3.8 && rel.z <= 6.2 && rel.x.abs() >= 0.9 && rel.x.abs() <= 3.9 {
                let eye_x = (1.0 - ((rel.x.abs() - 2.3).abs() / 1.6)).clamp(0.0, 1.0);
                let eye_z = (1.0 - ((rel.z - 5.1).abs() / 1.2)).clamp(0.0, 1.0);
                let ew = front_w * eye_x * eye_z * blink;
                if ew > 0.01 {
                    delta = delta.add(down_dir.scale(0.55 * ew));
                }
            }

            if delta.length_sq() > 1e-6 {
                dst[i].pos[0] += delta.x;
                dst[i].pos[1] += delta.y;
                dst[i].pos[2] += delta.z;
            }
        }
    }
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
    build_actor_instances_for_level(vfs, esm, placed, terrain, 1)
}

/// Build scene actor instances resolving `LVLN` leveled NPC lists & `LVLC` leveled creatures
/// dynamically against `player_level`!
pub fn build_actor_instances_for_level(
    vfs: &Vfs,
    esm: &EsmIndex,
    placed: &[PlacedActor],
    terrain: &TerrainHeightMap,
    player_level: u32,
) -> Vec<ActorInstance> {
    let mut skel_cache = SkeletonCache::new();
    let mut out = Vec::new();
    let lv = player_level.max(1);

    for (idx, actor) in placed.iter().enumerate() {
        let built = if actor.is_creature {
            build_creature(vfs, esm, actor, terrain, idx, &mut skel_cache)
        } else {
            build_npc(vfs, esm, actor, terrain, idx, lv, &mut skel_cache)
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
    let skel_path = crea
        .skeleton_model
        .as_deref()
        .filter(|p| !is_marker_skeleton(p))?;
    let skeleton = skel_cache.get(vfs, skel_path, false)?.clone();

    // NIFZ parts live relative to the directory containing the skeleton MODL.
    let base_dir = parent_vfs_dir(skel_path);
    let has_custom_screen = crea.model_parts.iter().any(|p| {
        let l = p.to_ascii_lowercase();
        l.contains("screen") && !l.contains("screenstatic")
    });

    let mut local_batches: Vec<(MeshBatch, Option<NifSkinBinding>)> = Vec::new();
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
    let local_height = ((local_aabb.max.z - local_aabb.min.z) * scale).clamp(24.0, 260.0);
    let triangle_count: usize = local_batches.iter().map(|(b, _)| b.indices.len() / 3).sum();
    let name = if !crea.full_name.is_empty() {
        crea.full_name.clone()
    } else if !crea.edid.is_empty() {
        crea.edid.clone()
    } else {
        "Creature".to_string()
    };
    let max_hp = if crea.health > 0 {
        (crea.health as f32).clamp(15.0, 500.0)
    } else {
        40.0
    };
    let attack_damage = if crea.attack_damage > 0 {
        (crea.attack_damage as f32).clamp(4.0, 65.0)
    } else {
        12.0
    };
    let hostile_by_default = is_creature_hostile(&crea, &name);
    let faction = classify_creature_faction(&crea, &name, hostile_by_default);
    let mut loot_items = resolve_actor_loot(esm, &crea.inventory);
    if loot_items.is_empty() || crate::identity::is_gecko(&crea.edid, crea.form_id, &name) {
        let fb = fallback_creature_loot(esm, &crea.edid, crea.form_id, &name);
        for (fid, qty) in fb {
            if !loot_items.iter().any(|&(id, _)| id == fid) {
                loot_items.push((fid, qty));
            }
        }
    }

    let (merged_batches, batch_rigs) = merge_actor_batches(local_batches);
    let skin_rig = Some(ActorSkinRig {
        skeleton_path: normalize_vfs_path(skel_path),
        skeleton,
        batch_rigs,
    });

    Some(ActorInstance {
        form_id: placed.form_id,
        base_id: crea.form_id,
        race_id: None,
        name,
        edid: crea.edid.clone(),
        is_creature: true,
        is_female: false,
        services: 0,
        max_hp,
        attack_damage,
        dt: 0.0,
        hostile_by_default,
        faction,
        has_ranged_weapon: false,
        raid_role: ActorRaidRole::Normal,
        loot_items,
        transform,
        local_aabb,
        local_height,
        aabb: world_aabb,
        triangle_count,
        phase: (idx as f32) * 1.37,
        batches: merged_batches,
        skin_rig,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_npc(
    vfs: &Vfs,
    esm: &EsmIndex,
    placed: &PlacedActor,
    terrain: &TerrainHeightMap,
    idx: usize,
    player_level: u32,
    skel_cache: &mut SkeletonCache,
) -> Option<ActorInstance> {
    let npc = resolve_npc(esm, placed.base_id, player_level, placed.form_id)?;
    const DEFAULT_HUMANOID_SKELETON: &str = "meshes\\characters\\_male\\skeleton.nif";
    let mut skel_path = npc
        .skeleton_model
        .as_deref()
        .filter(|p| !is_marker_skeleton(p))
        .unwrap_or(DEFAULT_HUMANOID_SKELETON);
    let mut skeleton = skel_cache.get(vfs, skel_path, true)?.clone();
    if skeleton.bones.is_empty() && !skel_path.eq_ignore_ascii_case(DEFAULT_HUMANOID_SKELETON) {
        if let Some(fallback) = skel_cache.get(vfs, DEFAULT_HUMANOID_SKELETON, true) {
            skel_path = DEFAULT_HUMANOID_SKELETON;
            skeleton = fallback.clone();
        }
    }

    let race = npc.race_id.and_then(|id| esm.races.get(&id));
    let race_parts: Option<&RaceGenderParts> = race.map(|r| {
        if npc.is_female {
            &r.female
        } else {
            &r.male
        }
    });

    let name = if !npc.full_name.is_empty() {
        npc.full_name.clone()
    } else if !npc.edid.is_empty() {
        npc.edid.clone()
    } else {
        "NPC".to_string()
    };
    let faction = classify_npc_faction(esm, &npc, &name);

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

    // Ensure every Powder Ganger & Joe Cobb wears a real full blue-denim NCRCF prison uniform
    // (`ArmorNVPGSoldier` / `ArmorNVPGPlain` / `ArmorNVPGGuardArmor`). Vanilla `ArmorNVPGSimple`
    // (`powdergang04.nif`) is only a shirtless bandolier + underwear mesh!
    if faction == FactionGroup::PowderGangers {
        let is_bare_pg = |a: &ArmorRecord| -> bool {
            let ed = a.edid.to_ascii_lowercase();
            let mp = a
                .male_model
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            ed.contains("pgsimple") || mp.contains("powdergang04")
        };
        let had_bare = worn_armors.iter().any(|a| is_bare_pg(a));
        if had_bare {
            worn_armors.retain(|a| !is_bare_pg(a));
        }
        let has_dressed_upper = worn_armors
            .iter()
            .any(|a| (a.biped_flags & BMDT_UPPER_BODY) != 0);
        if !has_dressed_upper {
            let is_joe = crate::identity::is_joe_cobb(&npc.edid, npc.form_id, &name);
            let preferred_edids: &[&str] = if is_joe {
                &["ArmorNVPGGuardArmor", "ArmorNVPGSoldier", "ArmorNVPGPlain"]
            } else {
                match (placed.form_id as usize) % 3 {
                    0 => &["ArmorNVPGSoldier", "ArmorNVPGPlain", "ArmorNVPGGuardArmor"],
                    1 => &["ArmorNVPGPlain", "ArmorNVPGGuardArmor", "ArmorNVPGSoldier"],
                    _ => &["ArmorNVPGGuardArmor", "ArmorNVPGSoldier", "ArmorNVPGPlain"],
                }
            };
            if let Some(uniform) = preferred_edids.iter().find_map(|edid| {
                esm.armors
                    .values()
                    .find(|a| a.edid.eq_ignore_ascii_case(edid))
            }) {
                occupied_slots |= uniform.biped_flags | BMDT_UPPER_BODY;
                worn_armors.push(uniform);
            }
        }
    }

    let has_upper_body_armor = (occupied_slots & BMDT_UPPER_BODY) != 0;
    let has_hands_armor = (occupied_slots & (BMDT_LEFT_HAND | BMDT_RIGHT_HAND)) != 0;
    let wears_hat = (occupied_slots & BMDT_HEADBAND_MASK) != 0;

    let mut local_batches: Vec<(MeshBatch, Option<NifSkinBinding>)> = Vec::new();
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
    let local_height = ((local_aabb.max.z - local_aabb.min.z) * scale).clamp(60.0, 180.0);
    let triangle_count: usize = local_batches.iter().map(|(b, _)| b.indices.len() / 3).sum();
    let max_hp = (npc.base_health as f32).clamp(40.0, 350.0);
    let armor_dt: f32 = worn_armors.iter().map(|a| a.dt).sum::<f32>().clamp(0.0, 30.0);
    let hostile_by_default = is_npc_hostile(&npc);
    let has_ranged_weapon = npc_has_ranged_weapon(esm, &npc, faction, &name);
    let mut loot_items = resolve_actor_loot(esm, &npc.item_counts);
    if faction == FactionGroup::PowderGangers {
        if let Some(dyn_w) = esm.find_weapon_by_edid("WeapNVDynamite") {
            if !loot_items.iter().any(|&(id, _)| id == dyn_w.form_id) {
                loot_items.push((dyn_w.form_id, 2));
            }
        }
    }
    if loot_items.is_empty() {
        if let Some(caps) = esm.find_misc_by_edid("Caps001") {
            loot_items.push((caps.form_id, 12));
        }
    }

    let (merged_batches, batch_rigs) = merge_actor_batches(local_batches);
    let skin_rig = Some(ActorSkinRig {
        skeleton_path: normalize_vfs_path(skel_path),
        skeleton,
        batch_rigs,
    });

    Some(ActorInstance {
        form_id: placed.form_id,
        base_id: npc.form_id,
        race_id: npc.race_id,
        name,
        edid: npc.edid.clone(),
        is_creature: false,
        is_female: npc.is_female,
        services: npc.services,
        max_hp,
        attack_damage: 14.0,
        dt: armor_dt,
        hostile_by_default,
        faction,
        has_ranged_weapon,
        raid_role: ActorRaidRole::Normal,
        loot_items,
        transform,
        local_aabb,
        local_height,
        aabb: world_aabb,
        triangle_count,
        phase: (idx as f32) * 1.618,
        batches: merged_batches,
        skin_rig,
    })
}

/// Returns `true` when an actor's `MODL` path points to an editor/spawn-point placeholder NIF
/// (e.g. `meshes\marker_creature.nif`) rather than a real articulated skeleton.
fn is_marker_skeleton(path: &str) -> bool {
    let norm = normalize_vfs_path(path);
    norm.is_empty() || crate::scene::is_marker_model_path(&norm)
}

fn resolve_npc(esm: &EsmIndex, id: u32, player_level: u32, seed: u32) -> Option<NpcRecord> {
    let resolved_id = esm.resolve_leveled_npc(id, player_level, seed, 4)?;
    let base = esm.npcs.get(&resolved_id)?.clone();
    let base_skel_valid = base
        .skeleton_model
        .as_deref()
        .is_some_and(|p| !is_marker_skeleton(p));
    if base.race_id.is_some() && !base.inventory.is_empty() && base_skel_valid {
        return Some(base);
    }
    // Fill missing appearance/inventory fields from TPLT template chain (resolving LVLN templates too).
    let mut merged = base;
    if !base_skel_valid {
        merged.skeleton_model = None;
    }
    let mut cur_tplt = merged.template_id;
    for step in 0..4 {
        let Some(tid) = cur_tplt else {
            break;
        };
        let Some(npc_tid) = esm.resolve_leveled_npc(tid, player_level, seed ^ (step as u32), 4)
        else {
            break;
        };
        let Some(tpl) = esm.npcs.get(&npc_tid) else {
            break;
        };
        if merged.full_name.is_empty() {
            merged.full_name = tpl.full_name.clone();
        }
        if merged.race_id.is_none() {
            merged.race_id = tpl.race_id;
        }
        if merged.skeleton_model.is_none() {
            if let Some(ref ts) = tpl.skeleton_model {
                if !is_marker_skeleton(ts) {
                    merged.skeleton_model = Some(ts.clone());
                }
            }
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
        if merged.factions.is_empty() {
            merged.factions = tpl.factions.clone();
        }
        if merged.services == 0 {
            merged.services = tpl.services;
        }
        cur_tplt = tpl.template_id;
    }
    Some(merged)
}

fn resolve_creature(esm: &EsmIndex, id: u32) -> Option<CreaRecord> {
    let resolved_id = esm.resolve_leveled_creature(id, 4)?;
    let base = esm.creatures.get(&resolved_id)?.clone();
    let base_skel_valid = base
        .skeleton_model
        .as_deref()
        .is_some_and(|p| !is_marker_skeleton(p));
    if base_skel_valid
        && !base.model_parts.is_empty()
        && !base.full_name.is_empty()
        && base.health > 0
    {
        return Some(base);
    }
    let mut merged = base;
    if !base_skel_valid {
        merged.skeleton_model = None;
    }
    let mut cur_tplt = merged.template_id;
    for _ in 0..6 {
        let Some(tid) = cur_tplt else {
            break;
        };
        let Some(crea_tid) = esm.resolve_leveled_creature(tid, 4) else {
            break;
        };
        let Some(tpl) = esm.creatures.get(&crea_tid) else {
            break;
        };
        if merged.full_name.is_empty() {
            merged.full_name = tpl.full_name.clone();
        }
        if merged.skeleton_model.is_none() {
            if let Some(ref ts) = tpl.skeleton_model {
                if !is_marker_skeleton(ts) {
                    merged.skeleton_model = Some(ts.clone());
                }
            }
        }
        if merged.model_parts.is_empty() {
            merged.model_parts = tpl.model_parts.clone();
        }
        if merged.health == 0 {
            merged.health = tpl.health;
        }
        if merged.attack_damage == 0 {
            merged.attack_damage = tpl.attack_damage;
        }
        merged.aggression = merged.aggression.max(tpl.aggression);
        if merged.inventory.is_empty() {
            merged.inventory = tpl.inventory.clone();
        }
        cur_tplt = tpl.template_id;
    }
    Some(merged)
}

fn is_creature_hostile(crea: &CreaRecord, name: &str) -> bool {
    let lower_edid = crea.edid.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    // Friendly named/town creatures stay non-hostile unless provoked
    if crate::identity::is_victor(&crea.edid, crea.form_id, name)
        || crate::identity::is_cheyenne(&crea.edid, crea.form_id, name)
        || lower_edid.contains("bighorner")
        || lower_edid.contains("brahmin")
        || lower_edid.contains("raven")
        || lower_name.contains("bighorner")
        || lower_name.contains("brahmin")
        || lower_name.contains("raven")
    {
        return false;
    }
    if crea.aggression >= 2 {
        return true;
    }
    if crea.aggression >= 1 {
        let wild_hostiles = [
            "gecko",
            "scorpion",
            "coyote",
            "mantis",
            "bloatfly",
            "cazador",
            "deathclaw",
            "molerat",
            "ant",
            "centaur",
            "nightstalker",
            "ghoul",
            "viper",
        ];
        return wild_hostiles
            .iter()
            .any(|kw| lower_edid.contains(kw) || lower_name.contains(kw));
    }
    false
}

fn classify_creature_faction(crea: &CreaRecord, name: &str, hostile: bool) -> FactionGroup {
    if crate::identity::is_cheyenne(&crea.edid, crea.form_id, name)
        || crate::identity::is_victor(&crea.edid, crea.form_id, name)
    {
        return FactionGroup::PlayerAllies;
    }
    if hostile {
        FactionGroup::Wildlife
    } else {
        FactionGroup::Neutral
    }
}

fn classify_npc_faction(esm: &EsmIndex, npc: &NpcRecord, name: &str) -> FactionGroup {
    for &(fid, _) in &npc.factions {
        if let Some(fedid) = esm.find_faction_edid(fid) {
            let fl = fedid.to_ascii_lowercase();
            if fl.contains("powdergang") {
                return FactionGroup::PowderGangers;
            }
            if fl.contains("goodsprings")
                || fl.contains("sunnysmiles")
                || fl.contains("ringo")
            {
                return FactionGroup::PlayerAllies;
            }
        }
    }
    if crate::identity::is_powder_ganger(&npc.edid, npc.form_id, name) {
        return FactionGroup::PowderGangers;
    }
    if crate::identity::is_sunny_smiles(&npc.edid, npc.form_id, name)
        || crate::identity::is_trudy(&npc.edid, npc.form_id, name)
        || crate::identity::is_easy_pete(&npc.edid, npc.form_id, name)
        || crate::identity::is_ringo(&npc.edid, npc.form_id, name)
        || crate::identity::is_doc_mitchell(&npc.edid, npc.form_id, name)
        || crate::identity::is_chet(&npc.edid, npc.form_id, name)
    {
        return FactionGroup::PlayerAllies;
    }
    FactionGroup::Neutral
}

fn npc_has_ranged_weapon(
    esm: &EsmIndex,
    npc: &NpcRecord,
    faction: FactionGroup,
    name: &str,
) -> bool {
    if faction == FactionGroup::PowderGangers {
        return true;
    }
    if crate::identity::is_sunny_smiles(&npc.edid, npc.form_id, name)
        || crate::identity::is_trudy(&npc.edid, npc.form_id, name)
        || crate::identity::is_easy_pete(&npc.edid, npc.form_id, name)
        || crate::identity::is_ringo(&npc.edid, npc.form_id, name)
    {
        return true;
    }
    for &item_id in &npc.inventory {
        if let Some(concrete) = esm.resolve_leveled_item(item_id, 3) {
            if let Some(w) = esm.weapons.get(&concrete) {
                if !w.is_melee() {
                    return true;
                }
            }
        }
    }
    false
}

fn is_npc_hostile(npc: &NpcRecord) -> bool {
    let lower = npc.edid.to_ascii_lowercase();
    if lower.starts_with("gs")
        || lower.contains("docmitchell")
        || lower.contains("easypete")
        || lower.contains("sunnysmiles")
        || lower.contains("trudy")
        || lower.contains("chet")
        || lower.contains("ringo")
        || lower.contains("settler")
    {
        return false;
    }
    npc.aggression >= 2
        || lower.contains("powderganger")
        || lower.contains("fiend")
        || lower.contains("jackal")
        || lower.contains("raider")
}

fn resolve_actor_loot(esm: &EsmIndex, raw: &[(u32, i32)]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &(item_id, count) in raw {
        let Some(concrete) = esm.resolve_leveled_item(item_id, 3) else {
            continue;
        };
        let qty = count.clamp(1, 25) as u32;
        if let Some(existing) = out.iter_mut().find(|(id, _)| *id == concrete) {
            existing.1 = existing.1.saturating_add(qty);
        } else if out.len() < 8 {
            out.push((concrete, qty));
        }
    }
    out
}

fn fallback_creature_loot(esm: &EsmIndex, edid: &str, base_id: u32, name: &str) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    if crate::identity::is_gecko(edid, base_id, name) {
        if let Some(meat) = esm
            .find_alch_by_edid("NVGeckoMeat")
            .or_else(|| esm.find_alch_by_edid("GeckoMeat"))
            .or_else(|| esm.find_alch_by_edid("NVGeckoSteak"))
            .or_else(|| esm.find_alch_by_edid("GeckoSteak"))
        {
            out.push((meat.form_id, 1));
        }
        if let Some(hide) = esm
            .find_misc_by_edid("GeckoHide")
            .or_else(|| esm.find_misc_by_edid("NVGeckoHide"))
            .or_else(|| esm.miscs.values().find(|m| m.edid.to_ascii_lowercase().contains("geckohide")))
        {
            out.push((hide.form_id, 1));
        }
    }
    if out.is_empty() {
        if let Some(caps) = esm.find_misc_by_edid("Caps001") {
            out.push((caps.form_id, 8));
        }
    }
    out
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
    out_batches: &mut Vec<(MeshBatch, Option<NifSkinBinding>)>,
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

        out_batches.push((
            MeshBatch {
                vertices: verts,
                indices: mesh.indices.clone(),
                texture_path: tex_path,
                alpha_mode,
                double_sided: mesh.double_sided,
                unlit: mesh.unlit,
                layer: 0,
                aabb,
                max_draw_dist: 0.0,
            },
            mesh.skin_binding.clone(),
        ));
    }
}

/// Merge actor submeshes sharing identical texture + alpha mode + double_sided + unlit to minimize draw calls,
/// preserving per-vertex CPU skinning weights & bone palettes in lockstep.
fn merge_actor_batches(
    batches: Vec<(MeshBatch, Option<NifSkinBinding>)>,
) -> (Vec<MeshBatch>, Vec<SkinBatchRig>) {
    #[derive(Hash, PartialEq, Eq)]
    struct Key {
        tex: Option<String>,
        alpha: AlphaMode,
        ds: bool,
        unlit: bool,
    }

    let make_rig = |b: &MeshBatch, bind: Option<NifSkinBinding>| -> SkinBatchRig {
        if let Some(sb) = bind {
            if sb.src_positions.len() == b.vertices.len() && sb.weights.len() == b.vertices.len() {
                let mut bone_indices = Vec::with_capacity(sb.weights.len());
                let mut bone_weights = Vec::with_capacity(sb.weights.len());
                for (bi, bw) in sb.weights {
                    bone_indices.push(bi);
                    bone_weights.push(bw);
                }
                return SkinBatchRig {
                    bones: sb.bones,
                    src_positions: sb.src_positions.into_iter().map(Vec3::to_array).collect(),
                    src_normals: sb.src_normals.into_iter().map(Vec3::to_array).collect(),
                    bone_indices,
                    bone_weights,
                };
            }
        }
        let n = b.vertices.len();
        SkinBatchRig {
            bones: Vec::new(),
            src_positions: b.vertices.iter().map(|v| v.pos).collect(),
            src_normals: b.vertices.iter().map(|v| v.normal).collect(),
            bone_indices: vec![[0u16; 4]; n],
            bone_weights: vec![[0u8; 4]; n],
        }
    };

    let mut map: HashMap<Key, (MeshBatch, SkinBatchRig)> = HashMap::new();
    for (b, bind) in batches {
        let key = Key {
            tex: b.texture_path.clone(),
            alpha: b.alpha_mode,
            ds: b.double_sided,
            unlit: b.unlit,
        };
        let rig = make_rig(&b, bind);
        if let Some((existing, ex_rig)) = map.get_mut(&key) {
            let base_v = existing.vertices.len() as u32;
            let base_b = ex_rig.bones.len() as u16;
            existing.vertices.extend_from_slice(&b.vertices);
            existing.indices.extend(b.indices.iter().map(|&i| base_v + i));
            existing.aabb.merge(b.aabb);
            ex_rig.bones.extend(rig.bones);
            ex_rig.src_positions.extend(rig.src_positions);
            ex_rig.src_normals.extend(rig.src_normals);
            for mut bi in rig.bone_indices {
                for slot in &mut bi {
                    *slot = slot.saturating_add(base_b);
                }
                ex_rig.bone_indices.push(bi);
            }
            ex_rig.bone_weights.extend(rig.bone_weights);
        } else {
            map.insert(key, (b, rig));
        }
    }
    let mut pairs: Vec<(MeshBatch, SkinBatchRig)> = map.into_values().collect();
    pairs.sort_by(|a, b| a.0.texture_path.cmp(&b.0.texture_path));
    let mut out_batches = Vec::with_capacity(pairs.len());
    let mut out_rigs = Vec::with_capacity(pairs.len());
    for (b, r) in pairs {
        out_batches.push(b);
        out_rigs.push(r);
    }
    (out_batches, out_rigs)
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
