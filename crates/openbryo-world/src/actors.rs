//! Character (`ACHR`/`NPC_`) and Creature (`ACRE`/`CREA`) assembly with CPU skeleton skinning.

use std::collections::HashMap;

use openbryo_formats::bsa::Vfs;
use openbryo_formats::esm::{
    ensure_meshes_prefix, AltTexture, ArmorRecord, CreaRecord, EsmIndex, NpcRecord, PlacedActor,
    RaceGenderParts,
};
use openbryo_formats::facegen::{
    fgts_skin_tint, parse_egm, parse_tri, recompute_smooth_normals, EgmFile, TriFile,
};
use openbryo_formats::kf::{parse_kf, KfClip};
use openbryo_formats::math::{Aabb, Mat3, Transform, Vec3};
use openbryo_formats::nif::{
    parse_nif_skeleton, parse_nif_with_skeleton, ClipLayer, HeadGazePose, NifAlphaMode,
    NifLoadOptions, NifMesh, NifRagdollRig, NifSkeleton, NifSkinBinding,
};
use openbryo_formats::normalize_vfs_path;

use crate::terrain::TerrainHeightMap;
use crate::{AlphaMode, MaterialKey, MaterialProps, MeshBatch, Vertex};

/// Maximum bone palette entries per GPU-skinned mesh batch (`96` `mat3x4` = `4,608` B UBO).
pub const MAX_GPU_SKIN_BONES: usize = 96;

/// Convert a similarity `Transform` into 3 row-major `vec4`s (`mat3x4`) for GPU vertex skinning.
#[inline]
pub fn transform_to_mat3x4(xf: &Transform) -> [[f32; 4]; 3] {
    let m = &xf.rotation.m;
    let s = xf.scale;
    let t = xf.translation;
    [
        [m[0] * s, m[1] * s, m[2] * s, t.x],
        [m[3] * s, m[4] * s, m[5] * s, t.y],
        [m[6] * s, m[7] * s, m[8] * s, t.z],
    ]
}

/// Compute per-batch GPU bone palettes from an already-evaluated flat `posed_world` node slice.
/// Returns `None` for any batch that is unskinned (`bones.is_empty()`) or exceeds
/// [`MAX_GPU_SKIN_BONES`].
pub fn compute_actor_bone_palettes(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_world: &[Transform],
) -> Vec<Option<Vec<[[f32; 4]; 3]>>> {
    let mut out = Vec::with_capacity(actor.batches.len());
    for (batch, brig) in actor.batches.iter().zip(rig.batch_rigs.iter()) {
        if brig.bones.is_empty()
            || brig.bones.len() > MAX_GPU_SKIN_BONES
            || brig.src_positions.len() != batch.vertices.len()
        {
            out.push(None);
            continue;
        }
        let mut pal = Vec::with_capacity(brig.bones.len());
        let has_idx = brig.bone_node_indices.len() == brig.bones.len();
        for (k, (bname, inv_bind)) in brig.bones.iter().enumerate() {
            let bw = if has_idx {
                brig.bone_node_indices[k]
                    .and_then(|ni| posed_world.get(ni).copied())
            } else {
                rig.skeleton
                    .find_node_index(bname)
                    .and_then(|ni| posed_world.get(ni).copied())
            }
            .or_else(|| rig.skeleton.bones.get(bname).copied())
            .unwrap_or(Transform::IDENTITY);
            pal.push(transform_to_mat3x4(&bw.combine(inv_bind)));
        }
        out.push(Some(pal));
    }
    out
}

/// Evaluate `actor`'s blended `.kf` animation directly into `state.pose_buf` and return the
/// number of animated bones (without touching any vertex buffers!). Callers can then either
/// extract compact GPU bone palettes via [`compute_actor_bone_palettes`] or fall back to CPU
/// skinning when lip-sync morphing is active or a batch exceeds `MAX_GPU_SKIN_BONES`.
pub fn evaluate_actor_pose_blended(
    actor: &ActorInstance,
    state: &mut ActorAnimState,
    lib: &AnimLibrary,
    gaze: HeadGazePose,
) -> usize {
    let Some(rig) = actor.skin_rig.as_ref() else {
        return 0;
    };
    let (active_base_key, active_base_time, active_base_loop) =
        if let Some(ref ikey) = state.oneshot_idle_key {
            (ikey.as_str(), state.oneshot_idle_time, state.oneshot_idle_loop)
        } else {
            (state.base_clip_key.as_str(), state.base_time, state.base_looping)
        };
    let base_layer = lib.peek_by_key(active_base_key).map(|clip| ClipLayer {
        clip,
        time: active_base_time,
        looping: active_base_loop,
        weight: if state.prev_base_clip_key.is_some() {
            state.blend_alpha.clamp(0.0, 1.0)
        } else {
            1.0
        },
    });
    let prev_layer = if state.blend_alpha < 0.999 {
        state
            .prev_base_clip_key
            .as_deref()
            .and_then(|k| lib.peek_by_key(k))
            .map(|clip| ClipLayer {
                clip,
                time: state.prev_base_time,
                looping: state.prev_base_looping,
                weight: 1.0,
            })
    } else {
        None
    };
    let upper_layer = if state.upper_blend > 1e-4 {
        state
            .upper_clip_key
            .as_deref()
            .and_then(|k| lib.peek_by_key(k))
            .map(|clip| ClipLayer {
                clip,
                time: state.upper_time,
                looping: state.upper_looping,
                weight: state.upper_blend,
            })
    } else {
        None
    };
    let mask_opt = if rig.upper_body_mask.len() == rig.skeleton.nodes.len() {
        Some(rig.upper_body_mask.as_slice())
    } else {
        None
    };
    let animated = rig.skeleton.evaluate_blended_into(
        base_layer,
        prev_layer,
        upper_layer,
        mask_opt,
        gaze,
        &mut state.pose_buf,
    );
    if animated == 0 && base_layer.is_none() && upper_layer.is_none() {
        return 0;
    }
    animated.max(1)
}

/// Returns `true` when every skinned batch in `actor` can be hardware-skinned on the GPU
/// (i.e. at least one skinned batch and all skinned batches have `<= MAX_GPU_SKIN_BONES` bones).
pub fn actor_supports_gpu_skinning(actor: &ActorInstance) -> bool {
    let Some(rig) = actor.skin_rig.as_ref() else {
        return false;
    };
    if rig.batch_rigs.len() != actor.batches.len() {
        return false;
    }
    let mut any_skinned = false;
    for (batch, brig) in actor.batches.iter().zip(rig.batch_rigs.iter()) {
        if brig.bones.is_empty() {
            continue;
        }
        if brig.bones.len() > MAX_GPU_SKIN_BONES || brig.src_positions.len() != batch.vertices.len() {
            return false;
        }
        any_skinned = true;
    }
    any_skinned
}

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
    /// Pre-indexed node indices into `ActorSkinRig::skeleton.nodes` (aligned 1:1 with `bones`).
    pub bone_node_indices: Vec<Option<usize>>,
    pub src_positions: Vec<[f32; 3]>,
    pub src_normals: Vec<[f32; 3]>,
    pub bone_indices: Vec<[u16; 4]>,
    /// Quantized weights (`0..=255`; all zeros = unskinned static vertex).
    pub bone_weights: Vec<[u8; 4]>,
    /// Milestone M11: per-vertex `NIF_PART_*` body-part bitmask from `BSDismemberSkinInstance`
    /// (empty on legacy v13–v28 `.obcell` packs, which fall back to bone-name mapping cleanly).
    pub body_part_mask: Vec<u8>,
}

/// Complete CPU skeletal animation rig attached to an `ActorInstance`.
#[derive(Clone, Debug)]
pub struct ActorSkinRig {
    pub skeleton_path: String,
    pub skeleton: NifSkeleton,
    pub batch_rigs: Vec<SkinBatchRig>,
    /// Precomputed upper-body bone mask over `skeleton.nodes` (spine descendants, excluding legs/pelvis).
    pub upper_body_mask: Vec<bool>,
}

impl ActorSkinRig {
    pub fn new(
        skeleton_path: String,
        skeleton: NifSkeleton,
        mut batch_rigs: Vec<SkinBatchRig>,
    ) -> Self {
        let upper_body_mask = skeleton.compute_upper_body_mask();
        for br in &mut batch_rigs {
            br.bone_node_indices = br
                .bones
                .iter()
                .map(|(name, _)| skeleton.find_node_index(name))
                .collect();
        }
        Self {
            skeleton_path,
            skeleton,
            batch_rigs,
            upper_body_mask,
        }
    }

    pub fn reindex(&mut self) {
        self.upper_body_mask = self.skeleton.compute_upper_body_mask();
        for br in &mut self.batch_rigs {
            br.bone_node_indices = br
                .bones
                .iter()
                .map(|(name, _)| self.skeleton.find_node_index(name))
                .collect();
        }
    }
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
    pub equipped_weapon_id: Option<u32>,
    pub initially_dead: bool,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ActorAnimKind {
    #[default]
    Idle,
    Walk,
    Run,
    Back,
    StrafeLeft,
    StrafeRight,
    SneakIdle,
    SneakWalk,
    Jump,
    SwimIdle,
    SwimForward,
    Sit,
    Sleep,
    Work,
    Equip,
    Unequip,
    Reload,
    Aim,
    Attack,
    RangedAttack,
    HitFlinch,
    Death,
    GetUp,
}

impl ActorAnimKind {
    pub const fn is_oneshot(self) -> bool {
        matches!(
            self,
            Self::Equip
                | Self::Unequip
                | Self::Reload
                | Self::Attack
                | Self::RangedAttack
                | Self::HitFlinch
                | Self::Death
                | Self::GetUp
        )
    }

    pub const fn is_upper_body(self) -> bool {
        matches!(
            self,
            Self::Equip
                | Self::Unequip
                | Self::Reload
                | Self::Aim
                | Self::Attack
                | Self::RangedAttack
                | Self::HitFlinch
        )
    }
}

/// Map a numeric Gamebryo `PlayGroup` ID (`0..=170`) to an `ActorAnimKind`.
pub fn map_play_group_id_to_kind(group_id: u16) -> Option<ActorAnimKind> {
    match group_id {
        0 => Some(ActorAnimKind::Idle),
        1 | 2 => Some(ActorAnimKind::Idle),
        3 => Some(ActorAnimKind::Walk),
        4 => Some(ActorAnimKind::Back),
        5 => Some(ActorAnimKind::StrafeLeft),
        6 => Some(ActorAnimKind::StrafeRight),
        7..=10 => Some(ActorAnimKind::Run),
        11..=14 => Some(ActorAnimKind::Walk), // dodge
        15 | 16 => Some(ActorAnimKind::Idle), // turn left/right
        17 => Some(ActorAnimKind::Equip),
        18 => Some(ActorAnimKind::Unequip),
        19 => Some(ActorAnimKind::Aim),
        20..=25 => Some(ActorAnimKind::Attack), // attack left/right/power
        26..=31 => Some(ActorAnimKind::Attack),
        32..=91 => Some(ActorAnimKind::RangedAttack), // AttackRight/3..8/Loop/Spin
        92..=121 => Some(ActorAnimKind::Reload),      // ReloadA..Z / PlaceMine / Throw
        122..=126 => Some(ActorAnimKind::HitFlinch),  // BlockHit / Recoil / Jam
        _ => None,
    }
}

/// Map a standard Gamebryo `PlayGroup` name (case-insensitive) to an `ActorAnimKind`.
pub fn map_play_group_name_to_kind(name: &str) -> Option<ActorAnimKind> {
    let low = name.trim().to_ascii_lowercase();
    match low.as_str() {
        "idle" | "dynamicidle" | "specialidle" | "turnleft" | "turnright" => {
            Some(ActorAnimKind::Idle)
        }
        "forward" => Some(ActorAnimKind::Walk),
        "backward" => Some(ActorAnimKind::Back),
        "left" => Some(ActorAnimKind::StrafeLeft),
        "right" => Some(ActorAnimKind::StrafeRight),
        "fastforward" | "fastbackward" | "fastleft" | "fastright" => Some(ActorAnimKind::Run),
        "equip" => Some(ActorAnimKind::Equip),
        "unequip" | "holster" => Some(ActorAnimKind::Unequip),
        "aim" | "aimis" | "blockidle" => Some(ActorAnimKind::Aim),
        s if s.starts_with("attack") || s.starts_with("cast") => Some(ActorAnimKind::Attack),
        s if s.starts_with("reload") => Some(ActorAnimKind::Reload),
        s if s.starts_with("hit")
            || s.starts_with("recoil")
            || s.starts_with("jam")
            || s.starts_with("block") =>
        {
            Some(ActorAnimKind::HitFlinch)
        }
        s if s.starts_with("dodge") => Some(ActorAnimKind::Walk),
        _ => None,
    }
}

/// Lightweight desktop-only damped capsule-chain settling state for dead actors with `NifRagdollRig`.
/// Sleeps automatically once velocity drops below threshold or `elapsed >= 2.0s` (0 CPU when idle).
#[derive(Clone, Debug, Default)]
pub struct RagdollRuntimeState {
    pub elapsed: f32,
    pub sleeping: bool,
    pub initialized: bool,
    /// Per-body positions in actor-local space (matching `NifRagdollRig::bodies`).
    pub body_pos: Vec<Vec3>,
    pub body_vel: Vec<Vec3>,
    /// Captured rest distances for `NifRagdollRig::constraints`.
    pub rest_lengths: Vec<f32>,
}

/// Per-actor two-layer animation mixer state (stored on `ActorRuntime`, NOT serialized to saves).
#[derive(Clone, Debug)]
pub struct ActorAnimState {
    pub base_kind: ActorAnimKind,
    pub base_clip_key: String,
    pub base_time: f32,
    pub base_looping: bool,
    pub prev_base_clip_key: Option<String>,
    pub prev_base_time: f32,
    pub prev_base_looping: bool,
    pub blend_alpha: f32,
    pub blend_duration: f32,
    pub upper_clip_key: Option<String>,
    pub upper_time: f32,
    pub upper_blend: f32,
    pub upper_looping: bool,
    pub oneshot_idle_key: Option<String>,
    pub oneshot_idle_time: f32,
    pub oneshot_idle_loop: bool,
    pub oneshot_idle_loops_left: u8,
    pub last_text_key_time: f32,
    pub speed_scale: f32,
    pub last_pos: Vec3,
    pub last_pos_valid: bool,
    pub slope_settled: bool,
    pub settled_pitch: f32,
    pub settled_roll: f32,
    pub ragdoll: Option<RagdollRuntimeState>,
    /// Reusable flat node-indexed pose buffer (avoids per-frame `HashMap` / `Vec` churn).
    pub pose_buf: Vec<Transform>,
}

impl Default for ActorAnimState {
    fn default() -> Self {
        Self {
            base_kind: ActorAnimKind::Idle,
            base_clip_key: String::new(),
            base_time: 0.0,
            base_looping: true,
            prev_base_clip_key: None,
            prev_base_time: 0.0,
            prev_base_looping: true,
            blend_alpha: 1.0,
            blend_duration: 0.18,
            upper_clip_key: None,
            upper_time: 0.0,
            upper_blend: 0.0,
            upper_looping: false,
            oneshot_idle_key: None,
            oneshot_idle_time: 0.0,
            oneshot_idle_loop: false,
            oneshot_idle_loops_left: 0,
            last_text_key_time: -1.0,
            speed_scale: 1.0,
            last_pos: Vec3::ZERO,
            last_pos_valid: false,
            slope_settled: false,
            settled_pitch: 0.0,
            settled_roll: 0.0,
            ragdoll: None,
            pose_buf: Vec::new(),
        }
    }
}

impl ActorAnimState {
    pub fn with_initial_phase(phase: f32) -> Self {
        Self {
            base_time: (phase.abs() * 0.73).rem_euclid(10.0),
            ..Self::default()
        }
    }

