//! Boulder City to Hoover Dam. The marker is east of the canyon wall.
//! The lower approach bends south onto the overpass before turning north.
use super::{active, dist, target, travel, Goal, Vec3, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};

const CITY: u32 = travel::BOULDER[2];
const DELTA: u32 = 0x0011_24b4;
const DAM: u32 = 0x0013_5e5f;
const DECK: u32 = 0x0013_155f;
const CAMP: u32 = 0x000f_3775;
const HQ: u32 = 0x0010_43da;
const GAS: u32 = 0x0015_5a59;
const CHANCE: u32 = 0x0015_e8b0;
const RANCH: u32 = 0x000c_df54;
const CANYON: u32 = 0x000c_df53;
const KHANS: u32 = 0x0013_d90d;
const REGIS: u32 = 0x0014_0e73;
const PAPA: u32 = 0x0014_0e54;
const MOORE: u32 = 0x0012_06fe;
const CABIN_EXIT: u32 = 0x0013_e603;
const ELEVATOR: u32 = 0x0013_151c;

// Offsets from the map markers for Boulder City, Ranger Station Delta
// and Hoover Dam. Steer along the road, including on the narrow bridge.
const DAM_ROAD: &[(u32, f32, f32)] = &[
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
    (DAM, -10936., -9424.),
    (DAM, -10904., -9296.),
    (DAM, -10968., -8784.),
    (DAM, -10840., -6992.),
    (DAM, -10680., -6640.),
    (DAM, -9400., -5008.),
];

// Follow the streets below Sunset Sarsaparilla and north of the Fiends.
// Enter the canyon from the south, then take the path beside the tents.
const WEST_ROAD: &[(u32, f32, f32)] = &[
    (CAMP, -3720., 136.),
    (CAMP, -4264., 552.),
    (CAMP, -4712., 1608.),
    (CAMP, -5224., 2152.),
    (CAMP, -7944., 2664.),
    (CAMP, -8776., 3848.),
    (HQ, 7722., -4735.),
    (HQ, 6698., -4895.),
    (HQ, 5642., -5215.),
    (HQ, 2858., -4607.),
    (HQ, 1610., -4287.),
    (HQ, 1578., -4287.),
    (HQ, 1450., -4223.),
    (HQ, 1418., -4159.),
    (HQ, -374., -4383.),
    (HQ, -2646., -4415.),
    (HQ, -3446., -4575.),
    (HQ, -3862., -4895.),
    (HQ, -4310., -5055.),
    (GAS, 880., 6368.),
    (CHANCE, 4320., 3200.),
    (CHANCE, 2976., -448.),
    (CHANCE, 352., -4608.),
    (CHANCE, 288., -7360.),
    (CHANCE, -5152., -10048.),
    (RANCH, 6520., 6964.),
    (RANCH, 5560., 8564.),
    (RANCH, 4664., 9524.),
    (CANYON, 6390., -5075.),
    (CANYON, 3190., -1427.),
    (CANYON, 1270., -567.),
    (CANYON, 1206., 429.),
    (CANYON, 1782., 813.),
    (CANYON, 2806., 1261.),
    (CANYON, 3190., 1453.),
    (CANYON, 3190., 2413.),
    (CANYON, 2870., 2733.),
    (CANYON, 2230., 3501.),
    (CANYON, 2230., 3885.),
];

pub(super) fn on_road(q: &QuestRecord, id: u32) -> bool {
    q.edid == "VMQ05"
        && matches!(
            id,
            CITY | DELTA | DAM | CAMP | HQ | GAS | CHANCE | RANCH | CANYON
        )
}

fn landmark(esm: &crate::EsmIndex, id: u32) -> Result<Vec3, String> {
    esm.find_map_marker_by_id(id)
        .map(|m| m.pos)
        .map(Vec3::from_array)
        .ok_or_else(|| format!("Missing dam road landmark {id:08X}"))
}

#[derive(Default)]
pub(super) struct Road {
    dam: Option<usize>,
    west: Option<usize>,
    assignment: Option<(i32, i32)>,
    room: Option<(u32, bool)>,
    dose: Option<u32>,
}

