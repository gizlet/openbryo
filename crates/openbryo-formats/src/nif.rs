//! Pure-Rust NIF v20.2.0.7 (user_version=11, user_version_2=34) scene-graph and geometry parser.

pub mod motion;

use std::collections::HashMap;

use crate::kf::{BoneSample, KfClip};
use crate::math::{Aabb, Mat3, Quat, Transform, Vec2, Vec3};
use crate::{normalize_vfs_path, FormatError, Result};

/// Conversion factor from Fallout: New Vegas Havok physics units to NIF / Gamebryo world units.
/// Verified against live NIFs (`ball01.nif`, `nv_deathclawsign.nif`, `nvnelliscrate.nif`, `anvil01.nif`).
/// Distinct from display `UNITS_PER_METER = 70.0`.
pub const HAVOK_TO_NIF: f32 = 6.999125;

const NODE_FLAG_HIDDEN: u16 = 0x0001;
const ALPHA_FLAG_BLEND: u16 = 0x0001;
const ALPHA_FLAG_TEST: u16 = 0x0200;
/// `BSShaderPPLightingProperty` shader_flags bits (FO3/FNV NIF 20.2.0.7 uver=11 uver2=34).
pub const SF_SPECULAR: u32 = 1 << 0;
pub const SF_SKINNED: u32 = 1 << 1;
pub const SF_ENVIRONMENT_MAPPING: u32 = 1 << 7;
pub const SF_FACEGEN: u32 = 1 << 10;
pub const SF_WINDOW_ENVIRONMENT_MAPPING: u32 = 1 << 21;
pub const SF_VERTEX_COLORS: u32 = 1 << 25;
pub const SF2_DOUBLE_SIDED: u32 = 1 << 4;
pub const SF2_VERTEX_COLORS: u32 = 1 << 5;
pub const SF2_GLOW_MAP: u32 = 1 << 6;
const SHADER_TYPE_SKIN: u32 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NifAlphaMode {
    Opaque,
    AlphaTest(u8),
    AlphaBlend,
    Additive,
}

/// Compact per-vertex dismemberment limb-part bitmask (`NifSkinBinding::body_part_mask`).
/// Bits `0..=5` mirror `esm::LIMB_MASK_*`; bits `6..=7` distinguish embedded stump/torso gore caps.
pub const NIF_PART_HEAD: u8 = 0x01;
pub const NIF_PART_TORSO: u8 = 0x02;
pub const NIF_PART_LEFT_ARM: u8 = 0x04;
pub const NIF_PART_RIGHT_ARM: u8 = 0x08;
pub const NIF_PART_LEFT_LEG: u8 = 0x10;
pub const NIF_PART_RIGHT_LEG: u8 = 0x20;
/// `BSDismemberBodyPartType` `101..=113` (`BP_SECTIONCAP_*`): severed-limb stump cap on the body.
pub const NIF_PART_SECTION_CAP: u8 = 0x40;
/// `BSDismemberBodyPartType` `201..=213` (`BP_TORSOCAP_*`): detached-limb gore cap.
pub const NIF_PART_TORSO_CAP: u8 = 0x80;

/// Map a Bethesda Fallout 3 / New Vegas `BSDismemberSkinInstance` `BSDismemberBodyPartType`
/// value (`0..=13`, `101..=113` section caps, `201..=213` torso caps, `1000..=12000` torso sections)
/// to our compact `NIF_PART_*` bitmask.
#[inline]
pub const fn dismember_body_part_to_mask(body_part: u16) -> u8 {
    const fn base_limb(p: u16) -> u8 {
        match p {
            0 => NIF_PART_TORSO,
            1 | 2 | 13 => NIF_PART_HEAD,
            3 | 4 => NIF_PART_LEFT_ARM,
            5 | 6 => NIF_PART_RIGHT_ARM,
            7 | 8 | 9 => NIF_PART_LEFT_LEG,
            10 | 11 | 12 => NIF_PART_RIGHT_LEG,
            _ => 0,
        }
    }
    if body_part <= 13 {
        base_limb(body_part)
    } else if body_part >= 100 && body_part <= 113 {
        let bit = base_limb(body_part - 100);
        if bit != 0 {
            bit | NIF_PART_SECTION_CAP
        } else {
            0
        }
    } else if body_part >= 200 && body_part <= 213 {
        let bit = base_limb(body_part - 200);
        if bit != 0 {
            bit | NIF_PART_TORSO_CAP
        } else {
            0
        }
    } else if body_part >= 1000 && body_part % 1000 == 0 {
        base_limb(body_part / 1000)
    } else {
        0
    }
}

/// Fallback mapping from a lowercase Fallout skeleton bone name (e.g. `bip01 head`, `bip01 l forearm`)
/// to our compact `NIF_PART_*` limb mask when `BSDismemberSkinInstance` partitions are absent.
pub fn bone_name_to_limb_mask(bone_lower: &str) -> u8 {
    let b = bone_lower;
    if b.contains("head")
        || b.contains("neck")
        || b.contains("jaw")
        || b.contains("eye")
        || b.contains("lip")
        || b.contains("cheek")
        || b.contains("brow")
        || b.contains("tongue")
        || b.contains("brain")
    {
        return NIF_PART_HEAD;
    }
    let is_left = b.contains(" l ") || b.contains("_l_") || b.starts_with("l ") || b.contains("left");
    let is_right = b.contains(" r ") || b.contains("_r_") || b.starts_with("r ") || b.contains("right");
    if b.contains("upperarm")
        || b.contains("forearm")
        || b.contains("hand")
        || b.contains("finger")
        || b.contains("clavicle")
        || b.contains("arm")
        || b.contains("wrist")
        || b.contains("pauldr")
    {
        if is_left {
            return NIF_PART_LEFT_ARM;
        }
        if is_right {
            return NIF_PART_RIGHT_ARM;
        }
    }
    if b.contains("thigh")
        || b.contains("calf")
        || b.contains("foot")
        || b.contains("toe")
        || b.contains("leg")
        || b.contains("knee")
        || b.contains("shin")
    {
        if is_left {
            return NIF_PART_LEFT_LEG;
        }
        if is_right {
            return NIF_PART_RIGHT_LEG;
        }
    }
    NIF_PART_TORSO
}

/// Lightweight per-mesh CPU skinning rig preserved for real-time `.kf` skeletal animation.
#[derive(Clone, Debug)]
pub struct NifSkinBinding {
    /// Lowercase bone name + inverse-bind transform per palette entry.
    pub bones: Vec<(String, Transform)>,
    /// Unskinned source vertex positions (or bind-pose positions for rigid bone attachments).
    pub src_positions: Vec<Vec3>,
    /// Unskinned source vertex normals.
    pub src_normals: Vec<Vec3>,
    /// Per-vertex up to 4 bone palette indices + quantized weights (summing to 255).
    pub weights: Vec<([u16; 4], [u8; 4])>,
    /// Per-vertex `NIF_PART_*` body-part bitmask parsed from `BSDismemberSkinInstance` partitions
    /// (with bone-name fallback), aligned 1:1 with `src_positions`.
    pub body_part_mask: Vec<u8>,
}

/// Flattened mesh extracted from a NIF scene graph (already in NIF root or skeleton space).
#[derive(Clone, Debug)]
pub struct NifMesh {
    pub node_name: String,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<Vec2>,
    /// Per-vertex RGBA8 colors (white if absent or unused).
    pub colors: Vec<[u8; 4]>,
    pub indices: Vec<u32>,
    pub diffuse_texture: Option<String>,
    pub normal_map: Option<String>,
    pub glow_map: Option<String>,
    pub env_map: Option<String>,
    pub env_mask: Option<String>,
    pub emissive_color: [f32; 3],
    pub specular_color: [f32; 3],
    pub glossiness: f32,
    pub envmap_scale: f32,
    pub shader_flags: u32,
    pub has_glow_map: bool,
    pub is_skin: bool,
    pub alpha_mode: NifAlphaMode,
    pub double_sided: bool,
    pub use_vertex_colors: bool,
    pub is_skinned: bool,
    pub unlit: bool,
    /// Optional CPU skinning binding populated when loaded with a `NifSkeleton`.
    pub skin_binding: Option<NifSkinBinding>,
}

/// Single triangle extracted from a Havok `bhk*` collision shape (already scaled to NIF root space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NifCollisionTri {
    pub verts: [Vec3; 3],
    pub layer: u8,
    pub material: u8,
}

/// Interactive entry/seat marker parsed from a `BSFurnitureMarker` extra-data block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NifFurnitureMarker {
    pub offset: Vec3,
    /// Facing orientation in radians (stored as signed milliradians in NIF `BSFurnitureMarker`).
    pub orientation_rad: f32,
    pub pos_ref_1: u8,
    pub pos_ref_2: u8,
}

/// Return `true` if a Fallout: New Vegas `Fallout3Layer` (`uv2=34`) code blocks solid world
/// movement (architecture, animated statics/doors, railings, trees, props, cave terrain, ground,
/// invisible walls, collision boxes) while excluding clutter, weapons, projectiles, biped ragdolls,
/// triggers, water, non-collidable helpers, debris, and LOS/pick query layers.
#[inline]
pub fn is_solid_world_layer(layer: u8) -> bool {
    matches!(
        layer,
        0      // OL_UNIDENTIFIED (some static fences/signs/reflectors left at default 0)
        | 1    // OL_STATIC
        | 2    // OL_ANIM_STATIC (doors, animated structures)
        | 3    // OL_TRANSPARENT (railings, cages, transparent walls)
        | 9    // OL_TREES
        | 10   // OL_PROPS (large crates/rubblepiles; pickable MISC/ALCH/WEAP never enter collider)
        | 13   // OL_TERRAIN (cave rocks, cliff statics)
        | 17   // OL_GROUND
        | 26   // OL_TRANSPARENT_SMALL (wall screens, holding tanks)
        | 27   // OL_INVISIBLE_WALL
        | 28   // OL_TRANSPARENT_SMALL_ANIM
        | 32   // OL_COLLISIONBOX
    )
}

/// Map a Fallout: New Vegas `HavokMaterial` byte into `esm::IMPACT_MAT_*` (`0..=11`).
#[inline]
pub fn havok_material_to_impact(mat: u8) -> usize {
    crate::esm::havok_material_to_impact_index(mat)
}

/// Volume shape of a Gamebryo `NiPSys*Emitter` modifier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParticleEmitterShape {
    Box { width: f32, height: f32, depth: f32 },
    Cylinder { radius: f32, height: f32 },
    Sphere { radius: f32 },
}

/// Compact runtime particle emitter parsed from NIF `NiParticleSystem` + `NiPSys*` modifiers.
#[derive(Clone, Debug, PartialEq)]
pub struct NifParticleEmitter {
    pub name: String,
    /// Emitter origin offset in NIF root space.
    pub offset: Vec3,
    pub shape: ParticleEmitterShape,
    /// Emission rate in particles per second.
    pub birth_rate: f32,
    pub speed: f32,
    pub speed_variation: f32,
    pub declination: f32,
    pub declination_variation: f32,
    pub planar_angle: f32,
    pub planar_angle_variation: f32,
    pub initial_radius: f32,
    pub radius_variation: f32,
    pub life_span: f32,
    pub life_span_variation: f32,
    pub grow_time: f32,
    pub fade_time: f32,
    /// Buoyancy/gravity acceleration vector in world units/s^2 (`NiPSysGravityModifier`).
    pub gravity: Vec3,
    pub color_start: [f32; 4],
    pub color_mid: [f32; 4],
    pub color_end: [f32; 4],
    pub color_mid_t: f32,
    pub max_particles: u16,
    pub texture_path: Option<String>,
    pub additive: bool,
}

/// Attached `BSValueNode` addon-node reference inside a NIF (resolves against `EsmIndex::addon_nodes`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NifAddonNode {
    pub node_index: i32,
    /// Node offset in NIF root space.
    pub offset: Vec3,
}

#[derive(Clone, Debug)]
pub struct NifFile {
    /// Loaded on demand for rigid, script-controlled placements.
    pub motion: Option<motion::ModelMotion>,
    pub meshes: Vec<NifMesh>,
    pub prn_bone: Option<String>,
    /// Optional weapon iron-sight alignment anchor (`##SightingNode`) in NIF root local space.
    pub sighting_node: Option<Vec3>,
    /// Optional weapon muzzle/projectile spawn node (`ProjectileNode`) in NIF root local space.
    pub projectile_node: Option<Vec3>,
    /// Optional weapon brass ejection port node (`ShellCasingNode`) in NIF root local space.
    pub shell_casing_node: Option<Vec3>,
    /// True when the NIF contains at least one active Havok `bhk*` collision rigid body.
    /// When `true` and no solid-world-layer triangles exist, callers must NOT fall back to visual mesh.
    pub has_bhk: bool,
    /// Parsed Havok collision triangles in NIF root space (all layers retained; filter with
    /// [`is_solid_world_layer`] when inserting into the solid world collider).
    pub collisions: Vec<NifCollisionTri>,
    /// Parsed `BSFurnitureMarker` seat/interaction positions in NIF root space.
    pub furniture_markers: Vec<NifFurnitureMarker>,
    /// Parsed `NiParticleSystem` emitters in NIF root space.
    pub particle_emitters: Vec<NifParticleEmitter>,
    /// Parsed `BSValueNode` addon-node indices & offsets in NIF root space.
    pub addon_nodes: Vec<NifAddonNode>,
}

/// One independently animated leaf/panel of a `DOOR` NIF.
#[derive(Clone, Debug)]
pub struct NifDoorAnimPart {
    pub node_name: String,
    /// Transform from NIF root space into this animated node's parent space.
    pub parent_xform: Transform,
    /// Local transform of this animated node at `progress = 0.0` (closed).
    pub closed_local: Transform,
    /// Local transform of this animated node at `progress = 1.0` (open).
    pub open_local: Transform,
    /// Duration of the `'Open'` animation sequence in seconds.
    pub duration: f32,
    /// Visual meshes under this animated node, stored in its local pivot space.
    pub meshes: Vec<NifMesh>,
}

/// Split representation of a `DOOR` NIF: stationary frame meshes + animated moving door leaves.
#[derive(Clone, Debug)]
pub struct NifDoorModel {
    pub static_meshes: Vec<NifMesh>,
    pub animated_parts: Vec<NifDoorAnimPart>,
}

#[derive(Clone, Copy, Debug)]
pub struct NifLoadOptions<'a> {
    pub attach_to_prn: bool,
    pub fallback_bone: Option<&'a str>,
    pub upright_head_frame: bool,
    pub skip_gore_caps: bool,
    pub prefer_hat_hair: bool,
    /// Optional Pip-Boy left-sleeve filter (`Some(true)` skips `PipBoyOff`; `Some(false)` skips `PipBoyOn`).
    pub pipboy_equipped: Option<bool>,
}

impl Default for NifLoadOptions<'_> {
    fn default() -> Self {
        Self {
            attach_to_prn: false,
            fallback_bone: None,
            upright_head_frame: false,
            skip_gore_caps: true,
            prefer_hat_hair: false,
            pipboy_equipped: None,
        }
    }
}

#[inline]
fn should_skip_pipboy_part(name: &str, pipboy_equipped: Option<bool>) -> bool {
    let Some(has_pipboy) = pipboy_equipped else {
        return false;
    };
    let low = name.to_ascii_lowercase();
    if has_pipboy {
        low.contains("pipboyoff")
    } else {
        low.contains("pipboyon")
    }
}

#[derive(Clone, Debug)]
pub struct SkeletonNode {
    pub name_lower: String,
    pub local_xform: Transform,
    pub children: Vec<usize>,
}

/// Hierarchical bone pose parsed from an actor `skeleton.nif`.
#[derive(Clone, Debug, PartialEq)]
pub struct RagdollBody {
    pub bone_name_lower: String,
    pub node_idx: Option<usize>,
    pub radius: f32,
    pub half_height: f32,
    pub local_offset: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RagdollConstraintKind {
    Ragdoll,
    LimitedHinge,
    Malleable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RagdollConstraint {
    pub body_a: usize,
    pub body_b: usize,
    pub kind: RagdollConstraintKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NifRagdollRig {
    pub bodies: Vec<RagdollBody>,
    pub constraints: Vec<RagdollConstraint>,
}

/// One animation clip layer sampled during blended skeleton evaluation.
#[derive(Clone, Copy, Debug)]
pub struct ClipLayer<'a> {
    pub clip: &'a KfClip,
    pub time: f32,
    pub looping: bool,
    pub weight: f32,
}

/// Additive head/neck/spine/jaw gaze & lip-sync offsets applied after clip blending.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeadGazePose {
    pub head_pitch_rad: f32,
    pub head_yaw_rad: f32,
    pub head_roll_rad: f32,
    pub spine_pitch_rad: f32,
    pub jaw_open_rad: f32,
}

/// Hierarchical bone pose parsed from an actor `skeleton.nif`.
#[derive(Clone, Debug, Default)]
pub struct NifSkeleton {
    pub nodes: Vec<SkeletonNode>,
    pub root_idx: Option<usize>,
    pub bones: HashMap<String, Transform>,
    pub ragdoll: Option<NifRagdollRig>,
}

impl NifSkeleton {
    pub fn from_nodes(nodes: Vec<SkeletonNode>, root_idx: Option<usize>) -> Self {
        let mut bones = HashMap::new();
        if let Some(r_id) = root_idx {
            if r_id < nodes.len() {
                let mut world = vec![Transform::IDENTITY; nodes.len()];
                compute_skel_world(&nodes, r_id, Transform::IDENTITY, true, &mut world);
                for (i, n) in nodes.iter().enumerate() {
                    if !n.name_lower.is_empty() {
                        bones.insert(n.name_lower.clone(), world[i]);
                    }
                }
            }
        }
        Self {
            nodes,
            root_idx,
            bones,
            ragdoll: None,
        }
    }

    pub fn bone(&self, name: &str) -> Option<Transform> {
        self.bones.get(&name.to_ascii_lowercase()).copied()
    }

    pub fn find_node_index(&self, name_lower: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.name_lower == name_lower)
    }

    pub fn parent_indices(&self) -> Vec<Option<usize>> {
        let mut parents = vec![None; self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            for &c in &n.children {
                if c < parents.len() {
                    parents[c] = Some(i);
                }
            }
        }
        parents
    }

    /// Build a boolean mask over `self.nodes` marking upper-body bones (descendants of
    /// `Bip01 Spine` / `NPC Spine`, excluding pelvis/legs/thighs/calves/feet/toes).
    pub fn compute_upper_body_mask(&self) -> Vec<bool> {
        let mut mask = vec![false; self.nodes.len()];
        fn mark(nodes: &[SkeletonNode], idx: usize, in_upper: bool, mask: &mut [bool]) {
            if idx >= nodes.len() {
                return;
            }
            let nl = nodes[idx].name_lower.as_str();
            let is_lower = nl.contains("pelvis")
                || nl.contains("thigh")
                || nl.contains("calf")
                || nl.contains("foot")
                || nl.contains("toe")
                || nl.contains("leg");
            let now_upper = if is_lower {
                false
            } else {
                in_upper
                    || nl == "bip01 spine"
                    || nl == "npc spine"
                    || nl.contains("spine")
                    || nl.contains("clavicle")
                    || nl.contains("upperarm")
                    || nl.contains("forearm")
                    || nl.contains("hand")
                    || nl.contains("finger")
                    || nl.contains("neck")
                    || nl.contains("head")
                    || nl == "weapon"
            };
            mask[idx] = now_upper;
            for &c in &nodes[idx].children {
                mark(nodes, c, now_upper, mask);
            }
        }
        if let Some(root) = self.root_idx {
            mark(&self.nodes, root, false, &mut mask);
        }
        mask
    }

    /// Evaluate hierarchical world-space bone transforms driven by a `.kf` clip at `time` (seconds).
    /// Returns `(world_bones_by_lowercase_name, animated_bone_count)`.
    /// Strips horizontal XY root-motion translation on `clip.accum_root` so locomotion clips
    /// stay anchored to the actor's physics world position.
    pub fn evaluate_with_kf(&self, clip: &KfClip, time: f32) -> (HashMap<String, Transform>, usize) {
        self.evaluate_with_kf_mode(clip, time, true)
    }

    /// Evaluate hierarchical world-space bone transforms driven by a `.kf` clip at `time` (seconds).
    /// When `looping` is `false`, time is clamped to `[0, clip.duration]` (ideal for one-shot attack,
    /// hit-flinch, and knockdown/death clips).
    pub fn evaluate_with_kf_mode(
        &self,
        clip: &KfClip,
        time: f32,
        looping: bool,
    ) -> (HashMap<String, Transform>, usize) {
        self.evaluate_with_kf_speaking(clip, time, looping, 0.0, 0.0, 0.0)
    }

    /// Evaluate `.kf` pose with optional subtle expressive speaking motion layered onto
    /// `Bip01 Head`, `Bip01 Neck`, and `Bip01 Spine2` (zero extra draw calls / allocations).
    pub fn evaluate_with_kf_speaking(
        &self,
        clip: &KfClip,
        time: f32,
        looping: bool,
        head_pitch_rad: f32,
        head_yaw_rad: f32,
        spine_pitch_rad: f32,
    ) -> (HashMap<String, Transform>, usize) {
        self.evaluate_with_kf_lip(
            clip,
            time,
            looping,
            head_pitch_rad,
            head_yaw_rad,
            0.0,
            spine_pitch_rad,
            0.0,
        )
    }

