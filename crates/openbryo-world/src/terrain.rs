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

pub const DESKTOP_GRASS_FADE_DIST: f32 = 2400.0;
pub const HANDHELD_GRASS_FADE_DIST: f32 = 900.0;
pub const HANDHELD_MAX_GRASS_INSTANCES: usize = 1536;

/// Compact 20-byte per-instance GPU attribute for hardware-instanced `GRAS` tufts.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrassInstance {
    /// `(world_x, world_y, world_z, uniform_scale)`
    pub pos_scale: [f32; 4],
    /// `[yaw_u8 (0..255 -> 0..2pi), tint_r (0..255 -> 0.5..1.25), tint_g (0..255 -> 0.5..1.25), phase_u8]`
    pub yaw_tint_phase: [u8; 4],
}

/// One unique `GRAS` mesh species + all scattered world instances in the loaded scene.
#[derive(Clone, Debug)]
pub struct GrassPatch {
    pub grass_id: u32,
    pub model_path: String,
    pub wave_period: f32,
    pub color_range: f32,
    pub batches: Vec<MeshBatch>,
    pub instances: Vec<GrassInstance>,
}

#[inline]
fn grass_hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

#[inline]
fn grass_unit(seed: u32) -> f32 {
    (grass_hash(seed) & 0x00FF_FFFF) as f32 / 16_777_215.0
}