impl super::Pilot {
    pub(in super::super) fn observe_water(&mut self, v: &View<'_>, frame: u64) {
        let Some(w) = v.world else { return };
        let room = w
            .scene
            .cell_form_id
            .filter(|id| {
                w.scene.is_interior
                    && matches!(
                        *id,
                        0x0012_06d8 | 0x0017_5d68 | 0x0013_0dde | 0x0010_e19b | 0x0010_e429
                    )
            })
            .map(|id| (id, w.player.is_swimming));
        let state = &mut self.republic;
        let dose = (v.rpg.rads / 100.).floor() as u32;
        if room != state.room || (room.is_some() && state.dose != Some(dose)) {
            let foot = w.player.foot_pos;
            let water = w.scene.water_at(foot.x, foot.y);
            let rate = water
                .and_then(|p| v.esm.waters.get(&p.water_id?))
                .and_then(|w| w.radiation_rate(v.esm));
            println!("[dam] f={frame} cell={} foot={foot:?} water={:?} depth={:.1} swimming={} rate={rate:?} rads={:.2} hp={:.0}/{:.0}",w.current_cell, water.map(|p|p.height),w.player.submerged_depth,w.player.is_swimming,v.rpg.rads,v.rpg.hp,v.rpg.max_hp);
            state.room = room;
            state.dose = Some(dose);
        }
    }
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
        let khans = o.index == 20 && eligible.contains(&KHANS);
        let assignment = if khans {
            let side = v
                .esm
                .find_quest_by_edid("VMS45")
                .ok_or("Missing Red Rock assignment")?;
            [90, 70, 80]
                .into_iter()
                .find(|&index| active(v, side.form_id, index))
                .unwrap_or_default()
        } else {
            0
        };
        if self.assignment != Some((o.index, assignment)) {
            self.assignment = Some((o.index, assignment));
            self.dam = None;
            self.west = None;
            println!(
                "[route] VMQ05 objective={} Great Khans={assignment} health={} ammo={:?}",
                o.index,
                v.rpg.hp,
                v.rpg.equipped_weapon_ammo_status(v.esm)
            );
        }
        let side_target = || {
            let id = if assignment == 70 { PAPA } else { REGIS };
            target(v, id, assignment == 70, false).map(|(g, _)| (id, g))
        };
        if assignment == 70 {
            let task = v
                .esm
                .find_quest_by_edid("VMS45")
                .and_then(|s| s.objectives.iter().find(|o| o.index == 70))
                .ok_or("Missing Red Rock target")?;
            if !v
                .rpg
                .eligible_quest_targets(v.esm, task, w.scene.cell_form_id)
                .contains(&PAPA)
            {
                return Err("No eligible Red Rock objective 70 target".into());
            }
        }
        let westbound = khans && assignment != 80;
        let eastbound = assignment == 80
            || matches!(
                o.index,
                10 | 25 | 26 | 35 | 36 | 45 | 55 | 56 | 65 | 66 | 70
            );
        if westbound {
            // Retrace the elevator and observation deck from the upstairs
            // offices before heading west to ask the second-in-command.
            for id in [0x0013_3175, 0x0013_0de1, 0x0013_151a] {
                if w.scene.doors.iter().any(|d| d.form_id == id) {
                    return Ok(approach(id));
                }
            }
        }
        if eastbound && w.scene.doors.iter().any(|d| d.form_id == CABIN_EXIT) {
            return Ok(approach(CABIN_EXIT));
        }
        if assignment == 80 && w.scene.doors.iter().any(|d| d.form_id == ELEVATOR) {
            return Ok(approach(ELEVATOR));
        }
        if w.scene.is_interior || w.world_edid != "WastelandNV" {
            return Ok(if westbound {
                side_target()
            } else if assignment == 80 {
                approach(MOORE)
            } else {
                None
            });
        }
        let (route, state, start, label) = if assignment == 70 {
            // Red Rock was discovered on the first visit. Rejoin the same
            // walking path above the tents after using the Data menu.
            let ascent = WEST_ROAD
                .iter()
                .position(|&(id, dx, _)| id == CANYON && dx < 2000.)
                .ok_or("Missing Red Rock ascent")?;
            (&WEST_ROAD[ascent..], &mut self.west, CANYON, "canyon")
        } else if westbound {
            (WEST_ROAD, &mut self.west, CAMP, "Red Rock")
        } else if eastbound && (eligible.contains(&DECK) || assignment == 80) {
            (DAM_ROAD, &mut self.dam, CITY, "dam")
        } else {
            return Ok(None);
        };
        let foot = w.player.foot_pos;
        let next = || {
            if westbound {
                side_target()
            } else if assignment == 80 {
                approach(DECK)
            } else {
                None
            }
        };
        if state.is_none() && dist(foot, landmark(v.esm, start)?) > 2200. {
            return Ok(next());
        }
        let leg = state.get_or_insert(0);
        while let Some(&(id, dx, dy)) = route.get(*leg) {
            let anchor = landmark(v.esm, id)?;
            let target = Vec3::new(anchor.x + dx, anchor.y + dy, foot.z);
            if dist(foot, target) > 30. {
                return Ok(Some((id, Goal::Reach(target))));
            }
            println!(
                "[route] {label} approach leg={} marker={id:08X} foot={foot:?}",
                *leg
            );
            *leg += 1;
        }
        Ok(next())
    }
}