    /// Evaluate `.kf` pose with full lip-sync facial/head offsets (`head_pitch`, `head_yaw`,
    /// `head_roll`, `spine_pitch`, and optional `jaw_open_rad` on `Bip01 Jaw` / `NPC Jaw` bones).
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_with_kf_lip(
        &self,
        clip: &KfClip,
        time: f32,
        looping: bool,
        head_pitch_rad: f32,
        head_yaw_rad: f32,
        head_roll_rad: f32,
        spine_pitch_rad: f32,
        jaw_open_rad: f32,
    ) -> (HashMap<String, Transform>, usize) {
        let Some(root) = self.root_idx else {
            return (self.bones.clone(), 0);
        };
        if root >= self.nodes.len() {
            return (self.bones.clone(), 0);
        }
        let norm_t = if looping {
            clip.normalize_time(time)
        } else {
            let dur = clip.duration.max(0.0);
            let freq = if clip.frequency > 0.01 {
                clip.frequency
            } else {
                1.0
            };
            (time.max(0.0) * freq).clamp(0.0, dur)
        };
        let accum_lower = clip.accum_root.as_deref();
        let nonaccum_name = accum_lower.map(|a| format!("{a} nonaccum"));
        let nonaccum_has_trans = nonaccum_name
            .as_deref()
            .and_then(|n| clip.sample_bone_lower(n, norm_t))
            .and_then(|s| s.translation)
            .is_some();

        let apply_speak = head_pitch_rad.abs() > 1e-4
            || head_yaw_rad.abs() > 1e-4
            || head_roll_rad.abs() > 1e-4
            || spine_pitch_rad.abs() > 1e-4
            || jaw_open_rad.abs() > 1e-4;

        let has_bip01_head = self.nodes.iter().any(|n| {
            matches!(
                n.name_lower.as_str(),
                "bip01 head" | "npc head" | "bip01 neck" | "npc neck"
            )
        });
        let mut local_xforms: Vec<Transform> = Vec::with_capacity(self.nodes.len());
        let mut animated_bones = 0usize;

        for node in &self.nodes {
            let mut xf = node.local_xform;
            let is_accum = Some(node.name_lower.as_str()) == accum_lower;
            if let Some(sample) = clip.sample_bone_lower(&node.name_lower, norm_t) {
                animated_bones += 1;
                if let Some(q) = sample.rotation {
                    xf.rotation = q.to_mat3();
                }
                if let Some(tr) = sample.translation {
                    if is_accum {
                        // Gamebryo accum root carries horizontal locomotion delta; strip XY so
                        // actors stay anchored to physics, and zero Z if NonAccum supplies height.
                        xf.translation = if nonaccum_has_trans {
                            Vec3::ZERO
                        } else {
                            Vec3::new(0.0, 0.0, tr.z)
                        };
                    } else {
                        xf.translation = tr;
                    }
                } else if is_accum && nonaccum_has_trans {
                    xf.translation = Vec3::ZERO;
                }
                if let Some(sc) = sample.scale {
                    xf.scale = sc;
                }
            } else if is_accum && nonaccum_has_trans {
                // When the clip drives `Bip01 NonAccum` with absolute pelvis height (e.g. mtidle.kf)
                // without keying `Bip01`, zero `Bip01`'s bind translation so height isn't doubled!
                xf.translation = Vec3::ZERO;
            }

            if apply_speak {
                // In FNV's `_male/skeleton.nif`, `Bip01 Head`/`Neck`/`Spine2` bind axes satisfy:
                //   bone +X ~= world +Z (UP), bone +Y ~= world +Y (FWD), bone +Z ~= world -X (LEFT).
                // Our convention is `head_yaw_rad > 0` => turn RIGHT (CW from above, matching `yaw_rad`),
                // and `head_pitch_rad > 0` => look UP. Right-handed rotation around bone +X turns CCW
                // (LEFT) and around bone +Z turns DOWN, so both negate cleanly here.
                if node.name_lower == "bip01 head" || node.name_lower == "npc head" {
                    let nod = Mat3::from_axis_angle(Vec3::Z, -head_pitch_rad * 0.70);
                    let turn = Mat3::from_axis_angle(Vec3::X, -head_yaw_rad * 0.60);
                    let tilt = Mat3::from_axis_angle(Vec3::Y, head_roll_rad);
                    xf.rotation = xf.rotation.mul_mat3(&nod).mul_mat3(&turn).mul_mat3(&tilt);
                } else if node.name_lower == "bip01 neck" || node.name_lower == "npc neck" {
                    let nod = Mat3::from_axis_angle(Vec3::Z, -head_pitch_rad * 0.30);
                    let turn = Mat3::from_axis_angle(Vec3::X, -head_yaw_rad * 0.30);
                    let tilt = Mat3::from_axis_angle(Vec3::Y, head_roll_rad * 0.30);
                    xf.rotation = xf.rotation.mul_mat3(&nod).mul_mat3(&turn).mul_mat3(&tilt);
                } else if node.name_lower == "bip01 spine2" {
                    let lean = Mat3::from_axis_angle(Vec3::Z, spine_pitch_rad * 0.55);
                    let turn = Mat3::from_axis_angle(Vec3::X, -head_yaw_rad * 0.10);
                    xf.rotation = xf.rotation.mul_mat3(&lean).mul_mat3(&turn);
                } else if node.name_lower == "bip01 spine1" {
                    let lean = Mat3::from_axis_angle(Vec3::Z, spine_pitch_rad * 0.55);
                    xf.rotation = xf.rotation.mul_mat3(&lean);
                } else if jaw_open_rad.abs() > 1e-4
                    && (node.name_lower == "bip01 jaw"
                        || node.name_lower == "npc jaw"
                        || node.name_lower.contains("jaw"))
                {
                    let jaw = Mat3::from_axis_angle(Vec3::Z, jaw_open_rad);
                    xf.rotation = xf.rotation.mul_mat3(&jaw);
                } else if !has_bip01_head
                    && is_creature_head_bone(&node.name_lower)
                    && (head_yaw_rad.abs() > 1e-4 || head_pitch_rad.abs() > 1e-4)
                {
                    let (up_axis, left_axis) = self
                        .bones
                        .get(&node.name_lower)
                        .map(|bw| {
                            let inv = bw.rotation.transpose();
                            (
                                inv.mul_vec3(Vec3::Z).normalize_or_z(),
                                inv.mul_vec3(Vec3::new(-1.0, 0.0, 0.0)).normalize_or_z(),
                            )
                        })
                        .unwrap_or((Vec3::Z, Vec3::X));
                    let turn = Mat3::from_axis_angle(up_axis, -head_yaw_rad * 0.65);
                    let nod = Mat3::from_axis_angle(left_axis, -head_pitch_rad * 0.55);
                    xf.rotation = xf.rotation.mul_mat3(&turn).mul_mat3(&nod);
                }
            }
            local_xforms.push(xf);
        }

        let mut world = vec![Transform::IDENTITY; self.nodes.len()];
        compute_skel_world_custom(&self.nodes, &local_xforms, root, Transform::IDENTITY, true, &mut world);

        let mut out = HashMap::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            if !n.name_lower.is_empty() {
                out.insert(n.name_lower.clone(), world[i]);
            }
        }
        (out, animated_bones)
    }

    /// Evaluate two-layer blended `.kf` pose (`prev_base` cross-faded into `base`, then `upper`
    /// overlaid on `upper_mask` or tracks with strictly higher priority, followed by gaze/lip-sync)
    /// directly into a flat node-indexed `out_world` slice (zero per-frame `HashMap` allocations).
    /// Returns the number of bones driven by animation tracks.
    pub fn evaluate_blended_into(
        &self,
        base: Option<ClipLayer<'_>>,
        prev_base: Option<ClipLayer<'_>>,
        upper: Option<ClipLayer<'_>>,
        upper_mask: Option<&[bool]>,
        gaze: HeadGazePose,
        out_world: &mut Vec<Transform>,
    ) -> usize {
        let n = self.nodes.len();
        out_world.resize(n, Transform::IDENTITY);
        let Some(root) = self.root_idx else {
            return 0;
        };
        if root >= n {
            return 0;
        }
        fn prep_layer<'a>(layer: ClipLayer<'a>) -> (f32, Option<&'a str>, bool) {
            let norm_t = if layer.looping {
                layer.clip.normalize_time(layer.time)
            } else {
                let dur = layer.clip.duration.max(0.0);
                let freq = if layer.clip.frequency > 0.01 {
                    layer.clip.frequency
                } else {
                    1.0
                };
                (layer.time.max(0.0) * freq).clamp(0.0, dur)
            };
            let accum_lower = layer.clip.accum_root.as_deref();
            let nonaccum_has_trans = accum_lower
                .and_then(|a| {
                    let nm = format!("{a} nonaccum");
                    layer.clip.sample_bone_lower(&nm, norm_t)
                })
                .and_then(|s| s.translation)
                .is_some();
            (norm_t, accum_lower, nonaccum_has_trans)
        }
        let b_meta = base.map(prep_layer);
        let p_meta = prev_base.map(prep_layer);
        let u_meta = upper.map(prep_layer);

        let sample_node = |node: &SkeletonNode,
                           clip: &KfClip,
                           norm_t: f32,
                           accum_lower: Option<&str>,
                           nonaccum_has_trans: bool|
         -> (Transform, bool, u8) {
            let mut xf = node.local_xform;
            let is_accum = Some(node.name_lower.as_str()) == accum_lower;
            if let Some(tr) = clip.tracks.get(&node.name_lower) {
                let sample = tr.sample(norm_t);
                if let Some(q) = sample.rotation {
                    xf.rotation = q.to_mat3();
                }
                if let Some(tv) = sample.translation {
                    if is_accum {
                        xf.translation = if nonaccum_has_trans {
                            Vec3::ZERO
                        } else {
                            Vec3::new(0.0, 0.0, tv.z)
                        };
                    } else {
                        xf.translation = tv;
                    }
                } else if is_accum && nonaccum_has_trans {
                    xf.translation = Vec3::ZERO;
                }
                if let Some(sc) = sample.scale {
                    xf.scale = sc;
                }
                (xf, true, tr.priority)
            } else {
                if is_accum && nonaccum_has_trans {
                    xf.translation = Vec3::ZERO;
                }
                (xf, false, 0)
            }
        };

        let apply_speak = gaze.head_pitch_rad.abs() > 1e-4
            || gaze.head_yaw_rad.abs() > 1e-4
            || gaze.head_roll_rad.abs() > 1e-4
            || gaze.spine_pitch_rad.abs() > 1e-4
            || gaze.jaw_open_rad.abs() > 1e-4;
        let has_bip01_head = apply_speak
            && self.nodes.iter().any(|nd| {
                matches!(
                    nd.name_lower.as_str(),
                    "bip01 head" | "npc head" | "bip01 neck" | "npc neck"
                )
            });

        let mut local_xforms = Vec::with_capacity(n);
        let mut animated_bones = 0usize;

        for (i, node) in self.nodes.iter().enumerate() {
            let mut xf = node.local_xform;
            let mut base_prio = 0u8;
            let mut driven = false;

            if let (Some(bl), Some((bt, ba, bna))) = (base, b_meta) {
                let (bxf, bhit, bprio) = sample_node(node, bl.clip, bt, ba, bna);
                base_prio = bprio;
                if bhit {
                    driven = true;
                }
                if let (Some(pl), Some((pt, pa, pna))) = (prev_base, p_meta) {
                    let alpha = bl.weight.clamp(0.0, 1.0);
                    if alpha < 0.999 {
                        let (pxf, phit, pprio) = sample_node(node, pl.clip, pt, pa, pna);
                        if phit {
                            driven = true;
                            base_prio = base_prio.max(pprio);
                        }
                        xf = blend_transform(&pxf, &bxf, alpha);
                    } else {
                        xf = bxf;
                    }
                } else {
                    let w = bl.weight.clamp(0.0, 1.0);
                    xf = if w < 0.999 {
                        blend_transform(&node.local_xform, &bxf, w)
                    } else {
                        bxf
                    };
                }
            }

            if let (Some(ul), Some((ut, ua, una))) = (upper, u_meta) {
                let uw = ul.weight.clamp(0.0, 1.0);
                if uw > 1e-4 {
                    if let Some(utr) = ul.clip.tracks.get(&node.name_lower) {
                        let in_mask = upper_mask.map_or(true, |m| m.get(i).copied().unwrap_or(false));
                        if in_mask || utr.priority > base_prio {
                            let (uxf, _, _) = sample_node(node, ul.clip, ut, ua, una);
                            xf = if uw >= 0.999 {
                                uxf
                            } else {
                                blend_transform(&xf, &uxf, uw)
                            };
                            driven = true;
                        }
                    }
                }
            }

            if driven {
                animated_bones += 1;
            }

            if apply_speak {
                apply_gaze_to_node(
                    &node.name_lower,
                    &mut xf,
                    gaze,
                    has_bip01_head,
                    &self.bones,
                );
            }
            local_xforms.push(xf);
        }

        compute_skel_world_custom(
            &self.nodes,
            &local_xforms,
            root,
            Transform::IDENTITY,
            true,
            out_world,
        );
        animated_bones
    }

    /// Return a copy of this skeleton with humanoid arms lowered from the stiff
    /// T/A-pose into a relaxed standing posture (only affects `Bip01 L/R UpperArm` subtrees),
    /// updating `nodes[i].local_xform` consistently so `bones` and `nodes` always agree.
    pub fn with_relaxed_humanoid_arms(&self) -> Self {
        let mut out = self.clone();
        let Some(root) = out.root_idx else {
            return out;
        };
        let mut world = vec![Transform::IDENTITY; out.nodes.len()];
        compute_skel_world(&out.nodes, root, Transform::IDENTITY, true, &mut world);
        let parents = out.parent_indices();
        let mut modified = Vec::new();

        let l_arm = out
            .nodes
            .iter()
            .position(|n| n.name_lower == "bip01 l upperarm");
        let r_arm = out
            .nodes
            .iter()
            .position(|n| n.name_lower == "bip01 r upperarm");
        if let Some(idx) = l_arm {
            let pivot = world[idx].translation;
            let rot = Mat3::from_axis_angle(Vec3::Y, -48.0_f32.to_radians());
            pivot_subtree(&out.nodes, idx, pivot, rot, &mut world);
            modified.push(idx);
        }
        if let Some(idx) = r_arm {
            let pivot = world[idx].translation;
            let rot = Mat3::from_axis_angle(Vec3::Y, 48.0_f32.to_radians());
            pivot_subtree(&out.nodes, idx, pivot, rot, &mut world);
            modified.push(idx);
        }

        let l_fore = out
            .nodes
            .iter()
            .position(|n| n.name_lower == "bip01 l forearm");
        let r_fore = out
            .nodes
            .iter()
            .position(|n| n.name_lower == "bip01 r forearm");
        if let Some(idx) = l_fore {
            let pivot = world[idx].translation;
            let rot = Mat3::from_axis_angle(Vec3::X, 16.0_f32.to_radians());
            pivot_subtree(&out.nodes, idx, pivot, rot, &mut world);
            modified.push(idx);
        }
        if let Some(idx) = r_fore {
            let pivot = world[idx].translation;
            let rot = Mat3::from_axis_angle(Vec3::X, 16.0_f32.to_radians());
            pivot_subtree(&out.nodes, idx, pivot, rot, &mut world);
            modified.push(idx);
        }

        // Write modified world transforms back into `local_xform` and recompute world cache from `nodes`.
        for idx in modified {
            let parent_w = parents
                .get(idx)
                .copied()
                .flatten()
                .map(|p| world[p])
                .unwrap_or(Transform::IDENTITY);
            out.nodes[idx].local_xform = parent_w.inverse().combine(&world[idx]);
        }

        compute_skel_world(&out.nodes, root, Transform::IDENTITY, true, &mut world);
        out.bones.clear();
        for (i, n) in out.nodes.iter().enumerate() {
            if !n.name_lower.is_empty() {
                out.bones.insert(n.name_lower.clone(), world[i]);
            }
        }
        out
    }

    /// Evaluate an articulated skeletal collapse pose (`progress` in `0.0..=1.0`) directly into
    /// a flat node-indexed `world` slice.
    pub fn evaluate_death_collapse_into(
        &self,
        progress: f32,
        is_creature: bool,
        world: &mut Vec<Transform>,
    ) -> usize {
        world.resize(self.nodes.len(), Transform::IDENTITY);
        let Some(root) = self.root_idx else {
            return 0;
        };
        if root >= self.nodes.len() {
            return 0;
        }
        let t = progress.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t) * (1.0 - t);
        compute_skel_world(&self.nodes, root, Transform::IDENTITY, true, world);

        let mut moved = 0usize;
        if !is_creature {
            // Note: `self` is the unrelaxed bind skeleton, so drop upper arms ~58-64 deg
            // around Y (matching `with_relaxed_humanoid_arms` + slack) before laying supine.
            let knee_bend = (t * 1.45).min(1.0);
            for (bname, y_deg, x_deg) in [
                ("bip01 l thigh", -7.0f32, 10.0f32),
                ("bip01 r thigh", 8.0f32, 6.0f32),
            ] {
                if let Some(idx) = self.nodes.iter().position(|n| n.name_lower == bname) {
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::Y, y_deg.to_radians() * ease)
                        .mul_mat3(&Mat3::from_axis_angle(Vec3::X, x_deg.to_radians() * ease));
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                }
            }
            for (bname, deg) in [("bip01 l calf", -24.0f32), ("bip01 r calf", -14.0f32)] {
                if let Some(idx) = self.nodes.iter().position(|n| n.name_lower == bname) {
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::X, deg.to_radians() * knee_bend);
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                }
            }
            for (bname, angle_deg) in [
                ("bip01 spine", 6.0f32),
                ("bip01 spine1", 4.0f32),
                ("bip01 head", -14.0f32),
            ] {
                if let Some(idx) = self.nodes.iter().position(|n| n.name_lower == bname) {
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::X, angle_deg.to_radians() * ease);
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                }
            }
            for (bname, y_deg, x_deg) in [
                ("bip01 l upperarm", -58.0f32, 14.0f32),
                ("bip01 r upperarm", 64.0f32, 8.0f32),
                ("bip01 l forearm", 0.0f32, -12.0f32),
                ("bip01 r forearm", 0.0f32, 10.0f32),
            ] {
                if let Some(idx) = self.nodes.iter().position(|n| n.name_lower == bname) {
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::Y, y_deg.to_radians() * ease)
                        .mul_mat3(&Mat3::from_axis_angle(Vec3::X, x_deg.to_radians() * ease));
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                }
            }
            // Pivot near mid-body (z=60) so the collapsed corpse stays centered over its
            // spawn point (e.g. on tables/stairs) rather than cantilevering off one edge.
            let body_root = self
                .nodes
                .iter()
                .position(|n| n.name_lower == "bip01 nonaccum")
                .or_else(|| self.nodes.iter().position(|n| n.name_lower == "bip01 pelvis"))
                .unwrap_or(root);
            let pivot = Vec3::new(0.0, 0.0, 60.0);
            let fall_rot = Mat3::from_axis_angle(Vec3::X, -88.0_f32.to_radians() * ease)
                .mul_mat3(&Mat3::from_axis_angle(Vec3::Y, 6.0_f32.to_radians() * ease));
            pivot_subtree(&self.nodes, body_root, pivot, fall_rot, world);
            let drop_z = -50.0 * ease;
            for xf in world.iter_mut() {
                xf.translation.z = (xf.translation.z + drop_z).max(2.0);
            }
            moved += 1;
        } else {
            // Articulated creature collapse: buckle legs/knees, curl spine/tail/neck/head,
            // flop arms/wings/claws, and settle pelvis onto the ground instead of rigid-rolling.
            let leg_bend = (t * 1.4).min(1.0);
            for (idx, node) in self.nodes.iter().enumerate() {
                let nl = node.name_lower.as_str();
                if nl.contains("calf") || nl.contains("shin") || nl.contains("knee") || nl.contains("hock") {
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::X, -46.0_f32.to_radians() * leg_bend);
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                } else if nl.contains("thigh") || nl.contains("uleg") || nl.contains("hindleg1") || nl.contains("frontleg1") {
                    let side = if nl.contains(" l ") || nl.contains("left") || nl.contains("_l_") {
                        -1.0f32
                    } else if nl.contains(" r ") || nl.contains("right") || nl.contains("_r_") {
                        1.0f32
                    } else {
                        0.0
                    };
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::X, 28.0_f32.to_radians() * leg_bend)
                        .mul_mat3(&Mat3::from_axis_angle(Vec3::Y, side * 22.0_f32.to_radians() * ease));
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                } else if nl.contains("upperarm") || nl.contains("forearm") || nl.contains("claw") || nl.contains("wing") {
                    let side = if nl.contains(" l ") || nl.contains("left") { -1.0f32 } else { 1.0f32 };
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::Y, side * 26.0_f32.to_radians() * ease)
                        .mul_mat3(&Mat3::from_axis_angle(Vec3::X, 20.0_f32.to_radians() * ease));
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                } else if nl.contains("spine") || nl.contains("neck") {
                    let pivot = world[idx].translation;
                    let rot = Mat3::from_axis_angle(Vec3::X, 14.0_f32.to_radians() * ease)
                        .mul_mat3(&Mat3::from_axis_angle(Vec3::Z, 8.0_f32.to_radians() * ease));
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                } else if nl.contains("head") || nl.contains("tail") {
                    let pivot = world[idx].translation;
                    let ang = if nl.contains("head") { -20.0f32 } else { -12.0f32 };
                    let rot = Mat3::from_axis_angle(Vec3::X, ang.to_radians() * ease);
                    pivot_subtree(&self.nodes, idx, pivot, rot, world);
                    moved += 1;
                }
            }
            let pelvis_idx = self
                .nodes
                .iter()
                .position(|n| {
                    n.name_lower.contains("pelvis")
                        || n.name_lower.contains("nonaccum")
                        || n.name_lower == "npc com"
                        || n.name_lower == "bip01"
                })
                .unwrap_or(root);
            let pivot = Vec3::new(0.0, 0.0, 12.0);
            let roll_rot = Mat3::from_axis_angle(Vec3::Y, 64.0_f32.to_radians() * ease)
                .mul_mat3(&Mat3::from_axis_angle(Vec3::X, -18.0_f32.to_radians() * ease));
            pivot_subtree(&self.nodes, pelvis_idx, pivot, roll_rot, world);
            for xf in world.iter_mut() {
                xf.translation.z = (xf.translation.z - 10.0 * ease).max(1.5);
            }
            moved += 1;
        }
        moved
    }

    /// Evaluate an articulated skeletal collapse pose (`progress` in `0.0..=1.0`) for actors
    /// without a bespoke death `.kf` clip, buckling knees/spine/arms naturally to the ground
    /// instead of tipping rigidly like a wooden plank.
    pub fn evaluate_death_collapse(
        &self,
        progress: f32,
        is_creature: bool,
    ) -> (HashMap<String, Transform>, usize) {
        let mut world = Vec::new();
        let moved = self.evaluate_death_collapse_into(progress, is_creature, &mut world);
        if moved == 0 {
            return (self.bones.clone(), 0);
        }
        let mut out = HashMap::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            if !n.name_lower.is_empty() {
                out.insert(n.name_lower.clone(), world[i]);
            }
        }
        (out, moved)
    }
}

#[inline]
fn blend_transform(a: &Transform, b: &Transform, t: f32) -> Transform {
    let qa = Quat::from_mat3(&a.rotation);
    let qb = Quat::from_mat3(&b.rotation);
    Transform {
        translation: a.translation.lerp(b.translation, t),
        rotation: qa.slerp(qb, t).to_mat3(),
        scale: a.scale + (b.scale - a.scale) * t,
    }
}

fn apply_gaze_to_node(
    name_lower: &str,
    xf: &mut Transform,
    gaze: HeadGazePose,
    has_bip01_head: bool,
    bind_bones: &HashMap<String, Transform>,
) {
    if name_lower == "bip01 head" || name_lower == "npc head" {
        let nod = Mat3::from_axis_angle(Vec3::Z, -gaze.head_pitch_rad * 0.70);
        let turn = Mat3::from_axis_angle(Vec3::X, -gaze.head_yaw_rad * 0.60);
        let tilt = Mat3::from_axis_angle(Vec3::Y, gaze.head_roll_rad);
        xf.rotation = xf.rotation.mul_mat3(&nod).mul_mat3(&turn).mul_mat3(&tilt);
    } else if name_lower == "bip01 neck" || name_lower == "npc neck" {
        let nod = Mat3::from_axis_angle(Vec3::Z, -gaze.head_pitch_rad * 0.30);
        let turn = Mat3::from_axis_angle(Vec3::X, -gaze.head_yaw_rad * 0.30);
        let tilt = Mat3::from_axis_angle(Vec3::Y, gaze.head_roll_rad * 0.30);
        xf.rotation = xf.rotation.mul_mat3(&nod).mul_mat3(&turn).mul_mat3(&tilt);
    } else if name_lower == "bip01 spine2" {
        let lean = Mat3::from_axis_angle(Vec3::Z, gaze.spine_pitch_rad * 0.55);
        let turn = Mat3::from_axis_angle(Vec3::X, -gaze.head_yaw_rad * 0.10);
        xf.rotation = xf.rotation.mul_mat3(&lean).mul_mat3(&turn);
    } else if name_lower == "bip01 spine1" {
        let lean = Mat3::from_axis_angle(Vec3::Z, gaze.spine_pitch_rad * 0.55);
        xf.rotation = xf.rotation.mul_mat3(&lean);
    } else if gaze.jaw_open_rad.abs() > 1e-4
        && (name_lower == "bip01 jaw" || name_lower == "npc jaw" || name_lower.contains("jaw"))
    {
        let jaw = Mat3::from_axis_angle(Vec3::Z, gaze.jaw_open_rad);
        xf.rotation = xf.rotation.mul_mat3(&jaw);
    } else if !has_bip01_head
        && is_creature_head_bone(name_lower)
        && (gaze.head_yaw_rad.abs() > 1e-4 || gaze.head_pitch_rad.abs() > 1e-4)
    {
        let (up_axis, left_axis) = bind_bones
            .get(name_lower)
            .map(|bw| {
                let inv = bw.rotation.transpose();
                (
                    inv.mul_vec3(Vec3::Z).normalize_or_z(),
                    inv.mul_vec3(Vec3::new(-1.0, 0.0, 0.0)).normalize_or_z(),
                )
            })
            .unwrap_or((Vec3::Z, Vec3::X));
        let turn = Mat3::from_axis_angle(up_axis, -gaze.head_yaw_rad * 0.65);
        let nod = Mat3::from_axis_angle(left_axis, -gaze.head_pitch_rad * 0.55);
        xf.rotation = xf.rotation.mul_mat3(&turn).mul_mat3(&nod);
    }
}

fn compute_skel_world(
    nodes: &[SkeletonNode],
    idx: usize,
    parent: Transform,
    is_root: bool,
    out: &mut [Transform],
) {
    let w = if is_root {
        parent
    } else {
        parent.combine(&nodes[idx].local_xform)
    };
    out[idx] = w;
    for &c in &nodes[idx].children {
        compute_skel_world(nodes, c, w, false, out);
    }
}

fn compute_skel_world_custom(
    nodes: &[SkeletonNode],
    locals: &[Transform],
    idx: usize,
    parent: Transform,
    is_root: bool,
    out: &mut [Transform],
) {
    let w = if is_root {
        parent
    } else {
        parent.combine(&locals[idx])
    };
    out[idx] = w;
    for &c in &nodes[idx].children {
        compute_skel_world_custom(nodes, locals, c, w, false, out);
    }
}