/// Deterministically scatter `GrassInstance`s across one exterior cell's `LAND` quadrants using
/// `LTEX::GNAM -> GRAS`, `TerrainHeightMap` height & slope (`min_slope..=max_slope`), and optional
/// water-plane clearance (`units_from_water` / `units_from_water_type`).
pub fn scatter_land_grass(
    esm: &EsmIndex,
    gx: i32,
    gy: i32,
    land: &LandData,
    height_map: &TerrainHeightMap,
    water_height: Option<f32>,
    out_by_grass: &mut HashMap<u32, Vec<GrassInstance>>,
) {
    if esm.grasses.is_empty() {
        return;
    }
    let Some(heights) = land.heights.as_ref() else {
        return;
    };
    if heights.len() != GRID_VERTS * GRID_VERTS {
        return;
    }

    let origin_x = gx as f32 * CELL_SIZE;
    let origin_y = gy as f32 * CELL_SIZE;
    let colors: Option<&[[u8; 3]]> = land
        .colors
        .as_deref()
        .filter(|c| c.len() == GRID_VERTS * GRID_VERTS);

    for quad in 0u8..4 {
        let (x0, y0) = quadrant_origin(quad);

        let base_ltex_id = land
            .base_textures
            .iter()
            .rfind(|b| b.quadrant == quad)
            .map(|b| b.ltex_id);

        // Pre-unpack alpha splat opacity grids for splats whose `LTEX` has `GNAM` grass or
        // that mask out underlying grass (e.g. roads/dirt painted on top of grassy base).
        let mut splats: Vec<(u32, bool, [f32; 17 * 17])> = Vec::new();
        for a in land.alpha_textures.iter().filter(|a| a.quadrant == quad) {
            if a.weights.is_empty() {
                continue;
            }
            let has_grass = esm
                .land_textures
                .get(&a.ltex_id)
                .is_some_and(|lt| !lt.grass_ids.is_empty());
            let mut op = [0.0f32; 17 * 17];
            for &(pos, w) in &a.weights {
                if (pos as usize) < op.len() {
                    op[pos as usize] = w.clamp(0.0, 1.0);
                }
            }
            splats.push((a.ltex_id, has_grass, op));
        }

        let base_has_grass = base_ltex_id
            .and_then(|id| esm.land_textures.get(&id))
            .is_some_and(|lt| !lt.grass_ids.is_empty());
        if !base_has_grass && !splats.iter().any(|(_, hg, _)| *hg) {
            continue;
        }

        for ly in 0..16usize {
            for lx in 0..16usize {
                let q00 = ly * 17 + lx;
                let q10 = q00 + 1;
                let q01 = q00 + 17;
                let q11 = q01 + 1;

                // Evaluate effective paint weights at the center of this 128x128 quad.
                let mut best_ltex: Option<(u32, f32)> = None;
                let mut splat_cover = 0.0f32;
                for (ltex_id, has_grass, op) in &splats {
                    let w = (op[q00] + op[q10] + op[q01] + op[q11]) * 0.25;
                    splat_cover = (splat_cover + w).min(1.0);
                    if *has_grass && w >= 0.22 {
                        if best_ltex.map(|(_, bw)| w > bw).unwrap_or(true) {
                            best_ltex = Some((*ltex_id, w));
                        }
                    }
                }
                if best_ltex.is_none() && base_has_grass {
                    let base_w = (1.0 - splat_cover).clamp(0.0, 1.0);
                    if base_w >= 0.22 {
                        if let Some(bid) = base_ltex_id {
                            best_ltex = Some((bid, base_w));
                        }
                    }
                }

                let Some((ltex_id, weight)) = best_ltex else {
                    continue;
                };
                let Some(ltex) = esm.land_textures.get(&ltex_id) else {
                    continue;
                };
                if ltex.grass_ids.is_empty() {
                    continue;
                }

                let quad_seed = ((gx as u32).wrapping_mul(73856093))
                    ^ ((gy as u32).wrapping_mul(19349663))
                    ^ ((quad as u32) << 12)
                    ^ ((ly as u32) << 6)
                    ^ (lx as u32);

                // Pick one primary GRAS species for this quad deterministically (with occasional
                // secondary tuft when multiple species share an LTEX).
                let species_idx = (grass_hash(quad_seed ^ 0x2C1B_3C6D) as usize) % ltex.grass_ids.len();
                let gras_id = ltex.grass_ids[species_idx];
                let Some(gras) = esm.grasses.get(&gras_id) else {
                    continue;
                };
                if gras.density == 0 || gras.model.is_none() {
                    continue;
                }

                let expected = ((gras.density as f32 / 14.0) * weight).clamp(0.0, 3.0);
                let mut count = expected.floor() as u32;
                if grass_unit(quad_seed ^ 0x517C_C1B7) < expected.fract() {
                    count += 1;
                }
                if count == 0 {
                    continue;
                }

                let vx_base = origin_x + (x0 + lx) as f32 * GRID_STEP;
                let vy_base = origin_y + (y0 + ly) as f32 * GRID_STEP;
                let vc = colors
                    .map(|c| c[(y0 + ly) * GRID_VERTS + (x0 + lx)])
                    .unwrap_or([235, 228, 210]);

                let bucket = out_by_grass.entry(gras_id).or_default();
                for k in 0..count {
                    let s = quad_seed ^ (k.wrapping_mul(0x9E37_79B9));
                    let ux = grass_unit(s ^ 0x1111_2222);
                    let uy = grass_unit(s ^ 0x3333_4444);
                    let wx = vx_base + ux * GRID_STEP;
                    let wy = vy_base + uy * GRID_STEP;

                    let Some(wz) = height_map.sample(wx, wy) else {
                        continue;
                    };

                    // Water clearance check
                    if let Some(water_z) = water_height {
                        let req = gras.units_from_water as f32;
                        let pass_water = match gras.units_from_water_type {
                            0 => wz >= water_z + req.max(2.0), // AboveAtLeast
                            1 => wz >= water_z && wz <= water_z + req.max(64.0), // AboveAtMost
                            2 => wz <= water_z - req,          // BelowAtLeast
                            3 => wz <= water_z && wz >= water_z - req.max(64.0), // BelowAtMost
                            _ => wz >= water_z - 2.0,
                        };
                        if !pass_water {
                            continue;
                        }
                    }

                    // Surface slope check (degrees from vertical +Z)
                    let n = height_map.sample_normal(wx, wy).unwrap_or(Vec3::Z);
                    let slope_deg = n.z.clamp(-1.0, 1.0).acos().to_degrees();
                    let min_s = gras.min_slope as f32;
                    let max_s = (gras.max_slope as f32).max(min_s);
                    if slope_deg < min_s || slope_deg > max_s {
                        continue;
                    }

                    let h_rand = grass_unit(s ^ 0x5555_6666) * 2.0 - 1.0;
                    let scale = (1.0 + h_rand * gras.height_range.clamp(0.0, 0.75))
                        .clamp(0.65, 1.65);

                    let yaw_u8 = (grass_hash(s ^ 0x7777_8888) & 0xFF) as u8;
                    let phase_u8 = (grass_hash(s ^ 0x9999_AAAA) & 0xFF) as u8;

                    let c_var = (grass_unit(s ^ 0xBBBB_CCCC) * 2.0 - 1.0)
                        * gras.color_range.clamp(0.0, 0.45);
                    let base_r = (vc[0] as f32 / 255.0) * (1.0 + c_var);
                    let base_g = (vc[1] as f32 / 255.0) * (1.0 + c_var * 0.85);
                    // Encode 0.50..=1.25 into u8 0..=255
                    let enc = |v: f32| -> u8 {
                        (((v.clamp(0.5, 1.25) - 0.5) / 0.75) * 255.0)
                            .round()
                            .clamp(0.0, 255.0) as u8
                    };

                    bucket.push(GrassInstance {
                        pos_scale: [wx, wy, wz - 1.5, scale],
                        yaw_tint_phase: [yaw_u8, enc(base_r), enc(base_g), phase_u8],
                    });
                }
            }
        }
    }
}

