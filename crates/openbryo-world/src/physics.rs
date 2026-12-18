//! Walkable first-person physics, spatial-grid triangle + terrain collision, and crosshair raycasting.

use std::collections::HashMap;

use openbryo_formats::math::{Aabb, Vec3};

use crate::terrain::TerrainHeightMap;

const GRID_CELL_SIZE: f32 = 128.0;
/// Minimum |normal.z| to treat a surface as walkable (~49 degrees max slope).
const WALKABLE_NORMAL_Z: f32 = 0.65;

pub const PLAYER_RADIUS: f32 = 22.0;
pub const PLAYER_STAND_HEIGHT: f32 = 120.0;
pub const PLAYER_STAND_EYE: f32 = 108.0;
pub const PLAYER_CROUCH_HEIGHT: f32 = 72.0;
pub const PLAYER_CROUCH_EYE: f32 = 64.0;
pub const PLAYER_STEP_HEIGHT: f32 = 28.0;
pub const PLAYER_GRAVITY: f32 = -900.0;
pub const PLAYER_JUMP_SPEED: f32 = 340.0;
pub const PLAYER_WALK_SPEED: f32 = 250.0;
pub const PLAYER_SPRINT_MULT: f32 = 1.6;
pub const PLAYER_CROUCH_MULT: f32 = 0.55;

#[derive(Clone, Copy, Debug)]
pub struct ColliderTri {
    pub v0: Vec3,
    pub v1: Vec3,
    pub v2: Vec3,
    pub normal: Vec3,
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
    pub min_z: f32,
    pub max_z: f32,
}

impl ColliderTri {
    #[inline]
    pub fn from_vertices(v0: Vec3, v1: Vec3, v2: Vec3) -> Self {
        let e1 = v1.sub(v0);
        let e2 = v2.sub(v0);
        let cross = e1.cross(e2);
        let area2 = cross.length();
        let normal = if area2.is_finite() && area2 > 1e-6 {
            cross.scale(1.0 / area2)
        } else {
            Vec3::Z
        };
        Self {
            v0,
            v1,
            v2,
            normal,
            min_x: v0.x.min(v1.x).min(v2.x),
            max_x: v0.x.max(v1.x).max(v2.x),
            min_y: v0.y.min(v1.y).min(v2.y),
            max_y: v0.y.max(v1.y).max(v2.y),
            min_z: v0.z.min(v1.z).min(v2.z),
            max_z: v0.z.max(v1.z).max(v2.z),
        }
    }
}

/// Fast 2D uniform-grid collision world combining solid static/door triangles and exterior `LAND` terrain.
#[derive(Clone, Debug, Default)]
pub struct SpatialCollider {
    triangles: Vec<ColliderTri>,
    grid: HashMap<(i32, i32), Vec<u32>>,
    terrain: TerrainHeightMap,
}

impl SpatialCollider {
    pub fn set_terrain(&mut self, terrain: TerrainHeightMap) {
        self.terrain = terrain;
    }