pub(super) fn stealth_assignment(v: &View<'_>, q: &QuestRecord) -> bool {
    if q.edid != "VMQ05" || !active(v, q.form_id, 20) {
        return false;
    }
    let Some(w) = v.world else { return false };
    w.scene.doors.iter().any(|d| d.form_id == CABIN_EXIT)
        && v.esm
            .find_quest_by_edid("VMS45")
            .is_some_and(|s| active(v, s.form_id, 70))
        && w.runtimes
            .iter()
            .any(|rt| rt.form_id == PAPA && rt.is_alive_active())
}

pub(super) fn return_marker(v: &View<'_>, id: u32, goal: Goal) -> Option<u32> {
    let w = v.world?;
    if w.scene.is_interior || w.world_edid != "WastelandNV" {
        return None;
    }
    match (id, goal) {
        (DECK, Goal::Reach(pos)) if dist(w.player.foot_pos, pos) > 22000. => Some(CITY),
        (PAPA, Goal::Reach(_)) if w.player.foot_pos.x > 0. => Some(CANYON),
        (REGIS, Goal::Reach(_)) if w.player.foot_pos.x > 0. => Some(CAMP),
        _ => None,
    }
}

pub(super) fn priority(topic: &str) -> u8 {
    match topic {
        "VFreeformHooverDamVHDColonelMooreTopic002"
        | "VFreeformHooverDamVHDColonelMooreTopic004"
        | "VFreeformHooverDamVHDColonelMooreTopic009"
        | "VFreeformHooverDamVHDColonelMooreTopic070"
        | "VFreeformHooverDamVHDColonelMooreTopic067"
        | "VMS45VHDColonelMooreTopic003"
        | "VMS45VHDColonelMooreTopic004"
        | "RegisNCR"
        | "VMS45VRRCKarlTopic005" => 15,
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    for &(id, _, _) in DAM_ROAD.iter().chain(WEST_ROAD) {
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
    for id in [
        0x136dc7, 0x136dd0, 0x136db6, 0x144eb1, 0x144ea9, 0x15c411, 0x15a7a7, 0x15a7ae, 0x15a7ab,
    ] {
        let reply = db.infos.iter().find(|i| i.form_id == id).unwrap();
        let topic = &db.topics[&reply.dial_id];
        assert!(priority(&topic.edid) > 0, "Missing topic {}", topic.edid);
    }
    assert!(esm.persistent_actors.contains_key(&REGIS));
    let side = esm.find_quest_by_edid("VMS45").unwrap();
    for (step, id) in [(80, MOORE), (70, PAPA), (90, REGIS)] {
        assert!(side
            .objectives
            .iter()
            .any(|o| o.index == step && o.target_refs.contains(&id)));
    }
}
