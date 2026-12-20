//! Local search for a walkable route around collision missing from NAVM.
//! This only produces steering points. Every step still goes through the pad.
use super::{dist, Vec3};
use openbryo_world::physics::{
    SpatialCollider, PLAYER_RADIUS, PLAYER_STAND_HEIGHT, PLAYER_STEP_HEIGHT,
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

const SPACING: f32 = 32.0;
const RANGE: f32 = 640.0;
type Grid = (i16, i16);

fn probe(scene: &SpatialCollider, from: Vec3, x: f32, y: f32) -> Option<Vec3> {
    let mut p = from;
    for t in [0.5, 1.0] {
        let x = from.x + t * (x - from.x);
        let y = from.y + t * (y - from.y);
        let (z, _) =
            scene.ground_height_below(x, y, p.z + PLAYER_STEP_HEIGHT, PLAYER_STEP_HEIGHT * 2.2)?;
        p = Vec3::new(x, y, z);
        let projected = scene.resolve_capsule_horizontal(
            p,
            PLAYER_RADIUS,
            PLAYER_STAND_HEIGHT,
            PLAYER_STEP_HEIGHT,
        );
        if dist(p, projected) > 2.0 {
            return None;
        }
        if scene
            .ceiling_height_above_capsule(x, y, PLAYER_RADIUS, z + 16.0, PLAYER_STAND_HEIGHT)
            .is_some_and(|top| top < z + PLAYER_STAND_HEIGHT - 4.0)
        {
            return None;
        }
    }
    Some(p)
}

/// Return a short reverse-ordered path ending on the far side of a local
/// obstruction. If no point is meaningfully closer, let the normal watch fail.
fn search(
    start: Vec3,
    goal: Vec3,
    mut walk: impl FnMut(Vec3, f32, f32) -> Option<Vec3>,
) -> Vec<Vec3> {
    let distance = dist(start, goal);
    if distance < 80.0 {
        return Vec::new();
    }
    let target = start.add(goal.sub(start).scale((RANGE / distance).min(1.0)));
    let mut frontier = BinaryHeap::new();
    let origin: Grid = (0, 0);
    let mut nodes = HashMap::new();
    nodes.insert(origin, (start, 0u32, origin));
    frontier.push(Reverse((0u32, 0u32, origin)));
    let mut best = origin;
    let mut remaining = dist(start, target);
    for _ in 0..850 {
        let Some(Reverse((_, cost, cur))) = frontier.pop() else {
            break;
        };
        let (p, paid, _) = nodes[&cur];
        if cost != paid {
            continue;
        }
        let left = dist(p, target);
        if left < remaining {
            remaining = left;
            best = cur;
            if left < SPACING {
                break;
            }
        }
        for dx in -1i16..=1 {
            for dy in -1i16..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let key = (cur.0 + dx, cur.1 + dy);
                let cost = paid + if dx == 0 || dy == 0 { 32 } else { 45 };
                if nodes.get(&key).is_some_and(|(_, known, _)| *known <= cost) {
                    continue;
                }
                let Some(next) = walk(
                    p,
                    start.x + key.0 as f32 * SPACING,
                    start.y + key.1 as f32 * SPACING,
                ) else {
                    continue;
                };
                nodes.insert(key, (next, cost, cur));
                frontier.push(Reverse((cost + dist(next, target) as u32, cost, key)));
            }
        }
    }
    if dist(start, target) - remaining < 70.0 {
        return Vec::new();
    }
    let mut path = Vec::new();
    while best != origin {
        let (p, _, previous) = nodes[&best];
        path.push(p);
        best = previous;
    }
    path
}

pub(super) fn around(scene: &SpatialCollider, start: Vec3, goal: Vec3) -> Vec<Vec3> {
    search(start, goal, |from, x, y| probe(scene, from, x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steers_around_a_barrier_and_stops_at_a_sealed_one() {
        let goal = Vec3::new(400.0, 0.0, 0.0);
        let route = search(Vec3::ZERO, goal, |_, x, y| {
            (!(x == 32.0 && y.abs() < 160.0)).then_some(Vec3::new(x, y, 0.0))
        });
        assert!(route.iter().any(|p| p.y.abs() >= 160.0));
        assert!(dist(route[0], goal) < SPACING);
        assert!(route.windows(2).all(|s| dist(s[0], s[1]) <= 46.0));
        assert!(search(Vec3::ZERO, goal, |_, x, y| (x <= 0.0)
            .then_some(Vec3::new(x, y, 0.0)))
        .is_empty());
    }
}
