//! Bethesda `NAVM` NavMesh triangle adjacency graph, O(1) spatial triangle lookup,
//! A* pathfinding across stitched interior/exterior cells (`NVEX`), and 2D funnel string-pulling.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use openbryo_formats::esm::{EsmIndex, NavMeshRecord, NaviConnInfo, NaviMeshInfo};
use openbryo_formats::math::Vec3;

const SPATIAL_CELL_SIZE: f32 = 256.0;
const ASTAR_MAX_EXPANSIONS: usize = 2048;

#[derive(Clone, Debug)]
struct NavTri {
    navm_form_id: u32,
    verts: [u32; 3],
    /// Adjacent triangle indices in unified graph space (`u32::MAX` = border / unconnected).
    neighbors: [u32; 3],
    centroid: Vec3,
}

#[derive(Clone, Copy, Debug)]
struct AStarNode {
    tri: u32,
    f_score: f32,
}

impl PartialEq for AStarNode {
    fn eq(&self, other: &Self) -> bool {
        self.tri == other.tri && self.f_score.to_bits() == other.f_score.to_bits()
    }
}
impl Eq for AStarNode {}

impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order for min-heap
        other
            .f_score
            .total_cmp(&self.f_score)
            .then_with(|| other.tri.cmp(&self.tri))
    }
}

impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Whole-world `NAVI` (`NVMI` + `NVCI`) navigation-mesh connectivity graph for cross-cell routing.
#[derive(Clone, Debug, Default)]
pub struct NaviGraph {
    pub version: u32,
    pub infos: HashMap<u32, NaviMeshInfo>,
    pub conns: HashMap<u32, NaviConnInfo>,
    /// Teleport door `REFR` FormID -> `NAVM` FormIDs referencing it in `NVCI::doors`.
    door_to_navms: HashMap<u32, Vec<u32>>,
    /// Bidirectional `XTEL` teleport door pairing (`door_a -> door_b`).
    door_pairs: HashMap<u32, u32>,
}

impl NaviGraph {
    /// Build a `NaviGraph` from `EsmIndex::navmesh_info` and `EsmIndex::door_portals`.
    pub fn from_esm(esm: &EsmIndex) -> Self {
        let mut g = Self::default();
        if let Some(navi) = esm.navmesh_info.as_ref() {
            g.version = navi.version;
            g.infos.reserve(navi.infos.len());
            for info in &navi.infos {
                g.infos.insert(info.navmesh_id, *info);
            }
            g.conns.reserve(navi.conns.len());
            for cn in &navi.conns {
                for &door_id in &cn.doors {
                    if door_id != 0 {
                        g.door_to_navms
                            .entry(door_id)
                            .or_default()
                            .push(cn.navmesh_id);
                    }
                }
                g.conns.insert(cn.navmesh_id, cn.clone());
            }
        }
        g.door_pairs.reserve(esm.door_portals.len() * 2);
        for dp in &esm.door_portals {
            if dp.door_ref_id != 0 && dp.dest_door_ref_id != 0 {
                g.door_pairs.insert(dp.door_ref_id, dp.dest_door_ref_id);
                g.door_pairs.insert(dp.dest_door_ref_id, dp.door_ref_id);
            }
        }
        g
    }

    /// Find a navmesh FormID route from `from_nm` to `to_nm` via BFS across `NVCI` preferred,
    /// connected, and `XTEL`-linked door edges.
    pub fn find_navmesh_route(&self, from_nm: u32, to_nm: u32) -> Option<Vec<u32>> {
        let empty = HashSet::new();
        self.find_navmesh_route_filtered(from_nm, to_nm, &empty, &empty)
    }

    /// Same as [`Self::find_navmesh_route`], skipping navmeshes in `disabled_navmeshes` and
    /// teleport doors in `disabled_doors`.
    pub fn find_navmesh_route_filtered(
        &self,
        from_nm: u32,
        to_nm: u32,
        disabled_navmeshes: &HashSet<u32>,
        disabled_doors: &HashSet<u32>,
    ) -> Option<Vec<u32>> {
        if from_nm == 0 || to_nm == 0 {
            return None;
        }
        if disabled_navmeshes.contains(&from_nm) || disabled_navmeshes.contains(&to_nm) {
            return None;
        }
        if from_nm == to_nm {
            return Some(vec![from_nm]);
        }
        if !self.infos.contains_key(&from_nm) && !self.conns.contains_key(&from_nm) {
            return None;
        }
        let mut parent: HashMap<u32, u32> = HashMap::new();
        let mut queue: VecDeque<u32> = VecDeque::new();
        parent.insert(from_nm, 0);
        queue.push_back(from_nm);

        let try_push = |next: u32,
                            cur: u32,
                            parent: &mut HashMap<u32, u32>,
                            queue: &mut VecDeque<u32>|
         -> bool {
            if next == 0 || disabled_navmeshes.contains(&next) || parent.contains_key(&next) {
                return false;
            }
            parent.insert(next, cur);
            if next == to_nm {
                return true;
            }
            queue.push_back(next);
            false
        };

        while let Some(cur) = queue.pop_front() {
            let Some(cn) = self.conns.get(&cur) else {
                continue;
            };
            // Explore preferred links before regular connected links, then XTEL door links.
            for &nb in cn.preferred.iter().chain(cn.connected.iter()) {
                if try_push(nb, cur, &mut parent, &mut queue) {
                    return Some(reconstruct_navi_route(&parent, from_nm, to_nm));
                }
            }
            for &door_id in &cn.doors {
                if door_id == 0 || disabled_doors.contains(&door_id) {
                    continue;
                }
                if let Some(&dest_door) = self.door_pairs.get(&door_id) {
                    if disabled_doors.contains(&dest_door) {
                        continue;
                    }
                    if let Some(dst_navms) = self.door_to_navms.get(&dest_door) {
                        for &nb in dst_navms {
                            if try_push(nb, cur, &mut parent, &mut queue) {
                                return Some(reconstruct_navi_route(&parent, from_nm, to_nm));
                            }
                        }
                    }
                }
            }
        }
        None
    }
}