fn pivot_subtree(
    nodes: &[SkeletonNode],
    idx: usize,
    pivot: Vec3,
    rot: Mat3,
    world: &mut [Transform],
) {
    let cur = world[idx];
    let rel = cur.translation.sub(pivot);
    world[idx] = Transform {
        translation: pivot.add(rot.mul_vec3(rel)),
        rotation: rot.mul_mat3(&cur.rotation),
        scale: cur.scale,
    };
    for &c in &nodes[idx].children {
        pivot_subtree(nodes, c, pivot, rot, world);
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos.checked_add(n).is_none_or(|end| end > self.buf.len()) {
            return Err(FormatError::InvalidData(format!(
                "NIF unexpected EOF (need {n} bytes at {}, len {})",
                self.pos,
                self.buf.len()
            )));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        let _ = self.read_bytes(n)?;
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_i16(&mut self) -> Result<i16> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u16(&mut self) -> Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_f32(&mut self) -> Result<f32> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_short_string(&mut self) -> Result<String> {
        let len = self.read_u8()? as usize;
        let raw = self.read_bytes(len)?;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }

    fn read_sized_string(&mut self) -> Result<String> {
        let len = self.read_u32()? as usize;
        if len > self.remaining() {
            return Err(FormatError::InvalidData(format!(
                "NIF string length {len} exceeds remaining {}",
                self.remaining()
            )));
        }
        let raw = self.read_bytes(len)?;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }
}

struct AvObjectHeader {
    name: String,
    extra_data: Vec<i32>,
    flags: u16,
    transform: Transform,
    props: Vec<i32>,
    collision: i32,
}

struct ParsedNode {
    header: AvObjectHeader,
    children: Vec<i32>,
    is_switch_or_lod: bool,
}

struct ParsedGeom {
    header: AvObjectHeader,
    data_idx: i32,
    skin_idx: i32,
}

struct ParsedSkinInstance {
    data_idx: i32,
    skin_partition_idx: i32,
    bones: Vec<i32>,
    /// Trailing `(part_flags, body_part_type)` entries present on `BSDismemberSkinInstance`.
    dismember_parts: Vec<(u16, u16)>,
}

struct ParsedSkinBone {
    inv_bind: Transform,
    weights: Vec<(u16, f32)>,
}

struct ParsedSkinData {
    bones: Vec<ParsedSkinBone>,
}

struct ParsedGeomData {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    colors: Vec<[u8; 4]>,
    has_vcolors: bool,
    indices: Vec<u32>,
}

#[derive(Default)]
struct ParsedShaderProp {
    diffuse: Option<String>,
    normal_map: Option<String>,
    glow_map: Option<String>,
    env_map: Option<String>,
    env_mask: Option<String>,
    envmap_scale: f32,
    shader_flags: u32,
    has_glow_map: bool,
    is_skin: bool,
    double_sided: bool,
    use_vertex_colors: bool,
    is_water_or_emissive_skip: bool,
}

#[derive(Clone, Copy)]
struct ParsedMaterialProp {
    specular_color: [f32; 3],
    emissive_color: [f32; 3],
    glossiness: f32,
    alpha: f32,
}

impl Default for ParsedMaterialProp {
    fn default() -> Self {
        Self {
            specular_color: [0.0; 3],
            emissive_color: [0.0; 3],
            glossiness: 16.0,
            alpha: 1.0,
        }
    }
}

pub fn parse_nif(data: &[u8]) -> Result<NifFile> {
    parse_nif_with_skeleton(data, None, NifLoadOptions::default())
}

pub fn parse_nif_skeleton(data: &[u8]) -> Result<NifSkeleton> {
    let parsed = parse_nif_header(data)?;
    let ctx = parsed.ctx();

    let mut nodes = Vec::new();
    let mut visited = vec![false; ctx.block_slices.len()];
    let mut block_to_skel_node = HashMap::new();
    let mut root_idx = None;

    for &root in &parsed.roots {
        if root >= 0 && (root as usize) < ctx.block_slices.len() {
            if let Some(r_id) = build_skeleton_tree(
                &ctx,
                root as usize,
                &mut visited,
                &mut nodes,
                &mut block_to_skel_node,
            ) {
                root_idx = Some(r_id);
                break;
            }
        }
    }

    let mut bones = HashMap::new();
    if let Some(r_id) = root_idx {
        let mut world = vec![Transform::IDENTITY; nodes.len()];
        compute_skel_world(&nodes, r_id, Transform::IDENTITY, true, &mut world);
        for (i, n) in nodes.iter().enumerate() {
            if !n.name_lower.is_empty() {
                bones.insert(n.name_lower.clone(), world[i]);
            }
        }
    }

    let ragdoll = parse_ragdoll_rig_from_ctx(&ctx, &nodes, &block_to_skel_node);

    Ok(NifSkeleton {
        nodes,
        root_idx,
        bones,
        ragdoll,
    })
}

/// Parse only the `NifRagdollRig` (`bhkBlendCollisionObject` / `bhkCollisionObject` bodies +
/// `bhkRagdollConstraint` / `bhkLimitedHingeConstraint` / `bhkMalleableConstraint` links)
/// from a skeleton NIF.
pub fn parse_nif_ragdoll(data: &[u8]) -> Result<Option<NifRagdollRig>> {
    Ok(parse_nif_skeleton(data)?.ragdoll)
}

fn parse_ragdoll_rig_from_ctx(
    ctx: &NifContext<'_>,
    nodes: &[SkeletonNode],
    block_to_skel_node: &HashMap<usize, usize>,
) -> Option<NifRagdollRig> {
    let mut bodies = Vec::new();
    let mut body_block_to_idx: HashMap<usize, usize> = HashMap::new();
    let mut constraints = Vec::new();

    for i in 0..ctx.block_slices.len() {
        let bt = ctx.block_type(i);
        if matches!(
            bt,
            "bhkBlendCollisionObject"
                | "bhkCollisionObject"
                | "bhkPCollisionObject"
                | "bhkSPCollisionObject"
        ) {
            let mut r = Reader::new(ctx.block_slices[i]);
            let (Ok(target), Ok(_flags), Ok(body_ref)) = (r.read_i32(), r.read_u16(), r.read_i32())
            else {
                continue;
            };
            if target < 0 || body_ref < 0 {
                continue;
            }
            let tidx = target as usize;
            let bidx = body_ref as usize;
            if bidx >= ctx.block_slices.len() {
                continue;
            }
            let btype = ctx.block_type(bidx);
            if btype != "bhkRigidBody" && btype != "bhkRigidBodyT" {
                continue;
            }
            let node_idx = block_to_skel_node.get(&tidx).copied();
            let bone_name_lower = node_idx
                .and_then(|ni| nodes.get(ni))
                .map(|n| n.name_lower.clone())
                .unwrap_or_default();
            if bone_name_lower.is_empty() {
                continue;
            }
            let buf = ctx.block_slices[bidx];
            let (mut radius, mut half_height, mut local_offset) = (4.0f32, 4.0f32, Vec3::ZERO);
            if buf.len() >= 4 {
                let sref = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                if sref >= 0 && (sref as usize) < ctx.block_slices.len() {
                    let st = ctx.block_type(sref as usize);
                    let sb = ctx.block_slices[sref as usize];
                    match st {
                        "bhkCapsuleShape" if sb.len() >= 44 => {
                            let rad = f32::from_le_bytes([sb[4], sb[5], sb[6], sb[7]]);
                            let p1 = Vec3::new(
                                f32::from_le_bytes([sb[16], sb[17], sb[18], sb[19]]),
                                f32::from_le_bytes([sb[20], sb[21], sb[22], sb[23]]),
                                f32::from_le_bytes([sb[24], sb[25], sb[26], sb[27]]),
                            );
                            let p2 = Vec3::new(
                                f32::from_le_bytes([sb[32], sb[33], sb[34], sb[35]]),
                                f32::from_le_bytes([sb[36], sb[37], sb[38], sb[39]]),
                                f32::from_le_bytes([sb[40], sb[41], sb[42], sb[43]]),
                            );
                            if rad.is_finite() && rad > 1e-4 {
                                radius = rad * HAVOK_TO_NIF;
                            }
                            let diff = p2.sub(p1).length();
                            if diff.is_finite() {
                                half_height = diff * 0.5 * HAVOK_TO_NIF;
                                local_offset = p1.add(p2).scale(0.5 * HAVOK_TO_NIF);
                            }
                        }
                        "bhkSphereShape" if sb.len() >= 8 => {
                            let rad = f32::from_le_bytes([sb[4], sb[5], sb[6], sb[7]]);
                            if rad.is_finite() && rad > 1e-4 {
                                radius = rad * HAVOK_TO_NIF;
                                half_height = 0.0;
                            }
                        }
                        "bhkBoxShape" if sb.len() >= 28 => {
                            let hx = f32::from_le_bytes([sb[16], sb[17], sb[18], sb[19]]).abs();
                            let hy = f32::from_le_bytes([sb[20], sb[21], sb[22], sb[23]]).abs();
                            let hz = f32::from_le_bytes([sb[24], sb[25], sb[26], sb[27]]).abs();
                            let m = hx.max(hy).max(hz);
                            if m.is_finite() && m > 1e-4 {
                                radius = hx.min(hy).min(hz).max(0.1) * HAVOK_TO_NIF;
                                half_height = m * HAVOK_TO_NIF;
                            }
                        }
                        _ => {}
                    }
                }
            }
            let out_idx = bodies.len();
            body_block_to_idx.insert(bidx, out_idx);
            bodies.push(RagdollBody {
                bone_name_lower,
                node_idx,
                radius: radius.clamp(1.0, 60.0),
                half_height: half_height.clamp(0.0, 120.0),
                local_offset,
            });
        }
    }

    if bodies.is_empty() {
        return None;
    }

    for i in 0..ctx.block_slices.len() {
        let kind = match ctx.block_type(i) {
            "bhkRagdollConstraint" => RagdollConstraintKind::Ragdoll,
            "bhkLimitedHingeConstraint" => RagdollConstraintKind::LimitedHinge,
            "bhkMalleableConstraint" => RagdollConstraintKind::Malleable,
            _ => continue,
        };
        let buf = ctx.block_slices[i];
        if buf.len() < 12 {
            continue;
        }
        let num_ent = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if num_ent < 2 || buf.len() < 4 + num_ent * 4 {
            continue;
        }
        let ea = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let eb = i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        if ea >= 0 && eb >= 0 {
            if let (Some(&ba), Some(&bb)) = (
                body_block_to_idx.get(&(ea as usize)),
                body_block_to_idx.get(&(eb as usize)),
            ) {
                constraints.push(RagdollConstraint {
                    body_a: ba,
                    body_b: bb,
                    kind,
                });
            }
        }
    }

    Some(NifRagdollRig {
        bodies,
        constraints,
    })
}

fn build_skeleton_tree(
    ctx: &NifContext<'_>,
    idx: usize,
    visited: &mut [bool],
    out: &mut Vec<SkeletonNode>,
    block_to_skel_node: &mut HashMap<usize, usize>,
) -> Option<usize> {
    if idx >= ctx.block_slices.len() || visited[idx] {
        return None;
    }
    if !is_node_block_type(ctx.block_type(idx)) {
        return None;
    }
    visited[idx] = true;
    let Ok(node) = ctx.parse_node(idx, false) else {
        return None;
    };
    let my_id = out.len();
    block_to_skel_node.insert(idx, my_id);
    out.push(SkeletonNode {
        name_lower: node.header.name.to_ascii_lowercase(),
        local_xform: node.header.transform,
        children: Vec::new(),
    });
    let mut child_ids = Vec::new();
    for c in node.children {
        if c >= 0 {
            if let Some(cid) =
                build_skeleton_tree(ctx, c as usize, visited, out, block_to_skel_node)
            {
                child_ids.push(cid);
            }
        }
    }
    out[my_id].children = child_ids;
    Some(my_id)
}

pub fn parse_nif_with_skeleton(
    data: &[u8],
    skeleton: Option<&NifSkeleton>,
    options: NifLoadOptions<'_>,
) -> Result<NifFile> {
    let parsed = parse_nif_header(data)?;
    let ctx = parsed.ctx();
    let num_blocks = ctx.block_slices.len();

    // Pre-collect node names & world transforms inside this NIF for skinning bone resolution
    // and root Prn bone detection.
    let mut nif_node_info: HashMap<usize, (String, Transform)> = HashMap::new();
    let mut prn_bone: Option<String> = None;
    let mut root_local_xform = Transform::IDENTITY;
    let mut node_visited = vec![false; num_blocks];
    for &root in &parsed.roots {
        if root >= 0 && (root as usize) < num_blocks {
            if prn_bone.is_none() {
                prn_bone = ctx.extract_root_prn(root as usize);
                if let Ok(n) = ctx.parse_node(root as usize, false) {
                    root_local_xform = n.header.transform;
                }
            }
            ctx.collect_node_transforms(
                root as usize,
                Transform::IDENTITY,
                true,
                &mut node_visited,
                &mut nif_node_info,
            );
        }
    }

    // Determine optional attachment transform for unskinned actor parts (Prn / headgear / hair).
    let (attach_xform, preserve_root_xform, rigid_attach_bone) = if let Some(skel) = skeleton {
        if options.upright_head_frame {
            // Humanoid hair/beard/hat attachments use upright head-local coordinates
            // (HeadAnims frame = Bip01 Head translation with identity rotation) while
            // preserving NIF root rotation (e.g. HairBun's R_root * R_child = I).
            let head_pos = skel
                .bone("headanims")
                .or_else(|| skel.bone("bip01 head"))
                .map(|t| t.translation)
                .unwrap_or(Vec3::new(0.0, 0.4, 112.82));
            let base = Transform {
                translation: head_pos,
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            };
            let rigid_bone = if skel.bone("bip01 head").is_some() {
                Some("bip01 head".to_string())
            } else {
                None
            };
            (Some(base), true, rigid_bone)
        } else if options.attach_to_prn {
            let bone_name = prn_bone.as_deref().or(options.fallback_bone);
            if let Some(bn) = bone_name {
                if let Some(bone_xf) = skel.bone(bn) {
                    (Some(bone_xf), true, Some(bn.to_ascii_lowercase()))
                } else {
                    (None, false, None)
                }
            } else {
                (None, false, None)
            }
        } else {
            (None, false, None)
        }
    } else {
        (None, false, None)
    };
    let _ = root_local_xform;

    let mut meshes = Vec::new();
    let mut visited = vec![false; num_blocks];
    for &root in &parsed.roots {
        if root >= 0 && (root as usize) < num_blocks {
            ctx.walk_block(
                root as usize,
                attach_xform.unwrap_or(Transform::IDENTITY),
                !preserve_root_xform,
                skeleton,
                rigid_attach_bone.as_deref(),
                &nif_node_info,
                options,
                &mut visited,
                &mut meshes,
            );
        }
    }

    // If this is a HAIR NIF containing both "NoHat" and "Hat" submeshes, keep only the matching variant.
    let has_nohat = meshes
        .iter()
        .any(|m| m.node_name.eq_ignore_ascii_case("nohat"));
    let has_hat = meshes
        .iter()
        .any(|m| m.node_name.eq_ignore_ascii_case("hat"));
    if has_nohat && has_hat {
        let keep_name = if options.prefer_hat_hair {
            "hat"
        } else {
            "nohat"
        };
        meshes.retain(|m| {
            let l = m.node_name.to_ascii_lowercase();
            (l != "hat" && l != "nohat") || l == keep_name
        });
    }

    // Dedicated collision & furniture-marker walk (independent of hidden/marker/shader skips).
    let mut has_bhk = false;
    let mut collisions = Vec::new();
    let mut furniture_markers = Vec::new();
    if skeleton.is_none() && !options.attach_to_prn && !options.upright_head_frame {
        let mut col_visited = vec![false; num_blocks];
        for &root in &parsed.roots {
            if root >= 0 && (root as usize) < num_blocks {
                ctx.walk_collision_and_markers(
                    root as usize,
                    Transform::IDENTITY,
                    true,
                    &mut col_visited,
                    &mut has_bhk,
                    &mut collisions,
                    &mut furniture_markers,
                );
            }
        }
    }

    // Extract optional weapon sighting, projectile & shell-casing helper node translations in NIF root space.
    // Iterate in authored block-index order so multi-barrel NIFs (e.g. multiplasrifle.nif) are deterministic.
    let mut ordered_nodes: Vec<(usize, &(String, Transform))> =
        nif_node_info.iter().map(|(&idx, info)| (idx, info)).collect();
    ordered_nodes.sort_unstable_by_key(|(idx, _)| *idx);
    let mut sighting_node: Option<Vec3> = None;
    let mut sighting_fallback: Option<Vec3> = None;
    let mut projectile_node: Option<Vec3> = None;
    let mut shell_casing_node: Option<Vec3> = None;
    for (_, (name, xf)) in ordered_nodes {
        if sighting_node.is_none() && name.eq_ignore_ascii_case("##sightingnode") {
            sighting_node = Some(xf.translation);
        } else if sighting_fallback.is_none() && name.eq_ignore_ascii_case("sightingnode") {
            sighting_fallback = Some(xf.translation);
        } else if projectile_node.is_none() && name.eq_ignore_ascii_case("projectilenode") {
            projectile_node = Some(xf.translation);
        } else if shell_casing_node.is_none() && name.eq_ignore_ascii_case("shellcasingnode") {
            shell_casing_node = Some(xf.translation);
        }
    }
    let sighting_node = sighting_node.or(sighting_fallback);

    // Extract `NiParticleSystem` emitters and `BSValueNode` addon-node attachments.
    let mut particle_emitters = Vec::new();
    let mut addon_nodes = Vec::new();
    if skeleton.is_none() && !options.attach_to_prn && !options.upright_head_frame {
        ctx.extract_particles_and_addons(
            &nif_node_info,
            &mut particle_emitters,
            &mut addon_nodes,
        );
    }

    Ok(NifFile {
        motion: None,
        meshes,
        prn_bone,
        sighting_node,
        projectile_node,
        shell_casing_node,
        has_bhk,
        collisions,
        furniture_markers,
        particle_emitters,
        addon_nodes,
    })
}

/// Split a `DOOR` NIF into stationary frame meshes (`static_meshes`) and animated door leaf parts
/// (`animated_parts`) driven by the NIF's `'Open'` `NiControllerSequence`.
///
/// Falls back to a single edge-hinged swinging leaf (`+95°` around Z over `0.85s`) when the NIF
/// carries no moving `'Open'` sequence (e.g. `ramshacklescrapdoor01.nif`).
pub fn parse_nif_door_parts(data: &[u8]) -> Result<NifDoorModel> {
    let parsed = parse_nif_header(data)?;
    let ctx = parsed.ctx();
    let num_blocks = ctx.block_slices.len();

    let mut nif_node_info: HashMap<usize, (String, Transform)> = HashMap::new();
    let mut node_visited = vec![false; num_blocks];
    for &root in &parsed.roots {
        if root >= 0 && (root as usize) < num_blocks {
            ctx.collect_node_transforms(
                root as usize,
                Transform::IDENTITY,
                true,
                &mut node_visited,
                &mut nif_node_info,
            );
        }
    }

    let sequences = crate::kf::parse_controller_sequences_from_nif_blocks(
        &parsed.type_names,
        &parsed.block_type_indices,
        &parsed.block_slices,
        &parsed.strings,
    );
    let open_clip = sequences
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case("open"))
        .or_else(|| {
            sequences.iter().find(|s| {
                let low = s.name.to_ascii_lowercase();
                low.starts_with("open") && low != "opened"
            })
        });

    let mut static_meshes = Vec::new();
    let mut animated_parts = Vec::new();

    if let Some(clip) = open_clip {
        let clip_duration = if clip.duration.is_finite() && clip.duration > 0.05 {
            clip.duration.clamp(0.25, 4.0)
        } else {
            0.85
        };
        let mut visited = vec![false; num_blocks];
        for &root in &parsed.roots {
            if root >= 0 && (root as usize) < num_blocks {
                ctx.walk_door_split(
                    root as usize,
                    Transform::IDENTITY,
                    true,
                    clip,
                    clip_duration,
                    &nif_node_info,
                    &mut visited,
                    &mut static_meshes,
                    &mut animated_parts,
                );
            }
        }
    }

    if !animated_parts.is_empty() {
        return Ok(NifDoorModel {
            static_meshes,
            animated_parts,
        });
    }

    // Edge-hinge fallback when the DOOR NIF has no animated `'Open'` NiControllerSequence.
    let nif = parse_nif_with_skeleton(data, None, NifLoadOptions::default())?;
    let mut aabb = Aabb::EMPTY;
    for m in &nif.meshes {
        for &p in &m.positions {
            aabb.expand(p);
        }
    }
    if nif.meshes.is_empty() || !aabb.is_valid() {
        return Ok(NifDoorModel {
            static_meshes: Vec::new(),
            animated_parts: Vec::new(),
        });
    }
    let dx = aabb.max.x - aabb.min.x;
    let dy = aabb.max.y - aabb.min.y;
    let hinge = if dx >= dy {
        Vec3::new(aabb.min.x, 0.5 * (aabb.min.y + aabb.max.y), 0.0)
    } else {
        Vec3::new(0.5 * (aabb.min.x + aabb.max.x), aabb.min.y, 0.0)
    };
    let mut part_meshes = nif.meshes;
    for m in &mut part_meshes {
        for p in &mut m.positions {
            *p = p.sub(hinge);
        }
    }
    let closed_local = Transform {
        translation: hinge,
        rotation: Mat3::IDENTITY,
        scale: 1.0,
    };
    let open_local = Transform {
        translation: hinge,
        rotation: Mat3::from_axis_angle(Vec3::Z, 95.0_f32.to_radians()),
        scale: 1.0,
    };
    Ok(NifDoorModel {
        static_meshes: Vec::new(),
        animated_parts: vec![NifDoorAnimPart {
            node_name: "DoorHingeFallback".to_string(),
            parent_xform: Transform::IDENTITY,
            closed_local,
            open_local,
            duration: 0.85,
            meshes: part_meshes,
        }],
    })
}

fn sample_to_local(sample: BoneSample, base: Transform) -> Transform {
    Transform {
        translation: sample.translation.unwrap_or(base.translation),
        rotation: sample.rotation.map(Quat::to_mat3).unwrap_or(base.rotation),
        scale: sample.scale.unwrap_or(base.scale),
    }
}

fn door_transforms_differ(a: &Transform, b: &Transform) -> bool {
    if a.translation.sub(b.translation).length() > 0.05 {
        return true;
    }
    if (a.scale - b.scale).abs() > 1e-3 {
        return true;
    }
    let qa = Quat::from_mat3(&a.rotation);
    let qb = Quat::from_mat3(&b.rotation);
    qa.dot(qb).abs() < 0.9998
}

struct ParsedNifHeader<'a> {
    user_version: u32,
    user_version_2: u32,
    type_names: Vec<String>,
    block_type_indices: Vec<usize>,
    block_slices: Vec<&'a [u8]>,
    strings: Vec<String>,
    roots: Vec<i32>,
}

impl<'a> ParsedNifHeader<'a> {
    fn ctx(&self) -> NifContext<'_> {
        NifContext {
            user_version: self.user_version,
            user_version_2: self.user_version_2,
            type_names: &self.type_names,
            block_type_indices: &self.block_type_indices,
            block_slices: &self.block_slices,
            strings: &self.strings,
        }
    }
}

fn parse_nif_header(data: &[u8]) -> Result<ParsedNifHeader<'_>> {
    let newline = data
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| FormatError::InvalidData("NIF missing header newline".into()))?;
    let mut r = Reader::new(&data[newline + 1..]);

    let version = r.read_u32()?;
    let _endian = r.read_u8()?;
    let user_version = r.read_u32()?;
    let num_blocks = r.read_u32()? as usize;
    let user_version_2 = if user_version >= 10 { r.read_u32()? } else { 0 };

    if user_version >= 10 {
        let _author = r.read_short_string()?;
        let _proc = r.read_short_string()?;
        let _export = r.read_short_string()?;
    }

    let num_types = r.read_u16()? as usize;
    let mut type_names = Vec::with_capacity(num_types);
    for _ in 0..num_types {
        type_names.push(r.read_sized_string()?);
    }

    let mut block_type_indices = Vec::with_capacity(num_blocks);
    for _ in 0..num_blocks {
        block_type_indices.push(r.read_u16()? as usize);
    }

    let mut block_sizes = Vec::with_capacity(num_blocks);
    if version >= 0x1402_0007 {
        for _ in 0..num_blocks {
            block_sizes.push(r.read_u32()? as usize);
        }
    } else {
        return Err(FormatError::Unsupported(format!(
            "unsupported NIF version 0x{version:08x}"
        )));
    }

    let mut strings = Vec::new();
    if version >= 0x1401_0003 {
        let num_strings = r.read_u32()? as usize;
        let _max_str_len = r.read_u32()?;
        strings.reserve(num_strings);
        for _ in 0..num_strings {
            strings.push(r.read_sized_string()?);
        }
    }

    let num_groups = r.read_u32()? as usize;
    r.skip(num_groups * 4)?;

    let mut block_slices = Vec::with_capacity(num_blocks);
    for &sz in &block_sizes {
        block_slices.push(r.read_bytes(sz)?);
    }

    let mut roots = Vec::new();
    if r.remaining() >= 4 {
        let num_roots = r.read_u32()? as usize;
        for _ in 0..num_roots {
            if r.remaining() < 4 {
                break;
            }
            roots.push(r.read_i32()?);
        }
    }
    if roots.is_empty() && num_blocks > 0 {
        roots.push(0);
    }

    Ok(ParsedNifHeader {
        user_version,
        user_version_2,
        type_names,
        block_type_indices,
        block_slices,
        strings,
        roots,
    })
}

