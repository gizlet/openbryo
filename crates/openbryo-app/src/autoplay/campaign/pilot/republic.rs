//! Boulder City to Hoover Dam. The marker is east of the canyon wall.
//! The lower approach bends south onto the overpass before turning north.
use super::{active, dist, target, travel, Goal, Vec3, View};
use openbryo_formats::esm::{QuestObjective, QuestRecord};

pub(super) mod grant;
pub(super) mod omertas;
mod visits;
pub(super) use omertas::{counteroffer, offer};
use visits::{GOODSPRINGS, MEMORIAL};

const CITY: u32 = travel::BOULDER[2];
const DELTA: u32 = 0x0011_24b4;
const DAM: u32 = 0x0013_5e5f;
const DECK: u32 = 0x0013_155f;
const LUCKY_ENTRANCE: u32 = 0x0011_8e76;
const CASINO_PORTAL: u32 = 0x0013_bb17;
const CASINO_EXIT: u32 = 0x0011_2078;
pub(super) const MEETING_SPEECH: u8 = 80;
const CAMP: u32 = 0x000f_3775;
const HQ: u32 = 0x0010_43da;
const GAS: u32 = 0x0015_5a59;
const CHANCE: u32 = 0x0015_e8b0;
const RANCH: u32 = 0x000c_df54;
const CANYON: u32 = 0x000c_df53;
const KHANS: u32 = 0x0013_d90d;
const REGIS: u32 = 0x0014_0e73;
const PAPA: u32 = 0x0014_0e54;
const JACK: u32 = 0x0014_0e6c;
const MELISSA: u32 = 0x000e_5e51;
pub(super) const LOCKER: u32 = 0x0013_e65c;
pub(super) const JOURNAL: u32 = 0x0014_4eb6;
const CABIN_EXIT: u32 = 0x0013_e603;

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
    match q.edid.as_str() {
        "VMQ05" => matches!(
            id,
            CITY | DELTA | DAM | CAMP | HQ | GAS | CHANCE | RANCH | CANYON | GOODSPRINGS | MEMORIAL
        ),
        "VMQYesMan02" => WEST_ROAD.iter().any(|&(marker, _, _)| marker == id),
        "VMQHouse6" | "VMQYesMan03" => matches!(id, CITY | DELTA | DAM),
        _ => false,
    }
}

fn landmark(esm: &crate::EsmIndex, id: u32) -> Result<Vec3, String> {
    esm.find_map_marker_by_id(id)
        .map(|m| m.pos)
        .map(Vec3::from_array)
        .ok_or_else(|| format!("Missing dam road landmark {id:08X}"))
}

pub(super) fn near_landmark(
    esm: &crate::EsmIndex,
    id: u32,
    foot: Vec3,
    radius: f32,
) -> Result<bool, String> {
    let m = esm
        .find_map_marker_by_id(id)
        .ok_or_else(|| format!("Missing dam road landmark {id:08X}"))?;
    Ok(dist(foot, Vec3::from_array(m.pos)) <= radius
        || dist(foot, Vec3::from_array(m.fast_travel_pos())) <= radius)
}

fn road_bend(
    esm: &crate::EsmIndex,
    foot: Vec3,
    route: &[(u32, f32, f32)],
    state: &mut Option<usize>,
    label: &str,
) -> Result<Option<(u32, Goal)>, String> {
    if state.is_none() && !near_landmark(esm, route[0].0, foot, 2200.)? {
        return Ok(None);
    }
    let leg = state.get_or_insert(0);
    while let Some(&(id, dx, dy)) = route.get(*leg) {
        let anchor = landmark(esm, id)?;
        let next = Vec3::new(anchor.x + dx, anchor.y + dy, foot.z);
        if dist(foot, next) > 30. {
            return Ok(Some((id, Goal::Reach(next))));
        }
        println!(
            "[route] {label} approach leg={} marker={id:08X} foot={foot:?}",
            *leg
        );
        *leg += 1;
    }
    Ok(None)
}

#[derive(Default)]
pub(super) struct Road {
    dam: Option<usize>,
    west: Option<usize>,
    assignment: Option<i32>,
    discussion: Option<Discussion>,
    investigation: omertas::Investigation,
    protection: Option<grant::Checkpoint>,
    visits: visits::Visits,
    room: Option<(u32, bool)>,
    dose: Option<u32>,
}