fn reconstruct_navi_route(parent: &HashMap<u32, u32>, from_nm: u32, to_nm: u32) -> Vec<u32> {
    let mut path = vec![to_nm];
    let mut cur = to_nm;
    while cur != from_nm {
        let Some(&prev) = parent.get(&cur) else {
            break;
        };
        if prev == 0 {
            break;
        }
        path.push(prev);
        cur = prev;
    }
    path.reverse();
    path
}

/// Unified per-scene NavMesh graph supporting sub-millisecond A* pathfinding + funnel smoothing.
#[derive(Clone, Debug, Default)]
pub struct NavMeshGraph {
    vertices: Vec<Vec3>,
    triangles: Vec<NavTri>,
    grid: HashMap<(i32, i32), Vec<u32>>,
    external_links_stitched: usize,
    /// Runtime-disabled `NAVM` FormIDs toggled via `EnableNavmesh`.
    pub disabled_navmeshes: HashSet<u32>,
    /// Runtime-disabled linked path point / portal refs toggled via `DisableLinkedPathPoints`/`EnableLinkedPathPoints`.
    pub disabled_path_links: HashSet<u32>,
    /// Global triangle index -> `NVDP` door/portal reference FormIDs bound to that triangle.
    tri_path_links: HashMap<u32, Vec<u32>>,
}

impl NavMeshGraph {
    /// Build a unified NavMesh graph from all `NAVM` records loaded in the current `Scene`,
    /// resolving local edges and stitching cross-cell `NVEX` external connections.
    pub fn from_records(records: &[NavMeshRecord]) -> Self {
        if records.is_empty() {
            return Self::default();
        }

        let mut total_verts = 0usize;
        let mut total_tris = 0usize;
        let mut navm_tri_offsets: HashMap<u32, u32> = HashMap::with_capacity(records.len());
        let mut navm_tri_counts: HashMap<u32, usize> = HashMap::with_capacity(records.len());

        for rec in records {
            navm_tri_offsets.insert(rec.form_id, total_tris as u32);
            navm_tri_counts.insert(rec.form_id, rec.triangles.len());
            total_verts += rec.vertices.len();
            total_tris += rec.triangles.len();
        }

        let mut vertices = Vec::with_capacity(total_verts);
        let mut triangles = Vec::with_capacity(total_tris);
        let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        let mut tri_path_links: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut external_links_stitched = 0usize;

        let mut vert_offset = 0u32;
        let mut tri_offset = 0u32;

        for rec in records {
            for &v in &rec.vertices {
                vertices.push(Vec3::new(v[0], v[1], v[2]));
            }
            let local_v_len = rec.vertices.len();
            let local_t_len = rec.triangles.len();

            for (ti, raw_tri) in rec.triangles.iter().enumerate() {
                let v0i = raw_tri.verts[0] as usize;
                let v1i = raw_tri.verts[1] as usize;
                let v2i = raw_tri.verts[2] as usize;
                let (p0, p1, p2) = if v0i < local_v_len && v1i < local_v_len && v2i < local_v_len {
                    (
                        vertices[(vert_offset as usize) + v0i],
                        vertices[(vert_offset as usize) + v1i],
                        vertices[(vert_offset as usize) + v2i],
                    )
                } else {
                    (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO)
                };

                let mut neighbors = [u32::MAX; 3];
                for e in 0..3 {
                    let nb = raw_tri.neighbors[e];
                    if raw_tri.is_edge_external(e) {
                        if let Some(ext) = rec.external_conns.get(nb as usize) {
                            if let (Some(&dst_off), Some(&dst_cnt)) = (
                                navm_tri_offsets.get(&ext.target_navm_id),
                                navm_tri_counts.get(&ext.target_navm_id),
                            ) {
                                if (ext.target_tri as usize) < dst_cnt {
                                    neighbors[e] = dst_off + ext.target_tri as u32;
                                    external_links_stitched += 1;
                                }
                            }
                        }
                    } else if nb != 0xFFFF && (nb as usize) < local_t_len {
                        neighbors[e] = tri_offset + nb as u32;
                    }
                }

                let centroid = p0.add(p1).add(p2).scale(1.0 / 3.0);
                let global_tri_idx = tri_offset + ti as u32;
                let verts = [
                    vert_offset + (v0i.min(local_v_len.saturating_sub(1)) as u32),
                    vert_offset + (v1i.min(local_v_len.saturating_sub(1)) as u32),
                    vert_offset + (v2i.min(local_v_len.saturating_sub(1)) as u32),
                ];

                let min_x = p0.x.min(p1.x).min(p2.x);
                let max_x = p0.x.max(p1.x).max(p2.x);
                let min_y = p0.y.min(p1.y).min(p2.y);
                let max_y = p0.y.max(p1.y).max(p2.y);
                let gx0 = (min_x / SPATIAL_CELL_SIZE).floor() as i32;
                let gx1 = (max_x / SPATIAL_CELL_SIZE).floor() as i32;
                let gy0 = (min_y / SPATIAL_CELL_SIZE).floor() as i32;
                let gy1 = (max_y / SPATIAL_CELL_SIZE).floor() as i32;
                for gy in gy0..=gy1 {
                    for gx in gx0..=gx1 {
                        grid.entry((gx, gy)).or_default().push(global_tri_idx);
                    }
                }

                triangles.push(NavTri {
                    navm_form_id: rec.form_id,
                    verts,
                    neighbors,
                    centroid,
                });
            }

            for dp in &rec.door_portals {
                if dp.door_ref_id != 0 && (dp.tri_idx as usize) < local_t_len {
                    tri_path_links
                        .entry(tri_offset + dp.tri_idx as u32)
                        .or_default()
                        .push(dp.door_ref_id);
                }
            }

            vert_offset += local_v_len as u32;
            tri_offset += local_t_len as u32;
        }

        Self {
            vertices,
            triangles,
            grid,
            external_links_stitched,
            disabled_navmeshes: HashSet::new(),
            disabled_path_links: HashSet::new(),
            tri_path_links,
        }
    }