fn is_node_block_type(btype: &str) -> bool {
    matches!(
        btype,
        "NiNode"
            | "BSFadeNode"
            | "BSOrderedNode"
            | "BSMultiBoundNode"
            | "NiBillboardNode"
            | "BSBlastNode"
            | "BSDamageStage"
            | "BSValueNode"
            | "BSMasterParticleSystem"
            | "NiBSAnimationNode"
            | "NiSwitchNode"
            | "NiLODNode"
            | "BSRangeNode"
    )
}

struct NifContext<'a> {
    user_version: u32,
    user_version_2: u32,
    type_names: &'a [String],
    block_type_indices: &'a [usize],
    block_slices: &'a [&'a [u8]],
    strings: &'a [String],
}

impl<'a> NifContext<'a> {
    fn block_type(&self, idx: usize) -> &str {
        self.block_type_indices
            .get(idx)
            .and_then(|&ti| self.type_names.get(ti))
            .map(String::as_str)
            .unwrap_or("")
    }

    fn resolve_string(&self, idx: i32) -> String {
        if idx >= 0 {
            self.strings.get(idx as usize).cloned().unwrap_or_default()
        } else {
            String::new()
        }
    }

    fn extract_root_prn(&self, root_idx: usize) -> Option<String> {
        if !is_node_block_type(self.block_type(root_idx)) {
            return None;
        }
        let node = self.parse_node(root_idx, false).ok()?;
        for &ex_idx in &node.header.extra_data {
            if ex_idx < 0 || (ex_idx as usize) >= self.block_slices.len() {
                continue;
            }
            if self.block_type(ex_idx as usize) == "NiStringExtraData" {
                let mut r = Reader::new(self.block_slices[ex_idx as usize]);
                if let (Ok(k_idx), Ok(v_idx)) = (r.read_i32(), r.read_i32()) {
                    let k = self.resolve_string(k_idx);
                    if k.eq_ignore_ascii_case("prn") {
                        let v = self.resolve_string(v_idx);
                        if !v.is_empty() {
                            return Some(v);
                        }
                    }
                }
            }
        }
        None
    }