// The counter alone cannot tell which parts of the request were fulfilled.
// Retain the three authored objective receipts on both play and replay.
#[derive(PartialEq)]
struct Discussion {
    step: i32,
    talk: i32,
    journal: u32,
    note: bool,
    votes: i32,
    completed: [bool; 3],
    stage: u16,
}

impl Discussion {
    fn read(v: &View<'_>, id: u32) -> Result<Self, String> {
        let var = |s| {
            openbryo_world::script::get_quest_var(v.esm, v.rpg, id, s)
                .ok_or_else(|| format!("Missing VMS45.{s}"))
        };
        Ok(Self {
            step: [55, 65, 60, 30, 40, 35]
                .into_iter()
                .find(|&o| active(v, id, o))
                .unwrap_or_default(),
            talk: var("RegisCaesarTalk")? as i32,
            journal: v.rpg.item_count(JOURNAL),
            note: v.rpg.notes.contains(&0x0014_4eb9),
            votes: var("NumObjectivesComplete")? as i32,
            completed: [30, 40, 50].map(|o| v.rpg.completed_objectives.contains(&(id, o))),
            stage: v.rpg.quest_stage(id),
        })
    }
}

impl super::Pilot {
    pub(in super::super) fn observe_protection(
        &mut self,
        v: &View<'_>,
        frame: u64,
    ) -> Result<(), String> {
        grant::observe(v, frame, &mut self.republic.protection)
    }

