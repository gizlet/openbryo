pub mod actors;
pub mod cheats;
pub mod companion;
pub mod director;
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
}