    pub fn terrain(&self) -> &TerrainHeightMap {
        &self.terrain
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    pub fn raw_triangles(&self) -> &[ColliderTri] {
        &self.triangles
    }

    pub fn raw_grid(&self) -> &HashMap<(i32, i32), Vec<u32>> {
        &self.grid
    }

    pub fn from_raw(
        triangles: Vec<ColliderTri>,
        grid: HashMap<(i32, i32), Vec<u32>>,
        terrain: TerrainHeightMap,
    ) -> Self {
        Self {
            triangles,
            grid,
            terrain,
        }
    }

    /// Pre-reserve capacity for upcoming [`add_triangle`] calls (avoids reallocations on `.obcell` v17 load).
    pub fn reserve_triangles(&mut self, additional: usize) {
        self.triangles.reserve(additional);
    }

    /// Build a `SpatialCollider` directly from precomputed triangles and terrain by indexing the
    /// 2D uniform spatial hash grid in one linear pass (used when decoding `.obcell` v17 without
    /// storing redundant grid buckets on disk).
    pub fn from_triangles_and_terrain(
        triangles: Vec<ColliderTri>,
        terrain: TerrainHeightMap,
    ) -> Self {
        let mut grid: HashMap<(i32, i32), Vec<u32>> =
            HashMap::with_capacity((triangles.len() / 16).max(16));
        for (i, tri) in triangles.iter().enumerate() {
            let gx0 = (tri.min_x / GRID_CELL_SIZE).floor() as i32;
            let gx1 = (tri.max_x / GRID_CELL_SIZE).floor() as i32;
            let gy0 = (tri.min_y / GRID_CELL_SIZE).floor() as i32;
            let gy1 = (tri.max_y / GRID_CELL_SIZE).floor() as i32;
            if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
                continue;
            }
            let idx = i as u32;
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    grid.entry((gx, gy)).or_default().push(idx);
                }
            }
        }
        Self {
            triangles,
            grid,
            terrain,
        }
    }

    pub fn add_triangle(&mut self, v0: Vec3, v1: Vec3, v2: Vec3) {
        let e1 = v1.sub(v0);
        let e2 = v2.sub(v0);
        let cross = e1.cross(e2);
        let area2 = cross.length();
        if !area2.is_finite() || area2 < 1e-2 {
            return;
        }
        let normal = cross.scale(1.0 / area2);
        let min_x = v0.x.min(v1.x).min(v2.x);
        let max_x = v0.x.max(v1.x).max(v2.x);
        let min_y = v0.y.min(v1.y).min(v2.y);
        let max_y = v0.y.max(v1.y).max(v2.y);
        let min_z = v0.z.min(v1.z).min(v2.z);
        let max_z = v0.z.max(v1.z).max(v2.z);

        let idx = self.triangles.len() as u32;
        self.triangles.push(ColliderTri {
            v0,
            v1,
            v2,
            normal,
            min_x,
            max_x,
            min_y,
            max_y,
            min_z,
            max_z,
        });

        let gx0 = (min_x / GRID_CELL_SIZE).floor() as i32;
        let gx1 = (max_x / GRID_CELL_SIZE).floor() as i32;
        let gy0 = (min_y / GRID_CELL_SIZE).floor() as i32;
        let gy1 = (max_y / GRID_CELL_SIZE).floor() as i32;
        // Clamp degenerate huge triangles from polluting thousands of cells.
        if (gx1 - gx0) > 64 || (gy1 - gy0) > 64 {
            return;
        }
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                self.grid.entry((gx, gy)).or_default().push(idx);
            }
        }
    }

    /// Sample the highest walkable surface (terrain or mesh triangle) at `(x, y)` whose Z lies
    /// within `[max_z - max_drop, max_z]`. Uses a 5-point foot footprint to bridge tiny mesh seams.
    pub fn ground_height_below(
        &self,
        x: f32,
        y: f32,
        max_z: f32,
        max_drop: f32,
    ) -> Option<(f32, Vec3)> {
        let min_z = max_z - max_drop;
        let mut best: Option<(f32, Vec3)> = None;

        // 1. Continuous terrain heightfield
        if let Some(th) = self.terrain.sample(x, y) {
            if th <= max_z && th >= min_z {
                let n = self.terrain.sample_normal(x, y).unwrap_or(Vec3::Z);
                best = Some((th, n));
            }
        }

        // 2. Walkable mesh triangles across small foot footprint
        let r = 8.0f32;
        let probes = [
            (x, y),
            (x + r, y),
            (x - r, y),
            (x, y + r),
            (x, y - r),
        ];

        let gx0 = ((x - r) / GRID_CELL_SIZE).floor() as i32;
        let gx1 = ((x + r) / GRID_CELL_SIZE).floor() as i32;
        let gy0 = ((y - r) / GRID_CELL_SIZE).floor() as i32;
        let gy1 = ((y + r) / GRID_CELL_SIZE).floor() as i32;

        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let Some(list) = self.grid.get(&(gx, gy)) else {
                    continue;
                };
                for &ti in list {
                    let tri = &self.triangles[ti as usize];
                    if tri.normal.z.abs() < WALKABLE_NORMAL_Z {
                        continue;
                    }
                    if tri.min_z > max_z || tri.max_z < min_z {
                        continue;
                    }
                    if tri.max_x < x - r || tri.min_x > x + r || tri.max_y < y - r || tri.min_y > y + r {
                        continue;
                    }
                    for &(px, py) in &probes {
                        if let Some(z) = eval_triangle_z_at_xy(tri, px, py) {
                            if z <= max_z && z >= min_z {
                                let better = match best {
                                    Some((bz, _)) => z > bz,
                                    None => true,
                                };
                                if better {
                                    let up_n = if tri.normal.z >= 0.0 {
                                        tri.normal
                                    } else {
                                        tri.normal.scale(-1.0)
                                    };
                                    best = Some((z, up_n));
                                }
                            }
                        }
                    }
                }
            }
        }

        best
    }

    /// Find the lowest ceiling triangle above `(x, y, start_z)` within `max_rise`.
    pub fn ceiling_height_above(&self, x: f32, y: f32, start_z: f32, max_rise: f32) -> Option<f32> {
        let max_z = start_z + max_rise;
        let gx = (x / GRID_CELL_SIZE).floor() as i32;
        let gy = (y / GRID_CELL_SIZE).floor() as i32;
        let list = self.grid.get(&(gx, gy))?;
        let mut best: Option<f32> = None;
        for &ti in list {
            let tri = &self.triangles[ti as usize];
            if tri.normal.z.abs() < 0.5 || tri.max_z < start_z || tri.min_z > max_z {
                continue;
            }
            if let Some(z) = eval_triangle_z_at_xy(tri, x, y) {
                if z >= start_z && z <= max_z {
                    best = Some(match best {
                        Some(b) => b.min(z),
                        None => z,
                    });
                }
            }
        }
        best
    }

    /// Resolve horizontal capsule penetration against solid walls/obstacles above `foot_z + step_height`.
    pub fn resolve_capsule_horizontal(
        &self,
        mut pos: Vec3,
        radius: f32,
        height: f32,
        step_height: f32,
    ) -> Vec3 {
        let z_low = pos.z + step_height + radius * 0.35;
        let z_mid = pos.z + height * 0.55;
        let z_high = (pos.z + height - radius * 0.6).max(z_low);
        let sphere_zs = [z_low, z_mid, z_high];
        let cap_min_z = pos.z + step_height;
        let cap_max_z = pos.z + height;
        let r2 = radius * radius;

        for _iter in 0..4 {
            let mut moved = false;
            let gx0 = ((pos.x - radius) / GRID_CELL_SIZE).floor() as i32;
            let gx1 = ((pos.x + radius) / GRID_CELL_SIZE).floor() as i32;
            let gy0 = ((pos.y - radius) / GRID_CELL_SIZE).floor() as i32;
            let gy1 = ((pos.y + radius) / GRID_CELL_SIZE).floor() as i32;

            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    let Some(list) = self.grid.get(&(gx, gy)) else {
                        continue;
                    };
                    for &ti in list {
                        let tri = &self.triangles[ti as usize];
                        if tri.max_z <= cap_min_z || tri.min_z >= cap_max_z {
                            continue;
                        }
                        if tri.max_x < pos.x - radius
                            || tri.min_x > pos.x + radius
                            || tri.max_y < pos.y - radius
                            || tri.min_y > pos.y + radius
                        {
                            continue;
                        }
                        // Flat floors/ceilings are handled vertically; only push horizontally against
                        // walls, furniture sides, steep slopes, or solid obstacles in the torso band.
                        if tri.normal.z.abs() >= 0.85 {
                            continue;
                        }

                        for &sz in &sphere_zs {
                            let center = Vec3::new(pos.x, pos.y, sz);
                            let cp = closest_point_on_triangle(center, tri.v0, tri.v1, tri.v2);
                            let diff = center.sub(cp);
                            let dist_sq = diff.length_sq();
                            if dist_sq < r2 && dist_sq > 1e-8 {
                                let dist = dist_sq.sqrt();
                                let pen = radius - dist;
                                let hlen = (diff.x * diff.x + diff.y * diff.y).sqrt();
                                if hlen > 1e-4 {
                                    // Project pushout onto XY plane to keep horizontal wall slide crisp.
                                    let push = pen.min(radius);
                                    pos.x += (diff.x / hlen) * push;
                                    pos.y += (diff.y / hlen) * push;
                                    moved = true;
                                }
                            }
                        }
                    }
                }
            }
            if !moved {
                break;
            }
        }
        pos
    }

    /// Cast a ray from `origin` along unit `dir` up to `max_dist`, returning the nearest hit
    /// distance against solid collider triangles and exterior `LAND` terrain.
    pub fn raycast_distance(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<f32> {
        self.raycast_hit(origin, dir, max_dist).map(|(_, _, t)| t)
    }

    /// Cast a ray from `origin` along unit `dir` up to `max_dist`, returning
    /// `(hit_point, surface_normal, t)` against solid collider triangles and exterior `LAND` terrain.
    /// The returned `surface_normal` is unit-length and oriented against `dir` (`normal.dot(dir) <= 0`).
    pub fn raycast_hit(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<(Vec3, Vec3, f32)> {
        if !max_dist.is_finite() || max_dist <= 0.0 {
            return None;
        }
        let mut best = max_dist;
        let mut best_normal = Vec3::Z;
        let mut hit_any = false;

        // 1. March 2D uniform grid cells along XY projection of the ray.
        let mut gx = (origin.x / GRID_CELL_SIZE).floor() as i32;
        let mut gy = (origin.y / GRID_CELL_SIZE).floor() as i32;
        let end_p = origin.add(dir.scale(max_dist));
        let end_gx = (end_p.x / GRID_CELL_SIZE).floor() as i32;
        let end_gy = (end_p.y / GRID_CELL_SIZE).floor() as i32;

        let step_x = if dir.x > 0.0 { 1 } else if dir.x < 0.0 { -1 } else { 0 };
        let step_y = if dir.y > 0.0 { 1 } else if dir.y < 0.0 { -1 } else { 0 };

        let mut t_max_x = if step_x > 0 {
            (((gx + 1) as f32 * GRID_CELL_SIZE) - origin.x) / dir.x
        } else if step_x < 0 {
            ((gx as f32 * GRID_CELL_SIZE) - origin.x) / dir.x
        } else {
            f32::INFINITY
        };
        let mut t_max_y = if step_y > 0 {
            (((gy + 1) as f32 * GRID_CELL_SIZE) - origin.y) / dir.y
        } else if step_y < 0 {
            ((gy as f32 * GRID_CELL_SIZE) - origin.y) / dir.y
        } else {
            f32::INFINITY
        };
        let t_delta_x = if step_x != 0 {
            GRID_CELL_SIZE / dir.x.abs()
        } else {
            f32::INFINITY
        };
        let t_delta_y = if step_y != 0 {
            GRID_CELL_SIZE / dir.y.abs()
        } else {
            f32::INFINITY
        };

        let mut t_cell_enter = 0.0f32;
        for _ in 0..256 {
            if t_cell_enter > best {
                break;
            }
            if let Some(list) = self.grid.get(&(gx, gy)) {
                for &ti in list {
                    let tri = &self.triangles[ti as usize];
                    if let Some(t) = ray_triangle_hit(origin, dir, tri.v0, tri.v1, tri.v2, best) {
                        if t < best {
                            best = t;
                            best_normal = if tri.normal.dot(dir) > 0.0 {
                                tri.normal.scale(-1.0)
                            } else {
                                tri.normal
                            };
                            hit_any = true;
                        }
                    }
                }
            }
            if gx == end_gx && gy == end_gy {
                break;
            }
            if t_max_x < t_max_y {
                t_cell_enter = t_max_x;
                t_max_x += t_delta_x;
                gx += step_x;
            } else {
                t_cell_enter = t_max_y;
                t_max_y += t_delta_y;
                gy += step_y;
            }
        }

        // 2. Check terrain heightfield crossing along ray up to `best` (including endpoint `best`).
        if !self.terrain.is_empty() {
            let step = 24.0f32.min(best.max(0.5));
            let mut prev_t = 0.0f32;
            let mut t = 0.0f32;
            loop {
                let sample_t = t.min(best);
                let p = origin.add(dir.scale(sample_t));
                if let Some(tz) = self.terrain.sample(p.x, p.y) {
                    if p.z <= tz {
                        let mut lo = prev_t;
                        let mut hi = sample_t;
                        for _ in 0..7 {
                            let mid = 0.5 * (lo + hi);
                            let mp = origin.add(dir.scale(mid));
                            if self
                                .terrain
                                .sample(mp.x, mp.y)
                                .map(|z| mp.z <= z)
                                .unwrap_or(false)
                            {
                                hi = mid;
                            } else {
                                lo = mid;
                            }
                        }
                        if hi <= best {
                            let hp = origin.add(dir.scale(hi));
                            best = hi;
                            let tn = self.terrain.sample_normal(hp.x, hp.y).unwrap_or(Vec3::Z);
                            best_normal = if tn.dot(dir) > 0.0 { tn.scale(-1.0) } else { tn };
                            hit_any = true;
                        }
                        break;
                    }
                }
                if sample_t >= best {
                    break;
                }
                prev_t = sample_t;
                t += step;
            }
        }

        if hit_any {
            let n = best_normal.normalize_or_z();
            Some((origin.add(dir.scale(best)), n, best))
        } else {
            None
        }
    }

    /// Sweep a small sphere of `radius` from `origin` along unit `dir` up to `max_dist`,
    /// returning `(contact_point, surface_normal, center_t)` against scene triangles & terrain.
    pub fn sphere_sweep(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_dist: f32,
        radius: f32,
    ) -> Option<(Vec3, Vec3, f32)> {
        let r = radius.max(0.0);
        let mut best: Option<(Vec3, Vec3, f32)> = None;
        if let Some((pt, n, t)) = self.raycast_hit(origin, dir, max_dist + r) {
            let center_t = (t - r).clamp(0.0, max_dist);
            best = Some((pt, n, center_t));
        }
        if r > 0.25 && max_dist > 0.0 {
            let end_p = origin.add(dir.scale(max_dist));
            let min_x = origin.x.min(end_p.x) - r;
            let max_x = origin.x.max(end_p.x) + r;
            let min_y = origin.y.min(end_p.y) - r;
            let max_y = origin.y.max(end_p.y) + r;
            let min_z = origin.z.min(end_p.z) - r;
            let max_z = origin.z.max(end_p.z) + r;
            let gx0 = (min_x / GRID_CELL_SIZE).floor() as i32;
            let gx1 = (max_x / GRID_CELL_SIZE).floor() as i32;
            let gy0 = (min_y / GRID_CELL_SIZE).floor() as i32;
            let gy1 = (max_y / GRID_CELL_SIZE).floor() as i32;
            let r2 = r * r;
            // Sample sphere against triangles at end position (catching grazing corner/edge contacts).
            let limit_t = best.map(|(_, _, t)| t).unwrap_or(max_dist);
            let test_p = origin.add(dir.scale(limit_t));
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    let Some(list) = self.grid.get(&(gx, gy)) else {
                        continue;
                    };
                    for &ti in list {
                        let tri = &self.triangles[ti as usize];
                        if tri.max_x < min_x
                            || tri.min_x > max_x
                            || tri.max_y < min_y
                            || tri.min_y > max_y
                            || tri.max_z < min_z
                            || tri.min_z > max_z
                        {
                            continue;
                        }
                        let cp = closest_point_on_triangle(test_p, tri.v0, tri.v1, tri.v2);
                        let diff = test_p.sub(cp);
                        let d2 = diff.length_sq();
                        if d2 < r2 && d2 > 1e-8 {
                            let d = d2.sqrt();
                            let n = diff.scale(1.0 / d);
                            if n.dot(dir) < 0.05 {
                                let pen = r - d;
                                let denom = (-n.dot(dir)).max(0.25);
                                let ct = (limit_t - pen / denom).clamp(0.0, limit_t);
                                if best.map(|(_, _, bt)| ct < bt).unwrap_or(true) {
                                    best = Some((cp, n, ct));
                                }
                            }
                        }
                    }
                }
            }
            // Terrain sphere contact at sweep end
            let check_t = best.map(|(_, _, t)| t).unwrap_or(max_dist);
            let tp = origin.add(dir.scale(check_t));
            if let Some(tz) = self.terrain.sample(tp.x, tp.y) {
                if tp.z - r <= tz {
                    let tn = self.terrain.sample_normal(tp.x, tp.y).unwrap_or(Vec3::Z);
                    let denom = (-dir.z).max(0.25);
                    let ct = (check_t - (tz + r - tp.z) / denom).clamp(0.0, check_t);
                    if best.map(|(_, _, bt)| ct <= bt).unwrap_or(true) {
                        let hp = Vec3::new(tp.x, tp.y, tz);
                        best = Some((hp, tn.normalize_or_z(), ct));
                    }
                }
            }
        }
        best
    }
}