    pub(in super::super) fn observe_khans(
        &mut self,
        v: &View<'_>,
        frame: u64,
    ) -> Result<(), String> {
        self.office.observe(v, frame);
        omertas::observe(v, frame, &mut self.republic.investigation)?;
        let side = v
            .esm
            .find_quest_by_edid("VMS45")
            .ok_or("Missing Oh My Papa")?;
        let current = Discussion::read(v, side.form_id)?;
        if self.republic.discussion.as_ref() != Some(&current) {
            println!("[khans] f={frame} stage={} task={} offer={} votes={} completed(30,40,50)={:?} journal={} note={} speech={} hp={:.0}/{:.0}", current.stage,current.step,current.talk,current.votes,current.completed,current.journal,current.note,v.rpg.skill(crate::Skill::Speech),v.rpg.hp,v.rpg.max_hp);
            self.republic.discussion = Some(current);
        }
        Ok(())
    }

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
        // House and Independent couriers are sent from the Strip. Their
        // objective names Grant directly, before the visitor center is loaded.
        if grant::outbound(v, q) {
            if let Some(w) = v
                .world
                .filter(|w| !w.scene.is_interior && w.world_edid == "WastelandNV")
            {
                if let Some(bend) =
                    road_bend(v.esm, w.player.foot_pos, DAM_ROAD, &mut self.dam, "dam")?
                {
                    return Ok(Some(bend));
                }
                return Ok(target(v, DECK, false, false).map(|(g, _)| (DECK, g)));
            }
        }
        if let Some(goal) = grant::goal(v, q)? {
            return Ok(Some(goal));
        }
        let (Some(w), Some(o)) = (v.world, objective) else {
            return Ok(None);
        };
        let contact = q.edid == "VMQYesMan02" && o.index == 40;
        if (!contact && q.edid != "VMQ05") || !active(v, q.form_id, o.index) {
            return Ok(None);
        }
        let eligible = v.rpg.eligible_quest_targets(v.esm, o, w.scene.cell_form_id);
        let approach = |id| target(v, id, false, false).map(|(g, _)| (id, g));
        let khans = o.index == 20 && eligible.contains(&KHANS);
        if contact {
            // Side Bets needs just the visit. Don't negotiate for Moore or
            // assume the route has visited Camp McCarran in another run.
            if w.scene.is_interior
                || w.world_edid != "WastelandNV"
                || !eligible.iter().any(|id| [PAPA, REGIS, CANYON].contains(id))
            {
                return Ok(None);
            }
            if self.west.is_none() && dist(w.player.foot_pos, landmark(v.esm, CAMP)?) > 2200. {
                // Use the street-level approach from Freeside. The map
                // landmark itself is a bend on the outbound west road, so
                // using it as a distant target would disable street routing.
                return Ok(approach(super::kings::CAMP_GATE));
            }
        }
        if self.assignment != Some(o.index) {
            self.assignment = Some(o.index);
            self.dam = None;
            self.west = None;
            println!(
                "[route] {} objective={} health={} ammo={:?}",
                q.edid,
                o.index,
                v.rpg.hp,
                v.rpg.equipped_weapon_ammo_status(v.esm)
            );
        }
        let eastbound = matches!(
            o.index,
            10 | 25 | 26 | 35 | 36 | 45 | 55 | 56 | 65 | 66 | 70
        );
        if !contact && (khans || matches!(o.index, 27 | 30 | 40 | 50)) {
            // Leave through the upper office door, elevator and observation
            // deck. The distant assignments have no local QSTA in the offices.
            for id in [0x0013_3175, 0x0013_0de1, 0x0013_151a] {
                if w.scene.doors.iter().any(|d| d.form_id == id) {
                    return Ok(approach(id));
                }
            }
        }
        let strip_bound = o.index == 27 || (o.index == 40 && eligible.contains(&LUCKY_ENTRANCE));
        if strip_bound && !w.scene.is_interior {
            // Both Strip assignments leave via the previously visited map
            // marker in Freeside. Cross the actual gate to reach the Strip.
            match w.world_edid.as_str() {
                "WastelandNV" => return Ok(approach(super::debrief::STRIP_GATE)),
                "FreesideWorld" => return Ok(approach(travel::STRIP_GATE)),
                // Moore's marker names the moving outer leaf. Walk through
                // it to the casino XTEL. Nav opens the leaf once on the way.
                "TheStripWorldNew" if o.index == 40 => {
                    let entry = w.scene.doors.iter().position(|d| {
                        d.form_id == CASINO_PORTAL
                            && d.dest_door_ref_id == CASINO_EXIT
                            && v.rpg.is_ref_enabled(v.esm, d.form_id)
                            && v.rpg.effective_lock(d.form_id, d.lock).is_none()
                    });
                    if let Some(i) = entry.filter(|_| {
                        w.scene.swing_doors.iter().any(|d| {
                            d.refr_form_id == LUCKY_ENTRANCE
                                && v.rpg.is_ref_enabled(v.esm, d.refr_form_id)
                                && (d.is_open
                                    || v.rpg.effective_lock(d.refr_form_id, d.lock).is_none())
                        })
                    }) {
                        return Ok(Some((CASINO_PORTAL, Goal::Door(i))));
                    }
                }
                _ => {}
            }
        }
        if o.index == 30 {
            return omertas::goal(v);
        }
        if eastbound && w.scene.doors.iter().any(|d| d.form_id == CABIN_EXIT) {
            return Ok(approach(CABIN_EXIT));
        }
        if w.scene.is_interior || w.world_edid != "WastelandNV" {
            return if khans { self.persuasion(v) } else { Ok(None) };
        }
        let (route, state, label) = if khans || contact {
            (WEST_ROAD, &mut self.west, "Red Rock")
        } else if eastbound && eligible.contains(&DECK) {
            (DAM_ROAD, &mut self.dam, "dam")
        } else {
            return Ok(None);
        };
        let foot = w.player.foot_pos;
        if let Some(bend) = road_bend(v.esm, foot, route, state, label)? {
            return Ok(Some(bend));
        }
        if khans && state.is_none() {
            Ok(approach(PAPA))
        } else if khans {
            self.persuasion(v)
        } else {
            Ok(None)
        }
    }

    // The cabin's front exit starts Regis's offer only after Papa explains
    // the alliance. Listen to the offer, then gather three distinct votes.
    fn persuasion(&mut self, v: &View<'_>) -> Result<Option<(u32, Goal)>, String> {
        let w = v.world.ok_or("Missing Red Rock world")?;
        let side = v
            .esm
            .find_quest_by_edid("VMS45")
            .ok_or("Missing Oh My Papa")?;
        let id = side.form_id;
        if v.rpg.failed_quests.contains(&id) || v.rpg.dead_actors.contains(&PAPA) {
            return Err("Red Rock persuasion no longer available".into());
        }
        let approach = |who| target(v, who, false, false).map(|(g, _)| (who, g));
        let Discussion {
            step,
            talk,
            journal,
            ..
        } = Discussion::read(v, id)?;
        let inside = w.scene.doors.iter().any(|d| d.form_id == CABIN_EXIT);
        if step == 0 {
            return match talk {
                0 => Ok(approach(PAPA)),
                1 if inside => Ok(approach(CABIN_EXIT)),
                1 | 2 => Ok(Some((REGIS, Goal::Reach(w.player.foot_pos)))),
                _ => Err(format!("No available Regis offer, talk={talk}")),
            };
        }
        if step == 30 && self.investigation.waiting_for_fee() {
            return Ok(Some((JACK, Goal::Reach(w.player.foot_pos))));
        }
        let who = match step {
            55 | 65 => PAPA,
            60 | 35 if journal == 0 => LOCKER,
            30 => JACK,
            40 => MELISSA,
            _ => {
                return Err(format!(
                    "VMS45 missing next task after journal, step={step}"
                ))
            }
        };
        let o = side
            .objectives
            .iter()
            .find(|o| o.index == step)
            .ok_or("Missing VMS45 objective")?;
        if !v
            .rpg
            .eligible_quest_targets(v.esm, o, w.scene.cell_form_id)
            .contains(&who)
        {
            return Err(format!(
                "VMS45 task {step} no eligible marker for {who:08X}"
            ));
        }
        if inside && matches!(who, JACK | MELISSA) {
            return Ok(approach(CABIN_EXIT));
        }
        if who == LOCKER && !inside {
            return Ok(approach(0x0013_e64b));
        }
        if let Some(point) = self.visits.waypoint(v, step, who)? {
            return Ok(Some(point));
        }
        Ok(approach(who))
    }
}