    fn collect_node_transforms(
        &self,
        idx: usize,
        parent_xform: Transform,
        is_root: bool,
        visited: &mut [bool],
        out: &mut HashMap<usize, (String, Transform)>,
    ) {
        if idx >= self.block_slices.len() || visited[idx] {
            return;
        }
        if !is_node_block_type(self.block_type(idx)) {
            return;
        }
        visited[idx] = true;
        let Ok(node) = self.parse_node(idx, false) else {
            return;
        };
        let world_xform = if is_root {
            parent_xform
        } else {
            parent_xform.combine(&node.header.transform)
        };
        out.insert(idx, (node.header.name, world_xform));
        for child in node.children {
            if child >= 0 {
                self.collect_node_transforms(child as usize, world_xform, false, visited, out);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_door_split(
        &self,
        idx: usize,
        parent_xform: Transform,
        is_root: bool,
        open_clip: &KfClip,
        clip_duration: f32,
        nif_node_info: &HashMap<usize, (String, Transform)>,
        visited: &mut [bool],
        static_meshes: &mut Vec<NifMesh>,
        animated_parts: &mut Vec<NifDoorAnimPart>,
    ) {
        if idx >= self.block_slices.len() || visited[idx] {
            return;
        }
        visited[idx] = true;
        let btype = self.block_type(idx);
        if is_node_block_type(btype) {
            let Ok(node) = self.parse_node(
                idx,
                matches!(btype, "NiSwitchNode" | "NiLODNode" | "BSRangeNode"),
            ) else {
                return;
            };
            if (node.header.flags & NODE_FLAG_HIDDEN) != 0 || is_editor_marker(&node.header.name) {
                return;
            }
            let name_lower = node.header.name.to_ascii_lowercase();
            if let Some(track) = open_clip.tracks.get(&name_lower) {
                let base_local = if is_root {
                    Transform::IDENTITY
                } else {
                    node.header.transform
                };
                let closed_local = sample_to_local(track.sample(0.0), base_local);
                let open_local = sample_to_local(track.sample(open_clip.duration), base_local);
                if door_transforms_differ(&closed_local, &open_local) {
                    let mut part_visited = vec![false; self.block_slices.len()];
                    let mut part_meshes = Vec::new();
                    self.walk_block(
                        idx,
                        Transform::IDENTITY,
                        true,
                        None,
                        None,
                        nif_node_info,
                        NifLoadOptions::default(),
                        &mut part_visited,
                        &mut part_meshes,
                    );
                    if !part_meshes.is_empty() {
                        animated_parts.push(NifDoorAnimPart {
                            node_name: node.header.name,
                            parent_xform,
                            closed_local,
                            open_local,
                            duration: clip_duration,
                            meshes: part_meshes,
                        });
                        return;
                    }
                }
            }
            let world_xform = if is_root {
                parent_xform
            } else {
                parent_xform.combine(&node.header.transform)
            };
            if node.is_switch_or_lod {
                if let Some(&child) = node
                    .children
                    .iter()
                    .find(|&&c| c >= 0 && (c as usize) < self.block_slices.len())
                {
                    self.walk_door_split(
                        child as usize,
                        world_xform,
                        false,
                        open_clip,
                        clip_duration,
                        nif_node_info,
                        visited,
                        static_meshes,
                        animated_parts,
                    );
                }
            } else {
                for child in node.children {
                    if child >= 0 {
                        self.walk_door_split(
                            child as usize,
                            world_xform,
                            false,
                            open_clip,
                            clip_duration,
                            nif_node_info,
                            visited,
                            static_meshes,
                            animated_parts,
                        );
                    }
                }
            }
        } else if matches!(btype, "NiTriStrips" | "NiTriShape" | "BSSegmentedTriShape") {
            let Ok(geom) = self.parse_geom(idx) else {
                return;
            };
            if (geom.header.flags & NODE_FLAG_HIDDEN) != 0 || is_editor_marker(&geom.header.name) {
                return;
            }
            let name_lower = geom.header.name.to_ascii_lowercase();
            if let Some(track) = open_clip.tracks.get(&name_lower) {
                let base_local = if is_root {
                    Transform::IDENTITY
                } else {
                    geom.header.transform
                };
                let closed_local = sample_to_local(track.sample(0.0), base_local);
                let open_local = sample_to_local(track.sample(open_clip.duration), base_local);
                if door_transforms_differ(&closed_local, &open_local) {
                    let mut part_visited = vec![false; self.block_slices.len()];
                    let mut part_meshes = Vec::new();
                    self.walk_block(
                        idx,
                        Transform::IDENTITY,
                        true,
                        None,
                        None,
                        nif_node_info,
                        NifLoadOptions::default(),
                        &mut part_visited,
                        &mut part_meshes,
                    );
                    if !part_meshes.is_empty() {
                        animated_parts.push(NifDoorAnimPart {
                            node_name: geom.header.name,
                            parent_xform,
                            closed_local,
                            open_local,
                            duration: clip_duration,
                            meshes: part_meshes,
                        });
                        return;
                    }
                }
            }
            let mut static_visited = vec![false; self.block_slices.len()];
            self.walk_block(
                idx,
                parent_xform,
                is_root,
                None,
                None,
                nif_node_info,
                NifLoadOptions::default(),
                &mut static_visited,
                static_meshes,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_block(
        &self,
        idx: usize,
        parent_xform: Transform,
        is_root: bool,
        skeleton: Option<&NifSkeleton>,
        rigid_attach_bone: Option<&str>,
        nif_node_info: &HashMap<usize, (String, Transform)>,
        options: NifLoadOptions<'_>,
        visited: &mut [bool],
        out: &mut Vec<NifMesh>,
    ) {
        if idx >= self.block_slices.len() || visited[idx] {
            return;
        }
        visited[idx] = true;

        let btype = self.block_type(idx);
        match btype {
            "NiNode"
            | "BSFadeNode"
            | "BSOrderedNode"
            | "BSMultiBoundNode"
            | "NiBillboardNode"
            | "BSBlastNode"
            | "BSDamageStage"
            | "BSValueNode"
            | "BSMasterParticleSystem"
            | "NiBSAnimationNode"
            | "NiSwitchNode"
            | "NiLODNode"
            | "BSRangeNode" => {
                let Ok(node) = self.parse_node(
                    idx,
                    matches!(btype, "NiSwitchNode" | "NiLODNode" | "BSRangeNode"),
                ) else {
                    return;
                };
                if (node.header.flags & NODE_FLAG_HIDDEN) != 0
                    || is_editor_marker(&node.header.name)
                    || should_skip_pipboy_part(&node.header.name, options.pipboy_equipped)
                {
                    return;
                }
                // Gamebryo replaces the root node's local transform with the placed REFR's transform;
                // only child node transforms within the NIF scene graph are accumulated unless
                // attaching a bone-parented part (preserve_root_xform sets is_root=false).
                let world_xform = if is_root {
                    parent_xform
                } else {
                    parent_xform.combine(&node.header.transform)
                };
                if node.is_switch_or_lod {
                    // Pick the first valid child (LOD0 / default switch branch) to avoid stacking LODs.
                    if let Some(&child) = node
                        .children
                        .iter()
                        .find(|&&c| c >= 0 && (c as usize) < self.block_slices.len())
                    {
                        self.walk_block(
                            child as usize,
                            world_xform,
                            false,
                            skeleton,
                            rigid_attach_bone,
                            nif_node_info,
                            options,
                            visited,
                            out,
                        );
                    }
                } else {
                    for child in node.children {
                        if child >= 0 {
                            self.walk_block(
                                child as usize,
                                world_xform,
                                false,
                                skeleton,
                                rigid_attach_bone,
                                nif_node_info,
                                options,
                                visited,
                                out,
                            );
                        }
                    }
                }
            }
            "NiTriStrips" | "NiTriShape" | "BSSegmentedTriShape" => {
                let Ok(geom) = self.parse_geom(idx) else {
                    return;
                };
                if (geom.header.flags & NODE_FLAG_HIDDEN) != 0
                    || is_editor_marker(&geom.header.name)
                    || should_skip_pipboy_part(&geom.header.name, options.pipboy_equipped)
                    || (options.skip_gore_caps && is_gore_or_helper_mesh(
                        &geom.header.name, skeleton.is_some() || geom.skin_idx >= 0,
                    ))
                {
                    return;
                }
                if geom.data_idx < 0 || (geom.data_idx as usize) >= self.block_slices.len() {
                    return;
                }
                let data_idx = geom.data_idx as usize;
                let data_type = self.block_type(data_idx);
                let parsed_data = match data_type {
                    "NiTriStripsData" => self.parse_geom_data(data_idx, true),
                    "NiTriShapeData" => self.parse_geom_data(data_idx, false),
                    _ => return,
                };
                let Ok(gdata) = parsed_data else {
                    return;
                };
                if gdata.positions.is_empty() || gdata.indices.is_empty() {
                    return;
                }

                let mut diffuse_texture = None;
                let mut normal_map = None;
                let mut glow_map = None;
                let mut env_map = None;
                let mut env_mask = None;
                let mut envmap_scale = 0.0f32;
                let mut shader_flags = 0u32;
                let mut has_glow_map = false;
                let mut is_skin = false;
                let mut alpha_mode = NifAlphaMode::Opaque;
                let mut double_sided = false;
                let mut use_vertex_colors = false;
                let mut has_shader_or_tex = false;
                let mut skip_mesh = false;
                let mut unlit = false;
                let mut mat_prop = ParsedMaterialProp::default();
                let mut has_mat_prop = false;

                for &prop_ref in &geom.header.props {
                    if prop_ref < 0 || (prop_ref as usize) >= self.block_slices.len() {
                        continue;
                    }
                    let pidx = prop_ref as usize;
                    match self.block_type(pidx) {
                        "BSShaderPPLightingProperty" | "Lighting30ShaderProperty" => {
                            has_shader_or_tex = true;
                            if let Ok(sp) = self.parse_bs_pp_shader(pidx) {
                                if sp.diffuse.is_some() {
                                    diffuse_texture = sp.diffuse;
                                }
                                if sp.normal_map.is_some() {
                                    normal_map = sp.normal_map;
                                }
                                if sp.glow_map.is_some() {
                                    glow_map = sp.glow_map;
                                }
                                if sp.env_map.is_some() {
                                    env_map = sp.env_map;
                                }
                                if sp.env_mask.is_some() {
                                    env_mask = sp.env_mask;
                                }
                                envmap_scale = envmap_scale.max(sp.envmap_scale);
                                shader_flags |= sp.shader_flags;
                                has_glow_map |= sp.has_glow_map;
                                is_skin |= sp.is_skin;
                                double_sided |= sp.double_sided;
                                use_vertex_colors |= sp.use_vertex_colors;
                                skip_mesh |= sp.is_water_or_emissive_skip;
                            }
                        }
                        "BSShaderNoLightingProperty"
                        | "TileShaderProperty"
                        | "TallGrassShaderProperty" => {
                            has_shader_or_tex = true;
                            if self.block_type(pidx) == "BSShaderNoLightingProperty" {
                                unlit = true;
                            }
                            if let Ok(sp) = self.parse_bs_no_lighting_shader(pidx) {
                                if sp.diffuse.is_some() {
                                    diffuse_texture = sp.diffuse;
                                }
                                shader_flags |= sp.shader_flags;
                                double_sided |= sp.double_sided;
                                use_vertex_colors |= sp.use_vertex_colors;
                            }
                        }
                        "WaterShaderProperty" => {
                            has_shader_or_tex = true;
                            if let Ok(sp) = self.parse_bs_no_lighting_shader(pidx) {
                                if sp.diffuse.is_some() {
                                    diffuse_texture = sp.diffuse;
                                }
                            }
                        }
                        "NiTexturingProperty" => {
                            has_shader_or_tex = true;
                            if diffuse_texture.is_none() {
                                if let Ok(tex) = self.parse_ni_texturing_prop(pidx) {
                                    diffuse_texture = tex;
                                }
                            }
                        }
                        "NiAlphaProperty" => {
                            if let Ok(am) = self.parse_alpha_prop(pidx) {
                                alpha_mode = am;
                            }
                        }
                        "NiStencilProperty" => {
                            if self.parse_stencil_is_double_sided(pidx) {
                                double_sided = true;
                            }
                        }
                        "NiMaterialProperty" => {
                            if let Ok(mp) = self.parse_ni_material(pidx) {
                                mat_prop = mp;
                                has_mat_prop = true;
                            }
                        }
                        _ => {}
                    }
                }
                let material_alpha = mat_prop.alpha;
                // If a mesh explicitly carries a glow map (`*_g.dds`) without a `NiMaterialProperty`,
                // give it neutral white emissive color so the glow map illuminates naturally.
                let emissive_color = if has_glow_map && !has_mat_prop {
                    [1.0, 1.0, 1.0]
                } else {
                    mat_prop.emissive_color
                };

                // Meshes carrying only NiMaterialProperty (no BSShader* / NiTexturingProperty)
                // are 3ds Max skeleton bone helpers or editor proxies and are never drawn.
                // Blended/additive meshes with NiMaterialProperty.alpha == 0 (e.g. rest-state
                // NiAlphaController impact VFX such as forcefield impact flashes) are invisible.
                if skip_mesh
                    || !has_shader_or_tex
                    || (matches!(alpha_mode, NifAlphaMode::AlphaBlend | NifAlphaMode::Additive)
                        && material_alpha <= 0.005)
                {
                    return;
                }
                // Also skip hidden gore meat-cap shapes textured with `gore\meatcap*` when gore
                // caps are disabled (e.g. `Object01:0` / `Object04:0` in Powder Ganger outfits).
                if options.skip_gore_caps {
                    if let Some(tex) = diffuse_texture.as_deref() {
                        let low = tex.to_ascii_lowercase();
                        if low.contains("gore\\meatcap") || low.contains("gore/meatcap") {
                            return;
                        }
                    }
                }

                let world_xform = if is_root {
                    parent_xform
                } else {
                    parent_xform.combine(&geom.header.transform)
                };

                // Apply CPU bind/skeleton skinning when the geometry references a NiSkinInstance /
                // BSDismemberSkinInstance; otherwise transform rigidly via world_xform.
                let (positions, normals, is_skinned, skin_binding) = if let Some((
                    s_pos,
                    s_nrm,
                    binding,
                )) = self.try_skin_geometry(
                    geom.skin_idx,
                    &gdata.positions,
                    &gdata.normals,
                    world_xform,
                    skeleton,
                    nif_node_info,
                ) {
                    (s_pos, s_nrm, true, Some(binding))
                } else {
                    let mut positions = Vec::with_capacity(gdata.positions.len());
                    let mut normals = Vec::with_capacity(gdata.normals.len());
                    for p in &gdata.positions {
                        positions.push(world_xform.transform_point(*p));
                    }
                    for n in &gdata.normals {
                        normals.push(world_xform.transform_normal(*n));
                    }
                    // For unskinned actor attachments (eyes, hair, hats, Prn props), bind rigidly
                    // to the attachment bone via `B_posed * B_bind^-1` so they follow `.kf` motion!
                    let rigid_binding = skeleton.and_then(|sk| {
                        let bname = rigid_attach_bone
                            .or_else(|| {
                                let gn = geom.header.name.to_ascii_lowercase();
                                if gn.contains("head") || gn.contains("eye") || gn.contains("hair") {
                                    Some("bip01 head")
                                } else {
                                    None
                                }
                            })?;
                        let bind_xf = sk.bone(bname)?;
                        let inv_bind = bind_xf.inverse();
                        let weights = vec![([0u16, 0, 0, 0], [255u8, 0, 0, 0]); positions.len()];
                        let part_bit = bone_name_to_limb_mask(bname);
                        let body_part_mask = vec![part_bit; positions.len()];
                        Some(NifSkinBinding {
                            bones: vec![(bname.to_string(), inv_bind)],
                            src_positions: positions.clone(),
                            src_normals: normals.clone(),
                            weights,
                            body_part_mask,
                        })
                    });
                    (positions, normals, false, rigid_binding)
                };

                let mut colors = if use_vertex_colors && gdata.has_vcolors {
                    gdata.colors
                } else {
                    vec![[255, 255, 255, 255]; positions.len()]
                };
                if matches!(alpha_mode, NifAlphaMode::AlphaBlend | NifAlphaMode::Additive)
                    && material_alpha < 0.995
                {
                    for c in &mut colors {
                        c[3] = ((c[3] as f32) * material_alpha).round().clamp(0.0, 255.0) as u8;
                    }
                }

                out.push(NifMesh {
                    node_name: geom.header.name,
                    positions,
                    normals,
                    uvs: gdata.uvs,
                    colors,
                    indices: gdata.indices,
                    diffuse_texture,
                    normal_map,
                    glow_map,
                    env_map,
                    env_mask,
                    emissive_color,
                    specular_color: mat_prop.specular_color,
                    glossiness: mat_prop.glossiness,
                    envmap_scale,
                    shader_flags,
                    has_glow_map,
                    is_skin,
                    alpha_mode,
                    double_sided,
                    use_vertex_colors: use_vertex_colors && gdata.has_vcolors,
                    is_skinned,
                    unlit,
                    skin_binding,
                });
            }
            _ => {}
        }
    }

    fn try_skin_geometry(
        &self,
        skin_idx: i32,
        src_pos: &[Vec3],
        src_nrm: &[Vec3],
        fallback_xform: Transform,
        skeleton: Option<&NifSkeleton>,
        nif_node_info: &HashMap<usize, (String, Transform)>,
    ) -> Option<(Vec<Vec3>, Vec<Vec3>, NifSkinBinding)> {
        if skin_idx < 0 || (skin_idx as usize) >= self.block_slices.len() {
            return None;
        }
        let stype = self.block_type(skin_idx as usize);
        if stype != "NiSkinInstance" && stype != "BSDismemberSkinInstance" {
            return None;
        }
        let inst = self.parse_skin_instance(skin_idx as usize).ok()?;
        if inst.data_idx < 0 || (inst.data_idx as usize) >= self.block_slices.len() {
            return None;
        }
        if self.block_type(inst.data_idx as usize) != "NiSkinData" {
            return None;
        }
        let sdata = self.parse_skin_data(inst.data_idx as usize).ok()?;
        if sdata.bones.is_empty() || sdata.bones.len() != inst.bones.len() {
            return None;
        }

        let nv = src_pos.len();
        let mut acc_pos = vec![Vec3::ZERO; nv];
        let mut acc_nrm = vec![Vec3::ZERO; nv];
        let mut w_sum = vec![0.0f32; nv];
        let mut any_weights = false;

        let mut palette_bones: Vec<(String, Transform)> = Vec::with_capacity(sdata.bones.len());
        let mut vert_influences: Vec<Vec<(u16, f32)>> = vec![Vec::new(); nv];

        let mut bone_to_pal: Vec<Option<(u16, Transform)>> = vec![None; sdata.bones.len()];
        for (bi, sbone) in sdata.bones.iter().enumerate() {
            let bone_ref = inst.bones[bi];
            if bone_ref < 0 {
                continue;
            }
            let (bname_lower, bone_world) =
                if let Some((bname, local_world)) = nif_node_info.get(&(bone_ref as usize)) {
                    let bw = skeleton
                        .and_then(|sk| sk.bone(bname))
                        .unwrap_or(*local_world);
                    (bname.to_ascii_lowercase(), bw)
                } else {
                    continue;
                };
            let pal_idx = palette_bones.len() as u16;
            palette_bones.push((bname_lower, sbone.inv_bind));

            // NOTE: `NiSkinData`'s overall `SkinTransform` equals `geom_world^-1` (cancelling the
            // geometry node's transform); because we emit directly in skeleton-root space without
            // applying `geom_world`, `bone_world * sbone.inv_bind` is exact without double-transform.
            let comb = bone_world.combine(&sbone.inv_bind);
            bone_to_pal[bi] = Some((pal_idx, comb));
            for &(vi, w) in &sbone.weights {
                let idx = vi as usize;
                if idx < nv && w > 0.0 {
                    any_weights = true;
                    let tp = comb.transform_point(src_pos[idx]);
                    let tn = comb.transform_normal(src_nrm[idx]);
                    acc_pos[idx] = acc_pos[idx].add(tp.scale(w));
                    acc_nrm[idx] = acc_nrm[idx].add(tn.scale(w));
                    w_sum[idx] += w;
                    vert_influences[idx].push((pal_idx, w));
                }
            }
        }

        // Read `NiSkinPartition` when needed for missing vertex weights OR `BSDismemberSkinInstance` limb tags.
        let mut body_part_mask = vec![0u8; nv];
        let has_skin_partition = inst.skin_partition_idx >= 0
            && (inst.skin_partition_idx as usize) < self.block_slices.len()
            && self.block_type(inst.skin_partition_idx as usize) == "NiSkinPartition";
        if has_skin_partition && (!any_weights || !inst.dismember_parts.is_empty()) {
            if let Ok((part_weights, part_verts)) =
                self.parse_skin_partition_data(inst.skin_partition_idx as usize)
            {
                if !inst.dismember_parts.is_empty() {
                    for (pi, &(_flags, bp_type)) in inst.dismember_parts.iter().enumerate() {
                        let mask = dismember_body_part_to_mask(bp_type);
                        if mask == 0 {
                            continue;
                        }
                        if let Some(verts) = part_verts.get(pi) {
                            for &gv in verts {
                                let idx = gv as usize;
                                if idx < nv {
                                    // Prefer concrete limb tag over generic torso if a shared seam vertex spans two partitions.
                                    if body_part_mask[idx] == 0
                                        || body_part_mask[idx] == NIF_PART_TORSO
                                    {
                                        body_part_mask[idx] = mask;
                                    }
                                }
                            }
                        }
                    }
                }
                if !any_weights {
                    for (vi, bone_idx, w) in part_weights {
                        let idx = vi as usize;
                        if idx >= nv || w <= 0.0 {
                            continue;
                        }
                        let Some((pal_idx, comb)) =
                            bone_to_pal.get(bone_idx as usize).and_then(|o| *o)
                        else {
                            continue;
                        };
                        if vert_influences[idx].iter().any(|&(p, _)| p == pal_idx) {
                            continue;
                        }
                        any_weights = true;
                        let tp = comb.transform_point(src_pos[idx]);
                        let tn = comb.transform_normal(src_nrm[idx]);
                        acc_pos[idx] = acc_pos[idx].add(tp.scale(w));
                        acc_nrm[idx] = acc_nrm[idx].add(tn.scale(w));
                        w_sum[idx] += w;
                        vert_influences[idx].push((pal_idx, w));
                    }
                }
            }
        }

        if !any_weights {
            return None;
        }

        let mut out_pos = Vec::with_capacity(nv);
        let mut out_nrm = Vec::with_capacity(nv);
        let mut packed_weights = Vec::with_capacity(nv);
        for i in 0..nv {
            if w_sum[i] > 1e-4 {
                let inv = 1.0 / w_sum[i];
                out_pos.push(acc_pos[i].scale(inv));
                out_nrm.push(acc_nrm[i].normalize_or_z());
            } else {
                out_pos.push(fallback_xform.transform_point(src_pos[i]));
                out_nrm.push(fallback_xform.transform_normal(src_nrm[i]));
            }
            let inf = &mut vert_influences[i];
            if inf.len() > 4 {
                inf.sort_by(|a, b| b.1.total_cmp(&a.1));
                inf.truncate(4);
            }
            let sum: f32 = inf.iter().map(|(_, w)| *w).sum();
            let mut b_idx = [0u16; 4];
            let mut b_w = [0u8; 4];
            if sum > 1e-4 {
                let mut total_q = 0u32;
                for (slot, &(pi, w)) in inf.iter().enumerate() {
                    b_idx[slot] = pi;
                    let q = ((w / sum) * 255.0).round().clamp(0.0, 255.0) as u8;
                    b_w[slot] = q;
                    total_q += q as u32;
                }
                if total_q != 255 && !inf.is_empty() {
                    let diff = 255i32 - total_q as i32;
                    b_w[0] = (b_w[0] as i32 + diff).clamp(0, 255) as u8;
                }
            }
            if body_part_mask[i] == 0 {
                if let Some((dom_bone, _)) = palette_bones.get(b_idx[0] as usize) {
                    body_part_mask[i] = bone_name_to_limb_mask(dom_bone);
                } else {
                    body_part_mask[i] = NIF_PART_TORSO;
                }
            }
            packed_weights.push((b_idx, b_w));
        }

        let binding = NifSkinBinding {
            bones: palette_bones,
            src_positions: src_pos.to_vec(),
            src_normals: src_nrm.to_vec(),
            weights: packed_weights,
            body_part_mask,
        };
        Some((out_pos, out_nrm, binding))
    }

    fn parse_skin_instance(&self, idx: usize) -> Result<ParsedSkinInstance> {
        let mut r = Reader::new(self.block_slices[idx]);
        let data_idx = r.read_i32()?;
        let skin_partition_idx = r.read_i32()?;
        let _skeleton_root = r.read_i32()?;
        let num_bones = r.read_u32()? as usize;
        let mut bones = Vec::with_capacity(num_bones.min(256));
        for _ in 0..num_bones {
            bones.push(r.read_i32()?);
        }
        let mut dismember_parts = Vec::new();
        if self.block_type(idx) == "BSDismemberSkinInstance" && r.remaining() >= 4 {
            if let Ok(num_parts) = r.read_u32() {
                let count = (num_parts as usize).min(64);
                dismember_parts.reserve(count);
                for _ in 0..count {
                    if r.remaining() < 4 {
                        break;
                    }
                    let pflags = r.read_u16()?;
                    let body_part = r.read_u16()?;
                    dismember_parts.push((pflags, body_part));
                }
            }
        }
        Ok(ParsedSkinInstance {
            data_idx,
            skin_partition_idx,
            bones,
            dismember_parts,
        })
    }

    fn parse_skin_partition_data(
        &self,
        idx: usize,
    ) -> Result<(Vec<(u16, u16, f32)>, Vec<Vec<u16>>)> {
        let mut r = Reader::new(self.block_slices[idx]);
        let num_parts = r.read_u32()? as usize;
        let mut out_weights = Vec::new();
        let mut part_verts = Vec::with_capacity(num_parts.min(64));
        for _ in 0..num_parts.min(64) {
            let num_verts = r.read_u16()? as usize;
            let num_tris = r.read_u16()? as usize;
            let num_bones = r.read_u16()? as usize;
            let num_strips = r.read_u16()? as usize;
            let num_wpv = r.read_u16()? as usize;
            let mut bones = Vec::with_capacity(num_bones.min(256));
            for _ in 0..num_bones {
                bones.push(r.read_u16()?);
            }
            let has_vmap = r.read_u8()? != 0;
            let mut vmap = Vec::with_capacity(num_verts);
            if has_vmap {
                for _ in 0..num_verts {
                    vmap.push(r.read_u16()?);
                }
            } else {
                for lv in 0..num_verts {
                    vmap.push(lv as u16);
                }
            }
            let has_weights = r.read_u8()? != 0;
            let mut weights = Vec::new();
            if has_weights {
                weights.reserve(num_verts.saturating_mul(num_wpv));
                for _ in 0..num_verts.saturating_mul(num_wpv) {
                    weights.push(r.read_f32()?);
                }
            }
            let mut strip_lens = Vec::with_capacity(num_strips);
            for _ in 0..num_strips {
                strip_lens.push(r.read_u16()? as usize);
            }
            let has_faces = r.read_u8()? != 0;
            if has_faces {
                if num_strips > 0 {
                    for sl in strip_lens {
                        r.skip(sl * 2)?;
                    }
                } else {
                    r.skip(num_tris * 6)?;
                }
            }
            let has_bone_indices = r.read_u8()? != 0;
            if has_bone_indices {
                let mut bindices = Vec::with_capacity(num_verts.saturating_mul(num_wpv));
                for _ in 0..num_verts.saturating_mul(num_wpv) {
                    bindices.push(r.read_u8()?);
                }
                if has_weights && num_wpv > 0 {
                    for lv in 0..num_verts {
                        let gv = vmap[lv];
                        for s in 0..num_wpv {
                            let w = weights[lv * num_wpv + s];
                            let local_b = bindices[lv * num_wpv + s] as usize;
                            if w > 1e-5 {
                                if let Some(&gb) = bones.get(local_b) {
                                    out_weights.push((gv, gb, w));
                                }
                            }
                        }
                    }
                }
            }
            part_verts.push(vmap);
        }
        Ok((out_weights, part_verts))
    }

    fn parse_skin_data(&self, idx: usize) -> Result<ParsedSkinData> {
        let mut r = Reader::new(self.block_slices[idx]);
        // Overall SkinTransform (Rotation 36B + Translation 12B + Scale 4B)
        r.skip(52)?;
        let num_bones = r.read_u32()? as usize;
        let has_vertex_weights = r.read_u8()? != 0;

        let mut bones = Vec::with_capacity(num_bones.min(256));
        for _ in 0..num_bones {
            let mut m = [0.0f32; 9];
            for entry in &mut m {
                *entry = r.read_f32()?;
            }
            let tx = r.read_f32()?;
            let ty = r.read_f32()?;
            let tz = r.read_f32()?;
            let scale = r.read_f32()?;
            // Bounding sphere (center 12B + radius 4B)
            r.skip(16)?;
            let num_verts = r.read_u16()? as usize;
            let mut weights = Vec::new();
            if has_vertex_weights {
                weights.reserve(num_verts);
                for _ in 0..num_verts {
                    let vi = r.read_u16()?;
                    let w = r.read_f32()?;
                    weights.push((vi, w));
                }
            }
            bones.push(ParsedSkinBone {
                inv_bind: Transform {
                    translation: Vec3::new(tx, ty, tz),
                    rotation: Mat3::from_rows(m),
                    scale: if scale.is_finite() && scale.abs() > 1e-6 {
                        scale
                    } else {
                        1.0
                    },
                },
                weights,
            });
        }
        Ok(ParsedSkinData { bones })
    }

    fn read_object_net(&self, r: &mut Reader<'_>) -> Result<(String, Vec<i32>)> {
        let name_idx = r.read_i32()?;
        let num_extra = r.read_u32()? as usize;
        let mut extra_data = Vec::with_capacity(num_extra.min(16));
        for _ in 0..num_extra {
            extra_data.push(r.read_i32()?);
        }
        let _controller = r.read_i32()?;
        Ok((self.resolve_string(name_idx), extra_data))
    }

    fn read_av_object(&self, r: &mut Reader<'_>) -> Result<AvObjectHeader> {
        let (name, extra_data) = self.read_object_net(r)?;
        let flags = r.read_u16()?;
        if self.user_version == 11 && self.user_version_2 > 26 {
            let _unk_short = r.read_u16()?;
        }
        let tx = r.read_f32()?;
        let ty = r.read_f32()?;
        let tz = r.read_f32()?;
        let mut m = [0.0f32; 9];
        for entry in &mut m {
            *entry = r.read_f32()?;
        }
        let scale = r.read_f32()?;
        let num_props = r.read_u32()? as usize;
        let mut props = Vec::with_capacity(num_props.min(32));
        for _ in 0..num_props {
            props.push(r.read_i32()?);
        }
        let collision = r.read_i32()?;
        Ok(AvObjectHeader {
            name,
            extra_data,
            flags,
            transform: Transform {
                translation: Vec3::new(tx, ty, tz),
                rotation: Mat3::from_rows(m),
                scale: if scale.is_finite() && scale.abs() > 1e-6 {
                    scale
                } else {
                    1.0
                },
            },
            props,
            collision,
        })
    }

    fn parse_node(&self, idx: usize, is_switch_or_lod: bool) -> Result<ParsedNode> {
        let mut r = Reader::new(self.block_slices[idx]);
        let header = self.read_av_object(&mut r)?;
        let num_children = r.read_u32()? as usize;
        let mut children = Vec::with_capacity(num_children.min(256));
        for _ in 0..num_children {
            children.push(r.read_i32()?);
        }
        Ok(ParsedNode {
            header,
            children,
            is_switch_or_lod,
        })
    }

    fn parse_geom(&self, idx: usize) -> Result<ParsedGeom> {
        let mut r = Reader::new(self.block_slices[idx]);
        let header = self.read_av_object(&mut r)?;
        let data_idx = r.read_i32()?;
        let skin_idx = if r.remaining() >= 4 {
            r.read_i32()?
        } else {
            -1
        };
        Ok(ParsedGeom {
            header,
            data_idx,
            skin_idx,
        })
    }

    fn extract_particles_and_addons(
        &self,
        nif_node_info: &HashMap<usize, (String, Transform)>,
        out_emitters: &mut Vec<NifParticleEmitter>,
        out_addons: &mut Vec<NifAddonNode>,
    ) {
        let nblocks = self.block_slices.len();
        for idx in 0..nblocks {
            match self.block_type(idx) {
                "BSValueNode" => {
                    let slice = self.block_slices[idx];
                    if slice.len() >= 5 {
                        let tail = &slice[slice.len() - 5..];
                        let node_index = i32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
                        if node_index >= 0 {
                            let offset = nif_node_info
                                .get(&idx)
                                .map(|(_, xf)| xf.translation)
                                .unwrap_or(Vec3::ZERO);
                            out_addons.push(NifAddonNode { node_index, offset });
                        }
                    }
                }
                "NiParticleSystem" => {
                    if let Some(em) = self.parse_ni_particle_system(idx, nif_node_info) {
                        out_emitters.push(em);
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_ni_particle_system(
        &self,
        idx: usize,
        nif_node_info: &HashMap<usize, (String, Transform)>,
    ) -> Option<NifParticleEmitter> {
        let mut r = Reader::new(self.block_slices[idx]);
        // Read NiObjectNET manually so we keep `first_controller`.
        let name_idx = r.read_i32().ok()?;
        let name = self.resolve_string(name_idx);
        let num_extra = r.read_u32().ok()? as usize;
        for _ in 0..num_extra.min(64) {
            let _ = r.read_i32().ok()?;
        }
        let first_controller = r.read_i32().ok()?;

        let _flags = r.read_u16().ok()?;
        if self.user_version == 11 && self.user_version_2 > 26 {
            let _unk_short = r.read_u16().ok()?;
        }
        let tx = r.read_f32().ok()?;
        let ty = r.read_f32().ok()?;
        let tz = r.read_f32().ok()?;
        let mut rot_m = [0.0f32; 9];
        for e in &mut rot_m {
            *e = r.read_f32().ok()?;
        }
        let _scale = r.read_f32().ok()?;
        let num_props = r.read_u32().ok()? as usize;
        let mut props = Vec::with_capacity(num_props.min(32));
        for _ in 0..num_props.min(32) {
            props.push(r.read_i32().ok()?);
        }
        let _collision = r.read_i32().ok()?;

        // NiGeometry tail
        let data_idx = r.read_i32().ok()?;
        let _skin_idx = r.read_i32().ok()?;
        let num_materials = r.read_u32().ok()? as usize;
        for _ in 0..num_materials.min(32) {
            let _ = r.read_i32().ok()?;
        }
        for _ in 0..num_materials.min(32) {
            let _ = r.read_i32().ok()?;
        }
        let _active_material = r.read_i32().ok()?;
        let _dirty_flag = r.read_u8().ok()?;

        // NiParticleSystem tail: world_space(u8), num_modifiers(u32), modifiers[i32]
        let _world_space = r.read_u8().ok()?;
        let num_modifiers = r.read_u32().ok()? as usize;
        let mut modifiers = Vec::with_capacity(num_modifiers.min(64));
        for _ in 0..num_modifiers.min(64) {
            modifiers.push(r.read_i32().ok()?);
        }

        // Resolve texture & blend mode from attached properties
        let mut texture_path: Option<String> = None;
        let mut additive = false;
        for &p in &props {
            if p < 0 || (p as usize) >= self.block_slices.len() {
                continue;
            }
            let pidx = p as usize;
            match self.block_type(pidx) {
                "BSShaderNoLightingProperty"
                | "TileShaderProperty"
                | "TallGrassShaderProperty" => {
                    if let Ok(sp) = self.parse_bs_no_lighting_shader(pidx) {
                        if sp.diffuse.is_some() {
                            texture_path = sp.diffuse;
                        }
                    }
                }
                "BSShaderPPLightingProperty" => {
                    if let Ok(sp) = self.parse_bs_pp_shader(pidx) {
                        if sp.diffuse.is_some() {
                            texture_path = sp.diffuse;
                        }
                    }
                }
                "NiTexturingProperty" => {
                    if texture_path.is_none() {
                        if let Ok(tex) = self.parse_ni_texturing_prop(pidx) {
                            texture_path = tex;
                        }
                    }
                }
                "NiAlphaProperty" => {
                    if let Ok(am) = self.parse_alpha_prop(pidx) {
                        additive = matches!(am, NifAlphaMode::Additive);
                    }
                }
                _ => {}
            }
        }

        // Max particles from NiPSysData (inherits NiGeometryData: group_id(4), num_verts(u16))
        let mut max_particles = 48u16;
        if data_idx >= 0 && (data_idx as usize) < self.block_slices.len() {
            let dslice = self.block_slices[data_idx as usize];
            if dslice.len() >= 6 {
                let nv = u16::from_le_bytes([dslice[4], dslice[5]]);
                if nv > 0 {
                    max_particles = nv;
                }
            }
        }

        // Walk controller linked list to extract emission birth rate
        let mut birth_rate = 0.0f32;
        let mut ctlr = first_controller;
        let mut guard = 0usize;
        while ctlr >= 0 && (ctlr as usize) < self.block_slices.len() && guard < 32 {
            guard += 1;
            let cidx = ctlr as usize;
            let ctype = self.block_type(cidx);
            let cslice = self.block_slices[cidx];
            if cslice.len() < 4 {
                break;
            }
            let next_ctlr = i32::from_le_bytes([cslice[0], cslice[1], cslice[2], cslice[3]]);
            if matches!(
                ctype,
                "BSPSysMultiTargetEmitterCtlr" | "NiPSysEmitterCtlr"
            ) && cslice.len() >= 30
            {
                let interp_idx =
                    i32::from_le_bytes([cslice[26], cslice[27], cslice[28], cslice[29]]);
                if let Some(rate) = self.read_float_interpolator_value(interp_idx) {
                    if rate > birth_rate {
                        birth_rate = rate;
                    }
                }
            }
            ctlr = next_ctlr;
        }

        // Walk modifiers: emitter volume + speed/size/life, grow/fade, color ramp, gravity, age death.
        let mut offset = Vec3::new(tx, ty, tz);
        let mut shape = ParticleEmitterShape::Sphere { radius: 8.0 };
        let mut has_emitter = false;
        let mut speed = 32.0f32;
        let mut speed_variation = 8.0f32;
        let mut declination = 0.0f32;
        let mut declination_variation = 0.35f32;
        let mut planar_angle = 0.0f32;
        let mut planar_angle_variation = std::f32::consts::PI;
        let mut initial_radius = 12.0f32;
        let mut radius_variation = 3.0f32;
        let mut life_span = 1.2f32;
        let mut life_span_variation = 0.25f32;
        let mut grow_time = 0.15f32;
        let mut fade_time = 0.25f32;
        let mut gravity = Vec3::ZERO;
        let mut color_start = [1.0f32, 0.85, 0.55, 0.9];
        let mut color_mid = [1.0f32, 0.65, 0.30, 0.85];
        let mut color_end = [0.6f32, 0.30, 0.15, 0.0];
        let mut color_mid_t = 0.45f32;
        let san = |v: f32, def: f32| if v.is_finite() { v } else { def };

        for &m in &modifiers {
            if m < 0 || (m as usize) >= self.block_slices.len() {
                continue;
            }
            let midx = m as usize;
            let mtype = self.block_type(midx);
            let mslice = self.block_slices[midx];
            if mslice.len() < 13 {
                continue;
            }
            let mut mr = Reader::new(&mslice[13..]);
            match mtype {
                "NiPSysBoxEmitter" | "NiPSysCylinderEmitter" | "NiPSysSphereEmitter" => {
                    if mr.remaining() >= 60 {
                        speed = san(mr.read_f32().unwrap_or(32.0), 32.0).clamp(0.0, 2000.0);
                        speed_variation =
                            san(mr.read_f32().unwrap_or(0.0), 0.0).clamp(0.0, 1500.0);
                        declination = san(mr.read_f32().unwrap_or(0.0), 0.0);
                        declination_variation = san(mr.read_f32().unwrap_or(0.3), 0.3).abs();
                        planar_angle = san(mr.read_f32().unwrap_or(0.0), 0.0);
                        planar_angle_variation =
                            san(mr.read_f32().unwrap_or(std::f32::consts::PI), std::f32::consts::PI)
                                .abs();
                        let cr = san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0);
                        let cg = san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0);
                        let cb = san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0);
                        let ca = san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0);
                        color_start = [cr, cg, cb, ca];
                        color_mid = [cr, cg, cb, ca];
                        color_end = [cr, cg, cb, 0.0];
                        initial_radius =
                            san(mr.read_f32().unwrap_or(12.0), 12.0).clamp(0.5, 250.0);
                        radius_variation =
                            san(mr.read_f32().unwrap_or(0.0), 0.0).clamp(0.0, 120.0);
                        life_span = san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.1, 12.0);
                        life_span_variation =
                            san(mr.read_f32().unwrap_or(0.0), 0.0).clamp(0.0, 6.0);
                        let emitter_obj = mr.read_i32().unwrap_or(-1);
                        if emitter_obj >= 0 {
                            if let Some((_, xf)) = nif_node_info.get(&(emitter_obj as usize)) {
                                offset = xf.translation;
                            }
                        }
                        shape = match mtype {
                            "NiPSysBoxEmitter" if mr.remaining() >= 12 => {
                                ParticleEmitterShape::Box {
                                    width: san(mr.read_f32().unwrap_or(0.0), 0.0).abs(),
                                    height: san(mr.read_f32().unwrap_or(0.0), 0.0).abs(),
                                    depth: san(mr.read_f32().unwrap_or(0.0), 0.0).abs(),
                                }
                            }
                            "NiPSysCylinderEmitter" if mr.remaining() >= 8 => {
                                ParticleEmitterShape::Cylinder {
                                    radius: san(mr.read_f32().unwrap_or(4.0), 4.0).abs(),
                                    height: san(mr.read_f32().unwrap_or(4.0), 4.0).abs(),
                                }
                            }
                            "NiPSysSphereEmitter" if mr.remaining() >= 4 => {
                                ParticleEmitterShape::Sphere {
                                    radius: san(mr.read_f32().unwrap_or(4.0), 4.0).abs(),
                                }
                            }
                            _ => shape,
                        };
                        has_emitter = true;
                    }
                }
                "NiPSysGrowFadeModifier" => {
                    if mr.remaining() >= 10 {
                        grow_time = san(mr.read_f32().unwrap_or(0.15), 0.15).clamp(0.0, 4.0);
                        let _grow_gen = mr.read_u16().unwrap_or(0);
                        fade_time = san(mr.read_f32().unwrap_or(0.2), 0.2).clamp(0.0, 4.0);
                    }
                }
                "BSPSysSimpleColorModifier" => {
                    if mr.remaining() >= 72 {
                        let _fade_in_pct = mr.read_f32().unwrap_or(0.15);
                        let _fade_out_pct = mr.read_f32().unwrap_or(0.2);
                        let c1_end = san(mr.read_f32().unwrap_or(0.45), 0.45);
                        let c1_start = san(mr.read_f32().unwrap_or(0.15), 0.15);
                        let _c2_end = mr.read_f32().unwrap_or(0.75);
                        let _c2_start = mr.read_f32().unwrap_or(1.0);
                        let mut read_rgba = || -> [f32; 4] {
                            [
                                san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0),
                                san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0),
                                san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0),
                                san(mr.read_f32().unwrap_or(1.0), 1.0).clamp(0.0, 1.0),
                            ]
                        };
                        color_start = read_rgba();
                        color_mid = read_rgba();
                        color_end = read_rgba();
                        let mid = c1_end.max(c1_start);
                        color_mid_t = if mid > 0.05 && mid < 0.95 { mid } else { 0.45 };
                    }
                }
                "NiPSysColorModifier" => {
                    if mr.remaining() >= 4 {
                        let cdata_idx = mr.read_i32().unwrap_or(-1);
                        if let Some((c0, c1, c2, mt)) = self.read_ni_color_data_ramp(cdata_idx) {
                            color_start = c0;
                            color_mid = c1;
                            color_end = c2;
                            color_mid_t = mt;
                        }
                    }
                }
                "NiPSysGravityModifier" => {
                    if mr.remaining() >= 24 {
                        let _force_obj = mr.read_i32().unwrap_or(-1);
                        let gx = san(mr.read_f32().unwrap_or(0.0), 0.0);
                        let gy = san(mr.read_f32().unwrap_or(0.0), 0.0);
                        let gz = san(mr.read_f32().unwrap_or(0.0), 0.0);
                        let _decay = mr.read_f32().unwrap_or(0.0);
                        let strength = san(mr.read_f32().unwrap_or(0.0), 0.0).clamp(-1200.0, 1200.0);
                        let axis = Vec3::new(gx, gy, gz);
                        if axis.length_sq() > 1e-6 {
                            gravity = gravity.add(axis.normalize_or_z().scale(strength));
                        }
                    }
                }
                "NiPSysAgeDeathModifier" => {}
                _ => {}
            }
        }

        if !has_emitter {
            return None;
        }
        if birth_rate <= 0.05 {
            birth_rate = ((max_particles as f32) / life_span.max(0.25)).clamp(4.0, 48.0);
        }

        Some(NifParticleEmitter {
            name,
            offset,
            shape,
            birth_rate: birth_rate.clamp(0.5, 180.0),
            speed,
            speed_variation,
            declination,
            declination_variation,
            planar_angle,
            planar_angle_variation,
            initial_radius,
            radius_variation,
            life_span,
            life_span_variation,
            grow_time,
            fade_time,
            gravity,
            color_start,
            color_mid,
            color_end,
            color_mid_t,
            max_particles,
            texture_path,
            additive,
        })
    }

    fn read_float_interpolator_value(&self, idx: i32) -> Option<f32> {
        if idx < 0 || (idx as usize) >= self.block_slices.len() {
            return None;
        }
        let btype = self.block_type(idx as usize);
        let slice = self.block_slices[idx as usize];
        if btype == "NiFloatInterpolator" && slice.len() >= 8 {
            let v = f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
            let data_idx = i32::from_le_bytes([slice[4], slice[5], slice[6], slice[7]]);
            if v.is_finite() && v > 0.0 && v < 1e6 {
                return Some(v);
            }
            if data_idx >= 0 && (data_idx as usize) < self.block_slices.len() {
                return self.read_ni_float_data_max(data_idx as usize);
            }
        }
        None
    }

    fn read_ni_float_data_max(&self, idx: usize) -> Option<f32> {
        if self.block_type(idx) != "NiFloatData" {
            return None;
        }
        let mut r = Reader::new(self.block_slices[idx]);
        let num_keys = r.read_u32().ok()? as usize;
        if num_keys == 0 {
            return None;
        }
        let key_type = r.read_u32().ok()?;
        let mut best = 0.0f32;
        for _ in 0..num_keys.min(128) {
            let _t = r.read_f32().ok()?;
            let v = r.read_f32().ok()?;
            if v.is_finite() && v > best && v < 1e6 {
                best = v;
            }
            match key_type {
                2 => {
                    let _ = r.skip(8);
                }
                3 => {
                    let _ = r.skip(12);
                }
                _ => {}
            }
        }
        (best > 0.0).then_some(best)
    }

    fn read_ni_color_data_ramp(&self, idx: i32) -> Option<([f32; 4], [f32; 4], [f32; 4], f32)> {
        if idx < 0 || (idx as usize) >= self.block_slices.len() {
            return None;
        }
        if self.block_type(idx as usize) != "NiColorData" {
            return None;
        }
        let mut r = Reader::new(self.block_slices[idx as usize]);
        let num_keys = r.read_u32().ok()? as usize;
        if num_keys == 0 {
            return None;
        }
        let key_type = r.read_u32().ok()?;
        let mut keys: Vec<(f32, [f32; 4])> = Vec::with_capacity(num_keys.min(64));
        for _ in 0..num_keys.min(64) {
            let t = r.read_f32().ok()?;
            let cr = r.read_f32().ok()?.clamp(0.0, 1.0);
            let cg = r.read_f32().ok()?.clamp(0.0, 1.0);
            let cb = r.read_f32().ok()?.clamp(0.0, 1.0);
            let ca = r.read_f32().ok()?.clamp(0.0, 1.0);
            keys.push((t, [cr, cg, cb, ca]));
            match key_type {
                2 => {
                    let _ = r.skip(32);
                }
                3 => {
                    let _ = r.skip(12);
                }
                _ => {}
            }
        }
        if keys.is_empty() {
            return None;
        }
        let c0 = keys.first()?.1;
        let c2 = keys.last()?.1;
        let mid_idx = keys.len() / 2;
        let c1 = keys[mid_idx].1;
        let t_span = (keys.last()?.0 - keys.first()?.0).max(1e-4);
        let mt = ((keys[mid_idx].0 - keys.first()?.0) / t_span).clamp(0.1, 0.9);
        Some((c0, c1, c2, mt))
    }

    fn parse_geom_data(&self, idx: usize, is_strips: bool) -> Result<ParsedGeomData> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _group_id = r.read_u32()?;
        let nverts = r.read_u16()? as usize;
        let _keep_flags = r.read_u8()?;
        let _compress_flags = r.read_u8()?;

        let has_verts = r.read_u8()? != 0;
        let mut positions = Vec::with_capacity(nverts);
        if has_verts {
            for _ in 0..nverts {
                positions.push(Vec3::new(r.read_f32()?, r.read_f32()?, r.read_f32()?));
            }
        }

        let bs_vec_flags = r.read_u16()?;
        let has_normals = r.read_u8()? != 0;
        let mut normals = Vec::with_capacity(nverts);
        if has_normals {
            for _ in 0..nverts {
                normals.push(
                    Vec3::new(r.read_f32()?, r.read_f32()?, r.read_f32()?).normalize_or_z(),
                );
            }
            if (bs_vec_flags & 0x1000) != 0 {
                // Skip tangents (12B/v) + bitangents (12B/v)
                r.skip(nverts * 24)?;
            }
        } else {
            normals.resize(nverts, Vec3::Z);
        }

        // Bounding sphere center + radius (16 bytes)
        r.skip(16)?;

        let has_vcolors = r.read_u8()? != 0;
        let mut colors = Vec::with_capacity(nverts);
        if has_vcolors {
            for _ in 0..nverts {
                let cr = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                let cg = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                let cb = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                let ca = (r.read_f32()?.clamp(0.0, 1.0) * 255.0) as u8;
                colors.push([cr, cg, cb, ca]);
            }
        } else {
            colors.resize(nverts, [255, 255, 255, 255]);
        }

        let uv_sets = (bs_vec_flags & 0x003F) as usize;
        let mut uvs = Vec::with_capacity(nverts);
        if uv_sets > 0 {
            for _ in 0..nverts {
                uvs.push(Vec2::new(r.read_f32()?, r.read_f32()?));
            }
            if uv_sets > 1 {
                r.skip((uv_sets - 1) * nverts * 8)?;
            }
        } else {
            uvs.resize(nverts, Vec2::ZERO);
        }

        let _cons_flags = r.read_u16()?;
        let _add_data = r.read_i32()?;

        let mut indices = Vec::new();
        if is_strips {
            let _ntris = r.read_u16()?;
            let nstrips = r.read_u16()? as usize;
            let mut strip_lens = Vec::with_capacity(nstrips);
            for _ in 0..nstrips {
                strip_lens.push(r.read_u16()? as usize);
            }
            let has_points = r.read_u8()? != 0;
            if has_points {
                for len in strip_lens {
                    let mut strip = Vec::with_capacity(len);
                    for _ in 0..len {
                        strip.push(r.read_u16()? as u32);
                    }
                    for i in 0..len.saturating_sub(2) {
                        let (a, b, c) = if i % 2 == 0 {
                            (strip[i], strip[i + 1], strip[i + 2])
                        } else {
                            (strip[i], strip[i + 2], strip[i + 1])
                        };
                        if a != b
                            && b != c
                            && a != c
                            && (a as usize) < nverts
                            && (b as usize) < nverts
                            && (c as usize) < nverts
                        {
                            indices.push(a);
                            indices.push(b);
                            indices.push(c);
                        }
                    }
                }
            }
        } else {
            let ntris = r.read_u16()? as usize;
            let _ntri_points = r.read_u32()?;
            let has_tris = r.read_u8()? != 0;
            if has_tris {
                indices.reserve(ntris * 3);
                for _ in 0..ntris {
                    let a = r.read_u16()? as u32;
                    let b = r.read_u16()? as u32;
                    let c = r.read_u16()? as u32;
                    if a != b
                        && b != c
                        && a != c
                        && (a as usize) < nverts
                        && (b as usize) < nverts
                        && (c as usize) < nverts
                    {
                        indices.push(a);
                        indices.push(b);
                        indices.push(c);
                    }
                }
            }
        }

        // If the NIF didn't carry vertex normals, compute smooth face-averaged normals.
        if !has_normals && !positions.is_empty() && !indices.is_empty() {
            let mut accum = vec![Vec3::ZERO; nverts];
            for tri in indices.chunks_exact(3) {
                let p0 = positions[tri[0] as usize];
                let p1 = positions[tri[1] as usize];
                let p2 = positions[tri[2] as usize];
                let fnrm = p1.sub(p0).cross(p2.sub(p0));
                accum[tri[0] as usize] = accum[tri[0] as usize].add(fnrm);
                accum[tri[1] as usize] = accum[tri[1] as usize].add(fnrm);
                accum[tri[2] as usize] = accum[tri[2] as usize].add(fnrm);
            }
            for (dst, acc) in normals.iter_mut().zip(accum.into_iter()) {
                *dst = acc.normalize_or_z();
            }
        }

        Ok(ParsedGeomData {
            positions,
            normals,
            uvs,
            colors,
            has_vcolors,
            indices,
        })
    }

    fn parse_bs_pp_shader(&self, idx: usize) -> Result<ParsedShaderProp> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let _flags = r.read_u16()?;
        let shader_type = r.read_u32()?;
        let shader_flags = r.read_u32()?;
        let shader_flags_2 = r.read_u32()?;
        let raw_envmap_scale = r.read_f32()?;

        // Verified FNV (uver2=34) layout has unk_int (u32) before texture_set (i32),
        // while some variants omit unk_int. Inspect both candidates against block types.
        let cand_a = if r.remaining() >= 4 {
            r.read_i32()?
        } else {
            -1
        };
        let cand_b = if r.remaining() >= 4 {
            r.read_i32()?
        } else {
            -1
        };

        let tex_set_idx = if self.is_texture_set_block(cand_b) {
            cand_b
        } else if self.is_texture_set_block(cand_a) {
            cand_a
        } else {
            -1
        };

        let slots = if tex_set_idx >= 0 {
            self.parse_texture_set_slots(tex_set_idx as usize)
                .unwrap_or_default()
        } else {
            Default::default()
        };

        // Slot 2 on `SHADER_SKIN` (14) / FaceGen is a subsurface skin tint (`*_sk.dds`), not a glow map.
        let is_skin_shader = shader_type == SHADER_TYPE_SKIN || (shader_flags & SF_FACEGEN) != 0;
        let glow_map = if !is_skin_shader {
            slots[2].clone().filter(|p| !p.ends_with("_sk.dds"))
        } else {
            None
        };
        let has_env = (shader_flags & (SF_ENVIRONMENT_MAPPING | SF_WINDOW_ENVIRONMENT_MAPPING)) != 0
            || slots[4].is_some()
            || slots[5].is_some();
        let envmap_scale = if has_env && raw_envmap_scale.is_finite() {
            raw_envmap_scale.clamp(0.0, 4.0)
        } else {
            0.0
        };
        let has_glow_map = glow_map.is_some() || (shader_flags_2 & SF2_GLOW_MAP) != 0;

        Ok(ParsedShaderProp {
            diffuse: slots[0].clone(),
            normal_map: slots[1].clone(),
            glow_map,
            env_map: slots[4].clone(),
            env_mask: slots[5].clone(),
            envmap_scale,
            shader_flags,
            has_glow_map,
            is_skin: is_skin_shader,
            double_sided: (shader_flags_2 & SF2_DOUBLE_SIDED) != 0,
            use_vertex_colors: (shader_flags_2 & SF2_VERTEX_COLORS) != 0
                || (shader_flags & SF_VERTEX_COLORS) != 0,
            is_water_or_emissive_skip: false,
        })
    }

    fn is_texture_set_block(&self, idx: i32) -> bool {
        idx >= 0
            && (idx as usize) < self.block_slices.len()
            && self.block_type(idx as usize) == "BSShaderTextureSet"
    }

    fn parse_texture_set_slots(&self, idx: usize) -> Result<[Option<String>; 6]> {
        let mut r = Reader::new(self.block_slices[idx]);
        let count = r.read_i32()?;
        let mut slots: [Option<String>; 6] = Default::default();
        if count <= 0 {
            return Ok(slots);
        }
        let n = (count as usize).min(6);
        for slot in slots.iter_mut().take(n) {
            if r.remaining() < 4 {
                break;
            }
            if let Ok(raw) = r.read_sized_string() {
                *slot = clean_texture_path(&raw);
            } else {
                break;
            }
        }
        Ok(slots)
    }

    fn parse_bs_no_lighting_shader(&self, idx: usize) -> Result<ParsedShaderProp> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let _flags = r.read_u16()?;
        let _shader_type = r.read_u32()?;
        let shader_flags = r.read_u32()?;
        let shader_flags_2 = r.read_u32()?;
        let _envmap_scale = r.read_f32()?;

        // Save position to try with unk_int (u32) first, then without.
        let saved_pos = r.pos;
        let mut diffuse = None;
        if r.remaining() >= 8 {
            let _unk_int = r.read_u32()?;
            if let Ok(s) = r.read_sized_string() {
                if let Some(p) = clean_texture_path(&s) {
                    diffuse = Some(p);
                }
            }
        }
        if diffuse.is_none() {
            r.pos = saved_pos;
            if let Ok(s) = r.read_sized_string() {
                diffuse = clean_texture_path(&s);
            }
        }

        Ok(ParsedShaderProp {
            diffuse,
            shader_flags,
            double_sided: (shader_flags_2 & SF2_DOUBLE_SIDED) != 0,
            use_vertex_colors: (shader_flags_2 & SF2_VERTEX_COLORS) != 0
                || (shader_flags & SF_VERTEX_COLORS) != 0,
            is_water_or_emissive_skip: false,
            ..Default::default()
        })
    }