    /// Transition the base layer to a new clip key with a smooth cross-fade (`blend_secs`).
    pub fn set_base_clip(
        &mut self,
        kind: ActorAnimKind,
        clip_key: &str,
        looping: bool,
        blend_secs: f32,
    ) {
        if self.base_clip_key == clip_key && self.base_kind == kind && (looping || self.base_time < 0.05) {
            self.base_looping = looping;
            return;
        }
        if !self.base_clip_key.is_empty() && blend_secs > 1e-3 {
            self.prev_base_clip_key = Some(self.base_clip_key.clone());
            self.prev_base_time = self.base_time;
            self.prev_base_looping = self.base_looping;
            self.blend_duration = blend_secs.clamp(0.05, 0.5);
            self.blend_alpha = 0.0;
        } else {
            self.prev_base_clip_key = None;
            self.blend_alpha = 1.0;
        }
        self.base_kind = kind;
        self.base_clip_key.clear();
        self.base_clip_key.push_str(clip_key);
        self.base_time = 0.0;
        self.base_looping = looping;
        self.last_text_key_time = -1.0;
    }

    /// Trigger an upper-body overlay clip (e.g. `Attack`, `RangedAttack`, `Reload`, `Equip`, `HitFlinch`)
    /// starting cleanly from `t = 0.0`.
    pub fn trigger_upper(&mut self, clip_key: &str, looping: bool) {
        self.upper_clip_key = Some(clip_key.to_string());
        self.upper_time = 0.0;
        self.upper_blend = 1.0;
        self.upper_looping = looping;
    }

    /// Clear any active upper-body overlay clip.
    pub fn clear_upper(&mut self) {
        self.upper_clip_key = None;
        self.upper_time = 0.0;
        self.upper_blend = 0.0;
        self.upper_looping = false;
    }

    /// Trigger a full-body `PlayIdle` / `PlayGroup` clip starting at `t = 0.0`.
    /// When `loops == 0`, loops continuously until cleared; otherwise plays `loops` times.
    pub fn trigger_idle(&mut self, clip_key: &str, loops: u8) {
        if !self.base_clip_key.is_empty() {
            self.prev_base_clip_key = Some(self.base_clip_key.clone());
            self.prev_base_time = self.base_time;
            self.prev_base_looping = self.base_looping;
            self.blend_duration = 0.18;
            self.blend_alpha = 0.0;
        }
        self.oneshot_idle_key = Some(clip_key.to_string());
        self.oneshot_idle_time = 0.0;
        self.oneshot_idle_loop = loops == 0;
        self.oneshot_idle_loops_left = loops;
    }

    pub fn clear_idle(&mut self) {
        self.oneshot_idle_key = None;
        self.oneshot_idle_time = 0.0;
        self.oneshot_idle_loop = false;
        self.oneshot_idle_loops_left = 0;
    }

