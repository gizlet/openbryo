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

fn blocked_by_actor(point: Vec3, blockers: &[Vec3]) -> bool {
    let clearance = PLAYER_RADIUS * 2.4;
    blockers.iter().any(|&a| {
        (point.z - a.z).abs() < PLAYER_STAND_HEIGHT && dist(point, a) < clearance
    })
}

fn probe(scene: &SpatialCollider, blockers: &[Vec3], from: Vec3, x: f32, y: f32) -> Option<Vec3> {
    let mut p = from;
    for t in [0.5, 1.0] {
        let x = from.x + t * (x - from.x);
        let y = from.y + t * (y - from.y);
        let (z, _) =
            scene.ground_height_below(x, y, p.z + PLAYER_STEP_HEIGHT, PLAYER_STEP_HEIGHT * 2.2)?;
        p = Vec3::new(x, y, z);
        if blocked_by_actor(p, blockers) {
            return None;
        }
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

/// A refreshed tile graph can start at a seam already behind the player.
/// Rejoin the nearby forward segment after a detour. Limit the search to
/// the next few corners to avoid cutting straight across a winding route.
pub(super) fn rejoin(foot: Vec3, path: &[Vec3], previous: Option<Vec3>) -> usize {
    let Some(&first) = path.first() else { return 0 };
    let mut best = dist(foot, first);
    let mut index = 0;
    for (i, pair) in path.windows(2).take(3).enumerate() {
        let [a, b] = [pair[0], pair[1]];
        let ab = b.sub(a);
        let ap = foot.sub(a);
        let xy = ab.x * ab.x + ab.y * ab.y;
        if xy < 1.0 {
            continue;
        }
        let t = (ap.x * ab.x + ap.y * ab.y) / xy;
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let projection = a.add(ab.scale(t));
        let side = dist(foot, projection);
        // Hysteresis avoids alternating opposite headings at the edge of
        // the corridor after a tile or path refresh.
        let retained = previous.is_some_and(|p| dist(p, b) < SPACING);
        let corridor = if retained { 384.0 } else { 240.0 };
        if side < corridor
            && (foot.z - projection.z).abs() < PLAYER_STAND_HEIGHT
            && side + 24.0 < best
        {
            best = side;
            index = i + 1;
        }
    }
    index
}

pub(super) fn around(
    scene: &SpatialCollider,
    blockers: &[Vec3],
    start: Vec3,
    goal: Vec3,
) -> Vec<Vec3> {
    search(start, goal, |from, x, y| probe(scene, blockers, from, x, y))
}

/// Remember the last few seconds of an exterior approach. When emerging
/// from the same door, those are known walkable points around its threshold.
#[derive(Default)]
pub(super) struct Approach {
    outside: std::collections::VecDeque<Vec3>,
    previous: Vec<Vec3>,
    indoors: bool,
}

impl Approach {
    pub(super) fn observe(&mut self, foot: Vec3, indoor: bool) {
        if indoor && !self.indoors {
            self.previous = self.outside.drain(..).collect();
        } else if !indoor && self.outside.back().is_none_or(|&p| dist(foot, p) > 28.0) {
            if self.outside.len() == 26 {
                self.outside.pop_front();
            }
            self.outside.push_back(foot);
        }
        self.indoors = indoor;
    }

    pub(super) fn reverse(&mut self, foot: Vec3) -> Vec<Vec3> {
        if self.indoors || self.previous.last().is_none_or(|&p| dist(foot, p) > 480.) {
            return Vec::new();
        }
        let Some((near, _)) = self
            .previous
            .iter()
            .enumerate()
            .filter(|(_, p)| (foot.z - p.z).abs() < 90.0 && dist(foot, **p) < 130.0)
            .min_by(|(_, a), (_, b)| dist(foot, **a).total_cmp(&dist(foot, **b)))
        else {
            return Vec::new();
        };
        self.previous.truncate(near + 1);
        std::mem::take(&mut self.previous)
    }
}

/// Detect cycling around the same small patch even when every frame slides
/// far enough to keep resetting the normal stationary counter.
#[derive(Default)]
pub(super) struct Progress {
    origin: Option<Vec3>,
    elapsed: f32,
    region: Option<Vec3>,
    region_age: f32,
}
impl Progress {
    pub(super) fn cycling(&mut self, foot: Vec3, dt: f32) -> bool {
        if self.region.is_none_or(|p| dist(p, foot) > 600.) {
            self.region = Some(foot);
            self.region_age = 0.;
        }
        self.region_age += dt;
        self.region_age > 60.
    }

    pub(super) fn stalled(&mut self, foot: Vec3, dt: f32) -> bool {
        if self.origin.is_none_or(|p| dist(p, foot) > 180.) {
            self.origin = Some(foot);
            self.elapsed = 0.;
        }
        self.elapsed += dt;
        if self.elapsed > 8.0 {
            self.elapsed = 0.;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_approach_requires_the_same_entrance_and_uses_observed_points() {
        let mut path = Approach::default();
        for x in 0..24 {
            path.observe(Vec3::new(x as f32 * 30., 0., 3.), false);
        }
        path.observe(Vec3::ZERO, true);
        assert!(path.reverse(Vec3::ZERO).is_empty());
        path.observe(Vec3::new(660., 0., 3.), false);
        assert!(path.reverse(Vec3::new(650., 0., 300.)).is_empty());
        let steps = path.reverse(Vec3::new(660., 0., 3.));
        assert_eq!(steps.len(), 23);
        assert_eq!(steps.last().unwrap().x, 660.);
        assert!(path.reverse(Vec3::new(660., 0., 3.)).is_empty());
    }

    #[test]
    fn oscillation_is_not_measured_as_forward_progress() {
        let mut stuck = Progress::default();
        let mut moving = Progress::default();
        for i in 0..8 {
            assert!(!stuck.stalled(Vec3::new((i % 2) as f32 * 120., 0., 0.), 1.));
            assert!(!moving.stalled(Vec3::new(i as f32 * 120., 0., 0.), 1.));
        }
        assert!(stuck.stalled(Vec3::ZERO, 1.));
        assert!(!moving.stalled(Vec3::new(960., 0., 0.), 1.));
    }

    #[test]
    fn rejoin_keeps_moving_past_an_already_crossed_navmesh_seam() {
        let path = [
            Vec3::new(0., 0., 0.),
            Vec3::new(80., 0., 0.),
            Vec3::new(80., -3000., 0.),
        ];
        assert_eq!(rejoin(Vec3::new(-15., -512., -96.), &path, None), 2);
        assert_eq!(rejoin(Vec3::new(80., -512., -400.), &path, None), 0);
        assert_eq!(rejoin(Vec3::new(-15., 190., 0.), &path, None), 0);
        assert_eq!(rejoin(Vec3::ZERO, &[], None), 0);
    }

    #[test]
    fn minor_drift_keeps_forward_heading_but_a_new_goal_replans() {
        let path = [Vec3::new(0., 0., 0.), Vec3::new(0., -2000., 0.)];
        let foot = Vec3::new(-260., -510., -50.);
        assert_eq!(rejoin(foot, &path, Some(path[1])), 1);
        assert_eq!(rejoin(foot, &path, None), 0);
    }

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

    #[test]
    fn actor_blockers_push_detour_around_standing_guards() {
        let guard = [Vec3::new(64.0, 0.0, 0.0)];
        let goal = Vec3::new(192.0, 0.0, 0.0);
        let route = search(Vec3::ZERO, goal, |_, x, y| {
            let p = Vec3::new(x, y, 0.0);
            (!blocked_by_actor(p, &guard)).then_some(p)
        });
        assert!(!route.is_empty());
        assert!(route.iter().all(|&p| !blocked_by_actor(p, &guard)));
        assert!(dist(route[0], goal) < SPACING);
    }
}