    fn parse_ni_texturing_prop(&self, idx: usize) -> Result<Option<String>> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let _apply_mode = r.read_u32()?;
        let tex_count = r.read_u32()?;
        if tex_count == 0 {
            return Ok(None);
        }
        let has_base = r.read_u8()? != 0;
        if !has_base {
            return Ok(None);
        }
        let source_idx = r.read_i32()?;
        if source_idx < 0 || (source_idx as usize) >= self.block_slices.len() {
            return Ok(None);
        }
        if self.block_type(source_idx as usize) != "NiSourceTexture" {
            return Ok(None);
        }
        let mut sr = Reader::new(self.block_slices[source_idx as usize]);
        let _sname = self.read_object_net(&mut sr)?;
        let use_external = sr.read_u8()? != 0;
        if !use_external {
            return Ok(None);
        }
        // In 20.2.0.7 file_name is a string table index (i32).
        let file_idx = sr.read_i32()?;
        let s = self.resolve_string(file_idx);
        Ok(clean_texture_path(&s))
    }

    fn parse_alpha_prop(&self, idx: usize) -> Result<NifAlphaMode> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        let flags = r.read_u16()?;
        let threshold = r.read_u8()?;
        let blend = (flags & ALPHA_FLAG_BLEND) != 0;
        let test = (flags & ALPHA_FLAG_TEST) != 0;
        let dst_blend = (flags >> 5) & 0xF;
        if blend && dst_blend == 0 && (!test || threshold <= 64) {
            // Gamebryo dst_blend == 0 corresponds to GL_ONE (additive glow / screen glare /
            // light beams / impact forcefields). VFX meshes frequently also enable alpha test
            // with a tiny threshold (e.g. 2) solely to discard near-zero pixels; keep Additive
            // blending rather than turning them into opaque cutouts.
            Ok(NifAlphaMode::Additive)
        } else if test && (threshold > 0 || !blend) {
            Ok(NifAlphaMode::AlphaTest(threshold.max(1)))
        } else if blend && dst_blend == 0 {
            Ok(NifAlphaMode::Additive)
        } else if blend {
            Ok(NifAlphaMode::AlphaBlend)
        } else {
            Ok(NifAlphaMode::Opaque)
        }
    }

    fn parse_ni_material(&self, idx: usize) -> Result<ParsedMaterialProp> {
        let mut r = Reader::new(self.block_slices[idx]);
        let _name = self.read_object_net(&mut r)?;
        // In FO3/FNV (user_version == 11 && user_version_2 > 21), ambient & diffuse RGB are omitted.
        if !(self.user_version == 11 && self.user_version_2 > 21) {
            r.skip(24)?;
        }
        let sr = r.read_f32()?;
        let sg = r.read_f32()?;
        let sb = r.read_f32()?;
        let er = r.read_f32()?;
        let eg = r.read_f32()?;
        let eb = r.read_f32()?;
        let gloss = r.read_f32()?;
        let alpha = r.read_f32()?;
        let clamp_c = |v: f32, hi: f32| if v.is_finite() { v.clamp(0.0, hi) } else { 0.0 };
        Ok(ParsedMaterialProp {
            specular_color: [clamp_c(sr, 1.0), clamp_c(sg, 1.0), clamp_c(sb, 1.0)],
            emissive_color: [clamp_c(er, 2.0), clamp_c(eg, 2.0), clamp_c(eb, 2.0)],
            glossiness: if gloss.is_finite() && gloss > 0.5 {
                gloss.clamp(1.0, 256.0)
            } else {
                16.0
            },
            alpha: if alpha.is_finite() {
                alpha.clamp(0.0, 1.0)
            } else {
                1.0
            },
        })
    }

    fn parse_stencil_is_double_sided(&self, idx: usize) -> bool {
        let mut r = Reader::new(self.block_slices[idx]);
        if self.read_object_net(&mut r).is_err() {
            return false;
        }
        // NiStencilProperty in 20.2.0.7: flags: u16 (bits 10..11 = draw mode; 3 = DRAW_BOTH)
        if let Ok(flags) = r.read_u16() {
            let draw_mode = (flags >> 10) & 0x3;
            return draw_mode == 3;
        }
        false
    }
}

fn clean_texture_path(raw: &str) -> Option<String> {
    let norm = normalize_vfs_path(raw);
    if norm.is_empty() || !norm.ends_with(".dds") {
        return None;
    }
    if norm.starts_with("textures\\") {
        Some(norm)
    } else {
        Some(format!("textures\\{norm}"))
    }
}

fn is_editor_marker(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("editormarker")
        || lower == "marker"
        || lower.starts_with("marker:")
        || lower.starts_with("marker_")
        || lower.contains("collisionmarker")
        || lower.contains("furnituremarker")
        || lower.contains("invmarker")
        || lower == "bsbound"
        || lower.starts_with("bsbound:")
        || lower == "collision"
}

