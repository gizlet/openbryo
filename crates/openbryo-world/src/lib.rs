pub mod actors;
pub mod cheats;
pub mod combat;
pub mod companion;
pub mod director;
pub mod effects;
pub mod gameplay;
pub mod identity;
pub mod layer3;
pub mod lod;
pub mod minigames;
pub mod music;
pub mod navmesh;
pub mod physics;
pub mod polish;
pub mod portal;
pub mod radiant;
pub mod rpg;
pub mod save;
pub mod scene;
pub mod script;
pub mod stage2;
pub mod streaming;
pub mod terrain;
pub mod worldmap;

use openbryo_formats::math::Aabb;

/// Compact 36-byte GPU vertex shared across static NIF meshes and terrain.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [u8; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AlphaMode {
    Opaque,
    TerrainSplat,
    AlphaTest(u8),
    AlphaBlend,
    Additive,
}

/// A named NIF surface addressed by SwapTexture. A shared local-space mesh
/// has reference zero until the cell decoder binds a placed instance.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TextureTarget {
    pub reference: u32,
    pub node: String,
}

/// Compact per-batch surface material properties extracted from NIF `BSShaderPPLightingProperty`
/// / `BSShaderTextureSet` / `NiMaterialProperty` and ESM `TXST` overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialProps {
    /// Runtime-only key for a placed static whose visibility may change in place.
    /// The original reference ID is already stored in the static instance record.
    pub visibility_ref: u32,
    pub motion: Option<Box<openbryo_formats::nif::motion::MotionBinding>>,
    pub texture_target: Option<Box<TextureTarget>>,
    pub normal_map: Option<String>,
    pub glow_map: Option<String>,
    pub env_mask: Option<String>,
    pub emissive_color: [f32; 3],
    pub spec_strength: f32,
    pub glossiness: f32,
    pub env_scale: f32,
    /// True for actor skin / FaceGen meshes (`SHADER_TYPE_SKIN` or `SF_FACEGEN`).
    pub is_skin: bool,
}

impl Default for MaterialProps {
    fn default() -> Self {
        Self {
            visibility_ref: 0,
            motion: None,
            texture_target: None,
            normal_map: None,
            glow_map: None,
            env_mask: None,
            emissive_color: [0.0; 3],
            spec_strength: 0.0,
            glossiness: 16.0,
            env_scale: 0.0,
            is_skin: false,
        }
    }
}

/// Quantized hashable key matching [`MaterialProps`] for batching & rebatching without splitting
/// identical materials.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct MaterialKey {
    /// Runtime-only key for a placed static whose visibility may change in place.
    /// The original reference ID is already stored in the static instance record.
    pub visibility_ref: u32,
    pub motion_node: Option<u16>,
    pub texture_target: Option<Box<TextureTarget>>,
    pub normal_map: Option<String>,
    pub glow_map: Option<String>,
    pub env_mask: Option<String>,
    pub emissive_q: [u8; 3],
    pub spec_q: u8,
    pub gloss_q: u8,
    pub env_q: u8,
    pub is_skin: bool,
}

impl MaterialProps {
    /// Returns `true` when all material properties match [`MaterialProps::default`].
    #[inline]
    pub fn is_default(&self) -> bool {
        !self.has_material_payload() && !self.is_skin && self.texture_target.is_none()
            && self.visibility_ref == 0 && self.motion.is_none()
    }

    /// Returns `true` when any of the serialized variable-length PBR payload fields
    /// (maps, emissive, specular, glossiness, env_scale) differ from defaults.
    /// (`is_skin` is stored directly in batch flag bit `0x80` with 0 payload bytes.)
    #[inline]
    pub fn has_material_payload(&self) -> bool {
        !(self.normal_map.is_none()
            && self.glow_map.is_none()
            && self.env_mask.is_none()
            && self.emissive_color[0] <= 0.002
            && self.emissive_color[1] <= 0.002
            && self.emissive_color[2] <= 0.002
            && self.spec_strength <= 0.002
            && self.env_scale <= 0.002
            && (self.glossiness - 16.0).abs() <= 0.5)
    }

    pub fn from_nif_mesh(mesh: &openbryo_formats::nif::NifMesh) -> Self {
        let has_spec = (mesh.shader_flags & openbryo_formats::nif::SF_SPECULAR) != 0;
        let spec_strength = if has_spec {
            let max_c = mesh.specular_color[0]
                .max(mesh.specular_color[1])
                .max(mesh.specular_color[2]);
            if max_c > 0.01 {
                max_c.clamp(0.0, 1.0)
            } else {
                // Bethesda FNV NIFs frequently leave NiMaterialProperty.specular at (0,0,0) and
                // drive specular mask from `_n.dds` alpha whenever `SF_SPECULAR` is enabled.
                0.55
            }
        } else {
            0.0
        };
        let env_scale = if mesh.envmap_scale.is_finite() && mesh.envmap_scale > 0.01 {
            mesh.envmap_scale.clamp(0.0, 2.0)
        } else {
            0.0
        };
        Self {
            visibility_ref: 0,
            motion: None,
            texture_target: None,
            normal_map: mesh.normal_map.clone(),
            glow_map: mesh.glow_map.clone(),
            env_mask: mesh.env_mask.clone(),
            emissive_color: [
                mesh.emissive_color[0].clamp(0.0, 2.0),
                mesh.emissive_color[1].clamp(0.0, 2.0),
                mesh.emissive_color[2].clamp(0.0, 2.0),
            ],
            spec_strength,
            glossiness: if mesh.glossiness.is_finite() {
                mesh.glossiness.clamp(2.0, 128.0)
            } else {
                16.0
            },
            env_scale,
            is_skin: mesh.is_skin,
        }
    }

    pub fn key(&self) -> MaterialKey {
        let q = |v: f32, max_v: f32| -> u8 {
            ((v / max_v).clamp(0.0, 1.0) * 255.0).round() as u8
        };
        MaterialKey {
            visibility_ref: self.visibility_ref,
            motion_node: self.motion.as_ref().map(|m| m.node),
            texture_target: self.texture_target.clone(),
            normal_map: self.normal_map.clone(),
            glow_map: self.glow_map.clone(),
            env_mask: self.env_mask.clone(),
            emissive_q: [
                q(self.emissive_color[0], 2.0),
                q(self.emissive_color[1], 2.0),
                q(self.emissive_color[2], 2.0),
            ],
            spec_q: q(self.spec_strength, 1.0),
            gloss_q: q(self.glossiness, 128.0),
            env_q: q(self.env_scale, 2.0),
            is_skin: self.is_skin,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MeshBatch {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub texture_path: Option<String>,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub unlit: bool,
    pub layer: i16,
    pub aabb: Aabb,
    /// Maximum distance (world units) from camera at which this batch draws; `0.0` means unlimited.
    pub max_draw_dist: f32,
    pub material: MaterialProps,
}