    /// Advance clocks, cross-fade alpha, and one-shot completions. Returns any `NiTextKeyExtraData`
    /// event labels crossed during this tick without double-triggering on loop wraparound.
    pub fn advance(&mut self, dt: f32, lib: &AnimLibrary) -> Vec<String> {
        let mut events = Vec::new();
        if dt <= 0.0 {
            return events;
        }
        let scale = self.speed_scale.clamp(0.25, 2.5);
        let scaled_dt = dt * scale;

        if self.blend_alpha < 1.0 {
            let dur = self.blend_duration.max(0.05);
            self.blend_alpha = (self.blend_alpha + dt / dur).min(1.0);
            if self.blend_alpha >= 1.0 {
                self.prev_base_clip_key = None;
            } else {
                self.prev_base_time += scaled_dt;
            }
        }

        // Advance active one-shot idle if set; otherwise advance base clip.
        if let Some(ref ikey) = self.oneshot_idle_key.clone() {
            let dur = lib
                .peek_by_key(ikey)
                .map(|c| c.duration.max(0.05))
                .unwrap_or(1.0);
            self.oneshot_idle_time += dt;
            if self.oneshot_idle_time >= dur {
                if self.oneshot_idle_loop {
                    self.oneshot_idle_time = self.oneshot_idle_time.rem_euclid(dur);
                } else if self.oneshot_idle_loops_left > 1 {
                    self.oneshot_idle_loops_left -= 1;
                    self.oneshot_idle_time -= dur;
                } else {
                    self.clear_idle();
                }
            }
        } else if !self.base_clip_key.is_empty() {
            let prev_t = self.base_time;
            let step = if matches!(
                self.base_kind,
                ActorAnimKind::Walk
                    | ActorAnimKind::Run
                    | ActorAnimKind::Back
                    | ActorAnimKind::StrafeLeft
                    | ActorAnimKind::StrafeRight
                    | ActorAnimKind::SneakWalk
                    | ActorAnimKind::SwimForward
            ) {
                scaled_dt
            } else {
                dt
            };
            self.base_time += step;
            if let Some(clip) = lib.peek_by_key(&self.base_clip_key) {
                let dur = clip.duration;
                if dur > 1e-4 {
                    if self.base_looping {
                        let new_t = self.base_time.rem_euclid(dur);
                        let p_norm = prev_t.rem_euclid(dur);
                        collect_crossed_text_keys(clip, self.last_text_key_time.max(p_norm), new_t, self.base_time >= dur && prev_t < dur, &mut events);
                        self.base_time = new_t;
                        self.last_text_key_time = new_t;
                    } else {
                        let new_t = self.base_time.min(dur);
                        collect_crossed_text_keys(clip, self.last_text_key_time.max(prev_t), new_t, false, &mut events);
                        self.base_time = new_t;
                        self.last_text_key_time = new_t;
                    }
                }
            }
        }

        // Advance upper-body overlay clip (one-shot clears cleanly on completion).
        if let Some(ref ukey) = self.upper_clip_key.clone() {
            let prev_u = self.upper_time;
            self.upper_time += dt;
            if let Some(clip) = lib.peek_by_key(ukey) {
                let dur = clip.duration.max(0.05);
                let new_u = if self.upper_looping {
                    self.upper_time.rem_euclid(dur)
                } else {
                    self.upper_time.min(dur)
                };
                collect_crossed_text_keys(clip, prev_u, new_u, self.upper_looping && new_u < prev_u, &mut events);
                if self.upper_looping {
                    self.upper_time = new_u;
                } else if self.upper_time >= dur {
                    self.clear_upper();
                } else {
                    // Quick smooth fade-out over the final 0.08s of one-shot upper-body clips.
                    let rem = dur - self.upper_time;
                    self.upper_blend = if rem < 0.08 { (rem / 0.08).clamp(0.0, 1.0) } else { 1.0 };
                }
            } else if self.upper_time > 0.6 && !self.upper_looping {
                self.clear_upper();
            }
        }

        events
    }
}

fn collect_crossed_text_keys(
    clip: &KfClip,
    prev_t: f32,
    new_t: f32,
    wrapped: bool,
    out: &mut Vec<String>,
) {
    if clip.text_keys.is_empty() {
        return;
    }
    for (kt, label) in &clip.text_keys {
        let hit = if wrapped || new_t < prev_t {
            *kt > prev_t || *kt <= new_t
        } else {
            *kt > prev_t && *kt <= new_t
        };
        if hit && !label.eq_ignore_ascii_case("start") && !label.eq_ignore_ascii_case("end") {
            out.push(label.clone());
        }
    }
}

/// Resolve ordered candidate `.kf` VFS paths for an actor's skeleton & motion state.
pub fn resolve_actor_kf_candidates(
    skeleton_path: &str,
    is_creature: bool,
    is_female: bool,
    kind: ActorAnimKind,
) -> Vec<String> {
    resolve_actor_kf_candidates_ex(skeleton_path, is_creature, is_female, kind, None, &[], &[])
}

/// Fallback order when an exact `ActorAnimKind` has no matching `.kf` clip.
fn fallback_anim_kinds(kind: ActorAnimKind) -> &'static [ActorAnimKind] {
    match kind {
        ActorAnimKind::Idle => &[ActorAnimKind::Idle],
        ActorAnimKind::Walk => &[ActorAnimKind::Walk, ActorAnimKind::Idle],
        ActorAnimKind::Run => &[ActorAnimKind::Run, ActorAnimKind::Walk, ActorAnimKind::Idle],
        ActorAnimKind::Back => &[ActorAnimKind::Back, ActorAnimKind::Walk, ActorAnimKind::Idle],
        ActorAnimKind::StrafeLeft => &[
            ActorAnimKind::StrafeLeft,
            ActorAnimKind::Walk,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::StrafeRight => &[
            ActorAnimKind::StrafeRight,
            ActorAnimKind::Walk,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::SneakIdle => &[ActorAnimKind::SneakIdle, ActorAnimKind::Idle],
        ActorAnimKind::SneakWalk => &[
            ActorAnimKind::SneakWalk,
            ActorAnimKind::Walk,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::Jump => &[ActorAnimKind::Jump, ActorAnimKind::Idle],
        ActorAnimKind::SwimIdle => &[
            ActorAnimKind::SwimIdle,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::SwimForward => &[
            ActorAnimKind::SwimForward,
            ActorAnimKind::SwimIdle,
            ActorAnimKind::Walk,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::Sit => &[ActorAnimKind::Sit, ActorAnimKind::Idle],
        ActorAnimKind::Sleep => &[
            ActorAnimKind::Sleep,
            ActorAnimKind::Sit,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::Work => &[ActorAnimKind::Work, ActorAnimKind::Idle],
        ActorAnimKind::Equip => &[ActorAnimKind::Equip, ActorAnimKind::Idle],
        ActorAnimKind::Unequip => &[ActorAnimKind::Unequip, ActorAnimKind::Idle],
        ActorAnimKind::Reload => &[ActorAnimKind::Reload, ActorAnimKind::Idle],
        ActorAnimKind::Aim => &[ActorAnimKind::Aim, ActorAnimKind::Idle],
        ActorAnimKind::Attack => &[ActorAnimKind::Attack, ActorAnimKind::Idle],
        ActorAnimKind::RangedAttack => &[
            ActorAnimKind::RangedAttack,
            ActorAnimKind::Attack,
            ActorAnimKind::Idle,
        ],
        ActorAnimKind::HitFlinch => &[ActorAnimKind::HitFlinch],
        ActorAnimKind::Death => &[ActorAnimKind::Death],
        ActorAnimKind::GetUp => &[ActorAnimKind::GetUp, ActorAnimKind::Idle],
    }
}

/// Resolve ordered candidate `.kf` VFS paths incorporating weapon prefix, `CREA.KFFZ`,
/// inherited `CSCR` skeleton directories, and graceful fallback chains.
pub fn resolve_actor_kf_candidates_ex(
    skeleton_path: &str,
    is_creature: bool,
    is_female: bool,
    kind: ActorAnimKind,
    weapon_prefix: Option<&str>,
    kffz: &[String],
    extra_dirs: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |s: String| {
        if !out.iter().any(|x: &String| x.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    };
    let norm = normalize_vfs_path(skeleton_path);
    let base_dir = parent_vfs_dir(&norm).to_string();
    let wp = match weapon_prefix {
        Some("1ha") => "1hp",
        Some("1gm") => "1gt",
        Some(p) if !p.is_empty() => p,
        _ => "h2h",
    };

    for &k in fallback_anim_kinds(kind) {
        if !is_creature {
            let (g1, g2) = if is_female { ("female", "male") } else { ("male", "female") };
            match k {
                ActorAnimKind::Idle => {
                    push_unique("meshes\\characters\\_male\\locomotion\\mtidle.kf".into());
                    push_unique("meshes\\characters\\_male\\mtidle.kf".into());
                }
                ActorAnimKind::Walk => {
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\mtforward.kf"));
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g2}\\mtforward.kf"));
                }
                ActorAnimKind::Run => {
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\mtfastforward.kf"));
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g2}\\mtfastforward.kf"));
                    push_unique("meshes\\characters\\_male\\locomotion\\mtfastforward.kf".into());
                }
                ActorAnimKind::Back => {
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\mtbackward.kf"));
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g2}\\mtbackward.kf"));
                }
                ActorAnimKind::StrafeLeft => {
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\mtleft.kf"));
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g2}\\mtleft.kf"));
                }
                ActorAnimKind::StrafeRight => {
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\mtright.kf"));
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g2}\\mtright.kf"));
                }
                ActorAnimKind::SneakIdle => {
                    push_unique("meshes\\characters\\_male\\locomotion\\sneakmtidle.kf".into());
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\sneakmtidle.kf"));
                }
                ActorAnimKind::SneakWalk => {
                    push_unique(format!("meshes\\characters\\_male\\locomotion\\{g1}\\sneakmtforward.kf"));
                    push_unique("meshes\\characters\\_male\\locomotion\\sneakmtforward.kf".into());
                }
                ActorAnimKind::Jump => {
                    push_unique("meshes\\characters\\_male\\locomotion\\mtjumpstart.kf".into());
                    push_unique("meshes\\characters\\_male\\locomotion\\mtjumploop.kf".into());
                }
                ActorAnimKind::SwimIdle => {
                    push_unique("meshes\\characters\\_male\\locomotion\\swimmtidle.kf".into());
                }
                ActorAnimKind::SwimForward => {
                    push_unique("meshes\\characters\\_male\\locomotion\\swimmtforward.kf".into());
                }
                ActorAnimKind::Sit => {
                    push_unique("meshes\\characters\\_male\\idleanims\\sitchairrelaxa.kf".into());
                    push_unique("meshes\\characters\\_male\\idleanims\\sitchairleanbacka.kf".into());
                }
                ActorAnimKind::Sleep => {
                    push_unique("meshes\\characters\\_male\\idleanims\\dynamicidle_sleep.kf".into());
                    push_unique("meshes\\characters\\_male\\idleanims\\dynamicidle_nvsleeponbedonback.kf".into());
                }
                ActorAnimKind::Work => {
                    push_unique("meshes\\characters\\_male\\idleanims\\useopenterminalstanding.kf".into());
                    push_unique("meshes\\characters\\_male\\idleanims\\scientistinspectterminala.kf".into());
                }
                ActorAnimKind::Equip => {
                    push_unique(format!("meshes\\characters\\_male\\{wp}equip.kf"));
                    push_unique("meshes\\characters\\_male\\1hpequip.kf".into());
                    push_unique("meshes\\characters\\_male\\h2hequip.kf".into());
                }
                ActorAnimKind::Unequip => {
                    push_unique(format!("meshes\\characters\\_male\\{wp}unequip.kf"));
                    push_unique(format!("meshes\\characters\\_male\\{wp}holster.kf"));
                    push_unique("meshes\\characters\\_male\\1hpholster.kf".into());
                }
                ActorAnimKind::Reload => {
                    push_unique(format!("meshes\\characters\\_male\\{wp}reloada.kf"));
                    push_unique("meshes\\characters\\_male\\1hpreloada.kf".into());
                    push_unique("meshes\\characters\\_male\\2hrreloada.kf".into());
                }
                ActorAnimKind::Aim => {
                    push_unique(format!("meshes\\characters\\_male\\{wp}aim.kf"));
                    push_unique("meshes\\characters\\_male\\1hpaim.kf".into());
                    push_unique("meshes\\characters\\_male\\2hraim.kf".into());
                }
                ActorAnimKind::Attack => {
                    if wp != "h2h" {
                        push_unique(format!("meshes\\characters\\_male\\{wp}attackright.kf"));
                        push_unique(format!("meshes\\characters\\_male\\{wp}attackleft.kf"));
                    }
                    push_unique("meshes\\characters\\_male\\h2hattackleft_a.kf".into());
                    push_unique("meshes\\characters\\_male\\1hpattackright.kf".into());
                }
                ActorAnimKind::RangedAttack => {
                    if wp != "h2h" {
                        push_unique(format!("meshes\\characters\\_male\\{wp}attackright.kf"));
                        push_unique(format!("meshes\\characters\\_male\\{wp}attackloop.kf"));
                    }
                    push_unique("meshes\\characters\\_male\\1hpattackright.kf".into());
                    push_unique("meshes\\characters\\_male\\2haattackright.kf".into());
                    push_unique("meshes\\characters\\_male\\2hrattackright.kf".into());
                    push_unique("meshes\\characters\\_male\\1hpaim.kf".into());
                }
                ActorAnimKind::HitFlinch => {
                    push_unique("meshes\\characters\\_male\\idleanims\\mt_hittorso.kf".into());
                    push_unique("meshes\\characters\\_male\\idleanims\\mt_hithead.kf".into());
                }
                ActorAnimKind::Death => {
                    // Vanilla FNV has no full-body humanoid death-fall `.kf` clips (it drops into
                    // Havok ragdoll; `deathpose1.kf` is an unused seated FO3 prop pose,
                    // `deathpose2.kf` is standing height, and `2h*death.kf` are 3-bone stubs).
                    // Leaving this empty falls directly into articulated `evaluate_death_collapse_into`
                    // + slope settling + desktop ragdoll relax.
                }
                ActorAnimKind::GetUp => {
                    push_unique("meshes\\characters\\_male\\idleanims\\mt_knockdownfaceup.kf".into());
                    push_unique("meshes\\characters\\_male\\idleanims\\mt_knockdownfacedown.kf".into());
                    push_unique("meshes\\characters\\_male\\idleanims\\pushupsgetup.kf".into());
                }
            }
        } else {
            let mut dirs: Vec<&str> = Vec::new();
            if !base_dir.is_empty() {
                dirs.push(base_dir.as_str());
            }
            for ed in extra_dirs {
                if !ed.is_empty() && !dirs.iter().any(|d| d.eq_ignore_ascii_case(ed)) {
                    dirs.push(ed.as_str());
                }
            }
            // 1. Prefer explicit KFFZ entries that match the requested motion kind.
            for dir in &dirs {
                for kf in kffz {
                    let low = kf.to_ascii_lowercase();
                    if creature_kf_matches_kind(&low, k) {
                        if low.contains('\\') || low.contains('/') {
                            push_unique(format!("{dir}\\{low}").replace('/', "\\"));
                        } else {
                            push_unique(format!("{dir}\\{low}"));
                            push_unique(format!("{dir}\\locomotion\\{low}"));
                            push_unique(format!("{dir}\\idleanims\\{low}"));
                        }
                    }
                }
            }
            // 2. Standard creature & robot directory conventions (including weapon-class prefixes).
            let weap_prefixes: &[&str] = if weapon_prefix.is_some() {
                &[wp, "1hp", "2hr", "2ha", "2hh", "2hl", "1hm", "2hm", "h2h"]
            } else {
                &["h2h", "1hp", "2hr", "2ha", "2hh", "2hl", "1hm", "2hm"]
            };
            for dir in &dirs {
                match k {
                    ActorAnimKind::Idle | ActorAnimKind::Sit | ActorAnimKind::Sleep | ActorAnimKind::Work | ActorAnimKind::SneakIdle | ActorAnimKind::Jump => {
                        push_unique(format!("{dir}\\mtidle.kf"));
                        push_unique(format!("{dir}\\locomotion\\mtidle.kf"));
                        push_unique(format!("{dir}\\h2hidle.kf"));
                        push_unique(format!("{dir}\\1hpidle.kf"));
                        push_unique(format!("{dir}\\2hridle.kf"));
                        push_unique(format!("{dir}\\2hlidle.kf"));
                    }
                    ActorAnimKind::Walk | ActorAnimKind::SneakWalk => {
                        push_unique(format!("{dir}\\locomotion\\mtforward.kf"));
                        push_unique(format!("{dir}\\mtforward.kf"));
                        push_unique(format!("{dir}\\locomotion\\mtfastforward.kf"));
                        push_unique(format!("{dir}\\locomotion\\mtfastfoward.kf")); // vanilla Nightstalker typo
                        push_unique(format!("{dir}\\mtfastforward.kf"));
                        push_unique(format!("{dir}\\h2hforward.kf"));
                    }
                    ActorAnimKind::Run => {
                        push_unique(format!("{dir}\\locomotion\\mtfastforward.kf"));
                        push_unique(format!("{dir}\\locomotion\\mtfastfoward.kf"));
                        push_unique(format!("{dir}\\mtfastforward.kf"));
                    }
                    ActorAnimKind::Back => {
                        push_unique(format!("{dir}\\locomotion\\mtbackward.kf"));
                        push_unique(format!("{dir}\\mtbackward.kf"));
                        push_unique(format!("{dir}\\h2hbackward.kf"));
                    }
                    ActorAnimKind::StrafeLeft => {
                        push_unique(format!("{dir}\\locomotion\\mtleft.kf"));
                        push_unique(format!("{dir}\\mtleft.kf"));
                        push_unique(format!("{dir}\\h2hleft.kf"));
                    }
                    ActorAnimKind::StrafeRight => {
                        push_unique(format!("{dir}\\locomotion\\mtright.kf"));
                        push_unique(format!("{dir}\\mtright.kf"));
                        push_unique(format!("{dir}\\h2hright.kf"));
                    }
                    ActorAnimKind::SwimIdle => {
                        push_unique(format!("{dir}\\locomotion\\swimmtidle.kf"));
                        push_unique(format!("{dir}\\swimmtidle.kf"));
                    }
                    ActorAnimKind::SwimForward => {
                        push_unique(format!("{dir}\\locomotion\\swimmtforward.kf"));
                        push_unique(format!("{dir}\\swimmtforward.kf"));
                    }
                    ActorAnimKind::Equip => {
                        for p in weap_prefixes {
                            push_unique(format!("{dir}\\{p}equip.kf"));
                        }
                    }
                    ActorAnimKind::Unequip => {
                        for p in weap_prefixes {
                            push_unique(format!("{dir}\\{p}unequip.kf"));
                            push_unique(format!("{dir}\\{p}holster.kf"));
                        }
                    }
                    ActorAnimKind::Reload => {
                        for p in &["1hp", "2hr", "2ha", "2hh", "2hl"] {
                            push_unique(format!("{dir}\\{p}reloada.kf"));
                        }
                    }
                    ActorAnimKind::Aim => {
                        for p in weap_prefixes {
                            push_unique(format!("{dir}\\{p}aim.kf"));
                        }
                    }
                    ActorAnimKind::RangedAttack => {
                        let r_pfx: &[&str] = if weapon_prefix.is_some() && wp != "h2h" {
                            &[wp, "1hp", "2hr", "2ha", "2hh", "2hl", "1gt"]
                        } else {
                            &["1hp", "2hh", "2hr", "2ha", "2hl", "1gt"]
                        };
                        for p in r_pfx {
                            push_unique(format!("{dir}\\{p}attackright.kf"));
                            push_unique(format!("{dir}\\{p}attackleft.kf"));
                            push_unique(format!("{dir}\\{p}attackloop.kf"));
                            push_unique(format!("{dir}\\{p}attackspin.kf"));
                            push_unique(format!("{dir}\\{p}attack3.kf"));
                            push_unique(format!("{dir}\\{p}attackthrow.kf"));
                        }
                    }
                    ActorAnimKind::Attack => {
                        push_unique(format!("{dir}\\h2hattackleft.kf"));
                        push_unique(format!("{dir}\\h2hattackright.kf"));
                        push_unique(format!("{dir}\\h2hattackleft_a.kf"));
                        push_unique(format!("{dir}\\h2hattackright_a.kf"));
                        push_unique(format!("{dir}\\h2hattackpower.kf"));
                        push_unique(format!("{dir}\\h2hattackforwardpower.kf"));
                        push_unique(format!("{dir}\\h2hattackleft_chop.kf"));
                        push_unique(format!("{dir}\\h2hattackleft_mid.kf"));
                        for p in weap_prefixes {
                            push_unique(format!("{dir}\\{p}attackright.kf"));
                            push_unique(format!("{dir}\\{p}attackleft.kf"));
                        }
                    }
                    ActorAnimKind::HitFlinch => {
                        push_unique(format!("{dir}\\idleanims\\hitreaction_torso.kf"));
                        push_unique(format!("{dir}\\idleanims\\hitreaction_head.kf"));
                        push_unique(format!("{dir}\\idleanims\\specialidle_hithead.kf"));
                        push_unique(format!("{dir}\\idleanims\\mtspecialidle_hitleft.kf"));
                        push_unique(format!("{dir}\\h2hrecoil.kf"));
                    }
                    ActorAnimKind::Death => {
                        push_unique(format!("{dir}\\death.kf"));
                        push_unique(format!("{dir}\\1hpdeath.kf"));
                        push_unique(format!("{dir}\\1gtdeath.kf"));
                        push_unique(format!("{dir}\\2hrdeath.kf"));
                        push_unique(format!("{dir}\\idleanims\\mt_knockdownfaceup.kf"));
                        push_unique(format!("{dir}\\idleanims\\specialidle_getupfacedown.kf"));
                    }
                    ActorAnimKind::GetUp => {
                        push_unique(format!("{dir}\\idleanims\\getup.kf"));
                        push_unique(format!("{dir}\\idleanims\\specialidle_getupfaceup.kf"));
                        push_unique(format!("{dir}\\idleanims\\specialidle_getupfacedown.kf"));
                        push_unique(format!("{dir}\\idleanims\\specialidle_knockdowngetup.kf"));
                    }
                }
            }
        }
    }
    out
}

fn creature_kf_matches_kind(low: &str, kind: ActorAnimKind) -> bool {
    match kind {
        ActorAnimKind::Idle => low.contains("mtidle") || low.ends_with("idle.kf") && !low.contains("combat") && !low.contains("special"),
        ActorAnimKind::Walk => low.contains("forward") && !low.contains("fast") && !low.contains("attack") && !low.contains("swim"),
        ActorAnimKind::Run => low.contains("fastforward") || low.contains("fastfoward"),
        ActorAnimKind::Back => low.contains("backward") && !low.contains("attack"),
        ActorAnimKind::StrafeLeft => low.ends_with("left.kf") && !low.contains("attack") && !low.contains("turn"),
        ActorAnimKind::StrafeRight => low.ends_with("right.kf") && !low.contains("attack") && !low.contains("turn"),
        ActorAnimKind::SwimIdle => low.contains("swim") && low.contains("idle"),
        ActorAnimKind::SwimForward => low.contains("swim") && low.contains("forward"),
        ActorAnimKind::Equip => low.ends_with("equip.kf") && !low.contains("unequip"),
        ActorAnimKind::Unequip => low.contains("unequip") || low.contains("holster"),
        ActorAnimKind::Reload => low.contains("reload"),
        ActorAnimKind::Aim => low.ends_with("aim.kf"),
        ActorAnimKind::RangedAttack => {
            (low.starts_with("1hp") || low.starts_with("2hr") || low.starts_with("2ha") || low.starts_with("2hh") || low.starts_with("2hl") || low.starts_with("1gt"))
                && low.contains("attack")
                && !low.contains("down")
                && !low.contains("up")
        }
        ActorAnimKind::Attack => low.contains("attack") && !low.contains("down") && !low.contains("up"),
        ActorAnimKind::HitFlinch => low.contains("hit") || low.contains("recoil"),
        ActorAnimKind::Death => low.contains("death") || low.contains("knockdown"),
        ActorAnimKind::GetUp => low.contains("getup"),
        _ => false,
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

    pub fn peek_by_key(&self, key: &str) -> Option<&KfClip> {
        self.clips.get(key).and_then(|o| o.as_ref())
    }

    /// Look up or lazily load a `.kf` clip by exact VFS path. Returns normalized key if loaded.
    pub fn ensure_key(&mut self, vfs_path: &str, vfs: &Vfs) -> Option<String> {
        let key = normalize_vfs_path(vfs_path);
        if !self.clips.contains_key(&key) {
            let loaded = vfs.read(&key).ok().and_then(|bytes| parse_kf(&bytes).ok());
            self.clips.insert(key.clone(), loaded);
        }
        if self.clips.get(&key).and_then(|o| o.as_ref()).is_some() {
            Some(key)
        } else {
            None
        }
    }

    pub fn get_by_key(&mut self, vfs_path: &str, vfs: &Vfs) -> Option<&KfClip> {
        let key = self.ensure_key(vfs_path, vfs)?;
        self.clips.get(&key).and_then(|o| o.as_ref())
    }

    /// Resolve and cache the best matching `.kf` clip key for `actor` and `kind`, consulting
    /// `esm` (`CREA.KFFZ`, `CREA.CSCR`, `WEAP` animation prefix, `RGDL.ANAM`) when provided.
    pub fn resolve_for_actor_key(
        &mut self,
        actor: &ActorInstance,
        kind: ActorAnimKind,
        esm: Option<&EsmIndex>,
        vfs: &Vfs,
    ) -> Option<String> {
        let skel_path = actor.skin_rig.as_ref()?.skeleton_path.clone();
        let wp = actor
            .equipped_weapon_id
            .and_then(|wid| esm.map(|e| e.weapon_anim_prefix(wid)));
        let (kffz, extra_dirs) = if actor.is_creature {
            if let Some(e) = esm {
                let mut dirs = Vec::new();
                if let Some(tpl) = e.resolve_creature_anim_template(actor.base_id) {
                    if let Some(ref sm) = tpl.skeleton_model {
                        let d = parent_vfs_dir(&normalize_vfs_path(sm)).to_string();
                        if !d.is_empty() {
                            dirs.push(d);
                        }
                    }
                }
                (e.resolve_creature_kffz(actor.base_id), dirs)
            } else {
                (Vec::new(), Vec::new())
            }
        } else {
            (Vec::new(), Vec::new())
        };
        // If Death is requested and RGDL.ANAM points to a `.kf` (not `.psa`), prefer it.
        if kind == ActorAnimKind::Death {
            if let Some(rgdl_kf) = esm
                .and_then(|e| e.ragdoll_for_actor(actor.base_id, actor.race_id))
                .and_then(|r| r.death_pose_path.as_deref())
                .filter(|p| p.to_ascii_lowercase().ends_with(".kf"))
            {
                if let Some(k) = self.ensure_key(rgdl_kf, vfs) {
                    return Some(k);
                }
            }
        }
        let candidates = resolve_actor_kf_candidates_ex(
            &skel_path,
            actor.is_creature,
            actor.is_female,
            kind,
            wp,
            &kffz,
            &extra_dirs,
        );
        for cand in &candidates {
            if let Some(k) = self.ensure_key(cand, vfs) {
                return Some(k);
            }
        }
        // Final creature safety fallback: look for any prebaked/VFS `.kf` in the creature's folder.
        if actor.is_creature {
            let dir = format!("{}\\", parent_vfs_dir(&normalize_vfs_path(&skel_path)));
            if dir.len() > 2 && kind != ActorAnimKind::HitFlinch && kind != ActorAnimKind::Death {
                if let Some(found) = self
                    .clips
                    .iter()
                    .find(|(k, v)| v.is_some() && k.starts_with(&dir) && creature_kf_matches_kind(&k[dir.len()..], kind))
                    .map(|(k, _)| k.clone())
                {
                    return Some(found);
                }
                if let Some(found) = vfs.find_first_with_prefix(&dir, ".kf") {
                    if let Some(k) = self.ensure_key(&found, vfs) {
                        return Some(k);
                    }
                }
            }
        }
        None
    }

    /// Look up or lazily load the best matching `.kf` clip for `actor` and `kind`.
    pub fn get_for_actor(
        &mut self,
        actor: &ActorInstance,
        kind: ActorAnimKind,
        vfs: &Vfs,
    ) -> Option<&KfClip> {
        let key = self.resolve_for_actor_key(actor, kind, None, vfs)?;
        self.clips.get(&key).and_then(|o| o.as_ref())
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

/// Lightweight on-demand cache of parsed FaceGen `.tri` facial expression/viseme archives
/// (`headhuman.tri`, `headfemale.tri`, `headold.tri`, `headghoul.tri`).
#[derive(Clone, Debug, Default)]
pub struct FaceGenTriLibrary {
    entries: HashMap<String, Option<TriFile>>,
}

impl FaceGenTriLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Infer the most likely `.tri` head path for `actor` from its head batch texture path and gender.
    pub fn infer_head_tri_path(actor: &ActorInstance) -> &'static str {
        for b in &actor.batches {
            if let Some(tex) = b.texture_path.as_deref() {
                let tl = tex.to_ascii_lowercase();
                if tl.contains("headghoul") {
                    return "meshes\\characters\\head\\headghoul.tri";
                }
                if tl.contains("headold") {
                    return "meshes\\characters\\head\\headold.tri";
                }
                if tl.contains("headfemale") {
                    return "meshes\\characters\\head\\headfemale.tri";
                }
                if tl.contains("headhuman") {
                    return "meshes\\characters\\head\\headhuman.tri";
                }
            }
        }
        if actor.is_female {
            "meshes\\characters\\head\\headfemale.tri"
        } else {
            "meshes\\characters\\head\\headhuman.tri"
        }
    }

    /// Load & cache `tri_path` from `vfs` or an optional fallback reader (e.g. `fp_nifs.obfp`).
    pub fn get_or_load<F>(
        &mut self,
        tri_path: &str,
        vfs: &Vfs,
        fallback_bytes: F,
    ) -> Option<&TriFile>
    where
        F: FnOnce(&str) -> Option<Vec<u8>>,
    {
        let key = normalize_vfs_path(tri_path);
        if !self.entries.contains_key(&key) {
            let raw = vfs.read(&key).ok().or_else(|| fallback_bytes(&key));
            let parsed = raw.and_then(|b| parse_tri(&b).ok());
            self.entries.insert(key.clone(), parsed);
        }
        self.entries.get(&key).and_then(|o| o.as_ref())
    }

    pub fn get_for_actor<F>(
        &mut self,
        actor: &ActorInstance,
        vfs: &Vfs,
        fallback_bytes: F,
    ) -> Option<&TriFile>
    where
        F: FnOnce(&str) -> Option<Vec<u8>>,
    {
        if actor.is_creature {
            return None;
        }
        let path = Self::infer_head_tri_path(actor);
        self.get_or_load(path, vfs, fallback_bytes)
    }
}

/// Evaluate `actor`'s two-layer blended `ActorAnimState` directly into its reusable flat
/// `state.pose_buf` (zero per-frame `HashMap<String>` allocations!) and re-skin all vertex batches.
pub fn reskin_actor_blended(
    actor: &ActorInstance,
    state: &mut ActorAnimState,
    lib: &AnimLibrary,
    gaze: HeadGazePose,
    lip: openbryo_formats::lip::LipPose,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    reskin_actor_blended_with_tri(actor, state, lib, gaze, lip, None, out_batches)
}

/// Evaluate `actor`'s blended animation with optional authentic FaceGen `.tri` viseme/blink morphing
/// on the talking head batch (falling back to procedural jaw/lip articulation when `head_tri` is
/// unavailable or vertex count does not match).
pub fn reskin_actor_blended_with_tri(
    actor: &ActorInstance,
    state: &mut ActorAnimState,
    lib: &AnimLibrary,
    gaze: HeadGazePose,
    lip: openbryo_formats::lip::LipPose,
    head_tri: Option<&TriFile>,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (usize, f32) {
    let Some(rig) = actor.skin_rig.as_ref() else {
        return (0, 0.0);
    };
    let (active_base_key, active_base_time, active_base_loop) =
        if let Some(ref ikey) = state.oneshot_idle_key {
            (ikey.as_str(), state.oneshot_idle_time, state.oneshot_idle_loop)
        } else {
            (state.base_clip_key.as_str(), state.base_time, state.base_looping)
        };
    let base_layer = lib.peek_by_key(active_base_key).map(|clip| ClipLayer {
        clip,
        time: active_base_time,
        looping: active_base_loop,
        weight: if state.prev_base_clip_key.is_some() {
            state.blend_alpha.clamp(0.0, 1.0)
        } else {
            1.0
        },
    });
    let prev_layer = if state.blend_alpha < 0.999 {
        state
            .prev_base_clip_key
            .as_deref()
            .and_then(|k| lib.peek_by_key(k))
            .map(|clip| ClipLayer {
                clip,
                time: state.prev_base_time,
                looping: state.prev_base_looping,
                weight: 1.0,
            })
    } else {
        None
    };
    let upper_layer = if state.upper_blend > 1e-4 {
        state
            .upper_clip_key
            .as_deref()
            .and_then(|k| lib.peek_by_key(k))
            .map(|clip| ClipLayer {
                clip,
                time: state.upper_time,
                looping: state.upper_looping,
                weight: state.upper_blend,
            })
    } else {
        None
    };

    let mask_opt = if rig.upper_body_mask.len() == rig.skeleton.nodes.len() {
        Some(rig.upper_body_mask.as_slice())
    } else {
        None
    };
    let animated = rig.skeleton.evaluate_blended_into(
        base_layer,
        prev_layer,
        upper_layer,
        mask_opt,
        gaze,
        &mut state.pose_buf,
    );
    if animated == 0 && base_layer.is_none() && upper_layer.is_none() {
        return (0, 0.0);
    }
    let want_lip = !actor.is_creature
        && (lip.jaw_open > 0.015
            || lip.lip_round > 0.015
            || lip.lip_wide > 0.015
            || lip.blink > 0.05
            || lip.brow_raise > 0.05);
    let (disp, used_tri) = reskin_actor_with_world_slice_and_tri(
        actor,
        rig,
        &state.pose_buf,
        if want_lip { head_tri } else { None },
        lip,
        out_batches,
    );
    if want_lip && !used_tri {
        apply_head_lip_vertex_deform_slice(actor, rig, &state.pose_buf, lip, out_batches);
    }
    (animated.max(1), disp)
}

/// Fast zero-allocation CPU skinning from a flat node-indexed `posed_world` slice using
/// `SkinBatchRig::bone_node_indices`.
pub fn reskin_actor_with_world_slice(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_world: &[Transform],
    out_batches: &mut Vec<Vec<Vertex>>,
) -> f32 {
    reskin_actor_with_world_slice_and_tri(
        actor,
        rig,
        posed_world,
        None,
        openbryo_formats::lip::LipPose::default(),
        out_batches,
    )
    .0
}

fn reskin_actor_with_world_slice_and_tri(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_world: &[Transform],
    head_tri: Option<&TriFile>,
    lip: openbryo_formats::lip::LipPose,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> (f32, bool) {
    if out_batches.len() != actor.batches.len() {
        out_batches.clear();
        for b in &actor.batches {
            out_batches.push(b.vertices.clone());
        }
    }

    let mut max_disp_sq = 0.0f32;
    let mut used_tri = false;
    let mut palette: Vec<Transform> = Vec::new();
    let mut tri_pos_buf: Vec<Vec3> = Vec::new();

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
        let has_idx = brig.bone_node_indices.len() == brig.bones.len();
        for (k, (bname, inv_bind)) in brig.bones.iter().enumerate() {
            let bw = if has_idx {
                brig.bone_node_indices[k]
                    .and_then(|ni| posed_world.get(ni).copied())
            } else {
                rig.skeleton
                    .find_node_index(bname)
                    .and_then(|ni| posed_world.get(ni).copied())
            }
            .or_else(|| rig.skeleton.bones.get(bname).copied())
            .unwrap_or(Transform::IDENTITY);
            palette.push(bw.combine(inv_bind));
        }

        // If a matching `.tri` archive is provided and this batch is the humanoid head mesh
        // (`src_positions.len() == tri.num_vertices` with a head/face texture), apply authentic
        // FaceGen `.tri` viseme/blink deltas in local bind space before bone palette skinning!
        let mut batch_uses_tri = false;
        if let Some(tri) = head_tri {
            if tri.num_vertices == brig.src_positions.len()
                && is_head_skin_batch(batch.texture_path.as_deref())
            {
                tri_pos_buf.clear();
                tri_pos_buf.extend(
                    brig.src_positions
                        .iter()
                        .map(|p| Vec3::new(p[0], p[1], p[2])),
                );
                if tri.apply_lip_pose_deltas(&mut tri_pos_buf, lip, 2.2) > 1e-4 {
                    batch_uses_tri = true;
                    used_tri = true;
                }
            }
        }

        for i in 0..dst.len() {
            let bw = brig.bone_weights[i];
            let w_total = (bw[0] as u32) + (bw[1] as u32) + (bw[2] as u32) + (bw[3] as u32);
            if w_total == 0 {
                continue;
            }
            let bi4 = brig.bone_indices[i];
            let sp = if batch_uses_tri {
                tri_pos_buf[i]
            } else {
                Vec3::new(
                    brig.src_positions[i][0],
                    brig.src_positions[i][1],
                    brig.src_positions[i][2],
                )
            };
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

    (max_disp_sq.sqrt(), used_tri)
}

/// Resolve the `ANIO` Animated Object prop associated with an `IDLE` FormID (e.g. clipboard, wrench,
/// broom, beer mug held during `PlayIdle` or Radiant `Work` packages).
pub fn resolve_anio_for_idle<'a>(
    esm: &'a EsmIndex,
    idle_id: u32,
) -> Option<&'a openbryo_formats::esm::AnioRecord> {
    esm.anim_objects
        .values()
        .find(|a| a.idle_id == Some(idle_id))
}

/// Resolve an `ANIO` Animated Object prop by `IDLE` EDID (case-insensitive) for `PlayIdle` / `Work`.
pub fn resolve_anio_for_idle_edid<'a>(
    esm: &'a EsmIndex,
    idle_edid: &str,
) -> Option<&'a openbryo_formats::esm::AnioRecord> {
    let idle = esm
        .idles
        .values()
        .find(|i| i.edid.eq_ignore_ascii_case(idle_edid))?;
    resolve_anio_for_idle(esm, idle.form_id)
}

/// Collapse vertices belonging to severed/exploded limbs (`dismembered_mask != 0`) onto their
/// stump bone pivot in `out_batches`.
///
/// Produces zero-area degenerate triangles for dismembered limbs while revealing matching
/// `BSDismemberSkinInstance` section-cap (`101..=113`) vertices — requiring **0 extra shaders**,
/// **0 extra FBOs**, and **0 `discard`/`OpKill`** on Mali-G31!
///
/// Returns the number of collapsed vertices.
pub fn apply_dismemberment_to_batches(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_world: Option<&[Transform]>,
    dismembered_mask: u8,
    out_batches: &mut Vec<Vec<Vertex>>,
) -> usize {
    if dismembered_mask == 0 {
        return 0;
    }
    if out_batches.len() != actor.batches.len() {
        out_batches.clear();
        for b in &actor.batches {
            out_batches.push(b.vertices.clone());
        }
    }

    let lookup_bone_pos = |names: &[&str], fallback: [f32; 3]| -> [f32; 3] {
        for &name in names {
            if let Some(pw) = posed_world {
                if let Some(ni) = rig.skeleton.find_node_index(name) {
                    if let Some(xf) = pw.get(ni) {
                        return xf.translation.to_array();
                    }
                }
            }
            if let Some(xf) = rig.skeleton.bone(name) {
                return xf.translation.to_array();
            }
        }
        fallback
    };

    let h = actor.local_height.max(60.0);
    let pivot_head = lookup_bone_pos(&["bip01 neck", "bip01 spine2", "bip01 neck1"], [0.0, 0.0, h * 0.80]);
    let pivot_torso = lookup_bone_pos(&["bip01 pelvis", "bip01 spine", "bip01"], [0.0, 0.0, h * 0.45]);
    let pivot_larm = lookup_bone_pos(&["bip01 l clavicle", "bip01 l upperarm", "bip01 spine2"], [0.0, -10.0, h * 0.72]);
    let pivot_rarm = lookup_bone_pos(&["bip01 r clavicle", "bip01 r upperarm", "bip01 spine2"], [0.0, 10.0, h * 0.72]);
    let pivot_lleg = lookup_bone_pos(&["bip01 l thigh", "bip01 pelvis"], [0.0, -6.0, h * 0.44]);
    let pivot_rleg = lookup_bone_pos(&["bip01 r thigh", "bip01 pelvis"], [0.0, 6.0, h * 0.44]);

    let pivot_for_part = |part: u8| -> [f32; 3] {
        if (part & openbryo_formats::nif::NIF_PART_HEAD) != 0 {
            pivot_head
        } else if (part & openbryo_formats::nif::NIF_PART_LEFT_ARM) != 0 {
            pivot_larm
        } else if (part & openbryo_formats::nif::NIF_PART_RIGHT_ARM) != 0 {
            pivot_rarm
        } else if (part & openbryo_formats::nif::NIF_PART_LEFT_LEG) != 0 {
            pivot_lleg
        } else if (part & openbryo_formats::nif::NIF_PART_RIGHT_LEG) != 0 {
            pivot_rleg
        } else {
            pivot_torso
        }
    };

    let mut collapsed = 0usize;
    for (bi, (batch, brig)) in actor.batches.iter().zip(rig.batch_rigs.iter()).enumerate() {
        let dst = &mut out_batches[bi];
        if dst.len() != batch.vertices.len() {
            *dst = batch.vertices.clone();
        }
        let has_explicit_mask = brig.body_part_mask.len() == dst.len();
        let batch_is_head = is_head_skin_batch(batch.texture_path.as_deref())
            || batch
                .texture_path
                .as_deref()
                .map(|t| {
                    let l = t.to_ascii_lowercase();
                    l.contains("hair") || l.contains("eye") || l.contains("hat") || l.contains("helmet")
                })
                .unwrap_or(false);

        for i in 0..dst.len() {
            let part = if has_explicit_mask {
                brig.body_part_mask[i]
            } else if batch_is_head {
                openbryo_formats::nif::NIF_PART_HEAD
            } else if i < brig.bone_indices.len() {
                let dom_idx = brig.bone_indices[i][0] as usize;
                brig.bones
                    .get(dom_idx)
                    .map(|(bn, _)| openbryo_formats::nif::bone_name_to_limb_mask(bn))
                    .unwrap_or(openbryo_formats::nif::NIF_PART_TORSO)
            } else {
                openbryo_formats::nif::NIF_PART_TORSO
            };

            let limb_bits = part & 0x3F;
            let is_section_cap = (part & openbryo_formats::nif::NIF_PART_SECTION_CAP) != 0;
            let is_torso_cap = (part & openbryo_formats::nif::NIF_PART_TORSO_CAP) != 0;

            let should_collapse = if is_section_cap {
                // Section cap (`101..=113`) stays hidden unless its limb was severed/exploded!
                (limb_bits & dismembered_mask) == 0
            } else if is_torso_cap {
                // Detached-limb cap (`201..=213`) collapses with the severed limb.
                true
            } else {
                (limb_bits & dismembered_mask) != 0
            };

            if should_collapse {
                dst[i].pos = pivot_for_part(limb_bits);
                collapsed += 1;
            }
        }
    }
    collapsed
}

fn is_head_skin_batch(tex_path: Option<&str>) -> bool {
    let Some(tex) = tex_path else {
        return true;
    };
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
        || tl.contains("eye")
    {
        return false;
    }
    tl.contains("head") || tl.contains("face") || tl.contains("mouth")
}

fn apply_head_lip_vertex_deform_slice(
    actor: &ActorInstance,
    rig: &ActorSkinRig,
    posed_world: &[Transform],
    lip: openbryo_formats::lip::LipPose,
    out_batches: &mut [Vec<Vertex>],
) {
    let head_idx = rig
        .skeleton
        .find_node_index("bip01 head")
        .or_else(|| rig.skeleton.find_node_index("npc head"));
    let Some(hi) = head_idx else { return };
    let Some(&head_posed) = posed_world.get(hi) else { return };
    let mut single = HashMap::with_capacity(1);
    single.insert(rig.skeleton.nodes[hi].name_lower.clone(), head_posed);
    apply_head_lip_vertex_deform(actor, rig, &single, lip, out_batches);
}

/// Sample local ground slope under a fallen corpse at pelvis, head (`+fwd * span`), feet (`-fwd * span`),
/// and lateral (`±right * span`) offsets to return `(pitch_rad, roll_rad, pelvis_ground_z)`.
pub fn compute_corpse_slope_angles(
    pos: Vec3,
    yaw_rad: f32,
    height: f32,
    sample_ground: impl Fn(f32, f32, f32) -> Option<f32>,
) -> (f32, f32, Option<f32>) {
    let span = (height * 0.34).clamp(18.0, 58.0);
    let side_span = (span * 0.55).clamp(12.0, 34.0);
    let probe_z = pos.z + 56.0;
    let fwd = Vec3::new(yaw_rad.sin(), yaw_rad.cos(), 0.0);
    let right = Vec3::new(yaw_rad.cos(), -yaw_rad.sin(), 0.0);

    let z_mid = sample_ground(pos.x, pos.y, probe_z);
    let z_head = sample_ground(pos.x + fwd.x * span, pos.y + fwd.y * span, probe_z);
    let z_feet = sample_ground(pos.x - fwd.x * span, pos.y - fwd.y * span, probe_z);
    let z_r = sample_ground(pos.x + right.x * side_span, pos.y + right.y * side_span, probe_z);
    let z_l = sample_ground(pos.x - right.x * side_span, pos.y - right.y * side_span, probe_z);

    let base = z_mid.unwrap_or(pos.z);
    // Ignore sharp cliff/table-edge drop-offs so corpses on furniture lie flat instead of nose-diving.
    let valid_sample = |z: Option<f32>| -> Option<f32> {
        let zv = z?;
        let d = zv - base;
        if d.abs() <= span * 0.72 { Some(d) } else { None }
    };
    let pitch = match (valid_sample(z_head), valid_sample(z_feet)) {
        (Some(dh), Some(df)) => ((dh - df) / (span * 2.0)).atan().clamp(-0.62, 0.62),
        (Some(dh), None) => (dh / span).atan().clamp(-0.52, 0.52),
        (None, Some(df)) => (-df / span).atan().clamp(-0.52, 0.52),
        (None, None) => 0.0,
    };
    let roll = match (valid_sample(z_r), valid_sample(z_l)) {
        (Some(dr), Some(dl)) => ((dl - dr) / (side_span * 2.0)).atan().clamp(-0.55, 0.55),
        _ => 0.0,
    };
    (pitch, roll, z_mid)
}

/// Lightweight desktop damped capsule-chain settling pass driven by `NifRagdollRig` + `RGDL`
/// damping. Sleeps automatically once velocity drops below threshold or `elapsed >= 2.0s`.
#[allow(clippy::too_many_arguments)]
pub fn step_ragdoll_relax(
    rig: &NifRagdollRig,
    state: &mut RagdollRuntimeState,
    actor_xf: &Transform,
    damping: f32,
    dt: f32,
    posed_world: &mut [Transform],
    sample_ground: impl Fn(f32, f32, f32) -> Option<f32>,
) {
    if state.sleeping || rig.bodies.is_empty() || dt <= 0.0 {
        return;
    }
    let dt = dt.clamp(0.004, 0.05);
    if !state.initialized {
        state.body_pos = rig
            .bodies
            .iter()
            .map(|b| {
                b.node_idx
                    .and_then(|ni| posed_world.get(ni))
                    .map(|xf| xf.translation)
                    .unwrap_or(Vec3::new(0.0, 0.0, b.radius))
            })
            .collect();
        state.body_vel = vec![Vec3::ZERO; rig.bodies.len()];
        state.rest_lengths = rig
            .constraints
            .iter()
            .map(|c| {
                let pa = state.body_pos.get(c.body_a).copied().unwrap_or(Vec3::ZERO);
                let pb = state.body_pos.get(c.body_b).copied().unwrap_or(Vec3::ZERO);
                pa.sub(pb).length().clamp(2.0, 120.0)
            })
            .collect();
        state.initialized = true;
    }

    let damp = (-damping.clamp(0.4, 8.0) * 6.0 * dt).exp();
    let actor_inv = actor_xf.inverse();
    let mut max_speed_sq = 0.0f32;

    for (bi, body) in rig.bodies.iter().enumerate() {
        let Some(p) = state.body_pos.get_mut(bi) else { continue };
        let Some(v) = state.body_vel.get_mut(bi) else { continue };
        // Gentle settling gravity toward local floor.
        v.z -= 420.0 * dt;
        *v = v.scale(damp);
        let next = p.add(v.scale(dt));
        let wp = actor_xf.transform_point(next);
        let min_local_z = if let Some(gz) = sample_ground(wp.x, wp.y, wp.z + 64.0) {
            let gp_local = actor_inv.transform_point(Vec3::new(wp.x, wp.y, gz));
            (gp_local.z + body.radius * 0.45).clamp(-48.0, 48.0)
        } else {
            body.radius * 0.35
        };
        if next.z <= min_local_z {
            p.x = next.x;
            p.y = next.y;
            p.z = min_local_z;
            v.z = 0.0;
            v.x *= 0.55;
            v.y *= 0.55;
        } else {
            *p = next;
        }
        max_speed_sq = max_speed_sq.max(v.length_sq());
    }

    // Clamp parent-child distances using `bhk*Constraint` pairs (2 iterations).
    for _ in 0..2 {
        for (ci, c) in rig.constraints.iter().enumerate() {
            if c.body_a >= state.body_pos.len() || c.body_b >= state.body_pos.len() {
                continue;
            }
            let pa = state.body_pos[c.body_a];
            let pb = state.body_pos[c.body_b];
            let diff = pb.sub(pa);
            let dist = diff.length();
            let rest = state.rest_lengths.get(ci).copied().unwrap_or(dist).max(1.0);
            if dist > 1e-4 {
                let err = (dist - rest) / dist;
                let corr = diff.scale(err * 0.35);
                state.body_pos[c.body_a] = pa.add(corr);
                state.body_pos[c.body_b] = pb.sub(corr);
            }
        }
    }

    for (bi, body) in rig.bodies.iter().enumerate() {
        if let Some(ni) = body.node_idx {
            if let Some(xf) = posed_world.get_mut(ni) {
                xf.translation = xf.translation.lerp(state.body_pos[bi], 0.65);
            }
        }
    }

    state.elapsed += dt;
    if state.elapsed >= 2.0 || (state.elapsed >= 0.25 && max_speed_sq < 16.0) {
        state.sleeping = true;
    }
}

/// Evaluated 1st-person skeleton pose for the unified bone-aligned viewmodel pass.
#[derive(Clone, Copy, Debug)]
pub struct FirstPersonPose {
    /// World transform of `Camera1st` inside the 1st-person skeleton space.
    pub cam_skel: Transform,
    /// World transform of `Weapon` inside the 1st-person skeleton space.
    pub weapon_skel: Transform,
    /// `true` when `Camera1st` and `Weapon` evaluated cleanly to finite transforms.
    pub valid: bool,
}

impl Default for FirstPersonPose {
    fn default() -> Self {
        Self {
            cam_skel: Transform::IDENTITY,
            weapon_skel: Transform::IDENTITY,
            valid: false,
        }
    }
}

/// First-person animated arms/hands + armor sleeves + Pip-Boy 3000 rig driven by
/// `meshes\characters\_1stperson\skeleton.nif` and matching `_1stperson\<prefix>*.kf` clips.
#[derive(Clone, Debug)]
pub struct FirstPersonRig {
    pub skeleton: NifSkeleton,
    pub is_female: bool,
    pub equipped_armor_id: Option<u32>,
    pub has_pipboy: bool,
    pub weapon_node_idx: Option<usize>,
    pub camera_node_idx: Option<usize>,
    pub hands_batches: Vec<MeshBatch>,
    pub hands_rigs: Vec<SkinBatchRig>,
    pub anim_state: ActorAnimState,
    pub weapon_prefix: String,
    pub reload_duration: f32,
}

#[inline]
fn is_first_person_arm_bone(name_lower: &str) -> bool {
    name_lower.contains("upperarm")
        || name_lower.contains("uparmtwist")
        || name_lower.contains("forearm")
        || name_lower.contains("foretwist")
        || name_lower.contains("hand")
        || name_lower.contains("thumb")
        || name_lower.contains("finger")
}

#[inline]
fn is_non_arm_body_bone(name_lower: &str) -> bool {
    name_lower.contains("pelvis")
        || name_lower.contains("thigh")
        || name_lower.contains("calf")
        || name_lower.contains("foot")
        || name_lower.contains("toe")
        || name_lower.contains("head")
        || name_lower.contains("neck")
}

/// Filter an upper-body armor/body `NifMesh` down to arm/sleeve triangles only, so torso/chest/pelvis/legs/head
/// geometry can never clip into the 1st-person camera. Preserves `index_3d` alignment by returning an empty
/// mesh when no arm triangles survive.
fn filter_first_person_arm_mesh(mesh: &NifMesh, skeleton: &NifSkeleton) -> NifMesh {
    let mut empty = mesh.clone();
    empty.positions.clear();
    empty.normals.clear();
    empty.uvs.clear();
    empty.colors.clear();
    empty.indices.clear();
    empty.skin_binding = None;

    let Some(sb) = mesh.skin_binding.as_ref() else {
        return empty;
    };
    let nv = mesh.positions.len();
    if nv == 0
        || mesh.indices.len() < 3
        || sb.weights.len() != nv
        || sb.src_positions.len() != nv
        || sb.src_normals.len() != nv
    {
        return empty;
    }

    let bone_is_arm: Vec<bool> = sb
        .bones
        .iter()
        .map(|(n, _)| is_first_person_arm_bone(n))
        .collect();
    let bone_is_non_arm: Vec<bool> = sb
        .bones
        .iter()
        .map(|(n, _)| is_non_arm_body_bone(n))
        .collect();
    let bone_in_skel: Vec<bool> = sb
        .bones
        .iter()
        .map(|(n, _)| skeleton.find_node_index(n).is_some() || skeleton.bones.contains_key(n))
        .collect();

    let mut vert_is_arm = vec![false; nv];
    let mut vert_valid = vec![false; nv];
    for vi in 0..nv {
        let (bi4, bw4) = sb.weights[vi];
        let mut arm_w = 0u32;
        let mut bad_w = 0u32;
        let mut skel_w = 0u32;
        let mut total_w = 0u32;
        for slot in 0..4 {
            let w = bw4[slot] as u32;
            if w == 0 {
                continue;
            }
            let pidx = bi4[slot] as usize;
            if pidx >= sb.bones.len() {
                continue;
            }
            total_w += w;
            if bone_is_arm[pidx] {
                arm_w += w;
            }
            if bone_is_non_arm[pidx] {
                bad_w += w;
            }
            if bone_in_skel[pidx] {
                skel_w += w;
            }
        }
        if total_w > 0 && skel_w > 0 && (bad_w as f32) / (total_w as f32) < 0.50 {
            vert_valid[vi] = true;
            if (arm_w as f32) / (total_w as f32) >= 0.45 {
                vert_is_arm[vi] = true;
            }
        }
    }

    let mut kept_tris: Vec<[usize; 3]> = Vec::new();
    for tri in mesh.indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= nv || i1 >= nv || i2 >= nv {
            continue;
        }
        if !(vert_valid[i0] && vert_valid[i1] && vert_valid[i2]) {
            continue;
        }
        if vert_is_arm[i0] || vert_is_arm[i1] || vert_is_arm[i2] {
            kept_tris.push([i0, i1, i2]);
        }
    }
    if kept_tris.is_empty() {
        return empty;
    }

    let mut remap: Vec<Option<u32>> = vec![None; nv];
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut colors = Vec::new();
    let mut src_positions = Vec::new();
    let mut src_normals = Vec::new();
    let mut weights = Vec::new();
    let mut body_part_mask = Vec::new();
    let mut indices = Vec::with_capacity(kept_tris.len() * 3);

    for tri in kept_tris {
        for old_i in tri {
            let new_i = if let Some(ni) = remap[old_i] {
                ni
            } else {
                let ni = positions.len() as u32;
                remap[old_i] = Some(ni);
                positions.push(mesh.positions[old_i]);
                normals.push(mesh.normals[old_i]);
                uvs.push(mesh.uvs[old_i]);
                colors.push(mesh.colors[old_i]);
                src_positions.push(sb.src_positions[old_i]);
                src_normals.push(sb.src_normals[old_i]);
                weights.push(sb.weights[old_i]);
                body_part_mask.push(sb.body_part_mask.get(old_i).copied().unwrap_or(0));
                ni
            };
            indices.push(new_i);
        }
    }

    let mut out = mesh.clone();
    out.positions = positions;
    out.normals = normals;
    out.uvs = uvs;
    out.colors = colors;
    out.indices = indices;
    out.skin_binding = Some(NifSkinBinding {
        bones: sb.bones.clone(),
        src_positions,
        src_normals,
        weights,
        body_part_mask,
    });
    out
}

impl FirstPersonRig {
    /// Legacy bare-hands loader retained for tests/fallback callers.
    pub fn load(vfs: &Vfs, is_female: bool) -> Option<Self> {
        let skel_bytes = vfs.read("meshes\\characters\\_1stperson\\skeleton.nif").ok()?;
        let skeleton = parse_nif_skeleton(&skel_bytes).ok()?;
        if skeleton.bones.is_empty() {
            return None;
        }
        let weapon_node_idx = skeleton.find_node_index("weapon");
        let camera_node_idx = skeleton.find_node_index("camera1st");

        let (lh, rh) = if is_female {
            (
                "meshes\\characters\\_male\\femalelefthand1st.nif",
                "meshes\\characters\\_male\\femalerighthand1st.nif",
            )
        } else {
            (
                "meshes\\characters\\_male\\lefthand1st.nif",
                "meshes\\characters\\_male\\righthand1st.nif",
            )
        };
        let mut local_batches = Vec::new();
        let mut local_aabb = Aabb::EMPTY;
        for hp in [lh, rh] {
            if let Ok(bytes) = vfs.read(hp) {
                if let Ok(nif) =
                    parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
                {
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
        let (hands_batches, mut hands_rigs) = merge_actor_batches(local_batches);
        for br in &mut hands_rigs {
            br.bone_node_indices = br
                .bones
                .iter()
                .map(|(n, _)| skeleton.find_node_index(n))
                .collect();
        }
        Some(Self {
            skeleton,
            is_female,
            equipped_armor_id: None,
            has_pipboy: false,
            weapon_node_idx,
            camera_node_idx,
            hands_batches,
            hands_rigs,
            anim_state: ActorAnimState::default(),
            weapon_prefix: "h2h".to_string(),
            reload_duration: 1.1,
        })
    }

    /// Build a complete 1st-person rig (arm-filtered armor sleeves or bare arms + `BIPL` gloves
    /// or `RACE`-textured 1st-person hands + Pip-Boy 3000 cuff on `Bip01 L ForeTwist`).
    pub fn build(
        vfs: &Vfs,
        esm: &EsmIndex,
        is_female: bool,
        race_id: Option<u32>,
        equipped_armor_id: Option<u32>,
        has_pipboy: bool,
    ) -> Option<Self> {
        Self::build_with_reader(
            |path| vfs.read(path).ok(),
            esm,
            is_female,
            race_id,
            equipped_armor_id,
            has_pipboy,
        )
    }

    /// Build a complete 1st-person rig using a custom raw-NIF byte reader (supports both raw BSA `Vfs`
    /// and packed standalone `.openbryo/fp_nifs.obfp` archives).
    pub fn build_with_reader<F>(
        read_nif: F,
        esm: &EsmIndex,
        is_female: bool,
        race_id: Option<u32>,
        equipped_armor_id: Option<u32>,
        has_pipboy: bool,
    ) -> Option<Self>
    where
        F: Fn(&str) -> Option<Vec<u8>>,
    {
        let skel_bytes = read_nif("meshes\\characters\\_1stperson\\skeleton.nif")?;
        let skeleton = parse_nif_skeleton(&skel_bytes).ok()?;
        if skeleton.bones.is_empty() {
            return None;
        }
        let weapon_node_idx = skeleton.find_node_index("weapon");
        let camera_node_idx = skeleton.find_node_index("camera1st");

        let eff_race_id = race_id.or_else(|| esm.npcs.get(&0x0000_0007).and_then(|n| n.race_id));
        let race_parts = eff_race_id
            .and_then(|id| esm.races.get(&id))
            .map(|r| if is_female { &r.female } else { &r.male });

        let equipped_armor = equipped_armor_id.and_then(|id| esm.armors.get(&id));
        let mut local_batches = Vec::new();
        let mut local_aabb = Aabb::EMPTY;

        // 1. Upper-body sleeves (equipped armor or bare race upperbody), filtered strictly to arm triangles
        //    with PipBoyOn/PipBoyOff selection.
        let (sleeve_path, sleeve_alts) = if let Some(armor) = equipped_armor {
            if is_female {
                (
                    armor.female_model.as_deref().or(armor.male_model.as_deref()),
                    Some(armor.female_alt_textures.as_slice()),
                )
            } else {
                (
                    armor.male_model.as_deref().or(armor.female_model.as_deref()),
                    Some(armor.male_alt_textures.as_slice()),
                )
            }
        } else {
            (None, None)
        };
        let fallback_upper = race_parts
            .and_then(|p| p.upper_body_model.as_deref())
            .unwrap_or(if is_female {
                "meshes\\characters\\_male\\femaleupperbody.nif"
            } else {
                "meshes\\characters\\_male\\upperbody.nif"
            });
        let (resolved_sleeve_path, resolved_alts) = match sleeve_path {
            Some(p) => (p, sleeve_alts),
            None => (fallback_upper, None),
        };
        let sleeve_opts = NifLoadOptions {
            pipboy_equipped: Some(has_pipboy),
            ..Default::default()
        };
        let mut loaded_sleeves = false;
        if let Some(bytes) = read_nif(resolved_sleeve_path) {
            if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), sleeve_opts) {
                let filtered: Vec<NifMesh> = nif
                    .meshes
                    .iter()
                    .map(|m| filter_first_person_arm_mesh(m, &skeleton))
                    .collect();
                if filtered.iter().any(|m| !m.indices.is_empty()) {
                    append_nif_meshes(
                        &filtered,
                        resolved_alts.map(|a| (esm, a)),
                        race_parts,
                        None,
                        &mut local_batches,
                        &mut local_aabb,
                    );
                    loaded_sleeves = true;
                }
            }
        }
        // If equipped armor had no loadable sleeves (e.g. missing NIF), fall back to bare race upperbody arms.
        if !loaded_sleeves && resolved_sleeve_path != fallback_upper {
            if let Some(bytes) = read_nif(fallback_upper) {
                if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), sleeve_opts) {
                    let filtered: Vec<NifMesh> = nif
                        .meshes
                        .iter()
                        .map(|m| filter_first_person_arm_mesh(m, &skeleton))
                        .collect();
                    append_nif_meshes(
                        &filtered,
                        None,
                        race_parts,
                        None,
                        &mut local_batches,
                        &mut local_aabb,
                    );
                }
            }
        }