/// Filter & cap visible grass instances around `cam_pos` within `max_dist` (respecting Handheld
/// `<= 1536` instance budget and Desktop `<= 2400u` fade distance).
pub fn filter_grass_instances_for_tier(
    instances: &[GrassInstance],
    cam_pos: Vec3,
    max_dist: f32,
    max_count: usize,
) -> Vec<GrassInstance> {
    let max_d2 = max_dist * max_dist;
    let mut visible: Vec<(f32, GrassInstance)> = instances
        .iter()
        .filter_map(|&inst| {
            let dx = inst.pos_scale[0] - cam_pos.x;
            let dy = inst.pos_scale[1] - cam_pos.y;
            let dz = inst.pos_scale[2] - cam_pos.z;
            let d2 = dx * dx + dy * dy + dz * dz;
            (d2 <= max_d2).then_some((d2, inst))
        })
        .collect();
    if max_count > 0 && visible.len() > max_count {
        visible.select_nth_unstable_by(max_count, |a, b| a.0.total_cmp(&b.0));
        visible.truncate(max_count);
    }
    visible.into_iter().map(|(_, inst)| inst).collect()
}

/// Lookup table for sampling terrain height across loaded exterior cells.
#[derive(Clone, Debug, Default)]
pub struct TerrainHeightMap {
    cells: HashMap<(i32, i32), Vec<f32>>,
    quad_ltex: HashMap<(i32, i32), [u32; 4]>,
}

impl TerrainHeightMap {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn cells(&self) -> &HashMap<(i32, i32), Vec<f32>> {
        &self.cells
    }

    pub fn from_cells(cells: HashMap<(i32, i32), Vec<f32>>) -> Self {
        Self {
            cells,
            quad_ltex: HashMap::new(),
        }
    }

    pub fn insert(&mut self, gx: i32, gy: i32, heights: Vec<f32>) {
        if heights.len() == GRID_VERTS * GRID_VERTS {
            self.cells.insert((gx, gy), heights);
        }
    }

    pub fn insert_quad_ltex(&mut self, gx: i32, gy: i32, quads: [u32; 4]) {
        self.quad_ltex.insert((gx, gy), quads);
    }

