//! The Ultra-Luxe doors sit south of the Strip gate's midpoint, but the
//! stairs belong to the middle block. The south block faces a solid wall.
use super::{active, dist, target, Goal, Vec3, View};
use openbryo_formats::esm::QuestRecord;

const CASINO: u32 = 0x10d4ed;
const ENTRANCE: u32 = 0x13babd;
const EXIT: u32 = 0x1182e5;
const NORTH: u32 = 0x16a14d;
const MIDDLE: u32 = 0x16a14e;
const MARJORIE: u32 = 0x10d4f1;
const MORTIMER: u32 = 0x10d4f2;

// Surveyed bends from the door through the fountain plaza and up the stairs.
// XTEL provides the anchor. Only the stick moves the character between them.
const WALK: &[(f32, f32)] = &[
    (-2404., 1930.),
    (-2100., 1578.),
    (-2004., 1130.),
    (-1764., 922.),
    (-1476., 906.),
    (-628., 570.),
    (-276., 244.),
];

#[derive(Default)]
pub(super) struct Approach {
    leg: usize,
    returning: bool,
    inside: bool,
}

fn outbound(quest: &str, task: i32) -> bool {
    matches!((quest, task), ("VMQ02", 40 | 41) | ("VMQYesMan02", 80 | 81))
}

fn inbound(quest: &str, task: i32) -> bool {
    matches!((quest, task), ("VMQ02", 55 | 60) | ("VMQYesMan02", 84))
}

pub(super) fn bend(id: u32) -> bool {
    id == ENTRANCE
}

impl Approach {
    fn next(&mut self, anchor: Vec3, foot: Vec3) -> Option<Vec3> {
        while self.leg < WALK.len() {
            let n = if self.returning {
                WALK.len() - self.leg - 1
            } else {
                self.leg
            };
            let (dx, dy) = WALK[n];
            let point = Vec3::new(anchor.x + dx, anchor.y + dy, foot.z);
            if dist(foot, point) > 34. {
                return Some(point);
            }
            self.leg += 1;
        }
        None
    }

    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        task: i32,
    ) -> Result<Option<(u32, Goal)>, String> {
        let Some(w) = v.world else { return Ok(None) };
        let returning = inbound(&q.edid, task);
        if !(returning || outbound(&q.edid, task))
            || !active(v, q.form_id, task)
            || v.rpg.failed_quests.contains(&q.form_id)
            || v.rpg.stopped_quests.contains(&q.form_id)
        {
            return Ok(None);
        }
        let door = |rid| {
            let (goal @ Goal::Door(i), _) = target(v, rid, false, false)? else {
                return None;
            };
            let d = w.scene.doors.get(i)?;
            (d.form_id == rid
                && v.rpg
                    .effective_lock(rid, d.lock)
                    .is_none_or(|lock| lock.key_form_id.is_some_and(|id| v.rpg.item_count(id) > 0)))
            .then_some((rid, goal))
        };
        if w.scene.cell_form_id == Some(CASINO) {
            self.inside = true;
            return Ok(if returning { door(EXIT) } else { None });
        }
        if w.scene.is_interior || w.world_edid != "TheStripWorldNew" || (returning && !self.inside)
        {
            return Ok(None);
        }
        let o = q
            .objectives
            .iter()
            .find(|o| o.index == task)
            .ok_or("Missing Ultra-Luxe assignment")?;
        if !returning
            && !v
                .rpg
                .eligible_quest_targets(v.esm, o, w.scene.cell_form_id)
                .iter()
                .any(|&id| matches!(id, MARJORIE | MORTIMER))
        {
            return Ok(None);
        }
        let foot = w.player.foot_pos;
        let portal = |id| v.esm.door_portals.iter().find(|d| d.door_ref_id == id);
        let gate = portal(NORTH).ok_or("Missing north Strip gate")?;
        if foot.y > (gate.source_pos[1] + gate.dest_pos[1]) * 0.5 {
            if returning {
                *self = Self::default();
                return Ok(None);
            }
            return Ok(door(NORTH));
        }
        if returning != self.returning {
            self.returning = returning;
            self.leg = 0;
        }
        let anchor = portal(ENTRANCE).ok_or("Missing Ultra-Luxe entrance")?;
        if let Some(point) = self.next(Vec3::from_array(anchor.source_pos), foot) {
            return Ok(Some((ENTRANCE, Goal::Reach(point))));
        }
        Ok(door(if returning { MIDDLE } else { ENTRANCE }))
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    assert_eq!(esm.find_interior_cell("ULCasino").unwrap().form_id, CASINO);
    for (a, b) in [(NORTH, MIDDLE), (ENTRANCE, EXIT)] {
        for (source, dest) in [(a, b), (b, a)] {
            assert!(esm
                .door_portals
                .iter()
                .any(|p| p.door_ref_id == source && p.dest_door_ref_id == dest));
        }
    }
    for (name, step, npc) in [
        ("VMQ02", 40, MARJORIE),
        ("VMQ02", 41, MORTIMER),
        ("VMQYesMan02", 80, MARJORIE),
        ("VMQYesMan02", 81, MORTIMER),
    ] {
        assert!(esm
            .find_quest_by_edid(name)
            .unwrap()
            .objectives
            .iter()
            .any(|o| o.index == step && o.target_refs.contains(&npc)));
    }
}

#[test]
fn the_terrace_is_retraced_only_for_the_corresponding_visit() {
    assert!(outbound("VMQ02", 40) && outbound("VMQYesMan02", 81));
    assert!(!outbound("VMQYesMan02", 40) && !outbound("VMQ05", 40));
    assert!(inbound("VMQ02", 60) && inbound("VMQYesMan02", 84));
    assert!(!inbound("VMQYesMan02", 60) && !inbound("VMQ02", 84));
    let mut approach = Approach::default();
    let mut foot = Vec3::ZERO;
    let mut steps = vec![];
    while let Some(p) = approach.next(Vec3::ZERO, foot) {
        steps.push(p);
        foot = p;
    }
    assert_eq!(steps.len(), WALK.len());
    let mut back = Approach {
        returning: true,
        ..Default::default()
    };
    foot = Vec3::ZERO;
    while let Some(p) = back.next(Vec3::ZERO, foot) {
        assert_eq!(steps.pop(), Some(p));
        foot = p;
    }
    assert!(steps.is_empty());
}