        // 2. Resolve optional `ARMO::BIPL` (`FLST`) -> `ARMA` left/right hand gloves.
        let mut left_glove_arma: Option<&ArmorRecord> = None;
        let mut right_glove_arma: Option<&ArmorRecord> = None;
        if let Some(bipl_id) = equipped_armor.and_then(|a| a.biped_model_list_id) {
            if let Some(fl) = esm.form_lists.get(&bipl_id) {
                for &entry_id in &fl.entries {
                    if let Some(arma) = esm.armors.get(&entry_id) {
                        if left_glove_arma.is_none() && (arma.biped_flags & BMDT_LEFT_HAND) != 0 {
                            left_glove_arma = Some(arma);
                        }
                        if right_glove_arma.is_none() && (arma.biped_flags & BMDT_RIGHT_HAND) != 0 {
                            right_glove_arma = Some(arma);
                        }
                    }
                }
            }
        }
        let armor_self_covers_lh =
            equipped_armor.is_some_and(|a| (a.biped_flags & BMDT_LEFT_HAND) != 0);
        let armor_self_covers_rh =
            equipped_armor.is_some_and(|a| (a.biped_flags & BMDT_RIGHT_HAND) != 0);

        let load_arma_glove = |arma: &ArmorRecord,
                               batches: &mut Vec<(MeshBatch, Option<NifSkinBinding>)>,
                               aabb: &mut Aabb|
         -> bool {
            let (mp, alts) = if is_female {
                (
                    arma.female_model.as_deref().or(arma.male_model.as_deref()),
                    arma.female_alt_textures.as_slice(),
                )
            } else {
                (
                    arma.male_model.as_deref().or(arma.female_model.as_deref()),
                    arma.male_alt_textures.as_slice(),
                )
            };
            let Some(path) = mp else { return false };
            let Some(bytes) = read_nif(path) else {
                return false;
            };
            let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), sleeve_opts) else {
                return false;
            };
            if nif.meshes.is_empty() {
                return false;
            }
            append_nif_meshes(
                &nif.meshes,
                Some((esm, alts)),
                race_parts,
                None,
                batches,
                aabb,
            );
            true
        };

        // 2a. Right hand: BIPL right glove if present, else 1st-person bare right hand (unless armor covers right hand directly).
        let mut right_loaded = false;
        if let Some(rg) = right_glove_arma {
            right_loaded = load_arma_glove(rg, &mut local_batches, &mut local_aabb);
        }
        if !right_loaded && !armor_self_covers_rh {
            let rh = if is_female {
                "meshes\\characters\\_male\\femalerighthand1st.nif"
            } else {
                "meshes\\characters\\_male\\righthand1st.nif"
            };
            if let Some(bytes) = read_nif(rh) {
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

        // 2b. Left hand: Pip-Boy glove when `has_pipboy` and armor does not directly cover `BMDT_LEFT_HAND`,
        //     else BIPL left glove if present, else 1st-person bare left hand.
        let mut left_loaded = false;
        if has_pipboy && !armor_self_covers_lh {
            let pb_glove = if is_female {
                "meshes\\characters\\_male\\femalelefthandpipboyglove1st.nif"
            } else {
                "meshes\\characters\\_male\\lefthandpipboyglove1st.nif"
            };
            if let Some(bytes) = read_nif(pb_glove) {
                if let Ok(nif) =
                    parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
                {
                    if !nif.meshes.is_empty() {
                        append_nif_meshes(
                            &nif.meshes,
                            None,
                            race_parts,
                            None,
                            &mut local_batches,
                            &mut local_aabb,
                        );
                        left_loaded = true;
                    }
                }
            }
        }
        if !left_loaded {
            if let Some(lg) = left_glove_arma {
                left_loaded = load_arma_glove(lg, &mut local_batches, &mut local_aabb);
            }
        }
        if !left_loaded && !armor_self_covers_lh {
            let lh = if is_female {
                "meshes\\characters\\_male\\femalelefthand1st.nif"
            } else {
                "meshes\\characters\\_male\\lefthand1st.nif"
            };
            if let Some(bytes) = read_nif(lh) {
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

        // 3. Pip-Boy 3000 cuff rigidly attached to `Bip01 L ForeTwist`.
        if has_pipboy {
            let primary_pb = if is_female {
                "meshes\\pipboy3000\\pipboyarmfemale.nif"
            } else {
                "meshes\\pipboy3000\\pipboyarm.nif"
            };
            let pb_bytes = read_nif(primary_pb)
                .or_else(|| read_nif("meshes\\pipboy3000\\pipboyarm.nif"));
            if let Some(bytes) = pb_bytes {
                let pb_opts = NifLoadOptions {
                    attach_to_prn: true,
                    fallback_bone: Some("Bip01 L ForeTwist"),
                    skip_gore_caps: true,
                    ..Default::default()
                };
                if let Ok(mut nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), pb_opts) {
                    // Skip flashlight cone effect (`PipboyLightEffect`) and coplanar duplicate (`ScreenLit`).
                    nif.meshes.retain(|m| {
                        let low = m.node_name.to_ascii_lowercase();
                        !low.contains("pipboylighteffect") && !low.starts_with("screenlit")
                    });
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

        let (hands_batches, mut hands_rigs) = merge_actor_batches(local_batches);
        for br in &mut hands_rigs {
            br.bone_node_indices = br
                .bones
                .iter()
                .map(|(n, _)| skeleton.find_node_index(n))
                .collect();
        }
        Some(Self {
            skeleton,
            is_female,
            equipped_armor_id,
            has_pipboy,
            weapon_node_idx,
            camera_node_idx,
            hands_batches,
            hands_rigs,
            anim_state: ActorAnimState::default(),
            weapon_prefix: "h2h".to_string(),
            reload_duration: 1.1,
        })
    }

    /// Resolve a `_1stperson` `.kf` clip key for `(prefix, slot, reload_letter)`.
    pub fn resolve_clip(
        prefix: &str,
        slot: &str,
        reload_letter: char,
        lib: &mut AnimLibrary,
        vfs: &Vfs,
    ) -> Option<String> {
        let p = match prefix {
            "1ha" => "1hp",
            "1gm" => "1gt",
            "" => "h2h",
            other => other,
        };
        let cands: Vec<String> = match slot {
            // Check `{p}aim.kf` BEFORE `{p}idle.kf` to avoid 1-track T-pose stubs (`h2hidle.kf` / `1hmidle.kf`).
            "idle" => vec![
                format!("meshes\\characters\\_1stperson\\{p}aim.kf"),
                format!("meshes\\characters\\_1stperson\\{p}idle.kf"),
                format!("meshes\\characters\\_1stperson\\locomotion\\{p}forward.kf"),
                "meshes\\characters\\_1stperson\\1hpaim.kf".into(),
                "meshes\\characters\\_1stperson\\h2haim.kf".into(),
            ],
            "move" => vec![
                format!("meshes\\characters\\_1stperson\\locomotion\\{p}forward.kf"),
                format!("meshes\\characters\\_1stperson\\{p}aim.kf"),
                "meshes\\characters\\_1stperson\\locomotion\\1hpforward.kf".into(),
                "meshes\\characters\\_1stperson\\locomotion\\mtforward.kf".into(),
            ],
            "aim" => vec![
                format!("meshes\\characters\\_1stperson\\{p}aimis.kf"),
                format!("meshes\\characters\\_1stperson\\{p}aim.kf"),
                "meshes\\characters\\_1stperson\\1hpaimis.kf".into(),
            ],
            "equip" => vec![
                format!("meshes\\characters\\_1stperson\\{p}equip.kf"),
                "meshes\\characters\\_1stperson\\1hpequip.kf".into(),
            ],
            "unequip" | "holster" => vec![
                format!("meshes\\characters\\_1stperson\\{p}holster.kf"),
                format!("meshes\\characters\\_1stperson\\{p}unequip.kf"),
                "meshes\\characters\\_1stperson\\1hpholster.kf".into(),
            ],
            "attack" => vec![
                format!("meshes\\characters\\_1stperson\\{p}attackright.kf"),
                format!("meshes\\characters\\_1stperson\\{p}attackleft.kf"),
                format!("meshes\\characters\\_1stperson\\{p}attack3.kf"),
                format!("meshes\\characters\\_1stperson\\{p}attackloop.kf"),
                format!("meshes\\characters\\_1stperson\\{p}attackspin.kf"),
                format!("meshes\\characters\\_1stperson\\{p}attackthrow.kf"),
                "meshes\\characters\\_1stperson\\1hpattackright.kf".into(),
            ],
            "reload" => vec![
                format!("meshes\\characters\\_1stperson\\{p}reload{reload_letter}.kf"),
                format!("meshes\\characters\\_1stperson\\{p}reloada.kf"),
                "meshes\\characters\\_1stperson\\1hpreloada.kf".into(),
            ],
            _ => Vec::new(),
        };
        for c in &cands {
            if let Some(k) = lib.ensure_key(c, vfs) {
                return Some(k);
            }
        }
        None
    }

    /// Advance animation state (with smooth `prev_base` cross-fade), evaluate the 1st-person skeleton,
    /// perform zero-allocation CPU skinning of all arm/sleeve/hand/Pip-Boy batches into `out_verts`,
    /// and return the `Camera1st` & `Weapon` transforms in skeleton space.
    pub fn step_and_skin(
        &mut self,
        dt: f32,
        lib: &AnimLibrary,
        out_verts: &mut Vec<Vec<Vertex>>,
    ) -> FirstPersonPose {
        let _ = self.anim_state.advance(dt, lib);
        let base_layer = lib
            .peek_by_key(&self.anim_state.base_clip_key)
            .map(|clip| ClipLayer {
                clip,
                time: self.anim_state.base_time,
                looping: self.anim_state.base_looping,
                weight: if self.anim_state.prev_base_clip_key.is_some() {
                    self.anim_state.blend_alpha.clamp(0.0, 1.0)
                } else {
                    1.0
                },
            });
        let prev_layer = if self.anim_state.blend_alpha < 0.999 {
            self.anim_state
                .prev_base_clip_key
                .as_deref()
                .and_then(|k| lib.peek_by_key(k))
                .map(|clip| ClipLayer {
                    clip,
                    time: self.anim_state.prev_base_time,
                    looping: self.anim_state.prev_base_looping,
                    weight: 1.0,
                })
        } else {
            None
        };
        let upper_layer = if self.anim_state.upper_blend > 1e-4 {
            self.anim_state
                .upper_clip_key
                .as_deref()
                .and_then(|k| lib.peek_by_key(k))
                .map(|clip| ClipLayer {
                    clip,
                    time: self.anim_state.upper_time,
                    looping: self.anim_state.upper_looping,
                    weight: self.anim_state.upper_blend,
                })
        } else {
            None
        };

        let _animated = self.skeleton.evaluate_blended_into(
            base_layer,
            prev_layer,
            upper_layer,
            None,
            HeadGazePose::default(),
            &mut self.anim_state.pose_buf,
        );

        let posed_world = &self.anim_state.pose_buf;
        if out_verts.len() != self.hands_batches.len() {
            out_verts.clear();
            for b in &self.hands_batches {
                out_verts.push(b.vertices.clone());
            }
        }
        let mut palette: Vec<Option<Transform>> = Vec::new();
        for (bi, (batch, brig)) in self
            .hands_batches
            .iter()
            .zip(self.hands_rigs.iter())
            .enumerate()
        {
            let dst = &mut out_verts[bi];
            if dst.len() != batch.vertices.len() {
                *dst = batch.vertices.clone();
            }
            if brig.bones.is_empty() || brig.src_positions.len() != dst.len() {
                continue;
            }
            palette.clear();
            palette.reserve(brig.bones.len());
            let has_idx = brig.bone_node_indices.len() == brig.bones.len();
            for (k, (bname, inv_bind)) in brig.bones.iter().enumerate() {
                let bw_opt = if has_idx {
                    brig.bone_node_indices[k].and_then(|ni| posed_world.get(ni).copied())
                } else {
                    self.skeleton
                        .find_node_index(bname)
                        .and_then(|ni| posed_world.get(ni).copied())
                }
                .or_else(|| self.skeleton.bones.get(bname).copied());
                palette.push(bw_opt.map(|bw| bw.combine(inv_bind)));
            }

            for i in 0..dst.len() {
                let bw = brig.bone_weights[i];
                let bi4 = brig.bone_indices[i];
                let sp = Vec3::from_array(brig.src_positions[i]);
                let sn = Vec3::from_array(brig.src_normals[i]);

                let mut w_used = 0u32;
                let mut acc_p = Vec3::ZERO;
                let mut acc_n = Vec3::ZERO;
                for slot in 0..4 {
                    let w_u8 = bw[slot];
                    if w_u8 == 0 {
                        continue;
                    }
                    let pidx = bi4[slot] as usize;
                    let Some(Some(xf)) = palette.get(pidx) else {
                        continue;
                    };
                    let wf = w_u8 as f32;
                    w_used += w_u8 as u32;
                    acc_p = acc_p.add(xf.transform_point(sp).scale(wf));
                    acc_n = acc_n.add(xf.transform_normal(sn).scale(wf));
                }
                if w_used > 0 {
                    let inv_w = 1.0 / (w_used as f32);
                    let fp = acc_p.scale(inv_w);
                    if fp.x.is_finite() && fp.y.is_finite() && fp.z.is_finite() {
                        dst[i].pos = fp.to_array();
                        dst[i].normal = acc_n.normalize_or_z().to_array();
                    }
                }
            }
        }

        let cam_opt = self
            .camera_node_idx
            .and_then(|ci| posed_world.get(ci).copied())
            .or_else(|| self.skeleton.bone("camera1st"));
        let wpn_opt = self
            .weapon_node_idx
            .and_then(|wi| posed_world.get(wi).copied())
            .or_else(|| self.skeleton.bone("weapon"));

        let finite_xf = |t: &Transform| {
            t.translation.x.is_finite()
                && t.translation.y.is_finite()
                && t.translation.z.is_finite()
                && t.scale.is_finite()
                && t.scale.abs() > 1e-4
                && t.rotation.m.iter().all(|v| v.is_finite())
        };

        match (cam_opt, wpn_opt) {
            (Some(cam_skel), Some(weapon_skel))
                if finite_xf(&cam_skel) && finite_xf(&weapon_skel) =>
            {
                FirstPersonPose {
                    cam_skel,
                    weapon_skel,
                    valid: true,
                }
            }
            _ => FirstPersonPose::default(),
        }
    }

    /// Evaluate the 1st-person rig for one step and return `(weapon_rel_camera, animated_bones)`.
    pub fn evaluate_weapon_rel_camera(
        &mut self,
        dt: f32,
        lib: &AnimLibrary,
    ) -> (Option<Transform>, usize) {
        let _ = self.anim_state.advance(dt, lib);
        let base_layer = lib
            .peek_by_key(&self.anim_state.base_clip_key)
            .map(|clip| ClipLayer {
                clip,
                time: self.anim_state.base_time,
                looping: self.anim_state.base_looping,
                weight: if self.anim_state.prev_base_clip_key.is_some() {
                    self.anim_state.blend_alpha.clamp(0.0, 1.0)
                } else {
                    1.0
                },
            });
        let prev_layer = if self.anim_state.blend_alpha < 0.999 {
            self.anim_state
                .prev_base_clip_key
                .as_deref()
                .and_then(|k| lib.peek_by_key(k))
                .map(|clip| ClipLayer {
                    clip,
                    time: self.anim_state.prev_base_time,
                    looping: self.anim_state.prev_base_looping,
                    weight: 1.0,
                })
        } else {
            None
        };
        let upper_layer = if self.anim_state.upper_blend > 1e-4 {
            self.anim_state
                .upper_clip_key
                .as_deref()
                .and_then(|k| lib.peek_by_key(k))
                .map(|clip| ClipLayer {
                    clip,
                    time: self.anim_state.upper_time,
                    looping: self.anim_state.upper_looping,
                    weight: self.anim_state.upper_blend,
                })
        } else {
            None
        };
        let n = self.skeleton.evaluate_blended_into(
            base_layer,
            prev_layer,
            upper_layer,
            None,
            HeadGazePose::default(),
            &mut self.anim_state.pose_buf,
        );
        let rel = match (self.camera_node_idx, self.weapon_node_idx) {
            (Some(ci), Some(wi)) => match (
                self.anim_state.pose_buf.get(ci).copied(),
                self.anim_state.pose_buf.get(wi).copied(),
            ) {
                (Some(cw), Some(ww)) => Some(cw.inverse().combine(&ww)),
                _ => None,
            },
            _ => None,
        };
        (rel, n)
    }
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
    egms: HashMap<String, Option<EgmFile>>,
}

impl SkeletonCache {
    fn new() -> Self {
        Self {
            raw: HashMap::new(),
            relaxed: HashMap::new(),
            egms: HashMap::new(),
        }
    }

    fn get_egm(&mut self, vfs: &Vfs, head_nif_path: &str) -> Option<&EgmFile> {
        let norm_nif = normalize_vfs_path(head_nif_path);
        let egm_key = if let Some(stem) = norm_nif.strip_suffix(".nif") {
            format!("{stem}.egm")
        } else {
            return None;
        };
        if !self.egms.contains_key(&egm_key) {
            let parsed = vfs
                .read(&egm_key)
                .ok()
                .and_then(|bytes| parse_egm(&bytes).ok());
            self.egms.insert(egm_key.clone(), parsed);
        }
        self.egms.get(&egm_key).and_then(|o| o.as_ref())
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
            pipboy_equipped: None,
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
    let skin_rig = Some(ActorSkinRig::new(
        normalize_vfs_path(skel_path),
        skeleton,
        batch_rigs,
    ));
    let (has_ranged_weapon, equipped_weapon_id) = creature_ranged_and_weapon(esm, &crea);
    let initially_dead = placed.starts_dead || crea.starts_dead;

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
        has_ranged_weapon,
        equipped_weapon_id,
        initially_dead,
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
    // Keep the unrelaxed raw bind skeleton for `.kf` sampling so unkeyed child bones preserve exact
    // bind-pose local transforms (while initial static `batch.vertices` stay baked in relaxed pose).
    let raw_skeleton = skel_cache
        .get(vfs, skel_path, false)
        .cloned()
        .unwrap_or_else(|| skeleton.clone());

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
            pipboy_equipped: Some(false),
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

    // 4. Head (from RACE) + load-time FaceGen `.egm` geometry morphing & `FGTS` skin-tone tint
    let head_path = race_parts
        .and_then(|p| p.head_model.as_deref())
        .unwrap_or(if npc.is_female {
            "meshes\\characters\\head\\headfemale.nif"
        } else {
            "meshes\\characters\\head\\headhuman.nif"
        });
    if let Ok(bytes) = vfs.read(head_path) {
        if let Ok(mut nif) =
            parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
        {
            let egm = skel_cache.get_egm(vfs, head_path);
            apply_facegen_to_head_meshes(
                &mut nif.meshes,
                &skeleton,
                egm,
                npc.fggs.as_ref(),
                npc.fgga.as_ref(),
                npc.fgts.as_ref(),
            );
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
        pipboy_equipped: None,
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
                    pipboy_equipped: None,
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
                pipboy_equipped: None,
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
    let equipped_weapon_id = resolve_npc_equipped_weapon(esm, &npc);
    let initially_dead = placed.starts_dead || npc.starts_dead;
    // 8. Rigidly attach the NPC's equipped weapon NIF to the `Weapon` bone when alive & aggressive
    //    (guard-railed so missing/oversized NIFs never break actor assembly).
    if !initially_dead && (hostile_by_default || npc.aggression >= 2) {
        if let Some(wid) = equipped_weapon_id {
            attach_weapon_to_actor_batches(
                vfs,
                esm,
                wid,
                &skeleton,
                &mut local_batches,
                &mut local_aabb,
            );
        }
    }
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
    let skin_rig = Some(ActorSkinRig::new(
        normalize_vfs_path(skel_path),
        raw_skeleton,
        batch_rigs,
    ));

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
        equipped_weapon_id,
        initially_dead,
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
        && (!base.inventory.is_empty() || base.template_id.is_none())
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
        if merged.kffz.is_empty() && !tpl.kffz.is_empty() {
            merged.kffz = tpl.kffz.clone();
        }
        if merged.cscr.is_none() {
            merged.cscr = tpl.cscr;
        }
        if merged.body_part_data_id.is_none() {
            merged.body_part_data_id = tpl.body_part_data_id;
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
    // Pre-collect MODS/MO3S diffuse texture remaps across ALL meshes in this NIF (including torso
    // shells emptied by 1st-person arm filtering) so sibling sleeve/PipBoyOn submeshes sharing the
    // same base diffuse texture (e.g. VaultSuit21 `UpperBody` -> `outfit21m.dds` shared by `Arms`
    // and `PipBoyOn`) inherit the exact same outfit texture override!
    let mut alt_tex_remap: HashMap<String, String> = HashMap::new();
    if let Some((esm, alts)) = alt_override {
        if !alts.is_empty() {
            for (mesh_idx, mesh) in meshes.iter().enumerate() {
                if let Some(alt) = alts.iter().find(|a| {
                    (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                        || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
                }) {
                    if let (Some(orig), Some(resolved)) = (
                        mesh.diffuse_texture.as_deref(),
                        esm.resolve_txst_diffuse(alt.txst_id),
                    ) {
                        alt_tex_remap.insert(orig.to_ascii_lowercase(), resolved);
                    }
                }
            }
        }
    }

    for (mesh_idx, mesh) in meshes.iter().enumerate() {
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        let mut tex_path = mesh.diffuse_texture.clone();
        let mut matched_direct_alt = false;
        if let Some((esm, alts)) = alt_override {
            if !alts.is_empty() {
                if let Some(alt) = alts.iter().find(|a| {
                    (!mesh.node_name.is_empty() && a.node_name.eq_ignore_ascii_case(&mesh.node_name))
                        || (a.index_3d >= 0 && a.index_3d as usize == mesh_idx)
                }) {
                    if let Some(resolved) = esm.resolve_txst_diffuse(alt.txst_id) {
                        tex_path = Some(resolved);
                        matched_direct_alt = true;
                    }
                }
            }
        }
        if !matched_direct_alt && !alt_tex_remap.is_empty() {
            if let Some(orig) = tex_path.as_deref() {
                if let Some(remapped) = alt_tex_remap.get(&orig.to_ascii_lowercase()) {
                    tex_path = Some(remapped.clone());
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
                material: MaterialProps::from_nif_mesh(mesh),
            },
            mesh.skin_binding.clone(),
        ));
    }
}

/// Merge actor submeshes sharing identical texture + alpha mode + double_sided + unlit + material
/// to minimize draw calls, preserving per-vertex CPU/GPU skinning weights & bone palettes in lockstep.
fn merge_actor_batches(
    batches: Vec<(MeshBatch, Option<NifSkinBinding>)>,
) -> (Vec<MeshBatch>, Vec<SkinBatchRig>) {
    #[derive(Hash, PartialEq, Eq)]
    struct Key {
        tex: Option<String>,
        alpha: AlphaMode,
        ds: bool,
        unlit: bool,
        mat: MaterialKey,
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
                let body_part_mask = if sb.body_part_mask.len() == b.vertices.len() {
                    sb.body_part_mask
                } else {
                    vec![0u8; b.vertices.len()]
                };
                return SkinBatchRig {
                    bone_node_indices: vec![None; sb.bones.len()],
                    bones: sb.bones,
                    src_positions: sb.src_positions.into_iter().map(Vec3::to_array).collect(),
                    src_normals: sb.src_normals.into_iter().map(Vec3::to_array).collect(),
                    bone_indices,
                    bone_weights,
                    body_part_mask,
                };
            }
        }
        let n = b.vertices.len();
        SkinBatchRig {
            bones: Vec::new(),
            bone_node_indices: Vec::new(),
            src_positions: b.vertices.iter().map(|v| v.pos).collect(),
            src_normals: b.vertices.iter().map(|v| v.normal).collect(),
            bone_indices: vec![[0u16; 4]; n],
            bone_weights: vec![[0u8; 4]; n],
            body_part_mask: vec![0u8; n],
        }
    };

    let mut map: HashMap<Key, (MeshBatch, SkinBatchRig)> = HashMap::new();
    for (b, bind) in batches {
        let key = Key {
            tex: b.texture_path.clone(),
            alpha: b.alpha_mode,
            ds: b.double_sided,
            unlit: b.unlit,
            mat: b.material.key(),
        };
        let rig = make_rig(&b, bind);
        if let Some((existing, ex_rig)) = map.get_mut(&key) {
            let base_v = existing.vertices.len() as u32;
            existing.vertices.extend_from_slice(&b.vertices);
            existing.indices.extend(b.indices.iter().map(|&i| base_v + i));
            existing.aabb.merge(b.aabb);
            // Deduplicate `rig.bones` by lowercased name & matching inverse-bind transform so
            // merged submeshes stay compact without corrupting differing mesh-local origins.
            let mut remap: Vec<u16> = Vec::with_capacity(rig.bones.len());
            for (bname, inv_bind) in rig.bones {
                let low = bname.to_ascii_lowercase();
                if let Some(pos) = ex_rig
                    .bones
                    .iter()
                    .position(|(en, ei)| *en == low && inv_bind_approx_eq(ei, &inv_bind))
                {
                    remap.push(pos as u16);
                } else {
                    let ni = ex_rig.bones.len().min(u16::MAX as usize) as u16;
                    ex_rig.bones.push((low, inv_bind));
                    ex_rig.bone_node_indices.push(None);
                    remap.push(ni);
                }
            }
            ex_rig.src_positions.extend(rig.src_positions);
            ex_rig.src_normals.extend(rig.src_normals);
            for mut bi in rig.bone_indices {
                for slot in &mut bi {
                    let idx = *slot as usize;
                    if idx < remap.len() {
                        *slot = remap[idx];
                    }
                }
                ex_rig.bone_indices.push(bi);
            }
            ex_rig.bone_weights.extend(rig.bone_weights);
            ex_rig.body_part_mask.extend(rig.body_part_mask);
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

fn inv_bind_approx_eq(a: &Transform, b: &Transform) -> bool {
    if (a.scale - b.scale).abs() > 1e-3 {
        return false;
    }
    if a.translation.sub(b.translation).length_sq() > 1e-4 {
        return false;
    }
    for i in 0..9 {
        if (a.rotation.m[i] - b.rotation.m[i]).abs() > 1e-3 {
            return false;
        }
    }
    true
}

/// Determine whether a creature has a ranged weapon (from `CNTO` inventory / `TPLT` / `CSCR` chain
/// and explicit `KFFZ` ranged attack clips) and return `(has_ranged, best_weapon_id)`.
pub fn creature_ranged_and_weapon(esm: &EsmIndex, crea: &CreaRecord) -> (bool, Option<u32>) {
    let mut best_weap: Option<u32> = None;
    let mut best_ranged = false;
    let mut scan_inv = |inv: &[(u32, i32)]| {
        for &(item_id, _) in inv {
            let Some(cid) = esm.resolve_leveled_item(item_id, 3) else {
                continue;
            };
            let Some(w) = esm.weapons.get(&cid) else {
                continue;
            };
            let ranged = !w.is_melee();
            if ranged && !best_ranged {
                best_ranged = true;
                best_weap = Some(cid);
            } else if best_weap.is_none() {
                best_weap = Some(cid);
            }
        }
    };
    scan_inv(&crea.inventory);
    let mut cur = crea.template_id.or(crea.cscr);
    let mut visited = [0u32; 8];
    let mut vlen = 0usize;
    while let Some(tid) = cur {
        if vlen >= visited.len() || visited[..vlen].contains(&tid) {
            break;
        }
        visited[vlen] = tid;
        vlen += 1;
        if let Some(cid) = esm.resolve_leveled_creature(tid, 3) {
            if let Some(tpl) = esm.creatures.get(&cid) {
                scan_inv(&tpl.inventory);
                cur = tpl.template_id.or(tpl.cscr);
                continue;
            }
        }
        break;
    }
    if best_ranged {
        return (true, best_weap);
    }
    // Check explicit KFFZ & CSCR KFFZ for ranged attack clips (e.g. Protectron/Eyebot/Securitron/SentryBot/MrGutsy).
    let kffz = if !crea.kffz.is_empty() {
        crea.kffz.clone()
    } else {
        esm.resolve_creature_kffz(crea.form_id)
    };
    let has_ranged_kf = kffz.iter().any(|f| {
        let low = f.to_ascii_lowercase();
        (low.starts_with("1hp")
            || low.starts_with("2hr")
            || low.starts_with("2ha")
            || low.starts_with("2hh")
            || low.starts_with("2hl")
            || low.starts_with("1gt"))
            && (low.contains("attack") || low.contains("aim") || low.contains("reload"))
    });
    (has_ranged_kf, best_weap)
}

fn resolve_npc_equipped_weapon(esm: &EsmIndex, npc: &NpcRecord) -> Option<u32> {
    let mut best_ranged: Option<(u16, u32)> = None;
    let mut best_melee: Option<(u16, u32)> = None;
    for &item_id in &npc.inventory {
        let Some(cid) = esm.resolve_leveled_item(item_id, 3) else {
            continue;
        };
        let Some(w) = esm.weapons.get(&cid) else {
            continue;
        };
        if w.model.as_deref().is_none_or(|m| m.is_empty()) {
            continue;
        }
        if !w.is_melee() {
            if best_ranged.is_none_or(|(d, _)| w.base_damage > d) {
                best_ranged = Some((w.base_damage, cid));
            }
        } else if best_melee.is_none_or(|(d, _)| w.base_damage > d) {
            best_melee = Some((w.base_damage, cid));
        }
    }
    best_ranged.or(best_melee).map(|(_, id)| id)
}

fn attach_weapon_to_actor_batches(
    vfs: &Vfs,
    esm: &EsmIndex,
    weapon_id: u32,
    skeleton: &NifSkeleton,
    out_batches: &mut Vec<(MeshBatch, Option<NifSkinBinding>)>,
    out_aabb: &mut Aabb,
) {
    let Some(weap) = esm.weapons.get(&weapon_id) else {
        return;
    };
    let Some(model_path) = weap.model.as_deref() else {
        return;
    };
    if skeleton.bone("weapon").is_none() {
        return;
    }
    let Ok(bytes) = vfs.read(model_path) else {
        return;
    };
    let opts = NifLoadOptions {
        attach_to_prn: true,
        fallback_bone: Some("Weapon"),
        upright_head_frame: false,
        skip_gore_caps: false,
        prefer_hat_hair: false,
        pipboy_equipped: None,
    };
    let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(skeleton), opts) else {
        return;
    };
    let total_tris: usize = nif.meshes.iter().map(|m| m.indices.len() / 3).sum();
    if total_tris == 0 || total_tris > 12_000 {
        return;
    }
    let filtered: Vec<NifMesh> = nif
        .meshes
        .into_iter()
        .filter(|m| {
            let nl = m.node_name.to_ascii_lowercase();
            !nl.contains("projectile") && !nl.contains("muzzle") && !nl.contains("shell")
        })
        .collect();
    append_nif_meshes(&filtered, None, None, None, out_batches, out_aabb);
}

/// Build the playable 3rd-person player `ActorInstance` from `NPC_` `0x0000_0007` (or race defaults)
/// using the player's current sex, race, equipped armors, and optional held weapon.
#[allow(clippy::too_many_arguments)]
pub fn build_player_actor(
    vfs: &Vfs,
    esm: &EsmIndex,
    is_female: bool,
    race_id: Option<u32>,
    equipped_armor_ids: &[u32],
    equipped_weapon_id: Option<u32>,
    weapon_holstered: bool,
    terrain: &TerrainHeightMap,
) -> Option<ActorInstance> {
    let mut skel_cache = SkeletonCache::new();
    let placed = PlacedActor {
        form_id: 0x0000_0014,
        is_creature: false,
        edid: "Player".to_string(),
        base_id: 0x0000_0007,
        pos: [0.0, 0.0, 0.0],
        rot: [0.0, 0.0, 0.0],
        scale: 1.0,
        linked_ref_id: None,
        patrol_idle_secs: None,
        enable_parent_id: None,
        enable_parent_flags: 0,
        initially_disabled: false,
        starts_dead: false,
    };
    const DEFAULT_HUMANOID_SKELETON: &str = "meshes\\characters\\_male\\skeleton.nif";
    let base_npc = esm.npcs.get(&0x0000_0007);
    let skel_path = base_npc
        .and_then(|n| n.skeleton_model.as_deref())
        .filter(|p| !is_marker_skeleton(p))
        .unwrap_or(DEFAULT_HUMANOID_SKELETON);
    let skeleton = skel_cache.get(vfs, skel_path, true)?.clone();
    let raw_skeleton = skel_cache
        .get(vfs, skel_path, false)
        .cloned()
        .unwrap_or_else(|| skeleton.clone());
    let eff_race_id = race_id.or_else(|| base_npc.and_then(|n| n.race_id));
    let race_parts = eff_race_id
        .and_then(|id| esm.races.get(&id))
        .map(|r| if is_female { &r.female } else { &r.male });

    let mut worn_armors: Vec<&ArmorRecord> = Vec::new();
    let mut occupied_slots = 0u32;
    for &aid in equipped_armor_ids {
        if let Some(armor) = esm.armors.get(&aid) {
            occupied_slots |= armor.biped_flags;
            worn_armors.push(armor);
        }
    }
    if (occupied_slots & BMDT_UPPER_BODY) == 0 {
        if let Some(n) = base_npc {
            for &iid in &n.inventory {
                if let Some(a) = resolve_armor_item(esm, iid, 2) {
                    if (a.biped_flags & BMDT_UPPER_BODY) != 0 {
                        occupied_slots |= a.biped_flags;
                        worn_armors.push(a);
                        break;
                    }
                }
            }
        }
    }
    let has_upper = (occupied_slots & BMDT_UPPER_BODY) != 0;
    let has_hands = (occupied_slots & (BMDT_LEFT_HAND | BMDT_RIGHT_HAND)) != 0;
    let mut local_batches = Vec::new();
    let mut local_aabb = Aabb::EMPTY;

    for armor in &worn_armors {
        let (model_opt, alt_tex) = if is_female {
            (
                armor.female_model.as_deref().or(armor.male_model.as_deref()),
                &armor.female_alt_textures,
            )
        } else {
            (
                armor.male_model.as_deref().or(armor.female_model.as_deref()),
                &armor.male_alt_textures,
            )
        };
        if let Some(mp) = model_opt {
            if let Ok(bytes) = vfs.read(mp) {
                let is_head = (armor.biped_flags & BMDT_HEADBAND_MASK) != 0
                    && (armor.biped_flags & BMDT_UPPER_BODY) == 0;
                let opts = NifLoadOptions {
                    attach_to_prn: is_head,
                    fallback_bone: if is_head { Some("Bip01 Head") } else { None },
                    upright_head_frame: is_head,
                    skip_gore_caps: true,
                    prefer_hat_hair: false,
                    pipboy_equipped: Some(false),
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
        }
    }
    if !has_upper {
        let fb = race_parts
            .and_then(|p| p.upper_body_model.as_deref())
            .unwrap_or(if is_female {
                "meshes\\characters\\_male\\femaleupperbody.nif"
            } else {
                "meshes\\characters\\_male\\upperbody.nif"
            });
        if let Ok(bytes) = vfs.read(fb) {
            if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default()) {
                append_nif_meshes(&nif.meshes, None, race_parts, None, &mut local_batches, &mut local_aabb);
            }
        }
    }
    if !has_hands {
        let (lh, rh) = if is_female {
            ("meshes\\characters\\_male\\femalelefthand.nif", "meshes\\characters\\_male\\femalerighthand.nif")
        } else {
            ("meshes\\characters\\_male\\lefthand.nif", "meshes\\characters\\_male\\righthand.nif")
        };
        for hp in [lh, rh] {
            if let Ok(bytes) = vfs.read(hp) {
                if let Ok(nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default()) {
                    append_nif_meshes(&nif.meshes, None, race_parts, None, &mut local_batches, &mut local_aabb);
                }
            }
        }
    }
    let head = race_parts
        .and_then(|p| p.head_model.as_deref())
        .unwrap_or(if is_female {
            "meshes\\characters\\head\\headfemale.nif"
        } else {
            "meshes\\characters\\head\\headhuman.nif"
        });
    if let Ok(bytes) = vfs.read(head) {
        if let Ok(mut nif) =
            parse_nif_with_skeleton(&bytes, Some(&skeleton), NifLoadOptions::default())
        {
            if let Some(npc) = base_npc {
                let egm = skel_cache.get_egm(vfs, head);
                apply_facegen_to_head_meshes(
                    &mut nif.meshes,
                    &skeleton,
                    egm,
                    npc.fggs.as_ref(),
                    npc.fgga.as_ref(),
                    npc.fgts.as_ref(),
                );
            }
            append_nif_meshes(&nif.meshes, None, race_parts, None, &mut local_batches, &mut local_aabb);
        }
    }
    if let Some(hid) = base_npc.and_then(|n| n.hair_id) {
        if let Some(hair) = esm.hairs.get(&hid) {
            if let Some(mp) = hair.model.as_deref() {
                if let Ok(bytes) = vfs.read(mp) {
                    let opts = NifLoadOptions {
                        attach_to_prn: true,
                        fallback_bone: Some("Bip01 Head"),
                        upright_head_frame: true,
                        skip_gore_caps: true,
                        prefer_hat_hair: false,
                        pipboy_equipped: None,
                    };
                    if let Ok(mut nif) = parse_nif_with_skeleton(&bytes, Some(&skeleton), opts) {
                        if let Some(ht) = hair.texture.as_deref() {
                            for m in &mut nif.meshes {
                                m.diffuse_texture = Some(ht.to_string());
                            }
                        }
                        append_nif_meshes(&nif.meshes, None, None, Some([110, 92, 74]), &mut local_batches, &mut local_aabb);
                    }
                }
            }
        }
    }
    if !weapon_holstered {
        if let Some(wid) = equipped_weapon_id {
            attach_weapon_to_actor_batches(vfs, esm, wid, &skeleton, &mut local_batches, &mut local_aabb);
        }
    }
    if local_batches.is_empty() || !local_aabb.is_valid() {
        return build_npc(vfs, esm, &placed, terrain, 0, 1, &mut skel_cache);
    }
    let triangle_count: usize = local_batches.iter().map(|(b, _)| b.indices.len() / 3).sum();
    let local_height = (local_aabb.max.z - local_aabb.min.z).clamp(80.0, 160.0);
    let (merged_batches, batch_rigs) = merge_actor_batches(local_batches);
    let has_ranged = equipped_weapon_id
        .and_then(|id| esm.weapons.get(&id))
        .is_some_and(|w| !w.is_melee());
    Some(ActorInstance {
        form_id: 0x0000_0014,
        base_id: 0x0000_0007,
        race_id: eff_race_id,
        name: "Player".to_string(),
        edid: "Player".to_string(),
        is_creature: false,
        is_female,
        services: 0,
        max_hp: 100.0,
        attack_damage: 10.0,
        dt: 0.0,
        hostile_by_default: false,
        faction: FactionGroup::PlayerAllies,
        has_ranged_weapon: has_ranged,
        equipped_weapon_id,
        initially_dead: false,
        raid_role: ActorRaidRole::Normal,
        loot_items: Vec::new(),
        transform: Transform::IDENTITY,
        local_aabb,
        local_height,
        aabb: local_aabb,
        triangle_count,
        phase: 0.0,
        batches: merged_batches,
        skin_rig: Some(ActorSkinRig::new(
            normalize_vfs_path(skel_path),
            raw_skeleton,
            batch_rigs,
        )),
    })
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

/// Apply FaceGen `.egm` bind-pose geometry morphing (`FGGS` + `FGGA`), recompute smooth vertex
/// normals, re-evaluate bind-pose skinned positions/normals, and apply subtle `FGTS` vertex-color
/// skin-tone modulation (zero extra texture cache allocations on Handheld).
pub fn apply_facegen_to_head_meshes(
    meshes: &mut [NifMesh],
    skeleton: &NifSkeleton,
    egm: Option<&EgmFile>,
    fggs: Option<&[f32; 50]>,
    fgga: Option<&[f32; 30]>,
    fgts: Option<&[f32; 50]>,
) -> f32 {
    let mut max_disp = 0.0f32;
    let tint = fgts_skin_tint(fgts);
    let has_tint = (tint[0] - 1.0).abs() > 1e-3
        || (tint[1] - 1.0).abs() > 1e-3
        || (tint[2] - 1.0).abs() > 1e-3;

    for mesh in meshes.iter_mut() {
        if let Some(egm_file) = egm {
            if fggs.is_some() || fgga.is_some() {
                if mesh.is_skinned {
                    if let Some(binding) = mesh.skin_binding.as_mut() {
                        if binding.src_positions.len() <= egm_file.num_vertices
                            && binding.src_positions.len() == mesh.positions.len()
                        {
                            let d = egm_file.apply_to_positions(
                                &mut binding.src_positions,
                                fggs,
                                fgga,
                                2.5,
                            );
                            if d > max_disp {
                                max_disp = d;
                            }
                            if d > 1e-5 {
                                binding.src_normals = recompute_smooth_normals(
                                    &binding.src_positions,
                                    &mesh.indices,
                                );
                                // Re-evaluate bind-pose skinned vertices & normals cleanly
                                let palette: Vec<Transform> = binding
                                    .bones
                                    .iter()
                                    .map(|(bname, inv_bind)| {
                                        let bw = skeleton
                                            .bones
                                            .get(bname)
                                            .copied()
                                            .unwrap_or(Transform::IDENTITY);
                                        bw.combine(inv_bind)
                                    })
                                    .collect();
                                for i in 0..mesh.positions.len() {
                                    let (bi4, bw) = binding.weights[i];
                                    let w_total = (bw[0] as u32)
                                        + (bw[1] as u32)
                                        + (bw[2] as u32)
                                        + (bw[3] as u32);
                                    if w_total == 0 {
                                        continue;
                                    }
                                    let sp = binding.src_positions[i];
                                    let sn = binding.src_normals[i];
                                    let inv_w = 1.0 / (w_total as f32);
                                    let mut ap = Vec3::ZERO;
                                    let mut an = Vec3::ZERO;
                                    for slot in 0..4 {
                                        let wu = bw[slot];
                                        if wu == 0 {
                                            continue;
                                        }
                                        let pi = bi4[slot] as usize;
                                        if pi >= palette.len() {
                                            continue;
                                        }
                                        let wf = (wu as f32) * inv_w;
                                        ap = ap.add(palette[pi].transform_point(sp).scale(wf));
                                        an = an.add(palette[pi].transform_normal(sn).scale(wf));
                                    }
                                    mesh.positions[i] = ap;
                                    mesh.normals[i] = an.normalize_or_z();
                                }
                            }
                        }
                    }
                } else if mesh.positions.len() <= egm_file.num_vertices {
                    let d = egm_file.apply_to_positions(&mut mesh.positions, fggs, fgga, 2.5);
                    if d > max_disp {
                        max_disp = d;
                    }
                    if d > 1e-5 {
                        mesh.normals = recompute_smooth_normals(&mesh.positions, &mesh.indices);
                        if let Some(binding) = mesh.skin_binding.as_mut() {
                            if binding.src_positions.len() == mesh.positions.len() {
                                binding.src_positions.clone_from(&mesh.positions);
                                binding.src_normals.clone_from(&mesh.normals);
                            }
                        }
                    }
                }
            }
        }

        if has_tint {
            for c in &mut mesh.colors {
                c[0] = ((c[0] as f32) * tint[0]).round().clamp(0.0, 255.0) as u8;
                c[1] = ((c[1] as f32) * tint[1]).round().clamp(0.0, 255.0) as u8;
                c[2] = ((c[2] as f32) * tint[2]).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    max_disp
}