    /// Sample the dominant `LTEX` FormID at `(world_x, world_y)` for terrain impact material lookup.
    pub fn sample_ltex_id(&self, world_x: f32, world_y: f32) -> Option<u32> {
        let gx = (world_x / CELL_SIZE).floor() as i32;
        let gy = (world_y / CELL_SIZE).floor() as i32;
        let quads = self.quad_ltex.get(&(gx, gy))?;
        let lx = (world_x - gx as f32 * CELL_SIZE).clamp(0.0, CELL_SIZE);
        let ly = (world_y - gy as f32 * CELL_SIZE).clamp(0.0, CELL_SIZE);
        let qx = usize::from(lx >= CELL_SIZE * 0.5);
        let qy = usize::from(ly >= CELL_SIZE * 0.5);
        let id = quads[qy * 2 + qx];
        (id != 0).then_some(id)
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

    // Keep the first usable local BTXT for unpainted quadrants. A LAND
    // with no such layer uses the stock SDefaultLandDiffuseTexture from
    // Fallout_default.ini when present. Break ties by remapped FormID.
    let local = land.base_textures.iter().find_map(|b| esm.resolve_ltex_diffuse(b.ltex_id));
    let (fallback_tex, fallback_normal) = if let Some(path) = local {
        (Some(path), None)
    } else {
        let default = esm.land_textures.keys().filter_map(|&id| {
            esm.resolve_ltex_diffuse(id).map(|path| (id, path))
        }).min_by_key(|(id, path)| {
            (!path.eq_ignore_ascii_case(r"textures\landscape\dirtwasteland01.dds"), *id)
        });
        match default {
            Some((id, path)) => (Some(path), esm.resolve_ltex_normal(id)),
            None => (None, None),
        }
    };

    let mut out = Vec::new();
    let mut quad_ltex = [0u32; 4];

    for quad in 0u8..4 {
        let (x0, y0) = quadrant_origin(quad);

        // 1. Base opaque layer (BTXT)
        let base_ltex_id = land
            .base_textures
            .iter()
            .rfind(|b| b.quadrant == quad)
            .map(|b| b.ltex_id);
        if let Some(id) = base_ltex_id {
            quad_ltex[quad as usize] = id;
        }
        let base_tex = base_ltex_id
            .and_then(|id| esm.resolve_ltex_diffuse(id))
            .or_else(|| fallback_tex.clone());
        let base_normal = base_ltex_id
            .and_then(|id| esm.resolve_ltex_normal(id))
            .or_else(|| fallback_normal.clone());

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
        if quad_ltex[quad as usize] == 0 {
            if let Some(sp) = splats.last() {
                quad_ltex[quad as usize] = sp.ltex_id;
            }
        }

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

    height_map.insert_quad_ltex(gx, gy, quad_ltex);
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
    fn missing_btxt_has_a_stable_visual_fallback_without_inventing_land_materials() {
        use openbryo_formats::esm::{LandLayer, LandTexture, TextureSet};
        let mut land = LandData {
            form_id: 8, heights: Some(vec![0.0; GRID_VERTS * GRID_VERTS]), normals: None,
            colors: None, base_textures: vec![], alpha_textures: vec![],
        };
        let mut esm = crate::rpg::test_dialogue_esm(Default::default());
        let mut heights = TerrainHeightMap::default();
        let mut variants = [(9, "other"), (4, "first"), (7, "DirtWasteland01")];
        for _ in 0..3 {
            esm.land_textures.clear();
            for (id, name) in variants {
                esm.land_textures.insert(id, LandTexture {
                    form_id: id, edid: name.into(), txst_id: Some(id), icon_fallback: None,
                    havok_material: 0, friction: 0, restitution: 0, grass_ids: vec![],
                });
                esm.texture_sets.insert(id, TextureSet {
                    form_id: id, edid: name.into(), diffuse: Some(format!("landscape\\{name}.dds")),
                    normal_map: Some(format!("landscape\\{name}_n.dds")), env_mask: None,
                    glow_map: None, height_map: None, env_map: None,
                });
            }
            let empty = build_land_batches(&esm, 0, 0, &land, &mut heights);
            assert_eq!(empty.len(), 4);
            assert!(empty.iter().all(|b| b.texture_path.as_deref() == Some(r"textures\landscape\dirtwasteland01.dds")
                && b.material.normal_map.as_deref() == Some(r"textures\landscape\dirtwasteland01_n.dds")));
            assert_eq!(heights.sample_ltex_id(0., 0.), None);
            esm.land_textures.remove(&7);
            assert_eq!(build_land_batches(&esm, 0, 0, &land, &mut heights)[0].texture_path.as_deref(),
                Some(r"textures\landscape\first.dds"));
            variants.rotate_left(1);
        }
        land.base_textures.push(LandLayer { ltex_id: 9, quadrant: 2, layer: -1, weights: vec![] });
        let local = build_land_batches(&esm, 0, 0, &land, &mut heights);
        assert!(local.iter().all(|b| b.texture_path.as_deref() == Some(r"textures\landscape\other.dds")));
        assert!(local[0].material.normal_map.is_none());
        assert_eq!(local[2].material.normal_map.as_deref(), Some(r"textures\landscape\other_n.dds"));
    }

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