    pub fn set_navmesh_enabled(&mut self, navm_id: u32, enabled: bool) {
        if enabled {
            self.disabled_navmeshes.remove(&navm_id);
        } else if navm_id != 0 {
            self.disabled_navmeshes.insert(navm_id);
        }
    }

    pub fn is_navmesh_enabled(&self, navm_id: u32) -> bool {
        !self.disabled_navmeshes.contains(&navm_id)
    }

    pub fn set_path_link_enabled(&mut self, ref_id: u32, enabled: bool) {
        if enabled {
            self.disabled_path_links.remove(&ref_id);
        } else if ref_id != 0 {
            self.disabled_path_links.insert(ref_id);
        }
    }

    pub fn is_path_link_enabled(&self, ref_id: u32) -> bool {
        !self.disabled_path_links.contains(&ref_id)
    }

    /// Associate a triangle index with a runtime path-link / portal reference FormID
    /// (checked against [`Self::disabled_path_links`] during [`Self::find_path`]).
    pub fn bind_path_link(&mut self, tri_idx: usize, ref_id: u32) {
        if ref_id != 0 && tri_idx < self.triangles.len() {
            self.tri_path_links
                .entry(tri_idx as u32)
                .or_default()
                .push(ref_id);
        }
    }

    #[inline]
    fn is_triangle_link_blocked(&self, tri_idx: u32, from_navm: u32, to_navm: u32) -> bool {
        if self.disabled_path_links.is_empty() {
            return false;
        }
        if from_navm != to_navm && self.disabled_path_links.contains(&to_navm) {
            return true;
        }
        if let Some(links) = self.tri_path_links.get(&tri_idx) {
            return links.iter().any(|id| self.disabled_path_links.contains(id));
        }
        false
    }