pub(super) fn journal(rid: u32) -> Option<u32> {
    match rid {
        LOCKER => Some(JOURNAL),
        omertas::DESK => Some(omertas::LEDGER),
        _ => None,
    }
}

pub(super) fn looking_for_journal(v: &View<'_>, q: &QuestRecord) -> bool {
    if q.edid == "VMQ05" && active(v, q.form_id, 30) {
        return omertas::at_desk(v);
    }
    q.edid == "VMQ05"
        && active(v, q.form_id, 20)
        && v.rpg.item_count(JOURNAL) == 0
        && v.esm
            .find_quest_by_edid("VMS45")
            .is_some_and(|s| active(v, s.form_id, 60))
        && v.world
            .is_some_and(|w| w.scene.containers.iter().any(|c| c.form_id == LOCKER))
}

pub(super) fn return_marker(v: &View<'_>, id: u32, goal: Goal) -> Option<u32> {
    let w = v.world?;
    if w.scene.is_interior || w.world_edid != "WastelandNV" {
        return None;
    }
    match (id, goal) {
        (super::debrief::STRIP_GATE, _) => Some(id),
        (DECK, Goal::Reach(pos)) if dist(w.player.foot_pos, pos) > 22000. => Some(CITY),
        (MELISSA, Goal::Reach(_)) if w.player.foot_pos.y > 50000. => Some(GOODSPRINGS),
        (PAPA, Goal::Reach(_)) if w.player.foot_pos.x > 0. => Some(CAMP),
        (PAPA, Goal::Reach(_)) if w.player.foot_pos.y < 50000. => Some(CANYON),
        _ => None,
    }
}

pub(super) fn priority(topic: &str) -> u8 {
    match topic {
        "VFreeformHooverDamVHDColonelMooreTopic002"
        | "VFreeformHooverDamVHDColonelMooreTopic004"
        | "VFreeformHooverDamVHDColonelMooreTopic009"
        | "VFreeformHooverDamVHDColonelMooreTopic062"
        | "VFreeformHooverDamVHDColonelMooreTopic012"
        | "VFreeformHooverDamVHDColonelMooreTopic011"
        | "VFreeformHooverDamVHDColonelMooreTopic016"
        | "VFreeformHooverDamVHDColonelMooreTopic058"
        | "PapaKhanCaesar"
        | "VMS45VRRCPapaKhanTopic000"
        | "VMS45VRRCRegisTopic001"
        | "VMS45VRRCRegisTopic003"
        | "VMS45VRRCRegisTopic008"
        | "VMS45VRRCRegisTopic012"
        | "PapaKhanKarlDisgrace"
        | "JackCaesar"
        | "VMS45VRRCJackTopic000"
        | "MelissaCaesar"
        | "VMS45QJMelissaTopic000"
        | "VMS45QJMelissaTopic001"
        | "VMS45VRRCPapaKhanTopic003"
        | "VMS45VRRCPapaKhanTopic004" => 15,
        _ => omertas::priority(topic),
    }
}

