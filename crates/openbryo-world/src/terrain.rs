//! Exterior `LAND` terrain mesh builder (`VHGT`, `VNML`, `VCLR`, 4-quadrant `BTXT`, `ATXT`/`VTXT`).

use std::collections::HashMap;

use openbryo_formats::esm::{EsmIndex, LandData};
use openbryo_formats::math::{Aabb, Vec3};

use crate::{AlphaMode, MaterialProps, MeshBatch, Vertex};

pub const CELL_SIZE: f32 = 4096.0;
pub const GRID_STEP: f32 = 128.0;
pub const GRID_VERTS: usize = 33;
/// UV repeat per grid vertex step (1 tile per 2x2 quads = 256 world units).
const TERRAIN_UV_SCALE: f32 = 0.5;

/// Lookup table for sampling terrain height across loaded exterior cells.
#[derive(Clone, Debug, Default)]
pub struct TerrainHeightMap {
    cells: HashMap<(i32, i32), Vec<f32>>,
}

impl TerrainHeightMap {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn cells(&self) -> &HashMap<(i32, i32), Vec<f32>> {
        &self.cells
    }

    pub fn from_cells(cells: HashMap<(i32, i32), Vec<f32>>) -> Self {
        Self { cells }
    }

    pub fn insert(&mut self, gx: i32, gy: i32, heights: Vec<f32>) {
        if heights.len() == GRID_VERTS * GRID_VERTS {
            self.cells.insert((gx, gy), heights);
        }
    }

    pub fn sample(&self, world_x: f32, world_y: f32) -> Option<f32> {
        let gx = (world_x / CELL_SIZE).floor() as i32;
        let gy = (world_y / CELL_SIZE).floor() as i32;
        let heights = self.cells.get(&(gx, gy))?;
        let lx = ((world_x - gx as f32 * CELL_SIZE) / GRID_STEP).clamp(0.0, 32.0);
        let ly = ((world_y - gy as f32 * CELL_SIZE) / GRID_STEP).clamp(0.0, 32.0);
        let x0 = (lx.floor() as usize).min(31);
        let y0 = (ly.floor() as usize).min(31);
        let fx = lx - x0 as f32;
        let fy = ly - y0 as f32;

        let h00 = heights[y0 * GRID_VERTS + x0];
        let h10 = heights[y0 * GRID_VERTS + x0 + 1];
        let h01 = heights[(y0 + 1) * GRID_VERTS + x0];
        let h11 = heights[(y0 + 1) * GRID_VERTS + x0 + 1];
        let hx0 = h00 + (h10 - h00) * fx;
        let hx1 = h01 + (h11 - h01) * fx;
        Some(hx0 + (hx1 - hx0) * fy)
    }

    pub fn sample_normal(&self, world_x: f32, world_y: f32) -> Option<Vec3> {
        let eps = 8.0f32;
        let hc = self.sample(world_x, world_y)?;
        let hx = self.sample(world_x + eps, world_y).unwrap_or(hc);
        let hy = self.sample(world_x, world_y + eps).unwrap_or(hc);
        let dhdx = (hx - hc) / eps;
        let dhdy = (hy - hc) / eps;
        Some(Vec3::new(-dhdx, -dhdy, 1.0).normalize_or_z())
    }
}

