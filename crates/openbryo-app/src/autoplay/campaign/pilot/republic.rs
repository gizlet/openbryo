//! Boulder City to Hoover Dam. The marker is east of the canyon wall.
//! The lower approach bends south onto the overpass before turning north.
use super::{active, dist, target, travel, Goal, Vec3, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};

const CITY: u32 = travel::BOULDER[2];
const DELTA: u32 = 0x0011_24b4;
const DAM: u32 = 0x0013_5e60;
const DECK: u32 = 0x0013_155f;
const RETURN_ROAD: u32 = 0x000f_3775;
const KHANS: u32 = 0x0013_d90d;
const REGIS: u32 = 0x0014_0e73;

// Offsets from Boulder City, Ranger Station Delta and the dam approach
// marker. Only steer toward these points, including on the narrow bridge.
const BENDS: &[(u32, f32, f32)] = &[
    (CITY, 3166., -815.),
    (CITY, 4670., -1199.),
    (CITY, 6014., -2639.),
    (CITY, 8158., -9359.),
    (DELTA, -3718., 7365.),
    (DELTA, -3750., 6821.),
    (DELTA, -3494., 6373.),
    (DELTA, -1638., 4741.),
    (DELTA, -678., 5189.),
    (DELTA, 826., 7909.),
    (DAM, -1632., -4968.),
    (DAM, -1600., -4840.),
    (DAM, -1664., -4328.),
    (DAM, -1536., -2536.),
    (DAM, -1376., -2184.),
    (DAM, -96., -552.),
];

pub(super) fn on_road(q: &QuestRecord, id: u32) -> bool {
    q.edid == "VMQ05" && matches!(id, CITY | DELTA | DAM)
}

fn landmark(esm: &crate::EsmIndex, id: u32) -> Result<Vec3, String> {
    esm.find_map_marker_by_id(id)
        .map(|m| m.pos)
        .or_else(|| esm.persistent_positions.get(&id).copied())
        .map(Vec3::from_array)
        .ok_or_else(|| format!("Missing dam road landmark {id:08X}"))
}

#[derive(Default)]
pub(super) struct Road {
    bend: Option<usize>,
}

impl Road {
    pub(super) fn goal(
        &mut self,
        v: &View<'_>,
        q: &QuestRecord,
        objective: Option<&QuestObjective>,
    ) -> Result<Option<(u32, Goal)>, String> {
        let (Some(w), Some(o)) = (v.world, objective) else {
            return Ok(None);
        };
        if q.edid != "VMQ05" || !active(v, q.form_id, o.index) {
            return Ok(None);
        }
        let eligible = v.rpg.eligible_quest_targets(v.esm, o, w.scene.cell_form_id);
        let approach = |id| target(v, id, false, false).map(|(g, _)| (id, g));
        if o.index == 20 && eligible.contains(&KHANS) {
            // Retrace the elevator and observation deck from the upstairs
            // offices before heading west to ask the second-in-command.
            for id in [0x0013_3175, 0x0013_0de1, 0x0013_151a] {
                if w.scene.doors.iter().any(|d| d.form_id == id) {
                    return Ok(approach(id));
                }
            }
            return Ok(approach(REGIS));
        }
        if o.index != 10
            || w.scene.is_interior
            || w.world_edid != "WastelandNV"
            || !eligible.contains(&DECK)
        {
            return Ok(None);
        }
        let foot = w.player.foot_pos;
        if self.bend.is_none() && dist(foot, landmark(v.esm, CITY)?) > 2200. {
            return Ok(None);
        }
        let leg = self.bend.get_or_insert(0);
        while let Some(&(id, dx, dy)) = BENDS.get(*leg) {
            let anchor = landmark(v.esm, id)?;
            let target = Vec3::new(anchor.x + dx, anchor.y + dy, foot.z);
            if dist(foot, target) > 30. {
                return Ok(Some((id, Goal::Reach(target))));
            }
            println!(
                "[route] dam approach leg={} marker={id:08X} foot={foot:?}",
                *leg
            );
            *leg += 1;
        }
        Ok(None)
    }
}

pub(super) fn return_marker(v: &View<'_>, id: u32, goal: Goal) -> Option<u32> {
    let w = v.world?;
    if w.scene.is_interior || w.world_edid != "WastelandNV" {
        return None;
    }
    match (id, goal) {
        (DECK, Goal::Reach(pos)) if dist(w.player.foot_pos, pos) > 22000. => Some(CITY),
        (REGIS, Goal::Reach(_)) if w.player.foot_pos.x > 0. => Some(RETURN_ROAD),
        _ => None,
    }
}

pub(super) fn priority(topic: &str) -> u8 {
    match topic {
        "VFreeformHooverDamVHDColonelMooreTopic002"
        | "VFreeformHooverDamVHDColonelMooreTopic004"
        | "VFreeformHooverDamVHDColonelMooreTopic009"
        | "RegisNCR"
        | "VMS45VRRCKarlTopic005" => 15,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for id in [CITY, DELTA, DAM, RETURN_ROAD] {
        landmark(esm, id).unwrap();
    }
    let story = esm.find_quest_by_edid("VMQ05").unwrap();
    for (task, id) in [(10, DECK), (20, KHANS)] {
        assert!(story
            .objectives
            .iter()
            .any(|o| o.index == task && o.target_refs.contains(&id)));
    }
    let db = esm.dialogue();
    for id in [0x136dc7, 0x136dd0, 0x136db6, 0x144eb1, 0x144ea9] {
        let reply = db.infos.iter().find(|i| i.form_id == id).unwrap();
        let topic = &db.topics[&reply.dial_id];
        assert!(priority(&topic.edid) > 0, "Missing topic {}", topic.edid);
    }
    assert!(esm.persistent_actors.contains_key(&REGIS));
}