    pub fn is_empty(&self) -> bool {
        self.triangles.is_empty()
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    pub fn external_link_count(&self) -> usize {
        self.external_links_stitched
    }

    #[inline]
    fn tri_verts(&self, tri_idx: usize) -> (Vec3, Vec3, Vec3) {
        let t = &self.triangles[tri_idx];
        (
            self.vertices[t.verts[0] as usize],
            self.vertices[t.verts[1] as usize],
            self.vertices[t.verts[2] as usize],
        )
    }

    /// Find the nearest NavMesh triangle and projected point on it for world position `pos`.
    /// Prefer the surface underfoot within one step. At a mesh boundary an
    /// overlapping balcony must not take precedence over a nearby floor edge.
    pub fn find_nearest_triangle(&self, pos: Vec3) -> Option<(usize, Vec3)> {
        if self.triangles.is_empty() {
            return None;
        }
        let gx = (pos.x / SPATIAL_CELL_SIZE).floor() as i32;
        let gy = (pos.y / SPATIAL_CELL_SIZE).floor() as i32;

        // 1. Check triangles in the local 3x3 spatial buckets first
        let mut best_inside: Option<(f32, usize, Vec3)> = None;
        let mut best_near: Option<(f32, usize, Vec3)> = None;

        for dy in -1..=1 {
            for dx in -1..=1 {
                let Some(bucket) = self.grid.get(&(gx + dx, gy + dy)) else {
                    continue;
                };
                for &ti_u32 in bucket {
                    let ti = ti_u32 as usize;
                    if !self.disabled_navmeshes.is_empty()
                        && self.disabled_navmeshes.contains(&self.triangles[ti].navm_form_id)
                    {
                        continue;
                    }
                    let (a, b, c) = self.tri_verts(ti);
                    if let Some(z_on_tri) = point_in_tri_2d_z(pos.x, pos.y, a, b, c) {
                        let dz = (z_on_tri - pos.z).abs();
                        if best_inside.map(|(bd, _, _)| dz < bd).unwrap_or(true) {
                            best_inside = Some((dz, ti, Vec3::new(pos.x, pos.y, z_on_tri)));
                        }
                    } else {
                        let q = closest_point_on_tri_2d(pos, a, b, c);
                        let d2 = weighted_dist_sq(pos, q);
                        if best_near.map(|(bd, _, _)| d2 < bd).unwrap_or(true) {
                            best_near = Some((d2, ti, q));
                        }
                    }
                }
            }
        }

        if let Some((dz, ti, p)) = best_inside {
            // Walls and doorways often leave a narrow strip outside the floor
            // triangles. Compare the nearest edge in the same metric as the
            // fallback search, while keeping the current ramp or stair tread.
            if dz > crate::physics::PLAYER_STEP_HEIGHT {
                if let Some((d2, edge, q)) = best_near {
                    if (q.z - pos.z).abs() + crate::physics::PLAYER_STEP_HEIGHT < dz
                        && d2 <= 384.0 * 384.0
                        && d2 < weighted_dist_sq(pos, p)
                    {
                        return Some((edge, q));
                    }
                }
            }
            return Some((ti, p));
        }
        if let Some((d2, ti, p)) = best_near {
            if d2 <= 384.0 * 384.0 {
                return Some((ti, p));
            }
        }

        // 2. Fallback scan across all triangles when actor is outside immediate 3x3 buckets
        for ti in 0..self.triangles.len() {
            if !self.disabled_navmeshes.is_empty()
                && self.disabled_navmeshes.contains(&self.triangles[ti].navm_form_id)
            {
                continue;
            }
            let (a, b, c) = self.tri_verts(ti);
            let q = closest_point_on_tri_2d(pos, a, b, c);
            let d2 = weighted_dist_sq(pos, q);
            if best_near.map(|(bd, _, _)| d2 < bd).unwrap_or(true) {
                best_near = Some((d2, ti, q));
            }
        }
        best_near.map(|(_, ti, p)| (ti, p))
    }

    /// Compute a smooth NavMesh path from `start` to `goal` using A* triangle search and
    /// 2D funnel string-pulling. Returns waypoints ending at `goal` (or empty if no NavMesh).
    pub fn find_path(&self, start: Vec3, goal: Vec3) -> Vec<Vec3> {
        let Some((start_tri, start_proj)) = self.find_nearest_triangle(start) else {
            return Vec::new();
        };
        let Some((goal_tri, goal_proj)) = self.find_nearest_triangle(goal) else {
            return Vec::new();
        };
        if start_tri == goal_tri {
            return vec![goal_proj];
        }

        // A* over triangle graph
        let n = self.triangles.len();
        let mut g_score = vec![f32::INFINITY; n];
        let mut came_from = vec![u32::MAX; n];
        let mut closed = vec![false; n];
        let mut open = BinaryHeap::new();

        g_score[start_tri] = 0.0;
        open.push(AStarNode {
            tri: start_tri as u32,
            f_score: dist_3d(self.triangles[start_tri].centroid, goal_proj),
        });

        let mut best_reached = start_tri;
        let mut best_goal_dist = dist_3d(self.triangles[start_tri].centroid, goal_proj);
        let mut expansions = 0usize;
        let mut found = false;

        while let Some(cur) = open.pop() {
            let ci = cur.tri as usize;
            if ci == goal_tri {
                found = true;
                best_reached = goal_tri;
                break;
            }
            if closed[ci] {
                continue;
            }
            closed[ci] = true;
            expansions += 1;
            if expansions >= ASTAR_MAX_EXPANSIONS {
                break;
            }

            let cur_centroid = self.triangles[ci].centroid;
            let cur_g = g_score[ci];
            let d_goal = dist_3d(cur_centroid, goal_proj);
            if d_goal < best_goal_dist {
                best_goal_dist = d_goal;
                best_reached = ci;
            }

            for e in 0..3 {
                let nb_u32 = self.triangles[ci].neighbors[e];
                if nb_u32 == u32::MAX {
                    continue;
                }
                let ni = nb_u32 as usize;
                if ni >= n || closed[ni] {
                    continue;
                }
                if !self.disabled_navmeshes.is_empty()
                    && self.disabled_navmeshes.contains(&self.triangles[ni].navm_form_id)
                {
                    continue;
                }
                if self.is_triangle_link_blocked(
                    nb_u32,
                    self.triangles[ci].navm_form_id,
                    self.triangles[ni].navm_form_id,
                ) {
                    continue;
                }
                let step_cost = dist_3d(cur_centroid, self.triangles[ni].centroid).max(1.0);
                let tent_g = cur_g + step_cost;
                if tent_g < g_score[ni] {
                    came_from[ni] = ci as u32;
                    g_score[ni] = tent_g;
                    let h = dist_3d(self.triangles[ni].centroid, goal_proj);
                    open.push(AStarNode {
                        tri: nb_u32,
                        f_score: tent_g + h,
                    });
                }
            }
        }

        let end_tri = if found { goal_tri } else { best_reached };
        let final_goal = if found {
            goal_proj
        } else {
            self.triangles[end_tri].centroid
        };

        if end_tri == start_tri {
            return if found { vec![final_goal] } else { Vec::new() };
        }

        // Reconstruct triangle corridor
        let mut corridor: Vec<usize> = Vec::new();
        let mut cur = end_tri;
        corridor.push(cur);
        while cur != start_tri {
            let prev = came_from[cur];
            if prev == u32::MAX || corridor.len() > n {
                return Vec::new();
            }
            cur = prev as usize;
            corridor.push(cur);
        }
        corridor.reverse();

        // Extract shared portal segments between consecutive corridor triangles.
        // In interior cells (`external_links_stitched == 0`), pinch to the portal
        // midpoint on steep staircase edges (`dz > 28` and `slope > 0.42`) and the
        // stair mouth immediately preceding them, so 2D XY funnel string-pulling
        // cannot shortcut across stair railings or switchbacks while leaving
        // exterior hills and flat corridors completely unchanged.
        let mut portals: Vec<(Vec3, Vec3)> = Vec::with_capacity(corridor.len() + 1);
        portals.push((start_proj, start_proj));
        let interior_stairs = self.external_links_stitched == 0;
        let is_steep_stair = |a: usize, b: usize| -> bool {
            let ca = self.triangles[a].centroid;
            let cb = self.triangles[b].centroid;
            let dz = (cb.z - ca.z).abs();
            dz > 28.0 && dz > dist_2d(ca, cb) * 0.42
        };
        for idx in 0..corridor.len().saturating_sub(1) {
            let t0 = corridor[idx];
            let t1 = corridor[idx + 1];
            let stair_pinch = interior_stairs
                && (is_steep_stair(t0, t1)
                    || corridor
                        .get(idx + 2)
                        .is_some_and(|&t2| is_steep_stair(t1, t2)));
            if let Some((left, right)) = self.shared_portal_edge(t0, t1) {
                if stair_pinch {
                    let mid = left.add(right).scale(0.5);
                    portals.push((mid, mid));
                } else {
                    portals.push((left, right));
                }
            } else {
                let mid = self.triangles[t0]
                    .centroid
                    .add(self.triangles[t1].centroid)
                    .scale(0.5);
                portals.push((mid, mid));
            }
        }
        portals.push((final_goal, final_goal));

        let pulled = funnel_string_pull(&portals);
        // Project waypoints onto nearest corridor triangle Z and drop redundant near-start points
        let mut out: Vec<Vec3> = Vec::with_capacity(pulled.len());
        for wp in pulled {
            if out
                .last()
                .map(|prev| dist_2d(*prev, wp) < 8.0)
                .unwrap_or(false)
            {
                continue;
            }
            if out.is_empty() && dist_2d(start_proj, wp) < 8.0 {
                continue;
            }
            let mut snapped = wp;
            if let Some((_, proj)) = self.find_nearest_triangle(wp) {
                snapped.z = proj.z;
            }
            out.push(snapped);
        }
        if out.is_empty() {
            out.push(final_goal);
        }
        out
    }

    /// Sample a walkable NavMesh point within `max_radius` of `center` (preferring points
    /// at least `min_radius` away so sandbox walks look purposeful and natural).
    pub fn sample_random_point_near(
        &self,
        center: Vec3,
        min_radius: f32,
        max_radius: f32,
        rng: &mut u32,
    ) -> Option<Vec3> {
        if self.triangles.is_empty() {
            return None;
        }
        let max_r = max_radius.max(120.0);
        let min_r = min_radius.min(max_r * 0.5);
        let max_r_sq = max_r * max_r;
        let min_r_sq = min_r * min_r;

        let mut candidates: Vec<usize> = Vec::new();
        for (i, t) in self.triangles.iter().enumerate() {
            let dx = t.centroid.x - center.x;
            let dy = t.centroid.y - center.y;
            let dz = (t.centroid.z - center.z).abs();
            let d2 = dx * dx + dy * dy;
            if d2 <= max_r_sq && d2 >= min_r_sq && dz < 280.0 {
                candidates.push(i);
            }
        }
        if candidates.is_empty() {
            for (i, t) in self.triangles.iter().enumerate() {
                let dx = t.centroid.x - center.x;
                let dy = t.centroid.y - center.y;
                let dz = (t.centroid.z - center.z).abs();
                if dx * dx + dy * dy <= max_r_sq * 2.25 && dz < 360.0 {
                    candidates.push(i);
                }
            }
        }
        if candidates.is_empty() {
            return None;
        }
        let pick = candidates[(next_rand_u32(rng) as usize) % candidates.len()];
        let (a, b, c) = self.tri_verts(pick);
        // Sample random barycentric point slightly biased toward interior
        let r1 = (next_rand_u32(rng) as f32 / u32::MAX as f32) * 0.7 + 0.15;
        let r2 = (next_rand_u32(rng) as f32 / u32::MAX as f32) * 0.7 + 0.15;
        let (u, v) = if r1 + r2 > 1.0 {
            (1.0 - r1, 1.0 - r2)
        } else {
            (r1, r2)
        };
        let w = 1.0 - u - v;
        Some(a.scale(w).add(b.scale(u)).add(c.scale(v)))
    }

    fn shared_portal_edge(&self, t0: usize, t1: usize) -> Option<(Vec3, Vec3)> {
        let tri0 = &self.triangles[t0];
        let target = t1 as u32;
        for e in 0..3 {
            if tri0.neighbors[e] == target {
                let va = self.vertices[tri0.verts[e] as usize];
                let vb = self.vertices[tri0.verts[(e + 1) % 3] as usize];
                // Orient (left, right) relative to movement direction from t0 centroid -> t1 centroid
                let c0 = tri0.centroid;
                let c1 = self.triangles[t1].centroid;
                let fwd_x = c1.x - c0.x;
                let fwd_y = c1.y - c0.y;
                // 2D cross(fwd, va - c0) > 0 => va is to the left of fwd
                let cross = fwd_x * (va.y - c0.y) - fwd_y * (va.x - c0.x);
                return if cross >= 0.0 {
                    Some((va, vb))
                } else {
                    Some((vb, va))
                };
            }
        }
        None
    }
}

/// Simple Stupid Funnel Algorithm (2D XY) over ordered `(left, right)` portal edges.
fn funnel_string_pull(portals: &[(Vec3, Vec3)]) -> Vec<Vec3> {
    if portals.len() <= 2 {
        return portals.last().map(|&(l, _)| vec![l]).unwrap_or_default();
    }

    let mut path = Vec::with_capacity(portals.len());
    let mut portal_apex = portals[0].0;
    let mut portal_left = portals[0].0;
    let mut portal_right = portals[0].1;
    let mut left_index = 0usize;
    let mut right_index = 0usize;

    let mut i = 1usize;
    while i < portals.len() {
        let (left, right) = portals[i];

        // Update right vertex
        if tri_area_2d(portal_apex, portal_right, right) >= 0.0 {
            if eq_2d(portal_apex, portal_right)
                || tri_area_2d(portal_apex, portal_left, right) < 0.0
            {
                portal_right = right;
                right_index = i;
            } else {
                // Right crossed over left -> commit left as waypoint
                path.push(portal_left);
                portal_apex = portal_left;
                let apex_index = left_index;
                portal_left = portal_apex;
                portal_right = portal_apex;
                left_index = apex_index;
                right_index = apex_index;
                i = apex_index + 1;
                continue;
            }
        }

        // Update left vertex
        if tri_area_2d(portal_apex, portal_left, left) <= 0.0 {
            if eq_2d(portal_apex, portal_left)
                || tri_area_2d(portal_apex, portal_right, left) > 0.0
            {
                portal_left = left;
                left_index = i;
            } else {
                // Left crossed over right -> commit right as waypoint
                path.push(portal_right);
                portal_apex = portal_right;
                let apex_index = right_index;
                portal_left = portal_apex;
                portal_right = portal_apex;
                left_index = apex_index;
                right_index = apex_index;
                i = apex_index + 1;
                continue;
            }
        }

        i += 1;
    }

    let goal = portals[portals.len() - 1].0;
    if path.last().map(|&p| !eq_2d(p, goal)).unwrap_or(true) {
        path.push(goal);
    }
    path
}

#[inline]
fn tri_area_2d(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

#[inline]
fn eq_2d(a: Vec3, b: Vec3) -> bool {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy < 1e-4
}

#[inline]
fn dist_2d(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    (dx * dx + dy * dy).sqrt()
}

#[inline]
fn dist_3d(a: Vec3, b: Vec3) -> f32 {
    a.sub(b).length()
}

#[inline]
fn weighted_dist_sq(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let dz = (a.z - b.z) * 1.5;
    dx * dx + dy * dy + dz * dz
}

fn point_in_tri_2d_z(px: f32, py: f32, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let v0x = c.x - a.x;
    let v0y = c.y - a.y;
    let v1x = b.x - a.x;
    let v1y = b.y - a.y;
    let v2x = px - a.x;
    let v2y = py - a.y;

    let dot00 = v0x * v0x + v0y * v0y;
    let dot01 = v0x * v1x + v0y * v1y;
    let dot02 = v0x * v2x + v0y * v2y;
    let dot11 = v1x * v1x + v1y * v1y;
    let dot12 = v1x * v2x + v1y * v2y;

    let denom = dot00 * dot11 - dot01 * dot01;
    if denom.abs() < 1e-6 {
        return None;
    }
    let inv = 1.0 / denom;
    let u = (dot11 * dot02 - dot01 * dot12) * inv;
    let v = (dot00 * dot12 - dot01 * dot02) * inv;
    if u >= -1e-3 && v >= -1e-3 && (u + v) <= 1.001 {
        let w = 1.0 - u - v;
        Some(a.z * w + b.z * v + c.z * u)
    } else {
        None
    }
}

fn closest_point_on_segment_2d(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 < 1e-6 {
        return a;
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    Vec3::new(a.x + abx * t, a.y + aby * t, a.z + (b.z - a.z) * t)
}

fn closest_point_on_tri_2d(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    if let Some(z) = point_in_tri_2d_z(p.x, p.y, a, b, c) {
        return Vec3::new(p.x, p.y, z);
    }
    let q0 = closest_point_on_segment_2d(p, a, b);
    let q1 = closest_point_on_segment_2d(p, b, c);
    let q2 = closest_point_on_segment_2d(p, c, a);
    let d0 = weighted_dist_sq(p, q0);
    let d1 = weighted_dist_sq(p, q1);
    let d2 = weighted_dist_sq(p, q2);
    if d0 <= d1 && d0 <= d2 {
        q0
    } else if d1 <= d2 {
        q1
    } else {
        q2
    }
}

#[inline]
fn next_rand_u32(state: &mut u32) -> u32 {
    let mut x = if *state == 0 { 0x6D2B_79F5 } else { *state };
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbryo_formats::esm::{EsmIndex, NavMeshExtConn, NavMeshTriangle};
    use std::path::Path;

    #[test]
    fn nearest_triangle_prefers_same_floor_edge_over_remote_overlapping_floor() {
        let surface = |id, x, z| NavMeshRecord {
            form_id: id,
            version: 11,
            cell_id: 1,
            vertices: vec![[x, -128., z], [x, 128., z], [x - 256., 0., z]],
            triangles: vec![NavMeshTriangle { verts: [0, 1, 2], neighbors: [0xffff; 3], flags: 0 }],
            external_conns: Vec::new(),
            door_portals: Vec::new(),
        };
        for reverse in [false, true] {
            let mut layers = [surface(11, 0., 448.), surface(12, 128., 768.)];
            if reverse { layers.reverse(); }
            let mut graph = NavMeshGraph::from_records(&layers);
            let lower = Vec3::new(13.5, 0., 448.);
            let upper = Vec3::new(13.5, 0., 768.);
            assert_eq!(graph.find_nearest_triangle(lower).unwrap().1, Vec3::new(0., 0., 448.));
            assert_eq!(graph.find_nearest_triangle(upper).unwrap().1, upper);
            assert_eq!(graph.find_path(lower, Vec3::new(-64., 0., 448.)), [Vec3::new(-64., 0., 448.)]);
            graph.set_navmesh_enabled(11, false);
            assert_eq!(graph.find_nearest_triangle(lower).unwrap().1, upper);
        }
        // An ordinary step directly under the actor stays preferable to the
        // adjacent landing even though the latter's edge is closer in 3D.
        let stairs = NavMeshGraph::from_records(&[surface(11, 0., 0.), surface(12, 128., 12.)]);
        let (_, p) = stairs.find_nearest_triangle(Vec3::new(2., 0., 0.)).unwrap();
        assert_eq!(p, Vec3::new(2., 0., 12.));
        let higher = NavMeshGraph::from_records(&[surface(11, 0., 0.), surface(12, 128., 32.)]);
        let (_, p) = higher.find_nearest_triangle(Vec3::new(90., 0., 0.)).unwrap();
        assert_eq!(p, Vec3::new(90., 0., 32.));
        // An upper-floor doorway/activator center (~88u above the upper floor,
        // 360u above an overlapping lower floor) still snaps to the upper floor edge.
        let deck = NavMeshGraph::from_records(&[surface(11, 128., 7662.), surface(12, 0., 7934.)]);
        let (_, p) = deck.find_nearest_triangle(Vec3::new(24., 0., 8022.)).unwrap();
        assert_eq!(p, Vec3::new(0., 0., 7934.));
    }

    #[test]
    fn astar_and_funnel_route_around_l_shaped_corridor() {
        // L-shaped NavMesh:
        // Horizontal wing: x in [0, 300], y in [0, 100] (tris 0, 1)
        // Vertical wing:   x in [200, 300], y in [100, 300] (tris 2, 3)
        let verts = vec![
            [0.0, 0.0, 0.0],     // 0
            [200.0, 0.0, 0.0],   // 1
            [300.0, 0.0, 0.0],   // 2
            [0.0, 100.0, 0.0],   // 3
            [200.0, 100.0, 0.0], // 4 (inner corner)
            [300.0, 100.0, 0.0], // 5
            [200.0, 300.0, 0.0], // 6
            [300.0, 300.0, 0.0], // 7
        ];
        // Tri 0: (0,1,4) -> nb e0=FFFF, e1=2, e2=1
        // Tri 1: (0,4,3) -> nb e0=0, e1=FFFF, e2=FFFF
        // Tri 2: (1,2,5) -> nb e0=FFFF, e1=FFFF, e2=3
        // Wait: make clean quad splits:
        // Quad A [0,200]x[0,100]: T0=(0,1,4) nb[FFFF, 2, 1], T1=(0,4,3) nb[0, FFFF, FFFF]
        // Quad B [200,300]x[0,100]: T2=(1,2,5) nb[FFFF, FFFF, 3], T3=(1,5,4) nb[2, 4, 0]
        // Quad C [200,300]x[100,300]: T4=(4,5,7) nb[3, FFFF, 5], T5=(4,7,6) nb[4, FFFF, FFFF]
        let tris = vec![
            NavMeshTriangle { verts: [0, 1, 4], neighbors: [0xFFFF, 3, 1], flags: 0 },
            NavMeshTriangle { verts: [0, 4, 3], neighbors: [0, 0xFFFF, 0xFFFF], flags: 0 },
            NavMeshTriangle { verts: [1, 2, 5], neighbors: [0xFFFF, 0xFFFF, 3], flags: 0 },
            NavMeshTriangle { verts: [1, 5, 4], neighbors: [2, 4, 0], flags: 0 },
            NavMeshTriangle { verts: [4, 5, 7], neighbors: [3, 0xFFFF, 5], flags: 0 },
            NavMeshTriangle { verts: [4, 7, 6], neighbors: [4, 0xFFFF, 0xFFFF], flags: 0 },
        ];
        let nav = NavMeshRecord {
            form_id: 1,
            version: 11,
            cell_id: 1,
            vertices: verts,
            triangles: tris,
            external_conns: Vec::new(), door_portals: Vec::new()
        };
        let graph = NavMeshGraph::from_records(&[nav]);
        let path = graph.find_path(Vec3::new(20.0, 50.0, 0.0), Vec3::new(250.0, 280.0, 0.0));
        assert!(
            path.len() >= 2,
            "expected multi-waypoint path bending around corner, got {path:?}"
        );
        // Must pass right by inner corner (200, 100) and end at (250, 280)
        assert!(
            path.iter().any(|p| (p.x - 200.0).abs() < 15.0 && (p.y - 100.0).abs() < 15.0),
            "funnel should bend around inner corner (200,100), got {path:?}"
        );
        let last = *path.last().unwrap();
        assert!((last.x - 250.0).abs() < 2.0 && (last.y - 280.0).abs() < 2.0);
    }

    #[test]
    fn cross_cell_nvex_stitches_two_navm_records_seamlessly() {
        let nav_a = NavMeshRecord {
            form_id: 0x100,
            version: 11,
            cell_id: 1,
            vertices: vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [100.0, 100.0, 0.0]],
            triangles: vec![NavMeshTriangle {
                verts: [0, 1, 2],
                neighbors: [0xFFFF, 0, 0xFFFF], // edge 1 external -> ext_conn[0]
                flags: 0x0002,
            }],
            external_conns: vec![NavMeshExtConn {
                flags: 0,
                target_navm_id: 0x200,
                target_tri: 0,
            }], door_portals: Vec::new()
        };
        let nav_b = NavMeshRecord {
            form_id: 0x200,
            version: 11,
            cell_id: 2,
            vertices: vec![[100.0, 0.0, 0.0], [200.0, 50.0, 0.0], [100.0, 100.0, 0.0]],
            triangles: vec![NavMeshTriangle {
                verts: [0, 1, 2],
                neighbors: [0xFFFF, 0xFFFF, 0], // edge 2 external -> ext_conn[0]
                flags: 0x0004,
            }],
            external_conns: vec![NavMeshExtConn {
                flags: 0,
                target_navm_id: 0x100,
                target_tri: 0,
            }], door_portals: Vec::new()
        };
        let graph = NavMeshGraph::from_records(&[nav_a, nav_b]);
        assert_eq!(graph.external_link_count(), 2);
        let path = graph.find_path(Vec3::new(30.0, 20.0, 0.0), Vec3::new(170.0, 50.0, 0.0));
        assert!(!path.is_empty());
        let last = *path.last().unwrap();
        assert!((last.x - 170.0).abs() < 2.0 && (last.y - 50.0).abs() < 2.0);
    }

    #[test]
    fn real_fnv_goodsprings_navmeshes_pathfind_cleanly_if_present() {
        let esm_path = Path::new("/Users/idy/Downloads/辐射-新维加斯-Gizlet/fnv-rk3562/game/Data/FalloutNV.esm");
        if !esm_path.is_file() {
            return;
        }
        let esm = EsmIndex::open(esm_path).unwrap();
        let doc_cell = esm.find_interior_cell("GSDocMitchellHouse").unwrap();
        let doc_contents = esm.load_cell_contents(doc_cell.child_grup.unwrap()).unwrap();
        let doc_nav = NavMeshGraph::from_records(&doc_contents.navmeshes);
        assert!(doc_nav.triangle_count() >= 100);
        // Bedside (2243, 2276, 7360) -> Front door exit marker (2310, 1654, 7360)
        let path = doc_nav.find_path(
            Vec3::new(2243.0, 2276.0, 7360.0),
            Vec3::new(2310.0, 1654.0, 7360.0),
        );
        assert!(
            path.len() >= 2,
            "expected multi-waypoint path across Doc Mitchell's House, got {path:?}"
        );
    }
}