/// Build base (`BTXT`) and alpha-splat (`ATXT`/`VTXT`) batches for one exterior `LAND` cell.
pub fn build_land_batches(
    esm: &EsmIndex,
    gx: i32,
    gy: i32,
    land: &LandData,
    height_map: &mut TerrainHeightMap,
) -> Vec<MeshBatch> {
    let Some(heights) = land.heights.as_ref() else {
        return Vec::new();
    };
    if heights.len() != GRID_VERTS * GRID_VERTS {
        return Vec::new();
    }

    height_map.insert(gx, gy, heights.clone());

    let origin_x = gx as f32 * CELL_SIZE;
    let origin_y = gy as f32 * CELL_SIZE;

    let normals: Vec<[f32; 3]> = match land.normals.as_ref() {
        Some(n) if n.len() == GRID_VERTS * GRID_VERTS => n.clone(),
        _ => compute_heightmap_normals(heights),
    };

    let colors: Vec<[u8; 3]> = match land.colors.as_ref() {
        Some(c) if c.len() == GRID_VERTS * GRID_VERTS => c.clone(),
        _ => vec![[255, 255, 255]; GRID_VERTS * GRID_VERTS],
    };

    // Determine fallback default landscape texture if a quadrant has no BTXT.
    let fallback_tex = land
        .base_textures
        .first()
        .and_then(|b| esm.resolve_ltex_diffuse(b.ltex_id))
        .or_else(|| {
            esm.land_textures
                .values()
                .find_map(|lt| esm.resolve_ltex_diffuse(lt.form_id))
        });

    let mut out = Vec::new();

    for quad in 0u8..4 {
        let (x0, y0) = quadrant_origin(quad);

        // 1. Base opaque layer (BTXT)
        let base_ltex_id = land
            .base_textures
            .iter()
            .rfind(|b| b.quadrant == quad)
            .map(|b| b.ltex_id);
        let base_tex = base_ltex_id
            .and_then(|id| esm.resolve_ltex_diffuse(id))
            .or_else(|| fallback_tex.clone());
        let base_normal = base_ltex_id.and_then(|id| esm.resolve_ltex_normal(id));

        let mut verts = Vec::with_capacity(17 * 17);
        let mut aabb = Aabb::EMPTY;
        for ly in 0..17usize {
            for lx in 0..17usize {
                let vx = x0 + lx;
                let vy = y0 + ly;
                let gi = vy * GRID_VERTS + vx;
                let pos = [
                    origin_x + vx as f32 * GRID_STEP,
                    origin_y + vy as f32 * GRID_STEP,
                    heights[gi],
                ];
                aabb.expand(Vec3::new(pos[0], pos[1], pos[2]));
                let c = colors[gi];
                verts.push(Vertex {
                    pos,
                    normal: normals[gi],
                    uv: [
                        vx as f32 * TERRAIN_UV_SCALE,
                        -(vy as f32 * TERRAIN_UV_SCALE),
                    ],
                    color: [c[0], c[1], c[2], 255],
                });
            }
        }
        let mut indices = Vec::with_capacity(16 * 16 * 6);
        for ly in 0..16u32 {
            for lx in 0..16u32 {
                let i00 = ly * 17 + lx;
                let i10 = i00 + 1;
                let i01 = i00 + 17;
                let i11 = i01 + 1;
                indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
            }
        }
        out.push(MeshBatch {
            vertices: verts,
            indices,
            texture_path: base_tex,
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            unlit: false,
            layer: -1,
            aabb,
            max_draw_dist: 0.0,
            material: MaterialProps {
                normal_map: base_normal,
                ..Default::default()
            },
        });

        // 2. Alpha overlay splat layers (ATXT + VTXT), sorted by layer index.
        let mut splats: Vec<_> = land
            .alpha_textures
            .iter()
            .filter(|a| a.quadrant == quad && !a.weights.is_empty())
            .collect();
        splats.sort_by_key(|a| a.layer);

        for splat in splats {
            let Some(tex_path) = esm.resolve_ltex_diffuse(splat.ltex_id) else {
                continue;
            };
            let mut opacities = [0.0f32; 17 * 17];
            for &(pos, op) in &splat.weights {
                if (pos as usize) < opacities.len() {
                    opacities[pos as usize] = op.clamp(0.0, 1.0);
                }
            }

            let mut s_verts = Vec::new();
            let mut s_indices = Vec::new();
            let mut s_aabb = Aabb::EMPTY;
            let mut remap = [u32::MAX; 17 * 17];

            for ly in 0..16usize {
                for lx in 0..16usize {
                    let q00 = ly * 17 + lx;
                    let q10 = q00 + 1;
                    let q01 = q00 + 17;
                    let q11 = q01 + 1;
                    if opacities[q00] <= 0.004
                        && opacities[q10] <= 0.004
                        && opacities[q01] <= 0.004
                        && opacities[q11] <= 0.004
                    {
                        continue;
                    }
                    let mut get_or_push = |q_idx: usize| -> u32 {
                        if remap[q_idx] != u32::MAX {
                            return remap[q_idx];
                        }
                        let qlx = q_idx % 17;
                        let qly = q_idx / 17;
                        let vx = x0 + qlx;
                        let vy = y0 + qly;
                        let gi = vy * GRID_VERTS + vx;
                        let pos = [
                            origin_x + vx as f32 * GRID_STEP,
                            origin_y + vy as f32 * GRID_STEP,
                            heights[gi],
                        ];
                        s_aabb.expand(Vec3::new(pos[0], pos[1], pos[2]));
                        let c = colors[gi];
                        let a = (opacities[q_idx] * 255.0).round().clamp(0.0, 255.0) as u8;
                        let idx = s_verts.len() as u32;
                        s_verts.push(Vertex {
                            pos,
                            normal: normals[gi],
                            uv: [
                                vx as f32 * TERRAIN_UV_SCALE,
                                -(vy as f32 * TERRAIN_UV_SCALE),
                            ],
                            color: [c[0], c[1], c[2], a],
                        });
                        remap[q_idx] = idx;
                        idx
                    };

                    let i00 = get_or_push(q00);
                    let i10 = get_or_push(q10);
                    let i01 = get_or_push(q01);
                    let i11 = get_or_push(q11);
                    s_indices.extend_from_slice(&[i00, i10, i11, i00, i11, i01]);
                }
            }

            if !s_indices.is_empty() {
                let splat_normal = esm.resolve_ltex_normal(splat.ltex_id);
                out.push(MeshBatch {
                    vertices: s_verts,
                    indices: s_indices,
                    texture_path: Some(tex_path),
                    alpha_mode: AlphaMode::TerrainSplat,
                    double_sided: false,
                    unlit: false,
                    layer: splat.layer,
                    aabb: s_aabb,
                    max_draw_dist: 0.0,
                    material: MaterialProps {
                        normal_map: splat_normal,
                        ..Default::default()
                    },
                });
            }
        }
    }

    out
}

