//! A short local search for a capsule route around live collision not encoded in
//! the NAVM funnel (e.g. a wreck, a moved prop or a closed door). Only proposes
//! waypoints. The normal movement code checks every step against live physics.
use super::{horiz_dist, NavMeshGraph, SpatialCollider, Vec3};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

const SIDE: usize = 33;
const CENTER: usize = SIDE * SIDE / 2;
const LIMIT: usize = 256;

/// Check along the entire edge, not just its endpoint. Do not bridge missing
/// ground, disabled navigation regions or an obstacle narrower than the grid.
fn edge(
    from: Vec3,
    to: Vec3,
    radius: f32,
    height: f32,
    nav: &NavMeshGraph,
    col: &SpatialCollider,
) -> Option<Vec3> {
    let steps = (horiz_dist(from, to) / (radius * 0.45)).ceil().max(1.0) as usize;
    let mut p = from;
    for n in 1..=steps {
        let t = n as f32 / steps as f32;
        let at = Vec3::new(
            from.x + (to.x - from.x) * t,
            from.y + (to.y - from.y) * t,
            p.z,
        );
        let resolved = col.resolve_capsule_horizontal(at, radius, height, 28.0);
        if horiz_dist(at, resolved) > 0.5 {
            return None;
        }
        let (_, proj) = nav.find_nearest_triangle(at)?;
        if horiz_dist(proj, at) > radius || (proj.z - at.z).abs() > 32.0 {
            return None;
        }
        let z = col
            .ground_height_below(at.x, at.y, p.z + 28.0, 80.0)
            .map_or(proj.z, |(z, _)| z);
        if (proj.z - z).abs() > 32.0 || z - p.z > 28.0 || z - p.z < -32.0 {
            return None;
        }
        p = Vec3::new(at.x, at.y, z);
    }
    Some(p)
}

/// Follow an existing connected NAVM route. Never manufacture a direct route
/// between disconnected triangles when the engine's A* could not find one.
pub(super) fn around(
    start: Vec3,
    path: &[Vec3],
    radius: f32,
    height: f32,
    nav: &NavMeshGraph,
    col: &SpatialCollider,
) -> Option<(Vec<Vec3>, usize)> {
    let (skip, &target) = path
        .iter()
        .enumerate()
        .find(|(_, p)| horiz_dist(start, **p) > radius * 4.0)
        .or_else(|| path.iter().enumerate().next_back())?;
    if nav.is_empty() {
        return None;
    }
    let step = (radius * 1.5).clamp(30.0, 56.0);
    let forward = Vec3::new(target.x - start.x, target.y - start.y, 0.0).normalize_or_z();
    let right = Vec3::new(forward.y, -forward.x, 0.0);
    let mut seen = vec![usize::MAX; SIDE * SIDE];
    let mut points = vec![Vec3::ZERO; SIDE * SIDE];
    let mut queue = BinaryHeap::new();
    seen[CENTER] = CENTER;
    points[CENTER] = start;
    queue.push(Reverse((0, 0, CENTER)));
    for _ in 0..LIMIT {
        let Reverse((_, cost, i)) = queue.pop()?;
        let at = points[i];
        let dx = i % SIDE;
        let dy = i / SIDE;
        let remaining = horiz_dist(at, target);
        // Rejoin the corridor after the obstruction, or reach the actual turn
        // if it is closer. Check a body length ahead before ending a detour.
        if i != CENTER
            && (remaining < step * 0.7
                || (dy >= SIDE / 2 + 3 && remaining < horiz_dist(start, target)))
        {
            let stop = at.add(target.sub(at).scale((100.0 / remaining.max(1.0)).min(1.0)));
            if edge(at, stop, radius, height, nav, col).is_some() {
                let mut detour = vec![];
                let mut cursor = i;
                while cursor != CENTER {
                    detour.push(points[cursor]);
                    cursor = seen[cursor];
                }
                detour.reverse();
                return Some((detour, skip));
            }
        }
        for (x, y) in [
            (0, 1),
            (1, 1),
            (-1, 1),
            (1, 0),
            (-1, 0),
            (1, -1),
            (-1, -1),
            (0, -1),
        ] {
            let (Some(x), Some(y)) = (dx.checked_add_signed(x), dy.checked_add_signed(y)) else {
                continue;
            };
            if x >= SIDE || y >= SIDE {
                continue;
            }
            let next = y * SIDE + x;
            if seen[next] != usize::MAX {
                continue;
            }
            let to = start
                .add(right.scale((x as f32 - (SIDE / 2) as f32) * step))
                .add(forward.scale((y as f32 - (SIDE / 2) as f32) * step));
            let Some(pt) = edge(at, to, radius, height, nav, col) else {
                continue;
            };
            seen[next] = i;
            points[next] = pt;
            let next_cost = cost + if x == dx || y == dy { 10 } else { 14 };
            let remaining = (10.0 * horiz_dist(pt, target) / step) as usize;
            queue.push(Reverse((next_cost + remaining, next_cost, next)));
        }
    }
    None
}