#[cfg(test)]
pub(super) fn check(esm: &crate::EsmIndex) {
    grant::check(esm);
    omertas::check(esm);
    for id in [GOODSPRINGS, MEMORIAL, super::debrief::STRIP_GATE] {
        landmark(esm, id).unwrap();
    }
    for &(id, _, _) in DAM_ROAD.iter().chain(WEST_ROAD) {
        landmark(esm, id).unwrap();
    }
    let story = esm.find_quest_by_edid("VMQ05").unwrap();
    for (task, id) in [(10, DECK), (20, KHANS), (40, LUCKY_ENTRANCE)] {
        assert!(story
            .objectives
            .iter()
            .any(|o| o.index == task && o.target_refs.contains(&id)));
    }
    assert!(!esm
        .door_portals
        .iter()
        .any(|d| d.door_ref_id == LUCKY_ENTRANCE));
    for (from, to) in [(CASINO_PORTAL, CASINO_EXIT), (CASINO_EXIT, CASINO_PORTAL)] {
        assert!(esm
            .door_portals
            .iter()
            .any(|door| door.door_ref_id == from && door.dest_door_ref_id == to));
    }
    let entrance = esm.resolve_object_script(0x119fbd).unwrap();
    assert!(super::scda_calls_function(
        &esm.scripts[&entrance].bytecode,
        openbryo_world::script::FN_ACTIVATE
    ));
    let db = esm.dialogue();
    assert!(db.infos.iter().any(|info| info.form_id == 0x11c222
        && info.conditions.iter().any(|c| {
            c.func_id == openbryo_formats::esm::CTDA_GET_ACTOR_VALUE
                && c.param1 == crate::Skill::Speech.av_index()
                && c.comp_val == f32::from(MEETING_SPEECH)
        })));
    assert_eq!(
        openbryo_world::gameplay::required_science_skill(esm.terminals[&0x1645e2].difficulty),
        100
    );
    for id in [
        0x136dc7, 0x136dd0, 0x136db6, 0x1374a4, 0x136dc8, 0x157e92, 0x144666, 0x144653, 0x14465e,
        0x14465f, 0x144668, 0x144661, 0x144ea0, 0x14466b, 0x14466f, 0x14464d, 0x14464f, 0x144662,
        0x144ea7, 0x14464c,
    ] {
        let reply = db.infos.iter().find(|i| i.form_id == id).unwrap();
        let topic = &db.topics[&reply.dial_id];
        assert!(priority(&topic.edid) > 0, "Missing topic {}", topic.edid);
    }
    assert!(esm.persistent_actors.contains_key(&REGIS));
    let side = esm.find_quest_by_edid("VMS45").unwrap();
    let independent = esm.find_quest_by_edid("VMQYesMan02").unwrap();
    assert!(!on_road(independent, super::kings::CAMP_GATE));
    assert!(on_road(independent, CAMP));
    let gate = esm
        .door_portals
        .iter()
        .find(|p| p.door_ref_id == super::kings::CAMP_GATE)
        .unwrap();
    assert!(
        dist(
            Vec3::from_array(gate.source_pos),
            landmark(esm, CAMP).unwrap()
        ) < 2200.
    );
    for (reply, objective) in [(0x14466f, 30), (0x144662, 40), (0x144ea0, 50)] {
        let info = db.infos.iter().find(|i| i.form_id == reply).unwrap();
        let mut completes = false;
        for script in info.result_scripts.iter().chain(&info.end_scripts) {
            super::dialogue::effects(script, |op, q, n| {
                completes |= op == openbryo_world::script::FN_SET_OBJECTIVE_COMPLETED
                    && q == side.form_id
                    && n == Some(objective);
            });
        }
        assert!(completes, "Missing persuasion result on {reply:08X}");
    }
    let source = &esm.scripts[&esm.resolve_object_script(JOURNAL).unwrap()];
    assert!(source.refs.contains(&0x0014_4eb9));
    assert!(source.refs.contains(&side.form_id));
    for (step, id) in [
        (10, PAPA),
        (20, REGIS),
        (60, LOCKER),
        (65, PAPA),
        (30, JACK),
        (40, MELISSA),
        (55, PAPA),
    ] {
        assert!(side
            .objectives
            .iter()
            .any(|o| o.index == step && o.target_refs.contains(&id)));
    }
}