fn quadrant_origin(quad: u8) -> (usize, usize) {
    match quad {
        0 => (0, 0),   // Bottom-Left
        1 => (16, 0),  // Bottom-Right
        2 => (0, 16),  // Top-Left
        _ => (16, 16), // Top-Right
    }
}

fn compute_heightmap_normals(heights: &[f32]) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0, 0.0, 1.0]; GRID_VERTS * GRID_VERTS];
    for y in 0..GRID_VERTS {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(GRID_VERTS - 1);
        let dy = ((yp - ym) as f32 * GRID_STEP).max(GRID_STEP);
        for x in 0..GRID_VERTS {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(GRID_VERTS - 1);
            let dx = ((xp - xm) as f32 * GRID_STEP).max(GRID_STEP);
            let hx = (heights[y * GRID_VERTS + xp] - heights[y * GRID_VERTS + xm]) / dx;
            let hy = (heights[yp * GRID_VERTS + x] - heights[ym * GRID_VERTS + x]) / dy;
            let n = Vec3::new(-hx, -hy, 1.0).normalize_or_z();
            out[y * GRID_VERTS + x] = n.to_array();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_map_bilinear_sampling_interpolates_cell_grid() {
        let mut hm = TerrainHeightMap::default();
        let mut heights = vec![0.0f32; GRID_VERTS * GRID_VERTS];
        for y in 0..GRID_VERTS {
            for x in 0..GRID_VERTS {
                heights[y * GRID_VERTS + x] = (x as f32) * 10.0 + (y as f32) * 100.0;
            }
        }
        hm.insert(-1, 0, heights);
        // Cell (-1, 0) origin is x=-4096, y=0; sample midpoint of quad (0, 0) at x=-4096+64, y=64
        let sampled = hm.sample(-4096.0 + 64.0, 64.0).unwrap();
        assert!((sampled - 55.0).abs() < 1e-3);
    }
}