fn is_gore_or_helper_mesh(name: &str, actor_part: bool) -> bool {
    if name.is_empty() {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("meatcap")
        || lower.contains("bodycap")
        || lower.contains("limbcap")
        || lower.contains("meatneck")
        || lower.contains("meathead")
        // On a static NIF, ## can be a visible surface addressed by SwapTexture.
        || (actor_part && lower.starts_with("##"))
}

fn is_creature_head_bone(name_lower: &str) -> bool {
    let matches_head = name_lower.contains("head")
        || name_lower.contains("turret")
        || name_lower == "eye"
        || name_lower.ends_with(" eye")
        || name_lower.contains("eyeball");
    if !matches_head {
        return false;
    }
    !(name_lower.contains("tail")
        || name_lower.contains("leg")
        || name_lower.contains("wing")
        || name_lower.contains("arm")
        || name_lower.contains("foot")
        || name_lower.contains("hand")
        || name_lower.contains("thigh")
        || name_lower.contains("calf")
        || name_lower.contains("weapon")
        || name_lower.contains("camera")
        || name_lower.contains("projectile")
        || name_lower.contains("forehead")
        || name_lower.contains("nonaccum"))
}

#[derive(Clone, Copy)]
struct HavokAffine {
    /// Column-vector linear part (`p' = mat * p + trans`, in Havok units).
    mat: Mat3,
    trans: Vec3,
}

impl HavokAffine {
    const IDENTITY: Self = Self {
        mat: Mat3::IDENTITY,
        trans: Vec3::ZERO,
    };

    #[inline]
    fn transform_point(&self, p: Vec3) -> Vec3 {
        self.mat.mul_vec3(p).add(self.trans)
    }

    #[inline]
    fn combine(&self, child: &Self) -> Self {
        Self {
            mat: self.mat.mul_mat3(&child.mat),
            trans: self.mat.mul_vec3(child.trans).add(self.trans),
        }
    }

    #[inline]
    fn det(&self) -> f32 {
        let m = &self.mat.m;
        m[0] * (m[4] * m[8] - m[5] * m[7])
            - m[1] * (m[3] * m[8] - m[5] * m[6])
            + m[2] * (m[3] * m[7] - m[4] * m[6])
    }
}

#[inline]
fn vec3_is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

#[inline]
fn push_havok_tri(
    v0_hk: Vec3,
    v1_hk: Vec3,
    v2_hk: Vec3,
    hk_xf: &HavokAffine,
    node_xf: &Transform,
    flip_winding: bool,
    layer: u8,
    material: u8,
    out: &mut Vec<NifCollisionTri>,
) {
    let p0 = node_xf.transform_point(hk_xf.transform_point(v0_hk).scale(HAVOK_TO_NIF));
    let p1 = node_xf.transform_point(hk_xf.transform_point(v1_hk).scale(HAVOK_TO_NIF));
    let p2 = node_xf.transform_point(hk_xf.transform_point(v2_hk).scale(HAVOK_TO_NIF));
    if !(vec3_is_finite(p0) && vec3_is_finite(p1) && vec3_is_finite(p2)) {
        return;
    }
    const MAX_COORD: f32 = 1.0e6;
    if p0.x.abs() > MAX_COORD
        || p0.y.abs() > MAX_COORD
        || p0.z.abs() > MAX_COORD
        || p1.x.abs() > MAX_COORD
        || p1.y.abs() > MAX_COORD
        || p1.z.abs() > MAX_COORD
        || p2.x.abs() > MAX_COORD
        || p2.y.abs() > MAX_COORD
        || p2.z.abs() > MAX_COORD
    {
        return;
    }
    let (a, b, c) = if flip_winding { (p0, p2, p1) } else { (p0, p1, p2) };
    let cross = b.sub(a).cross(c.sub(a));
    if !cross.length_sq().is_finite() || cross.length_sq() < 1e-4 {
        return;
    }
    out.push(NifCollisionTri {
        verts: [a, b, c],
        layer,
        material,
    });
}

impl<'a> NifContext<'a> {
    #[allow(clippy::too_many_arguments)]
    fn walk_collision_and_markers(
        &self,
        idx: usize,
        parent_xform: Transform,
        is_root: bool,
        visited: &mut [bool],
        has_bhk: &mut bool,
        out_tris: &mut Vec<NifCollisionTri>,
        out_markers: &mut Vec<NifFurnitureMarker>,
    ) {
        if idx >= self.block_slices.len() || visited[idx] {
            return;
        }
        visited[idx] = true;
        let btype = self.block_type(idx);
        if is_node_block_type(btype) {
            let Ok(node) = self.parse_node(
                idx,
                matches!(btype, "NiSwitchNode" | "NiLODNode" | "BSRangeNode"),
            ) else {
                return;
            };
            let world_xform = if is_root {
                parent_xform
            } else {
                parent_xform.combine(&node.header.transform)
            };
            self.extract_furniture_markers(&node.header.extra_data, &world_xform, out_markers);
            if node.header.collision >= 0 {
                self.parse_collision_object(
                    node.header.collision as usize,
                    &world_xform,
                    has_bhk,
                    out_tris,
                );
            }
            if node.is_switch_or_lod {
                if let Some(&child) = node
                    .children
                    .iter()
                    .find(|&&c| c >= 0 && (c as usize) < self.block_slices.len())
                {
                    self.walk_collision_and_markers(
                        child as usize,
                        world_xform,
                        false,
                        visited,
                        has_bhk,
                        out_tris,
                        out_markers,
                    );
                }
            } else {
                for child in node.children {
                    if child >= 0 {
                        self.walk_collision_and_markers(
                            child as usize,
                            world_xform,
                            false,
                            visited,
                            has_bhk,
                            out_tris,
                            out_markers,
                        );
                    }
                }
            }
        } else if matches!(btype, "NiTriStrips" | "NiTriShape" | "BSSegmentedTriShape") {
            let Ok(geom) = self.parse_geom(idx) else {
                return;
            };
            let world_xform = if is_root {
                parent_xform
            } else {
                parent_xform.combine(&geom.header.transform)
            };
            self.extract_furniture_markers(&geom.header.extra_data, &world_xform, out_markers);
            if geom.header.collision >= 0 {
                self.parse_collision_object(
                    geom.header.collision as usize,
                    &world_xform,
                    has_bhk,
                    out_tris,
                );
            }
        }
    }

    fn extract_furniture_markers(
        &self,
        extra_data: &[i32],
        world_xform: &Transform,
        out: &mut Vec<NifFurnitureMarker>,
    ) {
        for &ex in extra_data {
            if ex < 0 || (ex as usize) >= self.block_slices.len() {
                continue;
            }
            let eidx = ex as usize;
            if self.block_type(eidx) != "BSFurnitureMarker" {
                continue;
            }
            let mut r = Reader::new(self.block_slices[eidx]);
            let Ok(_name_idx) = r.read_i32() else {
                continue;
            };
            let Ok(num_pos) = r.read_u32() else {
                continue;
            };
            for _ in 0..(num_pos as usize).min(64) {
                let (Ok(ox), Ok(oy), Ok(oz), Ok(ori), Ok(p1), Ok(p2)) = (
                    r.read_f32(),
                    r.read_f32(),
                    r.read_f32(),
                    r.read_i16(),
                    r.read_u8(),
                    r.read_u8(),
                ) else {
                    break;
                };
                let offset = world_xform.transform_point(Vec3::new(ox, oy, oz));
                if vec3_is_finite(offset) {
                    out.push(NifFurnitureMarker {
                        offset,
                        orientation_rad: (ori as f32) * 0.001,
                        pos_ref_1: p1,
                        pos_ref_2: p2,
                    });
                }
            }
        }
    }

    fn parse_collision_object(
        &self,
        idx: usize,
        node_xf: &Transform,
        has_bhk: &mut bool,
        out: &mut Vec<NifCollisionTri>,
    ) {
        if idx >= self.block_slices.len() {
            return;
        }
        let btype = self.block_type(idx);
        if !matches!(
            btype,
            "bhkCollisionObject"
                | "bhkPCollisionObject"
                | "bhkSPCollisionObject"
                | "bhkBlendCollisionObject"
        ) {
            return;
        }
        let mut r = Reader::new(self.block_slices[idx]);
        let (Ok(_target), Ok(flags), Ok(body_ref)) = (r.read_i32(), r.read_u16(), r.read_i32())
        else {
            return;
        };
        if (flags & 0x0001) == 0 || body_ref < 0 {
            return;
        }
        let bidx = body_ref as usize;
        if bidx >= self.block_slices.len() {
            return;
        }
        let body_type = self.block_type(bidx);
        let apply_body_xform = match body_type {
            "bhkRigidBody" => false,
            "bhkRigidBodyT" => true,
            _ => return, // Skip bhkSimpleShapePhantom (triggers/volumes)
        };
        let buf = self.block_slices[bidx];
        if buf.len() < 84 {
            return;
        }
        let shape_ref = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let layer = buf[4];
        if shape_ref < 0 {
            return;
        }
        *has_bhk = true;
        let hk_xf = if apply_body_xform {
            let tx = f32::from_le_bytes([buf[52], buf[53], buf[54], buf[55]]);
            let ty = f32::from_le_bytes([buf[56], buf[57], buf[58], buf[59]]);
            let tz = f32::from_le_bytes([buf[60], buf[61], buf[62], buf[63]]);
            // Havok quaternion layout is (x, y, z, w) (distinct from NIF's (w, x, y, z)).
            let rx = f32::from_le_bytes([buf[68], buf[69], buf[70], buf[71]]);
            let ry = f32::from_le_bytes([buf[72], buf[73], buf[74], buf[75]]);
            let rz = f32::from_le_bytes([buf[76], buf[77], buf[78], buf[79]]);
            let rw = f32::from_le_bytes([buf[80], buf[81], buf[82], buf[83]]);
            let trans = if tx.is_finite() && ty.is_finite() && tz.is_finite() {
                Vec3::new(tx, ty, tz)
            } else {
                Vec3::ZERO
            };
            let mat = Quat::new(rw, rx, ry, rz).normalize().to_mat3();
            HavokAffine { mat, trans }
        } else {
            HavokAffine::IDENTITY
        };
        self.emit_bhk_shape(shape_ref as usize, &hk_xf, node_xf, layer, 0, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_bhk_shape(
        &self,
        idx: usize,
        hk_xf: &HavokAffine,
        node_xf: &Transform,
        default_layer: u8,
        depth: u8,
        out: &mut Vec<NifCollisionTri>,
    ) {
        if depth > 16 || idx >= self.block_slices.len() {
            return;
        }
        let btype = self.block_type(idx);
        let buf = self.block_slices[idx];
        let flip = (hk_xf.det() * node_xf.scale) < 0.0;
        match btype {
            "bhkMoppBvTreeShape" => {
                if buf.len() >= 4 {
                    let child = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                    if child >= 0 {
                        self.emit_bhk_shape(
                            child as usize,
                            hk_xf,
                            node_xf,
                            default_layer,
                            depth + 1,
                            out,
                        );
                    }
                }
            }
            "bhkListShape" => {
                let mut r = Reader::new(buf);
                let Ok(n) = r.read_u32() else {
                    return;
                };
                for _ in 0..(n as usize).min(256) {
                    let Ok(child) = r.read_i32() else {
                        break;
                    };
                    if child >= 0 {
                        self.emit_bhk_shape(
                            child as usize,
                            hk_xf,
                            node_xf,
                            default_layer,
                            depth + 1,
                            out,
                        );
                    }
                }
            }
            "bhkConvexTransformShape" | "bhkTransformShape" => {
                if buf.len() < 84 {
                    return;
                }
                let child = i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
                if child < 0 {
                    return;
                }
                let mut m = [0.0f32; 16];
                for i in 0..16 {
                    let o = 20 + i * 4;
                    m[i] = f32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
                    if !m[i].is_finite() {
                        return;
                    }
                }
                // Column-major 4x4 (row-vector p * M): rows 0..2 are basis columns, row 3 is translation.
                let mut c0 = Vec3::new(m[0], m[1], m[2]);
                let mut c1 = Vec3::new(m[4], m[5], m[6]);
                let mut c2 = Vec3::new(m[8], m[9], m[10]);
                let trans = Vec3::new(m[12], m[13], m[14]);
                if btype == "bhkTransformShape" {
                    // Some FNV exports baked a ~1/7 Havok scale into hkpTransformShape's rigid 3x3.
                    let l0 = c0.length();
                    let l1 = c1.length();
                    let l2 = c2.length();
                    let shrunk = (0.05..=0.25).contains(&l0)
                        && (0.05..=0.25).contains(&l1)
                        && (0.05..=0.25).contains(&l2);
                    if shrunk {
                        if trans.length() > 500.0 {
                            // Guard known malformed exporter block (e.g. >3500u offset on shrunk rigid transform).
                            return;
                        }
                        c0 = c0.scale(1.0 / l0);
                        c1 = c1.scale(1.0 / l1);
                        c2 = c2.scale(1.0 / l2);
                    }
                }
                let mat = Mat3::from_rows([c0.x, c1.x, c2.x, c0.y, c1.y, c2.y, c0.z, c1.z, c2.z]);
                let combined = hk_xf.combine(&HavokAffine { mat, trans });
                self.emit_bhk_shape(
                    child as usize,
                    &combined,
                    node_xf,
                    default_layer,
                    depth + 1,
                    out,
                );
            }
            "bhkBoxShape" => {
                if buf.len() < 28 {
                    return;
                }
                let mat = (u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) & 0xFF) as u8;
                let hx = f32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
                let hy = f32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
                let hz = f32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
                if !(hx.is_finite() && hy.is_finite() && hz.is_finite())
                    || hx <= 0.0
                    || hy <= 0.0
                    || hz <= 0.0
                {
                    return;
                }
                emit_havok_box(
                    Vec3::new(-hx, -hy, -hz),
                    Vec3::new(hx, hy, hz),
                    hk_xf,
                    node_xf,
                    flip,
                    default_layer,
                    mat,
                    out,
                );
            }
            "bhkSphereShape" => {
                if buf.len() < 8 {
                    return;
                }
                let mat = (u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) & 0xFF) as u8;
                let rad = f32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                if !rad.is_finite() || rad <= 1e-4 {
                    return;
                }
                emit_havok_sphere(Vec3::ZERO, rad, hk_xf, node_xf, flip, default_layer, mat, out);
            }
            "bhkCapsuleShape" => {
                if buf.len() < 44 {
                    return;
                }
                let mat = (u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) & 0xFF) as u8;
                let rad = f32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
                let p1 = Vec3::new(
                    f32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]),
                    f32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]),
                    f32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]),
                );
                let p2 = Vec3::new(
                    f32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]),
                    f32::from_le_bytes([buf[36], buf[37], buf[38], buf[39]]),
                    f32::from_le_bytes([buf[40], buf[41], buf[42], buf[43]]),
                );
                if !rad.is_finite() || rad <= 1e-4 || !vec3_is_finite(p1) || !vec3_is_finite(p2) {
                    return;
                }
                emit_havok_capsule(p1, p2, rad, hk_xf, node_xf, flip, default_layer, mat, out);
            }
            "bhkConvexVerticesShape" => {
                if buf.len() < 36 {
                    return;
                }
                let mat = (u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) & 0xFF) as u8;
                let mut r = Reader::new(&buf[32..]);
                let Ok(nverts) = r.read_u32() else {
                    return;
                };
                let nverts = (nverts as usize).min(2048);
                let mut verts = Vec::with_capacity(nverts);
                let mut vmin = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
                let mut vmax = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
                for _ in 0..nverts {
                    let (Ok(x), Ok(y), Ok(z), Ok(_w)) =
                        (r.read_f32(), r.read_f32(), r.read_f32(), r.read_f32())
                    else {
                        return;
                    };
                    let v = Vec3::new(x, y, z);
                    if vec3_is_finite(v) {
                        vmin = vmin.min(v);
                        vmax = vmax.max(v);
                        verts.push(v);
                    }
                }
                if verts.is_empty() {
                    return;
                }
                let mut planes: Vec<(Vec3, f32)> = Vec::new();
                if let Ok(nnorms) = r.read_u32() {
                    let nnorms = (nnorms as usize).min(2048);
                    for _ in 0..nnorms {
                        let (Ok(nx), Ok(ny), Ok(nz), Ok(d)) =
                            (r.read_f32(), r.read_f32(), r.read_f32(), r.read_f32())
                        else {
                            break;
                        };
                        let n = Vec3::new(nx, ny, nz);
                        let nl = n.length();
                        if nl > 1e-4 && d.is_finite() {
                            planes.push((n.scale(1.0 / nl), d / nl));
                        }
                    }
                }
                let before = out.len();
                if planes.len() >= 4 {
                    emit_convex_from_planes(
                        &planes,
                        vmin,
                        vmax,
                        hk_xf,
                        node_xf,
                        flip,
                        default_layer,
                        mat,
                        out,
                    );
                }
                if out.len() == before {
                    emit_havok_box(vmin, vmax, hk_xf, node_xf, flip, default_layer, mat, out);
                }
            }
            "bhkPackedNiTriStripsShape" => {
                if buf.len() < 56 {
                    return;
                }
                let sx = f32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
                let sy = f32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
                let sz = f32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
                let data_ref = i32::from_le_bytes([buf[52], buf[53], buf[54], buf[55]]);
                if data_ref < 0 {
                    return;
                }
                let scale_mat = if sx.is_finite()
                    && sy.is_finite()
                    && sz.is_finite()
                    && sx.abs() > 1e-4
                    && sy.abs() > 1e-4
                    && sz.abs() > 1e-4
                {
                    Mat3::from_rows([sx, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, sz])
                } else {
                    Mat3::IDENTITY
                };
                let combined = hk_xf.combine(&HavokAffine {
                    mat: scale_mat,
                    trans: Vec3::ZERO,
                });
                self.emit_packed_strips_data(
                    data_ref as usize,
                    &combined,
                    node_xf,
                    default_layer,
                    out,
                );
            }
            _ => {}
        }
    }

    fn emit_packed_strips_data(
        &self,
        idx: usize,
        hk_xf: &HavokAffine,
        node_xf: &Transform,
        default_layer: u8,
        out: &mut Vec<NifCollisionTri>,
    ) {
        if idx >= self.block_slices.len() || self.block_type(idx) != "hkPackedNiTriStripsData" {
            return;
        }
        let mut r = Reader::new(self.block_slices[idx]);
        let Ok(ntri) = r.read_u32() else {
            return;
        };
        let ntri = ntri as usize;
        if ntri == 0 || ntri.saturating_mul(8) > r.remaining() {
            return;
        }
        let mut tris = Vec::with_capacity(ntri);
        for _ in 0..ntri {
            let (Ok(v0), Ok(v1), Ok(v2), Ok(_weld)) =
                (r.read_u16(), r.read_u16(), r.read_u16(), r.read_u16())
            else {
                return;
            };
            tris.push([v0 as usize, v1 as usize, v2 as usize]);
        }
        let (Ok(nvert), Ok(compressed)) = (r.read_u32(), r.read_u8()) else {
            return;
        };
        if compressed != 0 {
            return;
        }
        let nvert = nvert as usize;
        if nvert == 0 || nvert.saturating_mul(12) > r.remaining() {
            return;
        }
        let mut verts = Vec::with_capacity(nvert);
        for _ in 0..nvert {
            let (Ok(x), Ok(y), Ok(z)) = (r.read_f32(), r.read_f32(), r.read_f32()) else {
                return;
            };
            verts.push(Vec3::new(x, y, z));
        }
        // Optional per-subshape (cumulative_vert_end, layer, material) ranges.
        let mut subshapes: Vec<(usize, u8, u8)> = Vec::new();
        if r.remaining() >= 2 {
            if let Ok(nsub) = r.read_u16() {
                let mut accum = 0usize;
                for _ in 0..(nsub as usize).min(1024) {
                    if r.remaining() < 12 {
                        break;
                    }
                    let (Ok(sl), Ok(_cf), Ok(_sf), Ok(snv), Ok(smat)) = (
                        r.read_u8(),
                        r.read_u8(),
                        r.read_u16(),
                        r.read_u32(),
                        r.read_u32(),
                    ) else {
                        break;
                    };
                    accum = accum.saturating_add(snv as usize);
                    subshapes.push((accum, sl, (smat & 0xFF) as u8));
                }
            }
        }
        let flip = (hk_xf.det() * node_xf.scale) < 0.0;
        out.reserve(tris.len());
        for [i0, i1, i2] in tris {
            if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
                continue;
            }
            let (layer, mat) = subshapes
                .iter()
                .find(|&&(end, _, _)| i0 < end)
                .map(|&(_, l, m)| (l, m))
                .unwrap_or((default_layer, 0));
            push_havok_tri(
                verts[i0],
                verts[i1],
                verts[i2],
                hk_xf,
                node_xf,
                flip,
                layer,
                mat,
                out,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_havok_box(
    mn: Vec3,
    mx: Vec3,
    hk_xf: &HavokAffine,
    node_xf: &Transform,
    flip: bool,
    layer: u8,
    mat: u8,
    out: &mut Vec<NifCollisionTri>,
) {
    let c = [
        Vec3::new(mn.x, mn.y, mn.z), // 0
        Vec3::new(mx.x, mn.y, mn.z), // 1
        Vec3::new(mx.x, mx.y, mn.z), // 2
        Vec3::new(mn.x, mx.y, mn.z), // 3
        Vec3::new(mn.x, mn.y, mx.z), // 4
        Vec3::new(mx.x, mn.y, mx.z), // 5
        Vec3::new(mx.x, mx.y, mx.z), // 6
        Vec3::new(mn.x, mx.y, mx.z), // 7
    ];
    // Outward-facing CCW triangles for each of the 6 faces.
    const FACES: [[usize; 3]; 12] = [
        [4, 5, 6], [4, 6, 7], // +Z
        [0, 2, 1], [0, 3, 2], // -Z
        [1, 2, 6], [1, 6, 5], // +X
        [0, 4, 7], [0, 7, 3], // -X
        [3, 7, 6], [3, 6, 2], // +Y
        [0, 1, 5], [0, 5, 4], // -Y
    ];
    for [a, b, d] in FACES {
        push_havok_tri(c[a], c[b], c[d], hk_xf, node_xf, flip, layer, mat, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_havok_sphere(
    center: Vec3,
    radius: f32,
    hk_xf: &HavokAffine,
    node_xf: &Transform,
    flip: bool,
    layer: u8,
    mat: u8,
    out: &mut Vec<NifCollisionTri>,
) {
    // 1-level subdivided octahedron (32 outward CCW tris) with exact ±radius axis extrema.
    const OCT_V: [Vec3; 6] = [
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(-1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, -1.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(0.0, 0.0, -1.0),
    ];
    const OCT_F: [[usize; 3]; 8] = [
        [0, 2, 4], [2, 1, 4], [1, 3, 4], [3, 0, 4],
        [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5],
    ];
    for [ia, ib, ic] in OCT_F {
        let a = OCT_V[ia];
        let b = OCT_V[ib];
        let c = OCT_V[ic];
        let ab = a.add(b).normalize_or_z();
        let bc = b.add(c).normalize_or_z();
        let ca = c.add(a).normalize_or_z();
        for [u, v, w] in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
            push_havok_tri(
                center.add(u.scale(radius)),
                center.add(v.scale(radius)),
                center.add(w.scale(radius)),
                hk_xf,
                node_xf,
                flip,
                layer,
                mat,
                out,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_havok_capsule(
    p1: Vec3,
    p2: Vec3,
    radius: f32,
    hk_xf: &HavokAffine,
    node_xf: &Transform,
    flip: bool,
    layer: u8,
    mat: u8,
    out: &mut Vec<NifCollisionTri>,
) {
    let axis = p2.sub(p1);
    let len = axis.length();
    if len < 1e-4 {
        emit_havok_sphere(p1, radius, hk_xf, node_xf, flip, layer, mat, out);
        return;
    }
    let dir = axis.scale(1.0 / len);
    let helper = if dir.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
    let u = helper.cross(dir).normalize_or_z();
    let v = dir.cross(u).normalize_or_z();
    const SEGS: usize = 8;
    let mut ring1 = [Vec3::ZERO; SEGS];
    let mut ring2 = [Vec3::ZERO; SEGS];
    for i in 0..SEGS {
        let ang = (i as f32) * (std::f32::consts::TAU / SEGS as f32);
        let (s, c) = ang.sin_cos();
        let radial = u.scale(c * radius).add(v.scale(s * radius));
        ring1[i] = p1.add(radial);
        ring2[i] = p2.add(radial);
    }
    let tip1 = p1.sub(dir.scale(radius));
    let tip2 = p2.add(dir.scale(radius));
    for i in 0..SEGS {
        let j = (i + 1) % SEGS;
        push_havok_tri(ring1[i], ring1[j], ring2[j], hk_xf, node_xf, flip, layer, mat, out);
        push_havok_tri(ring1[i], ring2[j], ring2[i], hk_xf, node_xf, flip, layer, mat, out);
        push_havok_tri(ring1[j], ring1[i], tip1, hk_xf, node_xf, flip, layer, mat, out);
        push_havok_tri(ring2[i], ring2[j], tip2, hk_xf, node_xf, flip, layer, mat, out);
    }
}

/// Build an exact outward-CCW triangle mesh from convex half-space planes `n.dot(p) + d <= 0`
/// using 3D Sutherland-Hodgman polygon clipping.
#[allow(clippy::too_many_arguments)]
fn emit_convex_from_planes(
    raw_planes: &[(Vec3, f32)],
    vmin: Vec3,
    vmax: Vec3,
    hk_xf: &HavokAffine,
    node_xf: &Transform,
    flip: bool,
    layer: u8,
    mat: u8,
    out: &mut Vec<NifCollisionTri>,
) {
    // Deduplicate nearly-identical planes to avoid duplicate coplanar faces.
    let mut planes: Vec<(Vec3, f32)> = Vec::with_capacity(raw_planes.len().min(64));
    for &(n, d) in raw_planes {
        if let Some(existing) = planes
            .iter_mut()
            .find(|(en, _)| en.dot(n) > 0.9998)
        {
            // Keep the tighter half-space (`n.p + d <= 0` => larger `d` is tighter).
            if d > existing.1 {
                *existing = (n, d);
            }
        } else {
            planes.push((n, d));
            if planes.len() >= 128 {
                break;
            }
        }
    }
    let span = vmax.sub(vmin).length().max(1.0) * 4.0;
    const EPS: f32 = 1e-3;
    let mut poly: Vec<Vec3> = Vec::with_capacity(16);
    let mut next: Vec<Vec3> = Vec::with_capacity(16);
    for (i, &(ni, di)) in planes.iter().enumerate() {
        let origin = ni.scale(-di);
        let helper = if ni.z.abs() < 0.9 { Vec3::Z } else { Vec3::X };
        let u = helper.cross(ni).normalize_or_z().scale(span);
        let v = ni.cross(u).normalize_or_z().scale(span);
        poly.clear();
        poly.push(origin.sub(u).sub(v));
        poly.push(origin.add(u).sub(v));
        poly.push(origin.add(u).add(v));
        poly.push(origin.sub(u).add(v));

        for (j, &(nj, dj)) in planes.iter().enumerate() {
            if i == j || poly.len() < 3 {
                continue;
            }
            next.clear();
            let mut prev = *poly.last().unwrap();
            let mut prev_d = nj.dot(prev) + dj;
            for &curr in &poly {
                let curr_d = nj.dot(curr) + dj;
                let prev_in = prev_d <= EPS;
                let curr_in = curr_d <= EPS;
                if prev_in != curr_in {
                    let denom = prev_d - curr_d;
                    if denom.abs() > 1e-7 {
                        let t = (prev_d / denom).clamp(0.0, 1.0);
                        next.push(prev.lerp(curr, t));
                    }
                }
                if curr_in {
                    next.push(curr);
                }
                prev = curr;
                prev_d = curr_d;
            }
            std::mem::swap(&mut poly, &mut next);
        }
        if poly.len() < 3 {
            continue;
        }
        let v0 = poly[0];
        for k in 1..poly.len() - 1 {
            push_havok_tri(v0, poly[k], poly[k + 1], hk_xf, node_xf, flip, layer, mat, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized_str(s: &str) -> Vec<u8> {
        let mut out = (s.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(s.as_bytes());
        out
    }

    fn short_str(s: &str) -> Vec<u8> {
        let mut out = vec![(s.len() + 1) as u8];
        out.extend_from_slice(s.as_bytes());
        out.push(0);
        out
    }

    fn av_object_bytes(name_idx: i32, flags: u16, tx: [f32; 3], props: &[i32]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&name_idx.to_le_bytes()); // name
        b.extend_from_slice(&0u32.to_le_bytes()); // num_extra
        b.extend_from_slice(&(-1i32).to_le_bytes()); // controller
        b.extend_from_slice(&flags.to_le_bytes()); // flags
        b.extend_from_slice(&0u16.to_le_bytes()); // unk_short (uver2 > 26)
        for v in tx {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in Mat3::IDENTITY.m {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&1.0f32.to_le_bytes()); // scale
        b.extend_from_slice(&(props.len() as u32).to_le_bytes());
        for p in props {
            b.extend_from_slice(&p.to_le_bytes());
        }
        b.extend_from_slice(&(-1i32).to_le_bytes()); // collision
        b
    }

    #[test]
    fn nif_roundtrip_tristrips_and_shader_texture_set() {
        // Block 0: BSFadeNode (root transform ignored by Gamebryo) -> child 1 (NiTriStrips)
        let mut b0 = av_object_bytes(0, 0, [999.0, 999.0, 999.0], &[]);
        b0.extend_from_slice(&1u32.to_le_bytes()); // 1 child
        b0.extend_from_slice(&1i32.to_le_bytes()); // child = block 1

        // Block 1: NiTriStrips (child transform applied!) -> data 2, props [3, 5]
        let mut b1 = av_object_bytes(1, 0, [10.0, 20.0, 30.0], &[3, 5]);
        b1.extend_from_slice(&2i32.to_le_bytes()); // data = block 2
        b1.extend_from_slice(&(-1i32).to_le_bytes()); // skin
        b1.extend_from_slice(&0u32.to_le_bytes()); // num_materials
        b1.extend_from_slice(&(-1i32).to_le_bytes()); // active_material
        b1.push(0); // dirty

        // Block 2: NiTriStripsData (4 verts, 1 strip of 4 indices -> 2 triangles)
        let mut b2 = Vec::new();
        b2.extend_from_slice(&0u32.to_le_bytes()); // group_id
        b2.extend_from_slice(&4u16.to_le_bytes()); // nverts
        b2.push(0); // keep
        b2.push(0); // compress
        b2.push(1); // has_verts
        for p in [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ] {
            for v in p {
                b2.extend_from_slice(&v.to_le_bytes());
            }
        }
        b2.extend_from_slice(&1u16.to_le_bytes()); // bs_vec_flags: 1 UV set
        b2.push(0); // has_normals = false (will compute smooth normals)
        b2.extend_from_slice(&[0u8; 16]); // center + radius
        b2.push(0); // has_vcolors
        for uv in [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]] {
            b2.extend_from_slice(&uv[0].to_le_bytes());
            b2.extend_from_slice(&uv[1].to_le_bytes());
        }
        b2.extend_from_slice(&0u16.to_le_bytes()); // cons_flags
        b2.extend_from_slice(&(-1i32).to_le_bytes()); // add_data
        b2.extend_from_slice(&2u16.to_le_bytes()); // ntris
        b2.extend_from_slice(&1u16.to_le_bytes()); // nstrips
        b2.extend_from_slice(&4u16.to_le_bytes()); // strip_len[0] = 4
        b2.push(1); // has_points
        for idx in [0u16, 1, 2, 3] {
            b2.extend_from_slice(&idx.to_le_bytes());
        }

        // Block 3: BSShaderPPLightingProperty -> texture_set = 4, double_sided
        let mut b3 = Vec::new();
        b3.extend_from_slice(&(-1i32).to_le_bytes()); // name
        b3.extend_from_slice(&0u32.to_le_bytes()); // extra
        b3.extend_from_slice(&(-1i32).to_le_bytes()); // controller
        b3.extend_from_slice(&1u16.to_le_bytes()); // flags
        b3.extend_from_slice(&1u32.to_le_bytes()); // shader_type
        b3.extend_from_slice(&0u32.to_le_bytes()); // shader_flags
        b3.extend_from_slice(&SF2_DOUBLE_SIDED.to_le_bytes()); // shader_flags_2
        b3.extend_from_slice(&1.0f32.to_le_bytes()); // envmap_scale
        b3.extend_from_slice(&0u32.to_le_bytes()); // unk_int
        b3.extend_from_slice(&4i32.to_le_bytes()); // texture_set = block 4

        // Block 4: BSShaderTextureSet
        let mut b4 = 1i32.to_le_bytes().to_vec();
        b4.extend_from_slice(&sized_str("textures\\architecture\\wall.dds"));

        // Block 5: NiAlphaProperty (alpha test at threshold 128)
        let mut b5 = Vec::new();
        b5.extend_from_slice(&(-1i32).to_le_bytes());
        b5.extend_from_slice(&0u32.to_le_bytes());
        b5.extend_from_slice(&(-1i32).to_le_bytes());
        b5.extend_from_slice(&ALPHA_FLAG_TEST.to_le_bytes());
        b5.push(128);

        let blocks = [b0, b1, b2, b3, b4, b5];
        let types = [
            "BSFadeNode",
            "NiTriStrips",
            "NiTriStripsData",
            "BSShaderPPLightingProperty",
            "BSShaderTextureSet",
            "NiAlphaProperty",
        ];

        let mut nif = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        nif.extend_from_slice(&0x1402_0007u32.to_le_bytes());
        nif.push(1); // LE
        nif.extend_from_slice(&11u32.to_le_bytes());
        nif.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        nif.extend_from_slice(&34u32.to_le_bytes());
        nif.extend_from_slice(&short_str("test"));
        nif.extend_from_slice(&short_str(""));
        nif.extend_from_slice(&short_str(""));
        nif.extend_from_slice(&(types.len() as u16).to_le_bytes());
        for t in types {
            nif.extend_from_slice(&sized_str(t));
        }
        for i in 0..blocks.len() {
            nif.extend_from_slice(&(i as u16).to_le_bytes());
        }
        for blk in &blocks {
            nif.extend_from_slice(&(blk.len() as u32).to_le_bytes());
        }
        nif.extend_from_slice(&2u32.to_le_bytes()); // num_strings
        nif.extend_from_slice(&16u32.to_le_bytes()); // max_slen
        nif.extend_from_slice(&sized_str("Root"));
        nif.extend_from_slice(&sized_str("WallQuad"));
        nif.extend_from_slice(&0u32.to_le_bytes()); // num_groups
        for blk in &blocks {
            nif.extend_from_slice(blk);
        }
        nif.extend_from_slice(&1u32.to_le_bytes()); // num_roots
        nif.extend_from_slice(&0i32.to_le_bytes()); // root 0

        let parsed = parse_nif(&nif).unwrap();
        assert_eq!(parsed.meshes.len(), 1);
        let m = &parsed.meshes[0];
        assert_eq!(m.node_name, "WallQuad");
        let mut screen = nif.clone();
        let offset = screen.windows(8).position(|bytes| bytes == b"WallQuad").unwrap();
        screen[offset..offset + 8].copy_from_slice(b"##Test:0");
        assert_eq!(parse_nif(&screen).unwrap().meshes[0].node_name, "##Test:0");
        assert!(is_gore_or_helper_mesh("##Test:0", true));
        assert_eq!(m.indices, vec![0, 1, 2, 1, 3, 2]);
        assert_eq!(m.positions[0], Vec3::new(10.0, 20.0, 30.0));
        assert_eq!(
            m.diffuse_texture.as_deref(),
            Some("textures\\architecture\\wall.dds")
        );
        assert_eq!(m.alpha_mode, NifAlphaMode::AlphaTest(128));
        assert!(m.double_sided);
    }

    #[test]
    fn nif_skins_vertices_using_skeleton_and_skips_gore_caps() {
        // Block 0: NiNode "Scene Root" -> children [1 (NiNode "Bip01 Head"), 2 (NiTriShape "Body"), 7 (NiTriShape "MeatCapBody:0")]
        let mut b0 = av_object_bytes(0, 0, [0.0, 0.0, 0.0], &[]);
        b0.extend_from_slice(&3u32.to_le_bytes());
        b0.extend_from_slice(&1i32.to_le_bytes());
        b0.extend_from_slice(&2i32.to_le_bytes());
        b0.extend_from_slice(&7i32.to_le_bytes());

        // Block 1: Bone NiNode "Bip01 Head" at local (0, 0, 100)
        let mut b1 = av_object_bytes(1, 0, [0.0, 0.0, 100.0], &[]);
        b1.extend_from_slice(&0u32.to_le_bytes());

        // Block 2: Skinned NiTriShape "Body" -> data=3, skin=5, props=[4]
        let mut b2 = av_object_bytes(2, 0, [0.0, 0.0, 0.0], &[4]);
        b2.extend_from_slice(&3i32.to_le_bytes());
        b2.extend_from_slice(&5i32.to_le_bytes());

        // Block 3: NiTriShapeData (3 verts around z=0)
        let mut b3 = Vec::new();
        b3.extend_from_slice(&0u32.to_le_bytes());
        b3.extend_from_slice(&3u16.to_le_bytes());
        b3.extend_from_slice(&[0u8, 0, 1]);
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for v in p {
                b3.extend_from_slice(&v.to_le_bytes());
            }
        }
        b3.extend_from_slice(&1u16.to_le_bytes()); // 1 UV set
        b3.push(0); // no normals
        b3.extend_from_slice(&[0u8; 16]); // bbox sphere
        b3.push(0); // no vcolors
        for _ in 0..3 {
            b3.extend_from_slice(&[0u8; 8]);
        }
        b3.extend_from_slice(&0u16.to_le_bytes());
        b3.extend_from_slice(&(-1i32).to_le_bytes());
        b3.extend_from_slice(&1u16.to_le_bytes()); // 1 tri
        b3.extend_from_slice(&3u32.to_le_bytes());
        b3.push(1);
        for idx in [0u16, 1, 2] {
            b3.extend_from_slice(&idx.to_le_bytes());
        }

        // Block 4: BSShaderPPLightingProperty (minimal)
        let mut b4 = Vec::new();
        b4.extend_from_slice(&(-1i32).to_le_bytes());
        b4.extend_from_slice(&0u32.to_le_bytes());
        b4.extend_from_slice(&(-1i32).to_le_bytes());
        b4.extend_from_slice(&1u16.to_le_bytes());
        b4.extend_from_slice(&1u32.to_le_bytes());
        b4.extend_from_slice(&0u32.to_le_bytes());
        b4.extend_from_slice(&0u32.to_le_bytes());
        b4.extend_from_slice(&1.0f32.to_le_bytes());
        b4.extend_from_slice(&0u32.to_le_bytes());
        b4.extend_from_slice(&(-1i32).to_le_bytes());

        // Block 5: BSDismemberSkinInstance -> data=6, part=-1, root=0, bones=[1]
        let mut b5 = Vec::new();
        b5.extend_from_slice(&6i32.to_le_bytes());
        b5.extend_from_slice(&(-1i32).to_le_bytes());
        b5.extend_from_slice(&0i32.to_le_bytes());
        b5.extend_from_slice(&1u32.to_le_bytes());
        b5.extend_from_slice(&1i32.to_le_bytes());

        // Block 6: NiSkinData (1 bone with inv_bind translation = (0, 0, 5), weights 1.0 on verts 0..3)
        let mut b6 = Vec::new();
        for v in Mat3::IDENTITY.m {
            b6.extend_from_slice(&v.to_le_bytes());
        }
        b6.extend_from_slice(&[0u8; 12]);
        b6.extend_from_slice(&1.0f32.to_le_bytes());
        b6.extend_from_slice(&1u32.to_le_bytes()); // num_bones = 1
        b6.push(1); // has_vertex_weights
        for v in Mat3::IDENTITY.m {
            b6.extend_from_slice(&v.to_le_bytes());
        }
        for v in [0.0f32, 0.0, 5.0] {
            b6.extend_from_slice(&v.to_le_bytes());
        }
        b6.extend_from_slice(&1.0f32.to_le_bytes());
        b6.extend_from_slice(&[0u8; 16]); // bounding sphere
        b6.extend_from_slice(&3u16.to_le_bytes());
        for vi in 0u16..3 {
            b6.extend_from_slice(&vi.to_le_bytes());
            b6.extend_from_slice(&1.0f32.to_le_bytes());
        }

        // Block 7: NiTriShape "MeatCapBody:0" (should be skipped by gore filter)
        let mut b7 = av_object_bytes(3, 0, [0.0, 0.0, 0.0], &[4]);
        b7.extend_from_slice(&3i32.to_le_bytes());
        b7.extend_from_slice(&(-1i32).to_le_bytes());

        let blocks = [b0, b1, b2, b3, b4, b5, b6, b7];
        let types = [
            "NiNode",
            "NiTriShape",
            "NiTriShapeData",
            "BSShaderPPLightingProperty",
            "BSDismemberSkinInstance",
            "NiSkinData",
        ];
        let btype_ids = [0u16, 0, 1, 2, 3, 4, 5, 1];
        let strs = ["Scene Root", "Bip01 Head", "Body", "MeatCapBody:0"];

        let mut nif = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        nif.extend_from_slice(&0x1402_0007u32.to_le_bytes());
        nif.push(1);
        nif.extend_from_slice(&11u32.to_le_bytes());
        nif.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        nif.extend_from_slice(&34u32.to_le_bytes());
        nif.extend_from_slice(&short_str("test"));
        nif.extend_from_slice(&short_str(""));
        nif.extend_from_slice(&short_str(""));
        nif.extend_from_slice(&(types.len() as u16).to_le_bytes());
        for t in types {
            nif.extend_from_slice(&sized_str(t));
        }
        for tid in btype_ids {
            nif.extend_from_slice(&tid.to_le_bytes());
        }
        for blk in &blocks {
            nif.extend_from_slice(&(blk.len() as u32).to_le_bytes());
        }
        nif.extend_from_slice(&(strs.len() as u32).to_le_bytes());
        nif.extend_from_slice(&16u32.to_le_bytes());
        for s in strs {
            nif.extend_from_slice(&sized_str(s));
        }
        nif.extend_from_slice(&0u32.to_le_bytes());
        for blk in &blocks {
            nif.extend_from_slice(blk);
        }
        nif.extend_from_slice(&1u32.to_le_bytes());
        nif.extend_from_slice(&0i32.to_le_bytes());

        // External skeleton places Bip01 Head at z = 112.0 -> inv_bind +5 => final z = 117.0
        let mut skel = NifSkeleton::default();
        skel.bones.insert(
            "bip01 head".to_string(),
            Transform {
                translation: Vec3::new(0.0, 0.0, 112.0),
                rotation: Mat3::IDENTITY,
                scale: 1.0,
            },
        );

        let parsed = parse_nif_with_skeleton(&nif, Some(&skel), NifLoadOptions::default()).unwrap();
        assert_eq!(parsed.meshes.len(), 1);
        assert_eq!(parsed.meshes[0].node_name, "Body");
        assert!(parsed.meshes[0].is_skinned);
        assert!((parsed.meshes[0].positions[0].z - 117.0).abs() < 1e-4);
    }

    #[test]
    fn additive_with_low_alpha_test_and_zero_material_alpha() {
        let build = |alpha_flags: u16, thresh: u8, mat_alpha: f32| -> Vec<u8> {
            let mut b0 = av_object_bytes(-1, 0, [0.0; 3], &[]);
            b0.extend_from_slice(&1u32.to_le_bytes());
            b0.extend_from_slice(&1i32.to_le_bytes());

            let mut b1 = av_object_bytes(-1, 0, [0.0; 3], &[3, 4, 5]);
            b1.extend_from_slice(&2i32.to_le_bytes());
            b1.extend_from_slice(&(-1i32).to_le_bytes());
            b1.extend_from_slice(&0u32.to_le_bytes());
            b1.extend_from_slice(&(-1i32).to_le_bytes());
            b1.push(0);

            let mut b2 = Vec::new();
            b2.extend_from_slice(&0u32.to_le_bytes());
            b2.extend_from_slice(&3u16.to_le_bytes());
            b2.extend_from_slice(&[0, 0, 1]);
            for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
                for v in p {
                    b2.extend_from_slice(&v.to_le_bytes());
                }
            }
            b2.extend_from_slice(&0u16.to_le_bytes()); // no UVs
            b2.push(0); // no normals
            b2.extend_from_slice(&[0u8; 16]);
            b2.push(0); // no vcolors
            b2.extend_from_slice(&0u16.to_le_bytes());
            b2.extend_from_slice(&(-1i32).to_le_bytes());
            b2.extend_from_slice(&1u16.to_le_bytes());
            b2.extend_from_slice(&1u16.to_le_bytes());
            b2.extend_from_slice(&3u16.to_le_bytes());
            b2.push(1);
            for idx in [0u16, 1, 2] {
                b2.extend_from_slice(&idx.to_le_bytes());
            }

            // Block 3: BSShaderNoLightingProperty
            let mut b3 = Vec::new();
            b3.extend_from_slice(&(-1i32).to_le_bytes());
            b3.extend_from_slice(&0u32.to_le_bytes());
            b3.extend_from_slice(&(-1i32).to_le_bytes());
            b3.extend_from_slice(&1u16.to_le_bytes());
            b3.extend_from_slice(&33u32.to_le_bytes());
            b3.extend_from_slice(&0u32.to_le_bytes());
            b3.extend_from_slice(&0u32.to_le_bytes());
            b3.extend_from_slice(&1.0f32.to_le_bytes());
            b3.extend_from_slice(&sized_str("textures\\effects\\fxelectrictile01.dds"));

            // Block 4: NiAlphaProperty
            let mut b4 = Vec::new();
            b4.extend_from_slice(&(-1i32).to_le_bytes());
            b4.extend_from_slice(&0u32.to_le_bytes());
            b4.extend_from_slice(&(-1i32).to_le_bytes());
            b4.extend_from_slice(&alpha_flags.to_le_bytes());
            b4.push(thresh);

            // Block 5: NiMaterialProperty (uver=11, uver2=34: no ambient/diffuse)
            let mut b5 = Vec::new();
            b5.extend_from_slice(&(-1i32).to_le_bytes());
            b5.extend_from_slice(&0u32.to_le_bytes());
            b5.extend_from_slice(&(-1i32).to_le_bytes());
            b5.extend_from_slice(&[0u8; 24]); // specular + emissive
            b5.extend_from_slice(&10.0f32.to_le_bytes()); // gloss
            b5.extend_from_slice(&mat_alpha.to_le_bytes()); // alpha
            b5.extend_from_slice(&1.0f32.to_le_bytes()); // emit_mult

            let blocks = [b0, b1, b2, b3, b4, b5];
            let types = [
                "BSFadeNode",
                "NiTriStrips",
                "NiTriStripsData",
                "BSShaderNoLightingProperty",
                "NiAlphaProperty",
                "NiMaterialProperty",
            ];
            let mut nif = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
            nif.extend_from_slice(&0x1402_0007u32.to_le_bytes());
            nif.push(1);
            nif.extend_from_slice(&11u32.to_le_bytes());
            nif.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
            nif.extend_from_slice(&34u32.to_le_bytes());
            nif.extend_from_slice(&[1, 0, 1, 0, 1, 0]);
            nif.extend_from_slice(&(types.len() as u16).to_le_bytes());
            for t in types {
                nif.extend_from_slice(&sized_str(t));
            }
            for i in 0..blocks.len() as u16 {
                nif.extend_from_slice(&i.to_le_bytes());
            }
            for b in &blocks {
                nif.extend_from_slice(&(b.len() as u32).to_le_bytes());
            }
            nif.extend_from_slice(&0u32.to_le_bytes()); // num_strings
            nif.extend_from_slice(&0u32.to_le_bytes()); // max_string_len
            nif.extend_from_slice(&0u32.to_le_bytes()); // num_groups
            for b in blocks {
                nif.extend_from_slice(&b);
            }
            nif
        };

        // flags = 4621 (0x120d): blend=1, src=6 (SRC_ALPHA), dst=0 (ONE), test=1, thresh=2
        let visible = parse_nif(&build(4621, 2, 0.5)).unwrap();
        assert_eq!(visible.meshes.len(), 1);
        assert_eq!(visible.meshes[0].alpha_mode, NifAlphaMode::Additive);
        assert!((visible.meshes[0].colors[0][3] as i32 - 128).abs() <= 1);

        // Rest-state NiMaterialProperty.alpha == 0.0 must skip the additive/blended VFX mesh.
        let hidden = parse_nif(&build(4621, 2, 0.0)).unwrap();
        assert!(hidden.meshes.is_empty());

        // Non-blended alpha-test foliage/cutout remains AlphaTest even if material alpha is 0.0.
        let cutout = parse_nif(&build(ALPHA_FLAG_TEST, 128, 0.0)).unwrap();
        assert_eq!(cutout.meshes.len(), 1);
        assert_eq!(cutout.meshes[0].alpha_mode, NifAlphaMode::AlphaTest(128));
    }

    #[test]
    fn pipboy_equipped_filters_on_and_off_variants_and_extracts_sighting_node() {
        let sized_str = |s: &str| -> Vec<u8> {
            let mut v = (s.len() as u32).to_le_bytes().to_vec();
            v.extend_from_slice(s.as_bytes());
            v
        };
        let strings = [
            "Scene Root",
            "Arms:PipBoyOn",
            "Arms:PipBoyOff",
            "##SightingNode",
            "ProjectileNode",
        ];
        let push_av = |buf: &mut Vec<u8>, name_idx: i32, t: [f32; 3], props: &[i32]| {
            buf.extend_from_slice(&name_idx.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes()); // extra
            buf.extend_from_slice(&(-1i32).to_le_bytes()); // controller
            buf.extend_from_slice(&0u16.to_le_bytes()); // flags
            buf.extend_from_slice(&0u16.to_le_bytes()); // unk_short (uv2>26)
            for f in t {
                buf.extend_from_slice(&f.to_le_bytes());
            }
            for f in [1.0f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] {
                buf.extend_from_slice(&f.to_le_bytes());
            }
            buf.extend_from_slice(&1.0f32.to_le_bytes()); // scale
            buf.extend_from_slice(&(props.len() as u32).to_le_bytes());
            for &p in props {
                buf.extend_from_slice(&p.to_le_bytes());
            }
            buf.extend_from_slice(&(-1i32).to_le_bytes()); // collision
        };
        let mut b0 = Vec::new();
        push_av(&mut b0, 0, [0.0, 0.0, 0.0], &[]);
        b0.extend_from_slice(&4u32.to_le_bytes());
        for c in [1i32, 2, 3, 4] {
            b0.extend_from_slice(&c.to_le_bytes());
        }
        let mut b1 = Vec::new();
        push_av(&mut b1, 1, [0.0, 0.0, 0.0], &[6]);
        b1.extend_from_slice(&5i32.to_le_bytes());
        b1.extend_from_slice(&(-1i32).to_le_bytes());
        let mut b2 = Vec::new();
        push_av(&mut b2, 2, [0.0, 0.0, 0.0], &[6]);
        b2.extend_from_slice(&5i32.to_le_bytes());
        b2.extend_from_slice(&(-1i32).to_le_bytes());
        let mut b3 = Vec::new();
        push_av(&mut b3, 3, [-12.5, 8.2, 0.0], &[]);
        b3.extend_from_slice(&0u32.to_le_bytes());
        let mut b4 = Vec::new();
        push_av(&mut b4, 4, [42.0, 7.0, 0.0], &[]);
        b4.extend_from_slice(&0u32.to_le_bytes());
        // Block 5: NiTriShapeData (1 triangle)
        let mut b5 = Vec::new();
        b5.extend_from_slice(&0u32.to_le_bytes());
        b5.extend_from_slice(&3u16.to_le_bytes());
        b5.push(0);
        b5.push(0);
        b5.push(1);
        for p in [[0.0f32, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 20.0]] {
            for f in p {
                b5.extend_from_slice(&f.to_le_bytes());
            }
        }
        b5.extend_from_slice(&0u16.to_le_bytes());
        b5.push(0);
        b5.extend_from_slice(&[0u8; 16]);
        b5.push(0);
        b5.extend_from_slice(&0u16.to_le_bytes());
        b5.extend_from_slice(&(-1i32).to_le_bytes());
        b5.extend_from_slice(&1u16.to_le_bytes());
        b5.extend_from_slice(&3u32.to_le_bytes());
        b5.push(1);
        for i in [0u16, 1, 2] {
            b5.extend_from_slice(&i.to_le_bytes());
        }
        // Block 6: BSShaderNoLightingProperty
        let mut b6 = Vec::new();
        b6.extend_from_slice(&(-1i32).to_le_bytes());
        b6.extend_from_slice(&0u32.to_le_bytes());
        b6.extend_from_slice(&(-1i32).to_le_bytes());
        b6.extend_from_slice(&0u16.to_le_bytes());
        b6.extend_from_slice(&0u32.to_le_bytes());
        b6.extend_from_slice(&0u32.to_le_bytes());
        b6.extend_from_slice(&0u32.to_le_bytes());
        b6.extend_from_slice(&1.0f32.to_le_bytes());
        b6.extend_from_slice(&sized_str("textures\\test.dds"));

        let types = [
            "BSFadeNode",
            "NiTriShape",
            "NiNode",
            "NiTriShapeData",
            "BSShaderNoLightingProperty",
        ];
        let block_types = [0u16, 1, 1, 2, 2, 3, 4];
        let blocks = [b0, b1, b2, b3, b4, b5, b6];
        let mut nif = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        nif.extend_from_slice(&0x1402_0007u32.to_le_bytes());
        nif.push(1);
        nif.extend_from_slice(&11u32.to_le_bytes());
        nif.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        nif.extend_from_slice(&34u32.to_le_bytes());
        nif.extend_from_slice(&[1, 0, 1, 0, 1, 0]);
        nif.extend_from_slice(&(types.len() as u16).to_le_bytes());
        for t in types {
            nif.extend_from_slice(&sized_str(t));
        }
        for bt in block_types {
            nif.extend_from_slice(&bt.to_le_bytes());
        }
        for b in &blocks {
            nif.extend_from_slice(&(b.len() as u32).to_le_bytes());
        }
        nif.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        nif.extend_from_slice(&32u32.to_le_bytes());
        for s in strings {
            nif.extend_from_slice(&sized_str(s));
        }
        nif.extend_from_slice(&0u32.to_le_bytes());
        for b in blocks {
            nif.extend_from_slice(&b);
        }

        let both = parse_nif(&nif).unwrap();
        assert_eq!(both.meshes.len(), 2);
        assert_eq!(both.sighting_node, Some(Vec3::new(-12.5, 8.2, 0.0)));
        assert_eq!(both.projectile_node, Some(Vec3::new(42.0, 7.0, 0.0)));

        let on = parse_nif_with_skeleton(
            &nif,
            None,
            NifLoadOptions {
                pipboy_equipped: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(on.meshes.len(), 1);
        assert_eq!(on.meshes[0].node_name, "Arms:PipBoyOn");

        let off = parse_nif_with_skeleton(
            &nif,
            None,
            NifLoadOptions {
                pipboy_equipped: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(off.meshes.len(), 1);
        assert_eq!(off.meshes[0].node_name, "Arms:PipBoyOff");

        // Edge-hinge fallback on a NIF without NiControllerSequence
        let door = parse_nif_door_parts(&nif).unwrap();
        assert!(door.static_meshes.is_empty());
        assert_eq!(door.animated_parts.len(), 1);
        assert!((door.animated_parts[0].duration - 0.85).abs() < 1e-4);
    }
}