/// Möller–Trumbore ray-triangle intersection returning distance `t` in `(0.001, max_t]`.
fn ray_triangle_hit(
    origin: Vec3,
    dir: Vec3,
    v0: Vec3,
    v1: Vec3,
    v2: Vec3,
    max_t: f32,
) -> Option<f32> {
    let e1 = v1.sub(v0);
    let e2 = v2.sub(v0);
    let pvec = dir.cross(e2);
    let det = e1.dot(pvec);
    if det.abs() < 1e-6 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = origin.sub(v0);
    let u = tvec.dot(pvec) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qvec = tvec.cross(e1);
    let v = dir.dot(qvec) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(qvec) * inv_det;
    if t > 1e-3 && t <= max_t {
        Some(t)
    } else {
        None
    }
}

/// Raycast from `origin` along unit `dir` up to `max_dist` against a list of AABBs,
/// returning `(index, distance)` for the closest hit.
pub fn raycast_aabbs(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    aabbs: &[Aabb],
    expand_margin: f32,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (idx, aabb) in aabbs.iter().enumerate() {
        let box_hit = if expand_margin > 0.0 {
            aabb.expanded(expand_margin)
                .intersects_ray(origin, dir, max_dist)
        } else {
            aabb.intersects_ray(origin, dir, max_dist)
        };
        if let Some(t) = box_hit {
            let better = match best {
                Some((_, bt)) => t < bt,
                None => true,
            };
            if better {
                best = Some((idx, t));
            }
        }
    }
    best
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MoveInput {
    pub forward: f32,
    pub strafe: f32,
    pub fly_vertical: f32,
    pub sprint: bool,
    pub crouch: bool,
    pub jump_pressed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PlayerController {
    pub foot_pos: Vec3,
    pub vel: Vec3,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub walk_mode: bool,
    pub grounded: bool,
    pub crouching: bool,
    pub distance_walked: f32,
    /// True when the Courier is sitting on a `FURN` chair/bench/stool.
    pub is_seated: bool,
    /// Smooth seated eye-height Z while `is_seated == true`.
    pub seat_eye_z: f32,
    /// Standing foot position saved before sitting so standing back up never clips into chair geometry.
    pub saved_stand_foot: Vec3,
}

impl PlayerController {
    /// Spawn a player in Walk mode (default) grounded cleanly onto the floor/terrain below `hint_eye_or_foot`.
    /// When `is_foot_pos` is true, `pos` is treated as foot coordinates (e.g. `XTEL` destination or `COCMarkerHeading`);
    /// otherwise `pos` is treated as an eye-height camera spawn and shifted down by `PLAYER_STAND_EYE`.
    pub fn spawn_grounded(
        pos: Vec3,
        yaw_deg: f32,
        pitch_deg: f32,
        is_foot_pos: bool,
        walk_mode: bool,
        collider: &SpatialCollider,
    ) -> Self {
        let mut foot = if is_foot_pos {
            pos
        } else {
            Vec3::new(pos.x, pos.y, pos.z - PLAYER_STAND_EYE)
        };

        let mut grounded = false;
        if walk_mode {
            // Probe downward from slightly above the spawn feet to land cleanly on floor/porch/terrain.
            if let Some((gz, _)) = collider.ground_height_below(foot.x, foot.y, foot.z + 96.0, 2048.0)
            {
                foot.z = gz;
                grounded = true;
            } else if let Some(tz) = collider.terrain().sample(foot.x, foot.y) {
                foot.z = tz;
                grounded = true;
            }
        }

        Self {
            foot_pos: foot,
            vel: Vec3::ZERO,
            yaw_deg,
            pitch_deg,
            walk_mode,
            grounded,
            crouching: false,
            distance_walked: 0.0,
            is_seated: false,
            seat_eye_z: foot.z + PLAYER_STAND_EYE,
            saved_stand_foot: foot,
        }
    }

    /// Smoothly sit the player onto a `FURN` chair/bench/stool, lowering eye height to seated level
    /// and facing outward along the furniture orientation.
    pub fn sit_on(&mut self, seat_pos: Vec3, seat_rot_z: f32, seat_aabb: Aabb) {
        if !self.is_seated {
            self.saved_stand_foot = self.foot_pos;
        }
        self.is_seated = true;
        self.crouching = false;
        self.vel = Vec3::ZERO;
        let cx = if seat_aabb.is_valid() {
            0.5 * (seat_aabb.min.x + seat_aabb.max.x)
        } else {
            seat_pos.x
        };
        let cy = if seat_aabb.is_valid() {
            0.5 * (seat_aabb.min.y + seat_aabb.max.y)
        } else {
            seat_pos.y
        };
        let base_z = if seat_aabb.is_valid() {
            seat_aabb.min.z.min(seat_pos.z)
        } else {
            seat_pos.z
        };
        self.foot_pos = Vec3::new(cx, cy, base_z);
        // Seated eye height (~72u above floor, clearly below 108u standing height).
        self.seat_eye_z = base_z + 72.0;
        self.yaw_deg = seat_rot_z.to_degrees().rem_euclid(360.0);
        self.pitch_deg = -4.0;
    }

    /// Stand cleanly back up from a chair/bench to the saved standing position.
    pub fn stand_up(&mut self) {
        if !self.is_seated {
            return;
        }
        self.is_seated = false;
        self.foot_pos = self.saved_stand_foot;
        self.vel = Vec3::ZERO;
    }

    pub fn eye_height(&self) -> f32 {
        if self.is_seated {
            (self.seat_eye_z - self.foot_pos.z).clamp(48.0, PLAYER_STAND_EYE - 16.0)
        } else if self.crouching {
            PLAYER_CROUCH_EYE
        } else {
            PLAYER_STAND_EYE
        }
    }

    pub fn capsule_height(&self) -> f32 {
        if self.crouching {
            PLAYER_CROUCH_HEIGHT
        } else {
            PLAYER_STAND_HEIGHT
        }
    }

    pub fn eye_pos(&self) -> Vec3 {
        if self.is_seated {
            Vec3::new(self.foot_pos.x, self.foot_pos.y, self.seat_eye_z)
        } else {
            Vec3::new(
                self.foot_pos.x,
                self.foot_pos.y,
                self.foot_pos.z + self.eye_height(),
            )
        }
    }

    pub fn forward_dir(&self) -> Vec3 {
        let yaw = self.yaw_deg.to_radians();
        let pitch = self.pitch_deg.to_radians();
        Vec3::new(yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()).normalize_or_z()
    }

    pub fn toggle_walk_mode(&mut self, collider: &SpatialCollider) {
        self.walk_mode = !self.walk_mode;
        self.vel = Vec3::ZERO;
        if self.walk_mode {
            // If toggled back to walk near ground, snap softly if very close; otherwise fall under gravity.
            if let Some((gz, _)) =
                collider.ground_height_below(self.foot_pos.x, self.foot_pos.y, self.foot_pos.z + 32.0, 48.0)
            {
                self.foot_pos.z = gz;
                self.grounded = true;
            } else {
                self.grounded = false;
            }
        } else {
            self.grounded = false;
            self.crouching = false;
        }
    }

    /// Advance the player controller by `dt` seconds. Returns `true` if a footstep cadence crossed.
    pub fn step(
        &mut self,
        dt: f32,
        input: MoveInput,
        is_interior: bool,
        collider: &SpatialCollider,
    ) -> bool {
        let dt = dt.clamp(0.0001, 0.05);
        if !self.walk_mode {
            self.step_free_fly(dt, input, is_interior);
            return false;
        }

        self.crouching = input.crouch;
        let height = self.capsule_height();

        // Horizontal movement vector on XY plane
        let yaw = self.yaw_deg.to_radians();
        let flat_fwd = Vec3::new(yaw.sin(), yaw.cos(), 0.0);
        let flat_right = Vec3::new(yaw.cos(), -yaw.sin(), 0.0);
        let mut wish = flat_fwd
            .scale(input.forward)
            .add(flat_right.scale(input.strafe));
        let wish_len = wish.length();
        if wish_len > 1.0 {
            wish = wish.scale(1.0 / wish_len);
        }

        let mut speed = PLAYER_WALK_SPEED;
        if input.sprint && !self.crouching {
            speed *= PLAYER_SPRINT_MULT;
        } else if self.crouching {
            speed *= PLAYER_CROUCH_MULT;
        }

        let desired_dx = wish.x * speed * dt;
        let desired_dy = wish.y * speed * dt;
        let desired_dist = (desired_dx * desired_dx + desired_dy * desired_dy).sqrt();

        // 1. Try horizontal movement with wall slide + step-up over stairs/porches
        if desired_dist > 1e-5 {
            let flat_target = Vec3::new(
                self.foot_pos.x + desired_dx,
                self.foot_pos.y + desired_dy,
                self.foot_pos.z,
            );
            let flat_resolved = collider.resolve_capsule_horizontal(
                flat_target,
                PLAYER_RADIUS,
                height,
                PLAYER_STEP_HEIGHT,
            );
            let flat_prog = ((flat_resolved.x - self.foot_pos.x).powi(2)
                + (flat_resolved.y - self.foot_pos.y).powi(2))
            .sqrt();

            let mut chosen = flat_resolved;

            // If grounded and blocked or climbing stairs, test a stepped-up capsule.
            if self.grounded && flat_prog < desired_dist * 0.90 {
                let stepped_target = Vec3::new(
                    self.foot_pos.x + desired_dx,
                    self.foot_pos.y + desired_dy,
                    self.foot_pos.z + PLAYER_STEP_HEIGHT,
                );
                let stepped_resolved = collider.resolve_capsule_horizontal(
                    stepped_target,
                    PLAYER_RADIUS,
                    height,
                    8.0,
                );
                let stepped_prog = ((stepped_resolved.x - self.foot_pos.x).powi(2)
                    + (stepped_resolved.y - self.foot_pos.y).powi(2))
                .sqrt();

                if stepped_prog > flat_prog + 0.25 {
                    // Check there's actually walkable ground on the step and headroom above it.
                    if let Some((step_gz, _)) = collider.ground_height_below(
                        stepped_resolved.x,
                        stepped_resolved.y,
                        self.foot_pos.z + PLAYER_STEP_HEIGHT + 4.0,
                        PLAYER_STEP_HEIGHT + 8.0,
                    ) {
                        let ceiling_ok = collider
                            .ceiling_height_above(
                                stepped_resolved.x,
                                stepped_resolved.y,
                                step_gz + 16.0,
                                height,
                            )
                            .map(|cz| cz >= step_gz + height - 4.0)
                            .unwrap_or(true);
                        if ceiling_ok && step_gz >= self.foot_pos.z - 2.0 {
                            chosen = Vec3::new(stepped_resolved.x, stepped_resolved.y, step_gz);
                        }
                    }
                }
            }

            let moved_xy = ((chosen.x - self.foot_pos.x).powi(2)
                + (chosen.y - self.foot_pos.y).powi(2))
            .sqrt();
            self.foot_pos = chosen;
            if self.grounded {
                self.distance_walked += moved_xy;
            }
        }

        // 2. Jump & gravity
        if self.grounded && input.jump_pressed {
            self.vel.z = PLAYER_JUMP_SPEED;
            self.grounded = false;
        }
        if !self.grounded {
            self.vel.z = (self.vel.z + PLAYER_GRAVITY * dt).max(-2200.0);
        }

        let prev_z = self.foot_pos.z;
        let next_z = prev_z + self.vel.z * dt;

        // Ceiling clamp while rising
        if self.vel.z > 0.0 {
            if let Some(cz) = collider.ceiling_height_above(
                self.foot_pos.x,
                self.foot_pos.y,
                prev_z + height * 0.5,
                height * 0.5 + (next_z - prev_z) + 8.0,
            ) {
                if next_z + height > cz {
                    self.foot_pos.z = (cz - height).max(prev_z);
                    self.vel.z = 0.0;
                } else {
                    self.foot_pos.z = next_z;
                }
            } else {
                self.foot_pos.z = next_z;
            }
        } else {
            // Probe walkable floor from slightly above prev_z (to climb smooth slopes & stairs)
            let probe_top = prev_z + PLAYER_STEP_HEIGHT;
            let probe_drop = if self.grounded {
                PLAYER_STEP_HEIGHT * 2.2
            } else {
                PLAYER_STEP_HEIGHT + (prev_z - next_z).max(0.0) + 12.0
            };

            if let Some((gz, _normal)) =
                collider.ground_height_below(self.foot_pos.x, self.foot_pos.y, probe_top, probe_drop)
            {
                if self.grounded {
                    // Stay smoothly stuck to slopes & stairs descending within step_height
                    if gz >= prev_z - PLAYER_STEP_HEIGHT && gz <= prev_z + PLAYER_STEP_HEIGHT {
                        self.foot_pos.z = gz;
                        self.vel.z = 0.0;
                        self.grounded = true;
                    } else {
                        self.foot_pos.z = next_z;
                        self.grounded = false;
                    }
                } else if next_z <= gz + 2.0 {
                    self.foot_pos.z = gz;
                    self.vel.z = 0.0;
                    self.grounded = true;
                } else {
                    self.foot_pos.z = next_z;
                }
            } else {
                self.foot_pos.z = next_z;
                self.grounded = false;
            }
        }

        // Exterior terrain floor safety net: never tunnel beneath exterior ground heightmap.
        if let Some(tz) = collider.terrain().sample(self.foot_pos.x, self.foot_pos.y) {
            if self.foot_pos.z < tz {
                self.foot_pos.z = tz;
                if self.vel.z < 0.0 {
                    self.vel.z = 0.0;
                }
                self.grounded = true;
            }
        }

        // Footstep cadence every ~115 units walked
        if self.grounded && self.distance_walked >= 115.0 {
            self.distance_walked -= 115.0;
            true
        } else {
            false
        }
    }

    fn step_free_fly(&mut self, dt: f32, input: MoveInput, is_interior: bool) {
        let base_speed = if is_interior { 260.0 } else { 680.0 };
        let mult = if input.sprint { 3.5 } else { 1.0 };
        let fwd = self.forward_dir();
        let right = fwd.cross(Vec3::Z).normalize_or_z();
        let delta = fwd
            .scale(input.forward)
            .add(right.scale(input.strafe))
            .add(Vec3::Z.scale(input.fly_vertical))
            .scale(base_speed * mult * dt);
        self.foot_pos = self.foot_pos.add(delta);
    }
}

/// Evaluate triangle Z at `(px, py)` if `(px, py)` falls inside the triangle's XY projection.
#[inline]
fn eval_triangle_z_at_xy(tri: &ColliderTri, px: f32, py: f32) -> Option<f32> {
    let ax = tri.v0.x;
    let ay = tri.v0.y;
    let bx = tri.v1.x;
    let by = tri.v1.y;
    let cx = tri.v2.x;
    let cy = tri.v2.y;

    let v0x = bx - ax;
    let v0y = by - ay;
    let v1x = cx - ax;
    let v1y = cy - ay;
    let denom = v0x * v1y - v1x * v0y;
    if denom.abs() < 1e-6 {
        return None;
    }
    let inv = 1.0 / denom;
    let dx = px - ax;
    let dy = py - ay;
    let u = (dx * v1y - v1x * dy) * inv;
    let v = (v0x * dy - dx * v0y) * inv;
    const EPS: f32 = -1e-3;
    if u >= EPS && v >= EPS && (u + v) <= 1.0 - EPS {
        let w = 1.0 - u - v;
        Some(w * tri.v0.z + u * tri.v1.z + v * tri.v2.z)
    } else {
        None
    }
}

/// Exact closest point on triangle `(a, b, c)` to query point `p` (Ericson Voronoi-region test).
fn closest_point_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b.sub(a);
    let ac = c.sub(a);
    let ap = p.sub(a);
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = p.sub(b);
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a.add(ab.scale(v));
    }

    let cp = p.sub(c);
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a.add(ac.scale(w));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b.add(c.sub(b).scale(w));
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a.add(ab.scale(v)).add(ac.scale(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_quad(col: &mut SpatialCollider, a: Vec3, b: Vec3, c: Vec3, d: Vec3) {
        col.add_triangle(a, b, c);
        col.add_triangle(a, c, d);
    }

    #[test]
    fn player_settles_on_floor_without_falling_through() {
        let mut col = SpatialCollider::default();
        add_quad(
            &mut col,
            Vec3::new(-200.0, -200.0, 100.0),
            Vec3::new(200.0, -200.0, 100.0),
            Vec3::new(200.0, 200.0, 100.0),
            Vec3::new(-200.0, 200.0, 100.0),
        );

        let mut player = PlayerController::spawn_grounded(
            Vec3::new(0.0, 0.0, 140.0),
            0.0,
            0.0,
            true,
            true,
            &col,
        );
        assert!(player.grounded);
        assert!((player.foot_pos.z - 100.0).abs() < 1e-2);

        // Simulate 60 gravity ticks standing still
        for _ in 0..60 {
            player.step(1.0 / 60.0, MoveInput::default(), true, &col);
        }
        assert!(player.grounded);
        assert!((player.foot_pos.z - 100.0).abs() < 1e-2);
    }

    #[test]
    fn player_steps_up_stairs_and_slides_along_wall() {
        let mut col = SpatialCollider::default();
        // Lower floor at z=0, y in [-100, 100]
        add_quad(
            &mut col,
            Vec3::new(-200.0, -100.0, 0.0),
            Vec3::new(200.0, -100.0, 0.0),
            Vec3::new(200.0, 100.0, 0.0),
            Vec3::new(-200.0, 100.0, 0.0),
        );
        // Step riser at y=100 (z=0..20) and upper landing at z=20, y in [100, 300]
        add_quad(
            &mut col,
            Vec3::new(-200.0, 100.0, 0.0),
            Vec3::new(200.0, 100.0, 0.0),
            Vec3::new(200.0, 100.0, 20.0),
            Vec3::new(-200.0, 100.0, 20.0),
        );
        add_quad(
            &mut col,
            Vec3::new(-200.0, 100.0, 20.0),
            Vec3::new(200.0, 100.0, 20.0),
            Vec3::new(200.0, 300.0, 20.0),
            Vec3::new(-200.0, 300.0, 20.0),
        );
        // Solid wall at y=250 (z=20..220)
        add_quad(
            &mut col,
            Vec3::new(-200.0, 250.0, 20.0),
            Vec3::new(200.0, 250.0, 20.0),
            Vec3::new(200.0, 250.0, 220.0),
            Vec3::new(-200.0, 250.0, 220.0),
        );

        let mut player = PlayerController::spawn_grounded(
            Vec3::new(0.0, 50.0, 0.0),
            0.0, // North (+Y)
            0.0,
            true,
            true,
            &col,
        );
        // Walk north up the step and into the wall with slight strafe
        for _ in 0..90 {
            player.step(
                1.0 / 60.0,
                MoveInput {
                    forward: 1.0,
                    strafe: 0.4,
                    ..Default::default()
                },
                true,
                &col,
            );
        }
        assert!(player.grounded);
        assert!(
            (player.foot_pos.z - 20.0).abs() < 1.0,
            "expected player to climb onto z=20 step, got z={}",
            player.foot_pos.z
        );
        // Should slide along wall at y=250 without penetrating past y=250-radius
        assert!(
            player.foot_pos.y <= 250.0 - PLAYER_RADIUS + 2.0,
            "player tunneled through wall: y={}",
            player.foot_pos.y
        );
        assert!(
            player.foot_pos.x > 40.0,
            "player should slide east along wall, got x={}",
            player.foot_pos.x
        );
    }

    #[test]
    fn raycast_picks_closest_door_within_reach() {
        let aabbs = [
            Aabb {
                min: Vec3::new(-20.0, 120.0, 0.0),
                max: Vec3::new(20.0, 140.0, 140.0),
            },
            Aabb {
                min: Vec3::new(-20.0, 260.0, 0.0),
                max: Vec3::new(20.0, 280.0, 140.0),
            },
        ];
        let hit = raycast_aabbs(Vec3::new(0.0, 0.0, 100.0), Vec3::Y, 180.0, &aabbs, 6.0);
        assert!(hit.is_some());
        assert_eq!(hit.unwrap().0, 0);

        let miss = raycast_aabbs(Vec3::new(0.0, 0.0, 100.0), Vec3::X, 180.0, &aabbs, 6.0);
        assert!(miss.is_none());
    }

    #[test]
    fn collider_raycast_stops_bullets_on_walls() {
        let mut col = SpatialCollider::default();
        add_quad(
            &mut col,
            Vec3::new(-100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 200.0),
            Vec3::new(-100.0, 200.0, 200.0),
        );
        let hit = col.raycast_distance(Vec3::new(0.0, 0.0, 100.0), Vec3::Y, 1000.0);
        assert!(hit.is_some());
        assert!((hit.unwrap() - 200.0).abs() < 1e-2);

        let miss = col.raycast_distance(Vec3::new(0.0, 0.0, 100.0), Vec3::X, 1000.0);
        assert!(miss.is_none());
    }

    #[test]
    fn raycast_hit_and_sphere_sweep_return_oriented_normals() {
        let mut col = SpatialCollider::default();
        add_quad(
            &mut col,
            Vec3::new(-100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 0.0),
            Vec3::new(100.0, 200.0, 200.0),
            Vec3::new(-100.0, 200.0, 200.0),
        );
        // Hit from -Y side -> normal must point -Y (against incoming ray)
        let (pt, n, t) = col
            .raycast_hit(Vec3::new(0.0, 0.0, 100.0), Vec3::Y, 500.0)
            .expect("hit front");
        assert!((t - 200.0).abs() < 1e-2);
        assert!((pt.y - 200.0).abs() < 1e-2);
        assert!(n.y < -0.99, "expected -Y normal, got {n:?}");

        // Hit from +Y side -> normal must flip to +Y
        let (_pt2, n2, t2) = col
            .raycast_hit(Vec3::new(0.0, 350.0, 100.0), Vec3::new(0.0, -1.0, 0.0), 500.0)
            .expect("hit back");
        assert!((t2 - 150.0).abs() < 1e-2);
        assert!(n2.y > 0.99, "expected +Y normal, got {n2:?}");

        // Sphere sweep stops `radius` units before wall
        let (_sp, sn, st) = col
            .sphere_sweep(Vec3::new(0.0, 100.0, 100.0), Vec3::Y, 200.0, 10.0)
            .expect("sphere hit");
        assert!((st - 90.0).abs() < 0.2, "st={st}");
        assert!(sn.y < -0.99);
    }
}
